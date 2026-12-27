//! FUK's AI post-processing (SDR → HDR, upscaling), run from WTF's Tasks.
//! The contract is cuss's `docs/postprocess-api.md`.
//!
//! - **The models stay in FUK.** WTF sends it the job over HTTP and collects
//!   the files; FUK keeps its own copy in its history.
//! - **Where.** `127.0.0.1`, on cuss.toml's `[apps.fuk] port` (8000 by
//!   default, as `fuk setup` writes it). FUK is never started here: when it
//!   isn't answering, the entries say so.
//! - **The GPU is one.** Before a job, WTF's own AI models are unloaded
//!   (`with_room`); while FUK is using the GPU (`busy`), WTF's indexing and
//!   transcribing wait (`ai::search::Indexer::wait_for_gpu`).
//! - **One at a time.** WTF sends FUK one job at a time, whatever the
//!   queue's `jobs`: they'd share one GPU.
//! - **Placed, not moved.** What FUK made is hard-linked into WTF's part file
//!   (or folder) when they're on one filesystem, else copied; the queue then
//!   names it as any other output: beside the source by default, never over
//!   a file that's there, never on a share.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::Config;
use crate::item::{MediaClass, media_class};
use crate::ops::Target;
use crate::tasks::ffmpeg::{self, Place};
use crate::tasks::{Job, Output, Progress, Run, Work};

/// The tasks' ids, as the dialog has them.
pub const HDR: &str = "fuk-hdr";
pub const UPRES: &str = "fuk-upres";
/// FUK's port when cuss.toml doesn't say.
pub const DEFAULT_PORT: u16 = 8000;
/// How long what FUK can do is trusted (the menu asks on every open).
const FRESH: Duration = Duration::from_secs(10);
/// It's on this machine: it answers at once or isn't there.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const TIMEOUT: Duration = Duration::from_secs(5);
/// How often a running job's status is asked.
const POLL: Duration = Duration::from_secs(1);
/// What FUK's SDR → HDR refuses: already float.
const NOT_SDR: [&str; 3] = ["exr", "hdr", "dpx"];

/// FUK as the Tasks see it.
#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Ready(Caps),
    /// Not there, and why.
    Off(String),
}

/// What this FUK can do (`/api/postprocess/capabilities`).
#[derive(Debug, Clone, PartialEq)]
pub struct Caps {
    /// FUK's version, if it says (older ones don't).
    pub version: Option<String>,
    /// SDR → HDR's EXR colour spaces, or why it can't run (weights not
    /// downloaded...).
    pub hdr: Result<Vec<String>, String>,
    /// Video upscalers: `realesrgan`, and `seedvr2` when its weights are there.
    pub upscalers: Vec<String>,
    /// Why SeedVR2 isn't among them, if it isn't.
    pub seedvr2_off: Option<String>,
}

/// FUK, as WTF asks it.
pub struct Fuk {
    /// Fixed (tests); else from cuss.toml, read when asked.
    base: Option<String>,
    agent: ureq::Agent,
    state: Mutex<Option<(Instant, State)>>,
    /// Held by the job FUK is running for us.
    turn: Mutex<()>,
    /// Frees the GPU before a job, giving up when the job is cancelled.
    room: Option<Room>,
    /// When it last wasn't there (`busy`).
    gone: Mutex<Option<Instant>>,
}

type Room = Box<dyn Fn(&dyn Fn() -> bool) + Send + Sync>;

impl Default for Fuk {
    fn default() -> Self {
        Fuk::new()
    }
}

impl Fuk {
    /// FUK on this machine, at cuss.toml's port.
    pub fn new() -> Fuk {
        Fuk::make(None)
    }

    /// FUK at `base` (`http://127.0.0.1:8000`).
    pub fn at(base: &str) -> Fuk {
        Fuk::make(Some(base.trim_end_matches('/').to_owned()))
    }

    fn make(base: Option<String>) -> Fuk {
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .build()
            .new_agent();
        Fuk { base, agent, state: Mutex::new(None), turn: Mutex::new(()), room: None, gone: Mutex::new(None) }
    }

    /// Call `room` before each job, to free the GPU for it.
    pub fn with_room(mut self, room: impl Fn(&dyn Fn() -> bool) + Send + Sync + 'static) -> Fuk {
        self.room = Some(Box::new(room));
        self
    }

    /// Is FUK using the GPU: for us, or (when it says so) for itself?
    pub fn busy(&self) -> bool {
        if matches!(self.turn.try_lock(), Err(std::sync::TryLockError::WouldBlock)) {
            return true;
        }
        // Not there a moment ago: asking costs seconds on Windows.
        if lock(&self.gone).is_some_and(|at| at.elapsed() < FRESH) {
            return false;
        }
        #[derive(Deserialize)]
        struct Health {
            app: Option<String>,
            // Older ones don't say.
            #[serde(default)]
            gpu_busy: bool,
        }
        match self.agent.get(format!("{}/health", self.base())).call() {
            Ok(r) => answer::<Health>(r).is_ok_and(|h| h.app.as_deref() == Some("fuk") && h.gpu_busy),
            Err(ureq::Error::Timeout(t)) if t != ureq::Timeout::Connect => {
                // It's there and too busy to answer: some of its jobs
                // hold up its whole server.
                true
            }
            Err(_) => {
                *lock(&self.gone) = Some(Instant::now());
                false
            }
        }
    }

    pub fn base(&self) -> String {
        self.base
            .clone()
            .unwrap_or_else(|| format!("http://127.0.0.1:{}", crate::paths::app_port("fuk", DEFAULT_PORT)))
    }

    /// Is FUK there, and what can it do: asked again after a few seconds.
    pub fn state(&self) -> State {
        let mut cached = lock(&self.state);
        if let Some((at, s)) = cached.as_ref()
            && at.elapsed() < FRESH
        {
            return s.clone();
        }
        let s = self.probe();
        *cached = Some((Instant::now(), s.clone()));
        s
    }

    /// Ask again next time (a job just failed to reach it).
    pub fn forget(&self) {
        *lock(&self.state) = None;
    }

    fn probe(&self) -> State {
        #[derive(Deserialize)]
        struct Health {
            status: Option<String>,
            app: Option<String>,
            fuk_version: Option<String>,
        }
        let base = self.base();
        let health: Health = match self.get("/health") {
            Ok(h) => h,
            Err(e) => return State::Off(e),
        };
        // An older FUK doesn't name itself; another app does.
        match health.app.as_deref() {
            Some("fuk") | None if health.status.as_deref() == Some("healthy") => {}
            Some(app) => {
                return State::Off(format!("{base} is {app}, not FUK: check [apps.fuk] port in cuss.toml"));
            }
            None => return State::Off(format!("{base} isn't FUK: check [apps.fuk] port in cuss.toml")),
        }
        match self.get::<Value>("/api/postprocess/capabilities") {
            Ok(c) => State::Ready(caps(&c, health.fuk_version)),
            Err(e) => State::Off(e),
        }
    }

    fn get<T: DeserializeOwned>(&self, route: &str) -> Result<T, String> {
        let base = self.base();
        let resp = self.agent.get(format!("{base}{route}")).call().map_err(|e| off(&base, &e))?;
        answer(resp)
    }

    fn post<T: DeserializeOwned>(&self, route: &str, body: &Value) -> Result<T, String> {
        let base = self.base();
        let resp = self
            .agent
            .post(format!("{base}{route}"))
            .header("content-type", "application/json")
            .send(body.to_string())
            .map_err(|e| off(&base, &e))?;
        answer(resp)
    }

    /// Start `task_type` with `payload`: FUK's id for it.
    pub fn start(&self, task_type: &str, payload: Value) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Started {
            generation_id: String,
        }
        let body = json!({"task_type": task_type, "payload": payload});
        self.post::<Started>("/api/task/start", &body).map(|s| s.generation_id)
    }

    /// Where job `id` is.
    pub fn status(&self, id: &str) -> Result<JobStatus, String> {
        self.get(&format!("/api/status/{id}"))
    }

    /// Ask FUK to stop job `id` (it kills its subprocess).
    pub fn cancel(&self, id: &str) {
        let _ = self.post::<Value>(&format!("/api/cancel/{id}"), &json!({}));
    }

    /// Run `task_type` in FUK, `p` showing its progress (in percent): its
    /// `result` once complete, None if cancelled here.
    pub fn run(&self, task_type: &str, payload: Value, p: &Progress) -> Result<Option<Value>, String> {
        // FUK's GPU is one: another of our jobs in it first.
        let _turn = loop {
            if p.cancelled() {
                return Ok(None);
            }
            match self.turn.try_lock() {
                Ok(g) => break g,
                Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(100)),
            }
        };
        p.total(100);
        if let Some(room) = &self.room {
            p.waiting(Some("freeing the GPU"));
            room(&|| p.cancelled());
            p.waiting(None);
            if p.cancelled() {
                return Ok(None);
            }
        }
        let id = self.start(task_type, payload).inspect_err(|_| self.forget())?;
        let mut next = Instant::now();
        loop {
            if p.cancelled() {
                self.cancel(&id);
                return Ok(None);
            }
            if Instant::now() >= next {
                next = Instant::now() + POLL;
                let s = self.status(&id).map_err(|e| {
                    self.forget();
                    if e.contains("Generation not found") {
                        "FUK lost the job (was it restarted?)".to_owned()
                    } else {
                        e
                    }
                })?;
                p.done((s.progress.clamp(0.0, 1.0) * 100.0).round() as u64);
                match s.status.as_str() {
                    "complete" => {
                        return s
                            .result
                            .map(Some)
                            .ok_or_else(|| "This FUK doesn't hand back what it made: update FUK".to_owned());
                    }
                    "failed" => {
                        let why =
                            s.error.filter(|e| !e.trim().is_empty()).unwrap_or_else(|| "it failed".into());
                        return Err(format!("FUK: {}", first_lines(&why)));
                    }
                    "cancelled" => return Err("Cancelled in FUK".into()),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// A job's status, as FUK reports it.
#[derive(Debug, Deserialize)]
pub struct JobStatus {
    pub status: String,
    #[serde(default)]
    pub progress: f64,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub result: Option<Value>,
}

fn caps(c: &Value, version: Option<String>) -> Caps {
    let strings = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
            .unwrap_or_default()
    };
    let why = |v: &Value, what: &str| {
        let hint = v["hint"].as_str().map(str::trim).filter(|h| !h.is_empty());
        let missing = strings(&v["missing"]).join(", ");
        match (hint, missing.is_empty()) {
            (Some(h), _) => format!("{what} isn't set up in FUK: {h}"),
            (None, false) => format!("{what} isn't set up in FUK: {missing} missing"),
            (None, true) => format!("{what} isn't set up in FUK"),
        }
    };
    let hdr = &c["hdr_conversion"];
    let restore = &c["video_restoration"];
    let upscalers = strings(&c["upscaling"]["video_models"]);
    Caps {
        version,
        hdr: if hdr["available"].as_bool() == Some(true) {
            Ok(strings(&hdr["exr_colorspaces"]))
        } else {
            Err(why(hdr, "SDR → HDR"))
        },
        seedvr2_off: (!upscalers.iter().any(|m| m == "seedvr2")).then(|| why(restore, "SeedVR2")),
        upscalers,
    }
}

/// FUK's answer, or what it said went wrong.
fn answer<T: DeserializeOwned>(mut resp: ureq::http::Response<ureq::Body>) -> Result<T, String> {
    let status = resp.status();
    let text =
        resp.body_mut().with_config().limit(16 << 20).read_to_string().map_err(|e| format!("FUK: {e}"))?;
    if status == 409 {
        return Err("FUK's GPU is busy (LoRA training): try again once it's done".into());
    }
    if !status.is_success() {
        #[derive(Deserialize)]
        struct Detail {
            detail: Value,
        }
        let why = match serde_json::from_str::<Detail>(&text) {
            Ok(Detail { detail: Value::String(s) }) => s,
            Ok(Detail { detail }) => detail.to_string(),
            Err(_) => text.trim().chars().take(300).collect(),
        };
        return Err(format!("FUK: {}", first_lines(&why)));
    }
    serde_json::from_str(&text).map_err(|e| format!("FUK answered oddly: {e}"))
}

fn off(base: &str, e: &ureq::Error) -> String {
    match e {
        ureq::Error::ConnectionFailed | ureq::Error::Io(_) | ureq::Error::Timeout(_) => {
            format!("FUK isn't running (nothing answers at {base}): start it, then try again")
        }
        e => format!("Can't reach FUK at {base}: {e}"),
    }
}

/// A long error (a traceback's tail) cut to what reads in a toast.
fn first_lines(s: &str) -> String {
    let lines: Vec<&str> = s.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
    let mut out = lines.iter().take(4).copied().collect::<Vec<_>>().join("\n");
    if lines.len() > 4 {
        out.push_str("\n…");
    }
    out
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ── The jobs ────────────────────────────────────────────────────────────

/// SDR → HDR's settings.
#[derive(Debug, Clone, PartialEq)]
pub struct HdrOpts {
    /// The EXR colour space (`acescg`, `srgb_linear`, `acescct`).
    pub colorspace: String,
    /// Twice the frames made, every other one kept: steadier, twice as long.
    pub high_quality: bool,
}

/// Upres's settings.
#[derive(Debug, Clone, PartialEq)]
pub struct UpresOpts {
    /// `realesrgan` or `seedvr2`.
    pub model: String,
    pub scale: u32,
    /// A PNG sequence rather than a movie.
    pub frames: bool,
}

fn source(target: &Target) -> Result<(&Path, MediaClass, String), String> {
    let Target::Path(src) = target else {
        return Err(format!("{}: FUK takes a movie or a still, not a sequence", target.display_name()));
    };
    let ext = src.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    Ok((src, media_class(&ext), ext))
}

fn stem(src: &Path) -> String {
    src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Can SDR → HDR take `target`? Why not, if not.
pub fn hdr_takes(target: &Target) -> Result<(), String> {
    let (_, class, ext) = source(target)?;
    match class {
        MediaClass::Image if NOT_SDR.contains(&ext.as_str()) => {
            Err(format!("{}: already HDR; SDR → HDR takes 8-bit movies and stills", target.display_name()))
        }
        MediaClass::Video | MediaClass::Image => Ok(()),
        _ => Err(format!("{}: SDR → HDR takes movies and stills", target.display_name())),
    }
}

/// Can Upres take `target`?
pub fn upres_takes(target: &Target) -> Result<(), String> {
    match source(target)?.1 {
        MediaClass::Video => Ok(()),
        _ => Err(format!("{}: Upres takes movies", target.display_name())),
    }
}

/// SDR → HDR of `target` in FUK: a movie makes `{stem}_hdr/` (EXR frames,
/// `{stem}_hdr.####.exr` from `[tasks] start_frame`) and the HLG master
/// beside it, `{stem}_hdr_hlg.mp4`; a still makes `{stem}_hdr.exr`.
pub fn hdr_job(
    target: &Target,
    place: &Place,
    opts: HdrOpts,
    fuk: Arc<Fuk>,
    config: &Config,
) -> Result<Job, String> {
    hdr_takes(target)?;
    let (src, class, _) = source(target)?;
    let stem = stem(src);
    let dir = ffmpeg::out_dir(target, place, config);
    let still = class == MediaClass::Image;
    let (output, kind) = if still {
        (dir.join(format!("{stem}_hdr.exr")), Output::File)
    } else {
        let name = format!("{stem}_hdr");
        (dir.join(&name), frames(&name, "exr"))
    };
    crate::tasks::writable(&output)?;
    let payload = json!({
        "source_path": src,
        "exr_colorspace": opts.colorspace,
        "high_quality": opts.high_quality,
        "memory_mode": "auto",
    });
    let start = config.tasks.start_frame;
    let hlg = dir.join(format!("{stem}_hdr_hlg"));
    Ok(Job {
        name: target.display_name(),
        task: format!("SDR → HDR (FUK) · {}", colorspace_label(&opts.colorspace)),
        source: src.to_string_lossy().into_owned(),
        output,
        kind,
        frames: 100,
        run: Run::Work(Work::new("percent", move |p| {
            let Some(r) = fuk.run("hdr_video", payload.clone(), p)? else { return Ok(()) };
            let part = p.part().ok_or("no file to write")?;
            if still {
                let exr = result_path(&r, "exr_path")?;
                return place_file(&exr, part);
            }
            let exr_dir = result_path(&r, "exr_dir")?;
            place_frames(&exr_dir, part, start)?;
            // The master beside the frames, under a name of its own.
            if let Ok(master) = result_path(&r, "hlg_path") {
                let ext =
                    master.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or("mp4".into());
                let to = crate::tasks::unique(&hlg.with_extension(ext), &[]);
                let tmp = crate::tasks::part_path(&to, &Output::File);
                place_file(&master, &tmp)?;
                std::fs::rename(&tmp, &to).map_err(|e| format!("{}: {e}", to.display()))?;
            }
            Ok(())
        })),
        replace: false,
    })
}

/// Upres of `target` in FUK: `{stem}_x{N}.mp4`, or a folder `{stem}_x{N}/`
/// of PNG frames.
pub fn upres_job(
    target: &Target,
    place: &Place,
    opts: UpresOpts,
    fuk: Arc<Fuk>,
    config: &Config,
) -> Result<Job, String> {
    upres_takes(target)?;
    if ![2, 4].contains(&opts.scale) {
        return Err(format!("Upres is ×2 or ×4, not ×{}", opts.scale));
    }
    let (src, _, _) = source(target)?;
    let name = format!("{}_x{}", stem(src), opts.scale);
    let dir = ffmpeg::out_dir(target, place, config);
    let (output, kind) = if opts.frames {
        (dir.join(&name), frames(&name, "png"))
    } else {
        (dir.join(format!("{name}.mp4")), Output::File)
    };
    crate::tasks::writable(&output)?;
    let payload = json!({
        "source_path": src,
        "scale": opts.scale,
        "model": opts.model,
        "output_mode": if opts.frames { "sequence" } else { "mp4" },
        "memory_mode": "auto",
    });
    let start = config.tasks.start_frame;
    let sequence = opts.frames;
    Ok(Job {
        name: target.display_name(),
        task: format!(
            "Upres (FUK) · ×{} {}{}",
            opts.scale,
            model_label(&opts.model),
            if sequence { " · PNG frames" } else { "" }
        ),
        source: src.to_string_lossy().into_owned(),
        output,
        kind,
        frames: 100,
        run: Run::Work(Work::new("percent", move |p| {
            let Some(r) = fuk.run("upscale_video", payload.clone(), p)? else { return Ok(()) };
            let part = p.part().ok_or("no file to write")?;
            let made = result_path(&r, "output_path")?;
            if sequence { place_frames(&made, part, start) } else { place_file(&made, part) }
        })),
        replace: false,
    })
}

fn frames(name: &str, ext: &str) -> Output {
    Output::Frames { prefix: format!("{name}."), pad: 4, ext: ext.into(), renumber: Vec::new() }
}

pub fn colorspace_label(id: &str) -> &str {
    match id {
        "acescg" => "ACEScg",
        "srgb_linear" => "Linear Rec.709",
        "acescct" => "ACEScct",
        other => other,
    }
}

pub fn model_label(id: &str) -> &str {
    match id {
        "realesrgan" => "Real-ESRGAN",
        "seedvr2" => "SeedVR2",
        other => other,
    }
}

/// A path in FUK's result that must be there.
fn result_path(r: &Value, key: &str) -> Result<PathBuf, String> {
    let p = r[key].as_str().filter(|p| !p.is_empty()).map(PathBuf::from);
    match p {
        Some(p) if p.exists() => Ok(p),
        Some(p) => Err(format!("FUK said it made {}, but it isn't there", p.display())),
        None => Err(format!("FUK's answer has no {key}")),
    }
}

/// `from` at `to`: a hard link where they share a filesystem, else a copy.
fn place_file(from: &Path, to: &Path) -> Result<(), String> {
    let _ = std::fs::remove_file(to);
    if std::fs::hard_link(from, to).is_ok() {
        return Ok(());
    }
    std::fs::copy(from, to).map(|_| ()).map_err(|e| format!("{}: {e}", to.display()))
}

/// The pictures in folder `from` into the part folder `part` names (its
/// frame pattern, `{name}.%04d.exr`), in name order, numbered from `start`.
fn place_frames(from: &Path, part: &Path, start: u64) -> Result<(), String> {
    let dir = part.parent().ok_or("no folder to write")?;
    let pattern = part.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let prefix = pattern.split("%0").next().unwrap_or_default().to_owned();
    let mut pictures: Vec<PathBuf> = std::fs::read_dir(from)
        .map_err(|e| format!("{}: {e}", from.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.is_file()
                && media_class(&p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default())
                    == MediaClass::Image
        })
        .collect();
    if pictures.is_empty() {
        return Err(format!("FUK made no frames in {}", from.display()));
    }
    pictures.sort_by(|a, b| natord::compare(&a.to_string_lossy(), &b.to_string_lossy()));
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for (i, pic) in pictures.iter().enumerate() {
        let ext = pic.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        place_file(pic, &dir.join(format!("{prefix}{:04}.{ext}", start + i as u64)))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::{JobId, JobView, Status, Tasker};
    use crate::tools::Tools;
    use std::io::{BufRead, BufReader, Read as _, Write};
    use std::net::TcpListener;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wtf-fuk-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// What the stub FUK was asked: method and path, and the body.
    type Asked = Arc<Mutex<Vec<(String, String)>>>;

    /// A stub FUK: `answer(method_and_path, body)` gives the status line
    /// and JSON for each request. Its address, and what it was asked.
    fn stub(answer: impl Fn(&str, &str) -> (&'static str, String) + Send + 'static) -> (String, Asked) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let asked: Asked = Arc::default();
        let log = asked.clone();
        std::thread::spawn(move || {
            for stream in l.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut first = String::new();
                if r.read_line(&mut first).is_err() {
                    continue;
                }
                let mut len = 0;
                let mut line = String::new();
                while r.read_line(&mut line).is_ok_and(|n| n > 2) {
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                    line.clear();
                }
                let mut body = vec![0; len];
                let _ = r.read_exact(&mut body);
                let body = String::from_utf8_lossy(&body).into_owned();
                let what: String = first.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
                let (status, json) = answer(&what, &body);
                lock(&log).push((what, body));
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
                    json.len()
                );
            }
        });
        (format!("http://{addr}"), asked)
    }

    const HEALTH: &str = r#"{"status":"healthy","app":"fuk","fuk_version":"0.1.7","version":"1.3"}"#;
    const CAPS: &str = r#"{"upscaling":{"available":true,"scales":[2,4,8],"video_models":["realesrgan"]},
        "video_restoration":{"available":false,"missing":["seedvr2_7b_fp8"],"hint":"Download it in Utilities → Models"},
        "hdr_conversion":{"available":true,"exr_colorspaces":["acescg","srgb_linear","acescct"],"missing":[],"hint":null}}"#;

    #[test]
    fn state_reads_health_and_capabilities() {
        let (base, asked) = stub(|what, _| match what {
            "GET /health" => ("200 OK", HEALTH.into()),
            "GET /api/postprocess/capabilities" => ("200 OK", CAPS.into()),
            _ => ("404 Not Found", "{}".into()),
        });
        let fuk = Fuk::at(&base);
        let State::Ready(c) = fuk.state() else { panic!("{:?}", fuk.state()) };
        assert_eq!(c.version.as_deref(), Some("0.1.7"));
        assert_eq!(c.hdr, Ok(vec!["acescg".into(), "srgb_linear".into(), "acescct".into()]));
        assert_eq!(c.upscalers, ["realesrgan"]);
        assert!(c.seedvr2_off.unwrap().contains("Utilities → Models"));
        // Asked once, then remembered.
        let _ = fuk.state();
        assert_eq!(lock(&asked).len(), 2);
    }

    #[test]
    fn hdr_off_says_why() {
        let caps = CAPS
            .replace(r#""available":true,"exr_colorspaces""#, r#""available":false,"exr_colorspaces""#)
            .replace(r#""missing":[],"hint":null"#, r#""missing":["ltx"],"hint":"Run fuk weights ltx-hdr""#);
        let (base, _) = stub(move |what, _| match what {
            "GET /health" => ("200 OK", HEALTH.into()),
            _ => ("200 OK", caps.clone()),
        });
        let State::Ready(c) = Fuk::at(&base).state() else { panic!() };
        assert_eq!(c.hdr, Err("SDR → HDR isn't set up in FUK: Run fuk weights ltx-hdr".into()));
    }

    #[test]
    fn off_when_nothing_answers_or_another_app_does() {
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let State::Off(why) = Fuk::at(&format!("http://127.0.0.1:{free}")).state() else { panic!() };
        assert!(why.contains("FUK isn't running"), "{why}");
        let (base, _) = stub(|_, _| ("200 OK", r#"{"status":"healthy","app":"dammit"}"#.into()));
        let State::Off(why) = Fuk::at(&base).state() else { panic!() };
        assert!(why.contains("is dammit, not FUK") && why.contains("[apps.fuk] port"), "{why}");
        // An older FUK, which doesn't name itself, is still FUK.
        let (base, _) = stub(|what, _| match what {
            "GET /health" => ("200 OK", r#"{"status":"healthy","version":"1.3"}"#.into()),
            _ => ("200 OK", CAPS.into()),
        });
        assert!(matches!(Fuk::at(&base).state(), State::Ready(Caps { version: None, .. })));
    }

    #[test]
    fn errors_say_what_fuk_said() {
        let (base, _) = stub(|what, _| match what {
            "POST /api/task/start" => {
                ("409 Conflict", r#"{"detail":"LoRA training is using the GPU."}"#.into())
            }
            _ => ("500 Internal Server Error", r#"{"detail":"boom\nline 2"}"#.into()),
        });
        let fuk = Fuk::at(&base);
        let e = fuk.start("hdr_video", json!({})).unwrap_err();
        assert_eq!(e, "FUK's GPU is busy (LoRA training): try again once it's done");
        let e = fuk.status("x").unwrap_err();
        assert_eq!(e, "FUK: boom\nline 2");
    }

    fn tasker() -> Tasker {
        Tasker::start(Tools::find(), 2, |_| {})
    }

    fn wait_for(t: &Tasker, id: JobId) -> JobView {
        let started = Instant::now();
        loop {
            let v = t.jobs().into_iter().find(|j| j.id == id).unwrap();
            if v.status.finished() {
                return v;
            }
            assert!(started.elapsed() < Duration::from_secs(30), "job {id} never finished");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A stub FUK whose task runs `polls` status calls, then completes with
    /// `result`; cancel and every request are logged.
    fn fuk_running(polls: usize, result: Value) -> (Arc<Fuk>, Asked) {
        let n = Arc::new(Mutex::new(0usize));
        let (base, asked) = stub(move |what, _| match what {
            "POST /api/task/start" => ("200 OK", r#"{"generation_id":"g1","status":"queued"}"#.into()),
            "GET /api/status/g1" => {
                let mut k = lock(&n);
                *k += 1;
                if *k > polls {
                    (
                        "200 OK",
                        json!({"status":"complete","progress":1.0,"phase":"complete","result":result})
                            .to_string(),
                    )
                } else {
                    ("200 OK", json!({"status":"running","progress":0.5,"phase":"processing"}).to_string())
                }
            }
            w if w.starts_with("POST /api/cancel/") => ("200 OK", r#"{"status":"cancelled"}"#.into()),
            _ => ("404 Not Found", r#"{"detail":"Generation not found"}"#.into()),
        });
        (Arc::new(Fuk::at(&base)), asked)
    }

    fn config() -> Config {
        let mut c = Config::default();
        c.tasks.start_frame = 1001;
        c
    }

    #[test]
    fn busy_with_our_job_or_when_fuk_says_so() {
        let on = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let say = on.clone();
        let (base, _) = stub(move |_, _| {
            let busy = say.load(std::sync::atomic::Ordering::Relaxed);
            ("200 OK", json!({"status": "healthy", "app": "fuk", "gpu_busy": busy}).to_string())
        });
        let fuk = Fuk::at(&base);
        assert!(!fuk.busy());
        on.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(fuk.busy());
        on.store(false, std::sync::atomic::Ordering::Relaxed);
        let turn = lock(&fuk.turn);
        assert!(std::thread::scope(|s| s.spawn(|| fuk.busy()).join().unwrap()));
        drop(turn);
        // One that doesn't say, another app, or nothing there: not busy.
        let (base, _) = stub(|_, _| ("200 OK", HEALTH.into()));
        assert!(!Fuk::at(&base).busy());
        let (base, _) = stub(|_, _| ("200 OK", r#"{"app":"dammit","gpu_busy":true}"#.into()));
        assert!(!Fuk::at(&base).busy());
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(!Fuk::at(&format!("http://127.0.0.1:{free}")).busy());
    }

    #[test]
    fn room_is_made_before_the_job_starts() {
        let dir = temp("room");
        std::fs::write(dir.join("a.mp4"), b"sdr").unwrap();
        std::fs::write(dir.join("made.mp4"), b"big").unwrap();
        let (fuk, asked) = fuk_running(0, json!({"output_path": dir.join("made.mp4")}));
        let (log, base) = (asked.clone(), fuk.base());
        let fuk =
            Arc::new(Fuk::at(&base).with_room(move |_| lock(&log).push(("room".into(), String::new()))));
        let opts = UpresOpts { model: "realesrgan".into(), scale: 2, frames: false };
        let job =
            upres_job(&Target::Path(dir.join("a.mp4")), &Place::Beside(String::new()), opts, fuk, &config())
                .unwrap();
        let t = tasker();
        let v = wait_for(&t, t.add(job).unwrap());
        assert_eq!((v.status, v.waiting), (Status::Done, None), "{:?}", v.error);
        let asked: Vec<String> = lock(&asked).iter().map(|(w, _)| w.clone()).collect();
        assert_eq!(asked[..2], ["room", "POST /api/task/start"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn hdr_places_the_frames_and_the_master_beside_the_source() {
        let dir = temp("hdr");
        let src = dir.join("plate.mp4");
        std::fs::write(&src, b"sdr").unwrap();
        // What FUK made, in its own folder.
        let made = dir.join("fuk_out");
        std::fs::create_dir_all(made.join("plate_acescg_exr")).unwrap();
        for f in ["frame_00000.exr", "frame_00001.exr", "frame_00002.exr"] {
            std::fs::write(made.join("plate_acescg_exr").join(f), f).unwrap();
        }
        std::fs::write(made.join("plate_hdr.mp4"), b"hlg").unwrap();
        let result = json!({
            "is_still": false,
            "exr_dir": made.join("plate_acescg_exr"),
            "hlg_path": made.join("plate_hdr.mp4"),
        });
        let (fuk, asked) = fuk_running(2, result);
        // Taken already: the frames get " (2)", the master its own " (2)".
        std::fs::create_dir_all(dir.join("plate_hdr")).unwrap();
        std::fs::write(dir.join("plate_hdr_hlg.mp4"), b"old").unwrap();
        let opts = HdrOpts { colorspace: "acescg".into(), high_quality: true };
        let job =
            hdr_job(&Target::Path(src.clone()), &Place::Beside(String::new()), opts, fuk, &config()).unwrap();
        assert_eq!(job.task, "SDR → HDR (FUK) · ACEScg");
        let t = tasker();
        let v = wait_for(&t, t.add(job).unwrap());
        assert_eq!((v.status, v.error.as_deref(), v.unit), (Status::Done, None, "percent"));
        assert_eq!(v.output, dir.join("plate_hdr (2)"));
        let mut names: Vec<String> = std::fs::read_dir(&v.output)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into())
            .collect();
        names.sort();
        assert_eq!(names, ["plate_hdr.1001.exr", "plate_hdr.1002.exr", "plate_hdr.1003.exr"]);
        assert_eq!(std::fs::read_to_string(v.output.join("plate_hdr.1003.exr")).unwrap(), "frame_00002.exr");
        assert_eq!(std::fs::read(dir.join("plate_hdr_hlg (2).mp4")).unwrap(), b"hlg");
        assert_eq!(std::fs::read(dir.join("plate_hdr_hlg.mp4")).unwrap(), b"old");
        // FUK keeps its own.
        assert!(
            made.join("plate_hdr.mp4").is_file() && made.join("plate_acescg_exr/frame_00000.exr").is_file()
        );
        // What it sent.
        let asked = lock(&asked);
        let start = asked.iter().find(|(w, _)| w == "POST /api/task/start").unwrap();
        let body: Value = serde_json::from_str(&start.1).unwrap();
        assert_eq!(body["task_type"], "hdr_video");
        assert_eq!(body["payload"]["source_path"], src.to_string_lossy().as_ref());
        assert_eq!(
            (body["payload"]["exr_colorspace"].as_str(), body["payload"]["high_quality"].as_bool()),
            (Some("acescg"), Some(true))
        );
        drop(asked);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_still_makes_one_exr_and_hdr_pictures_are_refused() {
        let dir = temp("still");
        let src = dir.join("frame.png");
        std::fs::write(&src, b"png").unwrap();
        std::fs::write(dir.join("made.exr"), b"exr").unwrap();
        let (fuk, _) = fuk_running(0, json!({"is_still": true, "exr_path": dir.join("made.exr")}));
        let opts = HdrOpts { colorspace: "srgb_linear".into(), high_quality: false };
        let job =
            hdr_job(&Target::Path(src), &Place::Beside("hdr".into()), opts.clone(), fuk.clone(), &config())
                .unwrap();
        assert_eq!(job.output, dir.join("hdr/frame_hdr.exr"));
        let t = tasker();
        let v = wait_for(&t, t.add(job).unwrap());
        assert_eq!((v.status, v.error), (Status::Done, None));
        assert_eq!(std::fs::read(dir.join("hdr/frame_hdr.exr")).unwrap(), b"exr");
        let e = hdr_job(
            &Target::Path(dir.join("plate.exr")),
            &Place::Beside(String::new()),
            opts,
            fuk,
            &config(),
        )
        .unwrap_err();
        assert!(e.contains("already HDR"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn upres_makes_a_movie_or_frames() {
        let dir = temp("upres");
        let src = dir.join("clip.mov");
        std::fs::write(&src, b"mov").unwrap();
        std::fs::write(dir.join("upscaled_4x.mp4"), b"big").unwrap();
        let (fuk, asked) = fuk_running(1, json!({"output_path": dir.join("upscaled_4x.mp4")}));
        let opts = UpresOpts { model: "realesrgan".into(), scale: 4, frames: false };
        let job = upres_job(&Target::Path(src.clone()), &Place::Beside(String::new()), opts, fuk, &config())
            .unwrap();
        assert_eq!(
            (job.output.clone(), job.task.as_str()),
            (dir.join("clip_x4.mp4"), "Upres (FUK) · ×4 Real-ESRGAN")
        );
        let t = tasker();
        let v = wait_for(&t, t.add(job).unwrap());
        assert_eq!((v.status, v.error), (Status::Done, None));
        assert_eq!(std::fs::read(dir.join("clip_x4.mp4")).unwrap(), b"big");
        let start = lock(&asked).iter().find(|(w, _)| w == "POST /api/task/start").unwrap().1.clone();
        let body: Value = serde_json::from_str(&start).unwrap();
        assert_eq!(
            (body["task_type"].as_str(), body["payload"]["output_mode"].as_str()),
            (Some("upscale_video"), Some("mp4"))
        );

        let seq = dir.join("upscaled_2x");
        std::fs::create_dir_all(&seq).unwrap();
        for f in ["frame_0001.png", "frame_0002.png", "notes.json"] {
            std::fs::write(seq.join(f), f).unwrap();
        }
        let (fuk, _) = fuk_running(0, json!({"output_path": seq}));
        let opts = UpresOpts { model: "seedvr2".into(), scale: 2, frames: true };
        let job = upres_job(
            &Target::Path(src.clone()),
            &Place::Beside(String::new()),
            opts,
            fuk.clone(),
            &config(),
        )
        .unwrap();
        let v = wait_for(&t, t.add(job).unwrap());
        assert_eq!((v.status, v.error), (Status::Done, None));
        let mut names: Vec<String> = std::fs::read_dir(dir.join("clip_x2"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into())
            .collect();
        names.sort();
        assert_eq!(names, ["clip_x2.1001.png", "clip_x2.1002.png"]);
        let opts = UpresOpts { model: "realesrgan".into(), scale: 8, frames: false };
        assert!(upres_job(&Target::Path(src), &Place::Beside(String::new()), opts, fuk, &config()).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cancel_here_cancels_in_fuk_and_failures_pass_on_its_reason() {
        let dir = temp("cancel");
        let src = dir.join("clip.mov");
        std::fs::write(&src, b"mov").unwrap();
        let (fuk, asked) = fuk_running(usize::MAX, json!({}));
        let opts = UpresOpts { model: "realesrgan".into(), scale: 2, frames: false };
        let job = upres_job(
            &Target::Path(src.clone()),
            &Place::Beside(String::new()),
            opts.clone(),
            fuk,
            &config(),
        )
        .unwrap();
        let t = tasker();
        let id = t.add(job).unwrap();
        let started = Instant::now();
        while t.jobs()[0].frames_done < 50 {
            assert!(started.elapsed() < Duration::from_secs(10), "never ran");
            std::thread::sleep(Duration::from_millis(20));
        }
        t.cancel(id);
        assert_eq!(wait_for(&t, id).status, Status::Cancelled);
        assert!(lock(&asked).iter().any(|(w, _)| w == "POST /api/cancel/g1"));
        assert!(
            std::fs::read_dir(&dir).unwrap().all(|e| !e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains("wtfpart"))
        );

        let (base, _) = stub(|what, _| match what {
            "POST /api/task/start" => ("200 OK", r#"{"generation_id":"g2"}"#.into()),
            _ => ("200 OK", r#"{"status":"failed","progress":0.1,"error":"Video not found: /x"}"#.into()),
        });
        let job = upres_job(
            &Target::Path(src),
            &Place::Beside(String::new()),
            opts,
            Arc::new(Fuk::at(&base)),
            &config(),
        )
        .unwrap();
        let v = wait_for(&t, t.add(job).unwrap());
        assert_eq!((v.status, v.error.as_deref()), (Status::Failed, Some("FUK: Video not found: /x")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn jobs_take_turns_in_fuk() {
        let dir = temp("turns");
        let src = dir.join("clip.mov");
        std::fs::write(&src, b"mov").unwrap();
        std::fs::write(dir.join("big.mp4"), b"big").unwrap();
        let (fuk, asked) = fuk_running(3, json!({"output_path": dir.join("big.mp4")}));
        let opts = UpresOpts { model: "realesrgan".into(), scale: 2, frames: false };
        let t = tasker();
        let ids: Vec<JobId> = (0..2)
            .map(|_| {
                let job = upres_job(
                    &Target::Path(src.clone()),
                    &Place::Beside(String::new()),
                    opts.clone(),
                    fuk.clone(),
                    &config(),
                )
                .unwrap();
                t.add(job).unwrap()
            })
            .collect();
        for id in ids {
            assert_eq!(wait_for(&t, id).status, Status::Done);
        }
        // The second started only once the first was complete.
        let order: Vec<String> = lock(&asked).iter().map(|(w, _)| w.clone()).collect();
        let starts: Vec<usize> =
            order.iter().enumerate().filter(|(_, w)| *w == "POST /api/task/start").map(|(i, _)| i).collect();
        assert_eq!(starts.len(), 2);
        assert!(
            order[starts[0]..starts[1]].iter().filter(|w| w.starts_with("GET /api/status")).count() >= 4,
            "{order:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
