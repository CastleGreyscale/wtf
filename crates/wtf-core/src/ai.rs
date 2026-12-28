//! The AI backend's client side (spec: semantic search, transcription).
//! `wtf-ai` (the Python package in `ai/`) embeds, transcribes and searches;
//! WTF reads the media and hands it plain inputs.
//!
//! - **Where.** `[ai] service`, `http://127.0.0.1:8485` by default. Another
//!   host means a shared backend: it's used, never started or stopped here.
//! - **Started on demand.** When an AI feature is first used and the backend
//!   isn't answering, WTF starts it (`[ai] command`, else the python of
//!   WTF's `ai/.venv`), waits for `/health`, and stops it on the way out. It
//!   gets `--parent-pid`, so it stops by itself if WTF dies first. Its output
//!   goes to `ai.log` in the cache folder; a failed start says the last of it.
//! - **Its models leave the GPU when asked.** They're kept once loaded, so
//!   `unload` (the AI chip) and `make_room` (before a FUK job) let go of
//!   them; the backend stays up and loads them again when next needed.
//! - **One API version.** A backend whose `api` differs is refused, by name.

pub mod exclude;
pub mod names;
pub mod search;
pub mod transcribe;

use std::io::{Read, Seek, SeekFrom};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::config::AiConfig;

/// The HTTP API version this WTF speaks (`wtf_ai.API`).
pub const API: u64 = 2;

/// Importing torch takes seconds; the first start after boot, longer.
const START_WAIT: Duration = Duration::from_secs(90);
/// It's on this machine or the LAN: an answer comes at once or not at all.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);
/// How long one ask to unload lets work in progress finish, and how long
/// the AI chip waits for it.
const UNLOAD_WAIT: Duration = Duration::from_secs(2);
/// Embedding a batch of frames, or the first search loading the model.
const WORK_TIMEOUT: Duration = Duration::from_secs(300);
/// Transcribing: a long interview, the first time (models to load).
const LONG_TIMEOUT: Duration = Duration::from_secs(4 * 3600);
/// How much of `ai.log` a failed start shows.
const LOG_TAIL: u64 = 1200;

/// What `/health` says.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Health {
    pub version: String,
    pub api: u64,
    pub gpu: Option<String>,
    pub index_dir: String,
    pub models: Vec<ModelState>,
    /// The keys of those loaded now, taking up the GPU.
    #[serde(default)]
    pub loaded: Vec<String>,
}

/// What `/unload` says.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Unloaded {
    /// The GPU is free of its models. If not, something is still using
    /// them, and they go when it ends.
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelState {
    pub key: String,
    pub repo: String,
    pub purpose: String,
    pub licence: String,
    pub gated: bool,
    pub present: bool,
}

/// The backend as the UI shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Ready(Health),
    /// Started here, not answering yet.
    Starting,
    /// Not there, and why (with what to do about it).
    Off(String),
}

/// The backend: asks it things, starts and stops the one started here.
pub struct Ai {
    log: PathBuf,
    /// The backend started here, if any.
    child: Mutex<Option<Child>>,
    agent: ureq::Agent,
    /// For the work itself, which can take a while.
    work: ureq::Agent,
}

impl Ai {
    /// `log` is where a started backend's output goes.
    pub fn new(log: PathBuf) -> Ai {
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_global(Some(HEALTH_TIMEOUT))
            .http_status_as_error(false)
            .build()
            .new_agent();
        let work = ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_global(Some(WORK_TIMEOUT))
            .http_status_as_error(false)
            .build()
            .new_agent();
        Ai { log, child: Mutex::new(None), agent, work }
    }

    /// POST `body` to `route`; its answer, or what went wrong (the
    /// backend's own `detail` for one it refused).
    pub fn post<T: DeserializeOwned>(
        &self,
        config: &AiConfig,
        route: &str,
        body: &serde_json::Value,
    ) -> Result<T, String> {
        let base = base(config)?;
        let resp = self
            .work
            .post(format!("{base}{route}"))
            .header("content-type", "application/json")
            .send(body.to_string())
            .map_err(|e| unreachable(base, &e))?;
        answer(base, route, resp)
    }

    /// GET `route` with `query`; None when the backend says 404 (it has no
    /// such thing).
    pub fn get<T: DeserializeOwned>(
        &self,
        config: &AiConfig,
        route: &str,
        query: &[(&str, &str)],
    ) -> Result<Option<T>, String> {
        let base = base(config)?;
        let mut req = self.work.get(format!("{base}{route}"));
        for (k, v) in query {
            req = req.query(*k, *v);
        }
        let resp = req.call().map_err(|e| unreachable(base, &e))?;
        if resp.status() == 404 {
            return Ok(None);
        }
        answer(base, route, resp).map(Some)
    }

    /// POST a WAV to `route` with `query`, waiting as long as it takes.
    pub fn post_wav<T: DeserializeOwned>(
        &self,
        config: &AiConfig,
        route: &str,
        query: &[(&str, &str)],
        wav: &[u8],
    ) -> Result<T, String> {
        let base = base(config)?;
        let mut req = self.work.post(format!("{base}{route}"));
        for (k, v) in query {
            req = req.query(*k, *v);
        }
        let resp = req
            .header("content-type", "audio/wav")
            .config()
            .timeout_global(Some(LONG_TIMEOUT))
            .build()
            .send(wav)
            .map_err(|e| unreachable(base, &e))?;
        answer(base, route, resp)
    }

    /// Its `/health`, or why not.
    pub fn health(&self, config: &AiConfig) -> Result<Health, String> {
        let base = base(config)?;
        let mut resp = self.agent.get(format!("{base}/health")).call().map_err(|e| unreachable(base, &e))?;
        let status = resp.status();
        let body = resp.body_mut().read_to_string().map_err(|e| format!("{base}: {e}"))?;
        if !status.is_success() {
            return Err(format!("{base} answered {status}: is it WTF's AI backend?"));
        }
        let h: Health = serde_json::from_str(&body).map_err(|_| format!("{base} isn't WTF's AI backend"))?;
        if h.api != API {
            return Err(format!(
                "The AI backend at {base} speaks API {} and this WTF speaks {API}: update the older one",
                h.api
            ));
        }
        Ok(h)
    }

    /// Have it let go of its models, waiting a moment for work in progress.
    pub fn unload(&self, config: &AiConfig) -> Result<Unloaded, String> {
        self.post(config, "/unload", &serde_json::json!({"wait": UNLOAD_WAIT.as_secs()}))
    }

    /// Its models off this machine's GPU, waiting for work in progress until
    /// `cancelled`. Never fails: a backend that isn't running, is on another
    /// machine or can't unload is no reason not to go on.
    pub fn make_room(&self, config: &AiConfig, cancelled: &dyn Fn() -> bool) {
        if !self.shares_gpu(config) || self.health(config).is_err() {
            return;
        }
        while !cancelled() && matches!(self.unload(config), Ok(Unloaded { done: false })) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Is it on this machine, and so on the GPU FUK uses?
    pub fn shares_gpu(&self, config: &AiConfig) -> bool {
        base(config).is_ok_and(is_local)
    }

    /// How it is now, without starting it.
    pub fn status(&self, config: &AiConfig) -> Status {
        match self.health(config) {
            Ok(h) => Status::Ready(h),
            Err(_) if self.running() => Status::Starting,
            Err(e) => Status::Off(self.why_off(config, e)),
        }
    }

    /// Its health, starting it first if it's ours to start.
    pub fn ensure(&self, config: &AiConfig) -> Result<Health, String> {
        if let Ok(h) = self.health(config) {
            return Ok(h);
        }
        // One start at a time: the rest wait here, then find it up.
        let mut child = lock(&self.child);
        if let Ok(h) = self.health(config) {
            return Ok(h);
        }
        let base = base(config)?;
        if !config.start || !is_local(base) {
            return Err(self.why_off(config, self.health(config).unwrap_err()));
        }
        if !matches!(child.as_mut().map(|c| c.try_wait()), Some(Ok(None))) {
            *child = Some(self.spawn(config, base)?);
        }
        let started = Instant::now();
        loop {
            match self.health(config) {
                Ok(h) => return Ok(h),
                // Answering, but not ours (another API): no use waiting.
                Err(e) if e.contains("speaks API") || e.contains("isn't WTF's") => return Err(e),
                Err(_) => {}
            }
            if let Some(c) = child.as_mut()
                && let Ok(Some(code)) = c.try_wait()
            {
                *child = None;
                return Err(format!("The AI backend stopped ({code}):\n{}", self.log_tail()));
            }
            if started.elapsed() > START_WAIT {
                return Err(format!(
                    "The AI backend didn't answer within {} s:\n{}",
                    START_WAIT.as_secs(),
                    self.log_tail()
                ));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// Stop the backend started here (one started elsewhere is left alone).
    pub fn stop(&self) {
        if let Some(mut c) = lock(&self.child).take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn running(&self) -> bool {
        lock(&self.child).as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }

    fn spawn(&self, config: &AiConfig, base: &str) -> Result<Child, String> {
        let port = port(base).ok_or_else(|| format!("{base}: no port in it"))?;
        let mut argv = if config.command.is_empty() {
            let python = backend_python().ok_or_else(not_set_up)?;
            vec![python.to_string_lossy().into_owned(), "-m".into(), "wtf_ai".into(), "serve".into()]
        } else {
            config.command.clone()
        };
        argv.extend([
            "--port".into(),
            port.to_string(),
            "--parent-pid".into(),
            std::process::id().to_string(),
        ]);
        if !config.index_dir.trim().is_empty() {
            argv.extend(["--index-dir".into(), config.index_dir.trim().into()]);
        }
        if let Some(dir) = self.log.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let log = std::fs::File::create(&self.log).map_err(|e| format!("{}: {e}", self.log.display()))?;
        let err = log.try_clone().map_err(|e| format!("{}: {e}", self.log.display()))?;
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]).stdin(Stdio::null()).stdout(log).stderr(err);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW: no console flashing up.
            cmd.creation_flags(0x0800_0000);
        }
        cmd.spawn().map_err(|e| format!("Couldn't start the AI backend ({}): {e}", argv[0]))
    }

    /// Why it's off, said so it can be fixed.
    fn why_off(&self, config: &AiConfig, error: String) -> String {
        let Ok(base) = base(config) else { return error };
        if error.contains("speaks API") || error.contains("isn't WTF's") || error.contains("answered") {
            return error;
        }
        if !is_local(base) {
            return error;
        }
        if !config.start {
            return format!("The AI backend isn't running at {base}: start it with `wtf-ai serve`");
        }
        if config.command.is_empty() && backend_python().is_none() {
            return not_set_up();
        }
        "The AI backend isn't running: it starts when an AI feature is used".into()
    }

    /// The end of `ai.log`.
    fn log_tail(&self) -> String {
        let Ok(mut f) = std::fs::File::open(&self.log) else { return "(no output)".into() };
        let len = f.metadata().map_or(0, |m| m.len());
        let _ = f.seek(SeekFrom::Start(len.saturating_sub(LOG_TAIL)));
        let mut s = String::new();
        let _ = f.read_to_string(&mut s);
        let s = s.trim();
        if s.is_empty() { "(no output)".into() } else { s.to_owned() }
    }
}

impl Drop for Ai {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A backend answer: its JSON, or what it said went wrong.
fn answer<T: DeserializeOwned>(
    base: &str,
    route: &str,
    mut resp: ureq::http::Response<ureq::Body>,
) -> Result<T, String> {
    let status = resp.status();
    let text =
        resp.body_mut().with_config().limit(64 << 20).read_to_string().map_err(|e| format!("{base}: {e}"))?;
    if !status.is_success() {
        #[derive(Deserialize)]
        struct Detail {
            detail: serde_json::Value,
        }
        let why = match serde_json::from_str::<Detail>(&text) {
            Ok(Detail { detail: serde_json::Value::String(s) }) => s,
            Ok(Detail { detail }) => detail.to_string(),
            Err(_) => text.trim().chars().take(300).collect(),
        };
        return Err(format!("The AI backend: {why}"));
    }
    serde_json::from_str(&text).map_err(|e| format!("{base}{route}: {e}"))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn base(config: &AiConfig) -> Result<&str, String> {
    match config.service.trim().trim_end_matches('/') {
        "" => Err("No AI backend: [ai] service is empty in config.toml".into()),
        b => Ok(b),
    }
}

fn unreachable(base: &str, e: &ureq::Error) -> String {
    format!("Can't reach the AI backend at {base}: {e}")
}

fn not_set_up() -> String {
    "WTF's AI backend isn't set up: in WTF's ai/ folder, run `uv sync --extra cu132` (see the README)".into()
}

/// `http://host:port` → (host, port).
fn host_port(base: &str) -> Option<(&str, u16)> {
    let rest = base.split_once("://").map_or(base, |(_, r)| r);
    let authority = rest.split('/').next()?;
    let (host, port) = authority.rsplit_once(':')?;
    Some((host.trim_matches(['[', ']']), port.parse().ok()?))
}

fn port(base: &str) -> Option<u16> {
    host_port(base).map(|(_, p)| p)
}

/// On this machine: ours to start.
fn is_local(base: &str) -> bool {
    host_port(base).is_some_and(|(h, _)| matches!(h, "127.0.0.1" | "localhost" | "::1"))
}

/// The python of WTF's `ai/.venv`: `WTF_AI_DIR`, an `ai` folder beside the
/// program (or one up), or this checkout's.
pub fn backend_python() -> Option<PathBuf> {
    let venv_python = |dir: &Path| {
        let p =
            if cfg!(windows) { dir.join(".venv/Scripts/python.exe") } else { dir.join(".venv/bin/python") };
        p.is_file().then_some(p)
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = std::env::var_os("WTF_AI_DIR") {
        dirs.push(PathBuf::from(d));
    }
    if let Some(exe_dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        dirs.push(exe_dir.join("ai"));
        if let Some(up) = exe_dir.parent() {
            dirs.push(up.join("ai"));
        }
    }
    dirs.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ai"));
    dirs.iter().find_map(|d| venv_python(d))
}

/// Is something listening at `base`? (For tests and the doctor.)
pub fn listening(base: &str) -> bool {
    host_port(base).is_some_and(|(h, p)| {
        let host = if h == "localhost" { "127.0.0.1" } else { h };
        format!("{host}:{p}")
            .parse()
            .ok()
            .is_some_and(|addr| TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).is_ok())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wtf-ai-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A one-request server answering `body` with `status`; its address.
    fn stub(status: &'static str, body: String) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in l.incoming().take(4) {
                let Ok(mut s) = stream else { continue };
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                while r.read_line(&mut line).is_ok_and(|n| n > 2) {
                    line.clear();
                }
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        format!("http://{addr}")
    }

    fn config(service: &str) -> AiConfig {
        AiConfig { service: service.into(), start: false, ..AiConfig::default() }
    }

    const HEALTH: &str = r#"{"app":"wtf-ai","version":"0.1.0","api":2,"gpu":"RTX 4090","index_dir":"/i",
        "models":[{"key":"whisper","repo":"openai/whisper-large-v3-turbo","purpose":"Transcription",
        "licence":"MIT","gated":false,"present":true,"path":"/m/w"}]}"#;

    #[test]
    fn health_is_read_and_checked() {
        let dir = temp("health");
        let ai = Ai::new(dir.join("ai.log"));
        let h = ai.health(&config(&stub("200 OK", HEALTH.into()))).unwrap();
        assert_eq!((h.api, h.gpu.as_deref(), h.models[0].present), (API, Some("RTX 4090"), true));
        // An older backend doesn't say what's loaded.
        assert!(h.loaded.is_empty());
        let busy = HEALTH.replace(r#""api":2"#, r#""api":2,"loaded":["siglip2"]"#);
        assert_eq!(ai.health(&config(&stub("200 OK", busy))).unwrap().loaded, ["siglip2"]);
        let older = HEALTH.replace(r#""api":2"#, r#""api":1"#);
        let e = ai.health(&config(&stub("200 OK", older))).unwrap_err();
        assert!(e.contains("speaks API 1") && e.contains("speaks 2"), "{e}");
        let e = ai.health(&config(&stub("404 Not Found", "{}".into()))).unwrap_err();
        assert!(e.contains("answered 404"), "{e}");
        let e = ai.health(&config(&stub("200 OK", "<html>".into()))).unwrap_err();
        assert!(e.contains("isn't WTF's AI backend"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn off_says_why() {
        let dir = temp("off");
        let ai = Ai::new(dir.join("ai.log"));
        // A port nothing listens on.
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let here = format!("http://127.0.0.1:{free}");
        assert!(!listening(&here));
        let Status::Off(why) = ai.status(&config(&here)) else { panic!() };
        assert!(why.contains("isn't running") && why.contains("wtf-ai serve"), "{why}");
        let Status::Off(why) = ai.status(&config("")) else { panic!() };
        assert!(why.contains("[ai] service is empty"), "{why}");
        // Elsewhere: never started from here.
        let far = AiConfig { service: "http://192.0.2.1:8485".into(), ..AiConfig::default() };
        assert!(
            !is_local("http://192.0.2.1:8485")
                && is_local("http://localhost:1")
                && is_local("http://[::1]:2")
        );
        assert_eq!(port("http://127.0.0.1:8485/"), Some(8485));
        assert!(ai.ensure(&far).unwrap_err().contains("Can't reach"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_backend_that_dies_says_its_last_words() {
        let dir = temp("dies");
        let ai = Ai::new(dir.join("ai.log"));
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        // Something that prints and exits, as a broken env would.
        let command = if cfg!(windows) {
            vec!["cmd".into(), "/C".into(), "echo ModuleNotFoundError: No module named wtf_ai".into()]
        } else {
            vec![
                "sh".into(),
                "-c".into(),
                "echo 'ModuleNotFoundError: No module named wtf_ai'; exit 1".into(),
            ]
        };
        let c = AiConfig {
            service: format!("http://127.0.0.1:{free}"),
            start: true,
            command,
            index_dir: String::new(),
            ..AiConfig::default()
        };
        let e = ai.ensure(&c).unwrap_err();
        assert!(e.contains("stopped") && e.contains("No module named wtf_ai"), "{e}");
        assert!(!ai.running());
        drop(ai);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The real backend, from this checkout's `ai/.venv`: started, asked,
    /// stopped. Run with `cargo test -p wtf-core -- --ignored real_backend`.
    #[test]
    #[ignore = "needs ai/.venv (uv sync in ai/)"]
    fn real_backend_starts_answers_and_stops() {
        let dir = temp("real");
        let ai = Ai::new(dir.join("ai.log"));
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let c = AiConfig {
            service: format!("http://127.0.0.1:{free}"),
            start: true,
            command: Vec::new(),
            index_dir: dir.join("index").to_string_lossy().into(),
            ..AiConfig::default()
        };
        assert_eq!(
            ai.status(&c),
            Status::Off("The AI backend isn't running: it starts when an AI feature is used".into())
        );
        let h = ai.ensure(&c).unwrap();
        assert_eq!((h.api, h.index_dir.as_str()), (API, dir.join("index").to_str().unwrap()));
        assert!(matches!(ai.status(&c), Status::Ready(_)));
        ai.stop();
        assert!(!listening(&c.service));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
