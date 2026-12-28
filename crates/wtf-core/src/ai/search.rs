//! Search by picture: indexing items' frames, and asking.
//!
//! - **Index for search** is a task (`Run::Work`): its folders are walked
//!   for pictures, videos and image sequences (`ffmpeg::media_in`); each
//!   one's key (size and mtime; a sequence's range too) is asked about in
//!   batches, and only the new or changed ones are looked at again. Their
//!   frames are made as the grid shows them (thumbd's, when it serves
//!   them), at preview size, and sent to the backend, which embeds them.
//! - **Left out.** `[ai] exclude` (`exclude`): not indexed, and not found if
//!   they were before, except in a folder that's picked itself.
//! - **Gone.** A folder that's walked is settled after: what the index still
//!   has there but the disk doesn't (deleted, renamed, or a sequence that's
//!   files now) is forgotten, unless it has a transcript.
//! - **Frames.** A still: one. A video: one per `EVERY` seconds, up to
//!   `FRAMES`, spread over it; a longer one gets one per `EVERY_LONG`
//!   seconds, up to `MOST_FRAMES`. A sequence: one per `EVERY_FRAMES`
//!   frames, up to `FRAMES`. Each is stored with where it is: seconds into a
//!   video, a sequence's frame number; a hit says which, so the large view
//!   opens there.
//! - **Results** come back as canonical paths (`names`), turned into local
//!   ones here.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::Ai;
use super::exclude::Excludes;
use super::names::Names;
use crate::config::{AiConfig, Config};
use crate::fuk::Fuk;
use crate::group::{find_items, frame_of};
use crate::item::{Item, MediaClass, media_class};
use crate::meta::{self, Format};
use crate::ops::Target;
use crate::tasks::{Job, Output, Progress, Run, Work, ffmpeg};
use crate::thumbs::{ThumbSize, Thumbnailer};

/// The most a run of Index for search takes: a big share, overnight.
pub const MOST_ITEMS: usize = 50_000;
/// Frames per item, but for a long video.
pub const FRAMES: usize = 12;
/// A long video's, at most: ten minutes' worth at one per `EVERY_LONG`.
/// Hour-long ones are rare, and get these spread thinner.
pub const MOST_FRAMES: usize = 60;
const EVERY_LONG: f64 = 10.0;
/// A video gets a frame per this many seconds; a sequence per this many frames.
const EVERY: f64 = 4.0;
const EVERY_FRAMES: usize = 96;
/// Items asked about at once.
const CHECK_BATCH: usize = 256;

/// What a search found: the item here, and where in it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Hit {
    pub path: String,
    /// "image" | "video" | "sequence" | "audio"
    pub kind: String,
    /// Fused by rank (1 / (60 + rank), summed over pictures, words and
    /// meaning), so only the order means anything.
    pub score: f64,
    /// Seconds into a video, a sequence's frame number; None for a still.
    pub t: Option<f64>,
    /// Found in what's said: the line.
    #[serde(default)]
    pub line: Option<HitLine>,
    /// Near-copies of each other share one: the place of the first of them.
    #[serde(default)]
    pub stack: Option<usize>,
}

/// The line of a transcript a search found.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct HitLine {
    pub start: f64,
    pub end: f64,
    pub text: String,
    /// Its speaker's name, as the transcript panel shows it.
    pub speaker: Option<String>,
}

/// What a search by words looks in.
pub const LOOKS: [&str; 3] = ["all", "seen", "said"];

#[derive(Deserialize)]
struct Hits {
    hits: Vec<Hit>,
    #[serde(flatten)]
    counts: Counts,
}

/// What a search says about itself.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Counts {
    /// Weaker matches were left out: `closest` asks for them too.
    pub more: bool,
    /// How many matched; more than there are hits when the limit cut them.
    pub total: usize,
    /// Matches `[ai] exclude` left out: `excluded` asks for them too.
    pub excluded: usize,
    /// How many items there were to find it in, by their pictures...
    pub looked: usize,
    /// ...and by their transcripts.
    pub heard: usize,
}

impl Hits {
    fn here(self, names: &Names) -> Found {
        Found {
            hits: self.hits.into_iter().map(|h| (names.local(&h.path), h)).collect(),
            counts: self.counts,
        }
    }
}

/// A search's answer.
#[derive(Debug, Default)]
pub struct Found {
    /// Best first, near-copies behind the best of them: (where it is here,
    /// the hit).
    pub hits: Vec<(PathBuf, Hit)>,
    pub counts: Counts,
}

/// What the AI jobs need: the backend, the thumbnailer (its frames, its
/// tools), and a scratch folder for the sound sent to be transcribed.
pub struct Indexer {
    pub ai: Arc<Ai>,
    pub thumbs: Arc<Thumbnailer>,
    pub scratch: PathBuf,
    /// Asked before each item: the GPU is FUK's while it runs something.
    pub fuk: Arc<Fuk>,
}

impl Indexer {
    /// Ask the backend, starting it again if it has gone: a night's work
    /// shouldn't end at one hiccup.
    fn ask<T: serde::de::DeserializeOwned>(
        &self,
        config: &AiConfig,
        route: &str,
        body: &serde_json::Value,
    ) -> Result<T, String> {
        match self.ai.post(config, route, body) {
            Err(e) if e.starts_with("Can't reach") => {
                self.ai.ensure(config)?;
                self.ai.post(config, route, body)
            }
            r => r,
        }
    }

    /// Wait while FUK is using the GPU, our models off it meanwhile.
    pub(super) fn wait_for_gpu(&self, config: &AiConfig, p: &Progress) {
        if !self.ai.shares_gpu(config) {
            return;
        }
        let mut waiting = false;
        while !p.cancelled() && self.fuk.busy() {
            if !waiting {
                waiting = true;
                p.waiting(Some("waiting for FUK to finish with the GPU"));
                // Loaded again since FUK (or we) last asked, perhaps.
                let _ = self.ai.unload(config);
            }
            for _ in 0..10 {
                if p.cancelled() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        if waiting {
            p.waiting(None);
        }
    }
}

/// The Index for search job for `targets` (folders are walked when it
/// runs), with the config as it was when queued.
pub fn index_job(targets: Vec<Target>, ix: Arc<Indexer>, config: Config) -> Job {
    let name = match targets.as_slice() {
        [one] => one.display_name(),
        many => format!("{} items", many.len()),
    };
    let source = targets.first().map(|t| t.colour_key().to_string_lossy().into_owned()).unwrap_or_default();
    Job {
        name,
        task: "Index for search".into(),
        source,
        output: PathBuf::new(),
        kind: Output::None,
        frames: 0,
        run: Run::Work(Work::new("items", move |p| index(&targets, &ix, &config, p))),
        replace: false,
    }
}

fn index(targets: &[Target], ix: &Indexer, config: &Config, p: &Progress) -> Result<(), String> {
    let ai = &config.ai;
    ix.ai.ensure(ai)?;
    let names = Names::here(&config.server);
    let found = ffmpeg::media_in(targets, MOST_ITEMS, config)?;
    let items = &found.items;
    p.total(items.len() as u64);
    for (dir, why) in &found.unread {
        p.failed(&Target::Path(dir.clone()), why);
    }
    let mut done = 0u64;
    for batch in items.chunks(CHECK_BATCH) {
        if p.cancelled() {
            return Ok(());
        }
        let keyed: Vec<(&Target, String, String)> = batch
            .iter()
            .filter_map(|t| match key(t) {
                Ok(k) => Some((t, names.canonical(&t.colour_key()), k)),
                Err(e) => {
                    p.failed(t, &e);
                    None
                }
            })
            .collect();
        let todo = todo(ix, ai, keyed.iter().map(|(_, n, k)| (n.as_str(), k.as_str())))?;
        for (t, name, k) in &keyed {
            if p.cancelled() {
                return Ok(());
            }
            if todo.contains(name) {
                match frames(t, &ix.thumbs) {
                    Ok((kind, frames)) => {
                        let frames: Vec<_> = frames
                            .into_iter()
                            .map(|(at, jpeg)| {
                                json!({"t": at, "jpeg": base64::engine::general_purpose::STANDARD.encode(jpeg)})
                            })
                            .collect();
                        let body = json!({"path": name, "key": k, "kind": kind, "frames": frames});
                        ix.wait_for_gpu(ai, p);
                        if p.cancelled() {
                            return Ok(());
                        }
                        match ix.ask::<serde_json::Value>(ai, "/items/frames", &body) {
                            Ok(_) => {}
                            // The backend gone: no use going on.
                            Err(e) if e.starts_with("Can't reach") => return Err(e),
                            Err(e) => p.failed(t, &e),
                        }
                    }
                    Err(e) => p.failed(t, &e),
                }
            }
            done += 1;
            p.done(done);
        }
        done += (batch.len() - keyed.len()) as u64;
        p.done(done);
    }
    if !found.folders.is_empty() {
        let there = found.items.iter().chain(&found.excluded).map(|t| names.canonical(&t.colour_key()));
        let body = json!({
            "folders": found.folders.iter().map(|d| names.canonical(d)).collect::<Vec<_>>(),
            "items": there.collect::<Vec<_>>(),
        });
        ix.ask::<serde_json::Value>(ai, "/items/settle", &body)?;
    }
    p.outcome("indexed")
}

/// Of `items` (name, key), the names not looked at as they are now.
fn todo<'a>(
    ix: &Indexer,
    config: &AiConfig,
    items: impl Iterator<Item = (&'a str, &'a str)>,
) -> Result<std::collections::HashSet<String>, String> {
    #[derive(Deserialize)]
    struct Todo {
        todo: Vec<String>,
    }
    let items: Vec<_> = items.map(|(n, k)| json!({"path": n, "key": k})).collect();
    let todo: Todo = ix.ask(config, "/items/check", &json!({ "items": items }))?;
    Ok(todo.todo.into_iter().collect())
}

/// What in the folder `dir`, all the way down, isn't indexed (or has changed
/// since), and how many pictures, videos and sequences there are.
/// `[ai] exclude`'s don't count.
pub fn unindexed(ix: &Indexer, config: &Config, dir: &Path) -> Result<(Vec<PathBuf>, usize), String> {
    ix.ai.ensure(&config.ai)?;
    let names = Names::here(&config.server);
    let found = ffmpeg::media_in(&[Target::Path(dir.to_path_buf())], MOST_ITEMS, config)?;
    let mut out = Vec::new();
    for batch in found.items.chunks(CHECK_BATCH * 8) {
        let keyed: Vec<(PathBuf, String, String)> = batch
            .iter()
            .map(|t| {
                let path = t.colour_key();
                let name = names.canonical(&path);
                // Unreadable: never indexed under this.
                (path, name, key(t).unwrap_or_default())
            })
            .collect();
        let todo = todo(ix, &config.ai, keyed.iter().map(|(_, n, k)| (n.as_str(), k.as_str())))?;
        out.extend(keyed.into_iter().filter(|(_, n, _)| todo.contains(n)).map(|(p, _, _)| p));
    }
    Ok((out, found.items.len()))
}

/// What changes when the item does: size and mtime; a sequence's frame
/// range and its middle frame's.
pub fn key(t: &Target) -> Result<String, String> {
    match t {
        Target::Path(p) => {
            let (size, mtime) = meta::stat(p).map_err(|e| format!("{}: {e}", p.display()))?;
            Ok(format!("{size}:{mtime}"))
        }
        Target::Sequence { dir, .. } => {
            let frames = t.frames()?;
            let (Some(first), Some(last)) = (frames.first(), frames.last()) else {
                return Err(format!("{}: no frames left", t.display_name()));
            };
            let mid = dir.join(&frames[frames.len() / 2].1);
            let (size, mtime) = meta::stat(&mid).map_err(|e| format!("{}: {e}", mid.display()))?;
            Ok(format!("{}:{}-{}:{size}:{mtime}", frames.len(), first.0, last.0))
        }
    }
}

/// Where to look in an item of `n` frames or seconds: `count` points spread
/// over it, each in the middle of its share.
pub fn spread(n: f64, count: usize) -> Vec<f64> {
    (0..count).map(|i| (i as f64 + 0.5) * n / count as f64).collect()
}

/// How many frames an item of `n` seconds (or frames, `per` each) gets.
fn how_many(n: f64, per: f64) -> usize {
    ((n / per).ceil() as usize).clamp(1, FRAMES)
}

/// How many a video of `d` seconds gets.
fn looks(d: f64) -> usize {
    how_many(d, EVERY).max(((d / EVERY_LONG) as usize).min(MOST_FRAMES))
}

/// Frames to embed: where each is (`Hit::t`) and the JPEG.
pub type Frames = Vec<(Option<f64>, Vec<u8>)>;

/// An item's kind as the index says it, and its frames.
pub fn frames(t: &Target, thumbs: &Thumbnailer) -> Result<(&'static str, Frames), String> {
    let grab = |src: &Path, at: Option<f64>| thumbs.frame_bytes(src, ThumbSize::Preview, at);
    match t {
        Target::Sequence { dir, .. } => {
            let frames = t.frames()?;
            if frames.is_empty() {
                return Err("no frames left".into());
            }
            let count = how_many(frames.len() as f64, EVERY_FRAMES as f64);
            let mut out = Vec::with_capacity(count);
            for i in spread(frames.len() as f64, count) {
                let (number, name) = &frames[(i as usize).min(frames.len() - 1)];
                out.push((Some(*number as f64), grab(&dir.join(name), None)?));
            }
            Ok(("sequence", out))
        }
        Target::Path(p) => {
            let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            match media_class(&ext) {
                MediaClass::Video => {
                    let duration = match thumbs.meta(p).format {
                        Format::Video(v) => v.duration.filter(|d| *d > 0.0),
                        _ => None,
                    };
                    let Some(d) = duration else {
                        // Unknown length: the frame its thumbnail shows.
                        return Ok(("video", vec![(None, grab(p, None)?)]));
                    };
                    let at = spread(d, looks(d));
                    Ok((
                        "video",
                        at.into_iter()
                            .map(|t| Ok((Some(round_ms(t)), grab(p, Some(round_ms(t)))?)))
                            .collect::<Result<_, String>>()?,
                    ))
                }
                MediaClass::Image => Ok(("image", vec![(None, grab(p, None)?)])),
                _ => Err("not a picture, video or sequence".into()),
            }
        }
    }
}

fn round_ms(t: f64) -> f64 {
    (t * 1000.0).round() / 1000.0
}

/// What to look in: the whole index, or under these folders.
fn under(names: &Names, within: &[PathBuf]) -> Vec<String> {
    within.iter().map(|d| names.canonical(d)).collect()
}

/// The items `hits` found, as the browser lists them; None for one that's
/// gone. Files have been taken for a sequence, and the other way round, since
/// they were indexed: a hit in a sequence that's files now is the file it
/// matched, and one that's in a sequence now is that sequence, once.
pub fn items(hits: &mut Vec<(PathBuf, Hit)>) -> Vec<Option<Item>> {
    let find = |hits: &[(PathBuf, Hit)]| find_items(&hits.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>());
    let mut items = find(hits);
    let mut apart = false;
    for ((path, hit), _) in hits.iter_mut().zip(&items).filter(|(_, i)| i.is_none()) {
        if hit.kind == "sequence"
            && let Some(t) = hit.t
            && let Some(file) = frame_of(path, t as u64)
        {
            (*path, hit.t, apart) = (file, None, true);
        }
    }
    if apart {
        items = find(hits);
    }
    let mut seen = std::collections::HashSet::new();
    let once: Vec<bool> = items
        .iter()
        .map(|i| i.as_ref().is_none_or(|i| seen.insert((i.path.clone(), i.name.clone()))))
        .collect();
    let mut keep = once.iter();
    hits.retain(|_| *keep.next().unwrap());
    let mut keep = once.iter();
    items.retain(|_| *keep.next().unwrap());
    items
}

/// What a search leaves out unless asked, and how many it shows.
#[derive(Debug, Clone, Copy)]
pub struct Reach {
    /// Weak matches too, after the real ones.
    pub closest: bool,
    /// What `[ai] exclude` leaves out too.
    pub excluded: bool,
    pub limit: usize,
}

fn body(config: &Config, names: &Names, within: &[PathBuf], reach: Reach) -> serde_json::Value {
    json!({
        "under": under(names, within),
        "closest": reach.closest,
        "exclude": Excludes::new(&config.ai.exclude, names).to_json(),
        "excluded": reach.excluded,
        "limit": reach.limit,
    })
}

/// Items matching `q` (words in quotes: that phrase). `look`, one of LOOKS:
/// in pictures ("seen"), what's said, or both.
pub fn search(
    ai: &Ai,
    config: &Config,
    q: &str,
    look: &str,
    within: &[PathBuf],
    reach: Reach,
) -> Result<Found, String> {
    if !LOOKS.contains(&look) {
        return Err(format!("Search in what? \"{look}\""));
    }
    ai.ensure(&config.ai)?;
    let names = Names::here(&config.server);
    let mut body = body(config, &names, within, reach);
    body["q"] = q.into();
    body["look"] = look.into();
    let found: Hits = ai.post(&config.ai, "/search", &body)?;
    Ok(found.here(&names))
}

/// Items that look like `item`, best first; `closest`: those that hardly
/// do too, after them.
pub fn similar(
    ai: &Ai,
    config: &Config,
    item: &Target,
    within: &[PathBuf],
    reach: Reach,
) -> Result<Found, String> {
    ai.ensure(&config.ai)?;
    let names = Names::here(&config.server);
    let mut body = body(config, &names, within, reach);
    body["path"] = names.canonical(&item.colour_key()).into();
    let found: Hits = ai.post(&config.ai, "/similar", &body)?;
    Ok(found.here(&names))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// While FUK has the GPU, an item waits, its models let go of; then it
    /// goes on.
    #[test]
    fn items_wait_while_fuk_has_the_gpu() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::sync::Mutex;
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = asked.clone();
        // Both apps in one: FUK busy the first two times it's asked.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut healths = 0;
            for mut s in l.incoming().flatten() {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let (mut first, mut line, mut len) = (String::new(), String::new(), 0);
                let _ = r.read_line(&mut first);
                while r.read_line(&mut line).is_ok_and(|n| n > 2) {
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                    line.clear();
                }
                let _ = r.read_exact(&mut vec![0; len]);
                let what = first.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
                healths += usize::from(what == "GET /health");
                let body = if what == "POST /unload" {
                    json!({"done": true, "loaded": []})
                } else {
                    json!({"status": "healthy", "app": "fuk", "gpu_busy": healths <= 2})
                }
                .to_string();
                log.lock().unwrap().push(what);
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let dir = std::env::temp_dir().join(format!("wtf-gpu-wait-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ix = Indexer {
            ai: Arc::new(Ai::new(dir.join("ai.log"))),
            thumbs: Arc::new(Thumbnailer::new(
                crate::thumbs::Cache::open(&dir.join("cache"), 1 << 20).unwrap(),
                crate::tools::Tools::find(),
            )),
            scratch: dir.join("scratch"),
            fuk: Arc::new(Fuk::at(&base)),
        };
        let config = AiConfig { service: base, start: false, ..AiConfig::default() };
        // The job takes it, so its cache is closed when the job ends:
        // Windows won't delete the folder of an open one.
        let ix = Mutex::new(Some(ix));
        let said: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
        let heard = said.clone();
        let tasks = crate::tasks::Tasker::start(crate::tools::Tools::find(), 1, move |v| {
            heard.lock().unwrap().push(v.waiting.clone());
        });
        let id = tasks
            .add(Job {
                name: "x".into(),
                task: "x".into(),
                source: String::new(),
                output: PathBuf::new(),
                kind: Output::None,
                frames: 0,
                run: Run::Work(Work::new("items", move |p| {
                    let ix = ix.lock().unwrap().take().ok_or("run twice")?;
                    ix.wait_for_gpu(&config, p);
                    Ok(())
                })),
                replace: false,
            })
            .unwrap();
        let begun = std::time::Instant::now();
        let done = loop {
            let v = tasks.jobs().into_iter().find(|j| j.id == id).unwrap();
            if v.status.finished() {
                break v;
            }
            assert!(begun.elapsed().as_secs() < 30, "never went on");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!((done.status, done.waiting), (crate::tasks::Status::Done, None));
        assert!(said.lock().unwrap().iter().flatten().any(|w| w.contains("waiting for FUK")));
        // Unloaded once, not at every look.
        assert_eq!(*asked.lock().unwrap(), ["GET /health", "POST /unload", "GET /health", "GET /health"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Indexed as a sequence, files since; and the other way round.
    #[test]
    fn hits_find_items_grouped_differently_since() {
        let dir = std::env::temp_dir().join(format!("wtf-regrouped-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["outfit_1.jpg", "outfit_2.jpg", "sh.0001.exr", "sh.0002.exr"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        let hit =
            |name: &str, kind: &str, t| (dir.join(name), Hit { kind: kind.into(), t, ..Hit::default() });
        let mut hits = vec![
            hit("outfit_#.jpg", "sequence", Some(2.0)),
            hit("sh.0002.exr", "image", None),
            hit("gone.jpg", "image", None),
            hit("sh.####.exr", "sequence", Some(1.0)),
        ];
        let found = items(&mut hits);
        let names: Vec<_> = found.iter().map(|i| i.as_ref().map(|i| i.name.as_str())).collect();
        assert_eq!(names, [Some("outfit_2.jpg"), Some("sh.####.exr"), None]);
        assert_eq!((hits.len(), hits[0].1.t), (3, None), "a file has no frame to open at");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn frames_are_spread_over_an_item() {
        assert_eq!(spread(10.0, 2), vec![2.5, 7.5]);
        assert_eq!(spread(3.0, 1), vec![1.5]);
        // A short clip gets one; a long one at most MOST_FRAMES.
        assert_eq!(how_many(1.5, EVERY), 1);
        assert_eq!(how_many(20.0, EVERY), 5);
        assert_eq!([1.5, 20.0, 48.0, 119.0].map(looks), [1, 5, 12, 12]);
        // Past two minutes, one per ten seconds; an hour's are spread thin.
        assert_eq!([180.0, 590.0, 3600.0, 7200.0].map(looks), [18, 59, 60, 60]);
        assert_eq!(how_many(48.0, EVERY_FRAMES as f64), 1);
        assert_eq!(how_many(240.0, EVERY_FRAMES as f64), 3);
    }

    #[test]
    fn keys_change_with_the_item() {
        let dir = std::env::temp_dir().join(format!("wtf-ai-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.jpg");
        std::fs::write(&file, b"one").unwrap();
        let k1 = key(&Target::Path(file.clone())).unwrap();
        std::fs::write(&file, b"three").unwrap();
        assert_ne!(key(&Target::Path(file.clone())).unwrap(), k1);
        for f in [1001, 1002, 1003] {
            std::fs::write(dir.join(format!("sh.{f}.exr")), b"x").unwrap();
        }
        let seq = Target::Sequence { dir: dir.clone(), prefix: "sh.".into(), padding: 4, ext: "exr".into() };
        let k = key(&seq).unwrap();
        assert!(k.starts_with("3:1001-1003:1:"), "{k}");
        std::fs::write(dir.join("sh.1004.exr"), b"x").unwrap();
        assert!(key(&seq).unwrap().starts_with("4:1001-1004:"));
        assert!(key(&Target::Path(dir.join("gone.jpg"))).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Pictures and a video through the real backend (this checkout's
    /// `ai/.venv`, SigLIP 2 downloaded): indexed by the task queue, then
    /// found by words and by likeness. Run with
    /// `cargo test -p wtf-core -- --ignored real_search`.
    #[test]
    #[ignore = "needs ai/.venv and SigLIP 2 (wtf-ai models get siglip2)"]
    fn real_search_indexes_and_finds() {
        use crate::config::AiConfig;
        use crate::tasks::{Status, Tasker};
        use crate::thumbs::Cache;
        use crate::tools::Tools;

        let dir = std::env::temp_dir().join(format!("wtf-ai-real-search-{}", std::process::id()));
        let media = dir.join("media");
        std::fs::create_dir_all(media.join("sub")).unwrap();
        let paint = |name: &str, rgb: [u8; 3], disc: bool| {
            let img = image::RgbImage::from_fn(384, 384, |x, y| {
                let (dx, dy) = (x as f32 - 192.0, y as f32 - 192.0);
                let inside = if disc {
                    dx * dx + dy * dy < 120.0 * 120.0
                } else {
                    dx.abs() < 120.0 && dy.abs() < 120.0
                };
                image::Rgb(if inside { rgb } else { [255, 255, 255] })
            });
            img.save(media.join(name)).unwrap();
        };
        paint("red_disc.png", [220, 20, 20], true);
        paint("blue_square.png", [20, 40, 220], false);
        paint("sub/green_disc.png", [20, 180, 40], true);
        paint("sub/red_square.png", [220, 20, 20], false);

        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let config = Config {
            ai: AiConfig {
                service: format!("http://127.0.0.1:{free}"),
                start: true,
                command: Vec::new(),
                index_dir: dir.join("index").to_string_lossy().into(),
                ..AiConfig::default()
            },
            ..Config::default()
        };
        let ai = Arc::new(Ai::new(dir.join("ai.log")));
        let thumbs =
            Arc::new(Thumbnailer::new(Cache::open(&dir.join("cache"), 64 << 20).unwrap(), Tools::find()));
        let ix =
            Arc::new(Indexer { ai: ai.clone(), thumbs, scratch: dir.join("scratch"), fuk: Arc::default() });
        let tasks = Tasker::start(Tools::find(), 1, |_| {});
        let run = |tasks: &Tasker| {
            let id =
                tasks.add(index_job(vec![Target::Path(media.clone())], ix.clone(), config.clone())).unwrap();
            let begun = std::time::Instant::now();
            loop {
                let v = tasks.jobs().into_iter().find(|j| j.id == id).unwrap();
                if v.status.finished() {
                    return v;
                }
                assert!(begun.elapsed().as_secs() < 300, "never finished");
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        };
        let v = run(&tasks);
        assert_eq!((v.status, v.error.as_deref(), v.frames, v.frames_done), (Status::Done, None, 4, 4));

        let reach = |closest| Reach { closest, excluded: false, limit: 10 };
        let look = |q: &str, closest: bool, within: &[PathBuf]| {
            search(&ai, &config, q, "all", within, reach(closest))
                .unwrap()
                .hits
                .into_iter()
                .map(|(p, h)| {
                    assert_eq!(h.kind, "image");
                    p.file_name().unwrap().to_string_lossy().into_owned()
                })
                .collect::<Vec<_>>()
        };
        let top = |q: &str, within: &[PathBuf]| look(q, false, within);
        assert_eq!(top("a red circle", &[])[0], "red_disc.png");
        assert_eq!(top("a blue square", &[])[0], "blue_square.png");
        assert_eq!(top("green", &[])[0], "green_disc.png");
        // Within a folder: only what's under it.
        let sub = [media.join("sub")];
        assert_eq!(top("red", &sub)[0], "red_square.png");
        assert_eq!(look("red", true, &sub), vec!["red_square.png".to_owned(), "green_disc.png".to_owned()]);
        // Not there, however it's written: no match, but the closest if asked.
        for q in ["cat", "Cat", "\"fire truck\""] {
            let found = search(&ai, &config, q, "all", &[], reach(false)).unwrap();
            assert!(found.hits.is_empty() && found.counts.more, "{q}: {found:?}");
            assert_eq!((found.counts.looked, found.counts.heard), (4, 0));
            assert_eq!(look(q, true, &[]).len(), 4);
        }
        // Like the red disc: the other three, never itself.
        let like =
            similar(&ai, &config, &Target::Path(media.join("red_disc.png")), &[], reach(true)).unwrap().hits;
        assert_eq!(like.len(), 3);
        assert!(like.iter().all(|(p, _)| !p.ends_with("red_disc.png")));
        assert!(like.iter().all(|(p, _)| p.exists()), "{like:?}");

        // Again: nothing changed, nothing looked at (fast), still done.
        let v = run(&tasks);
        assert_eq!((v.status, v.frames_done), (Status::Done, 4));

        // One renamed, one new, one deleted, and FUK's by-products.
        assert_eq!(unindexed(&ix, &config, &media).unwrap(), (vec![], 4));
        std::fs::rename(media.join("red_disc.png"), media.join("ball.png")).unwrap();
        std::fs::remove_file(media.join("sub/green_disc.png")).unwrap();
        std::fs::create_dir(media.join("cache")).unwrap();
        paint("cache/generated.png", [220, 20, 20], true);
        paint("preview.png", [220, 20, 20], true);
        assert_eq!(unindexed(&ix, &config, &media).unwrap(), (vec![media.join("ball.png")], 3));
        run(&tasks);
        assert_eq!(unindexed(&ix, &config, &media).unwrap(), (vec![], 3));
        let found = search(&ai, &config, "a red circle", "seen", &[], reach(true)).unwrap();
        assert_eq!(found.counts.looked, 3, "the old names are forgotten: {found:?}");
        assert_eq!(top("a red circle", &[])[0], "ball.png");
        ai.stop();
        drop(tasks);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
