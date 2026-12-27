//! Search by picture: indexing items' frames, and asking.
//!
//! - **Index for search** is a task (`Run::Work`): its folders are walked
//!   for pictures, videos and image sequences (`ffmpeg::media_in`); each
//!   one's key (size and mtime; a sequence's range too) is asked about in
//!   batches, and only the new or changed ones are looked at again. Their
//!   frames are made as the grid shows them (thumbd's, when it serves
//!   them), at preview size, and sent to the backend, which embeds them.
//! - **Frames.** A still: one. A video: one per `EVERY` seconds, up to
//!   `MOST_FRAMES`, spread over it. A sequence: one per `EVERY_FRAMES`
//!   frames, the same way. Each is stored with where it is: seconds into a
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
use super::names::Names;
use crate::config::{AiConfig, Config};
use crate::fuk::Fuk;
use crate::item::{MediaClass, media_class};
use crate::meta::{self, Format};
use crate::ops::Target;
use crate::tasks::{Job, Output, Progress, Run, Work, ffmpeg};
use crate::thumbs::{ThumbSize, Thumbnailer};

/// The most a run of Index for search takes: a big share, overnight.
pub const MOST_ITEMS: usize = 50_000;
/// Frames per item, at most.
pub const MOST_FRAMES: usize = 12;
/// A video gets a frame per this many seconds; a sequence per this many frames.
const EVERY: f64 = 4.0;
const EVERY_FRAMES: usize = 96;
/// Items asked about at once.
const CHECK_BATCH: usize = 256;

/// What a search found: the item here, and where in it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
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
    #[serde(default)]
    more: bool,
    #[serde(default)]
    searched: usize,
}

impl Hits {
    fn here(self, names: &Names) -> Found {
        Found {
            hits: self.hits.into_iter().map(|h| (names.local(&h.path), h)).collect(),
            more: self.more,
            searched: self.searched,
        }
    }
}

/// A search's answer.
#[derive(Debug, Default)]
pub struct Found {
    /// Best first: (where it is here, the hit).
    pub hits: Vec<(PathBuf, Hit)>,
    /// Weaker matches were left out: `closest` asks for them too.
    pub more: bool,
    /// How many items there were to find it in.
    pub searched: usize,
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
    let items = ffmpeg::media_in(targets.to_vec(), MOST_ITEMS, config)?;
    p.total(items.len() as u64);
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
        let check = json!({ "items": keyed.iter().map(|(_, n, k)| json!({"path": n, "key": k})).collect::<Vec<_>>() });
        #[derive(Deserialize)]
        struct Todo {
            todo: Vec<String>,
        }
        let todo: Todo = ix.ai.post(ai, "/items/check", &check)?;
        let todo: std::collections::HashSet<String> = todo.todo.into_iter().collect();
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
                        match ix.ai.post::<serde_json::Value>(ai, "/items/frames", &body) {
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
    p.outcome("indexed")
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
    ((n / per).ceil() as usize).clamp(1, MOST_FRAMES)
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
                    let at = spread(d, how_many(d, EVERY));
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

/// Items matching `q` (words in quotes: that phrase). `look`, one of LOOKS:
/// in pictures ("seen"), what's said, or both. `closest`: weak matches too,
/// after the real ones.
pub fn search(
    ai: &Ai,
    config: &Config,
    q: &str,
    look: &str,
    closest: bool,
    within: &[PathBuf],
    limit: usize,
) -> Result<Found, String> {
    if !LOOKS.contains(&look) {
        return Err(format!("Search in what? \"{look}\""));
    }
    ai.ensure(&config.ai)?;
    let names = Names::here(&config.server);
    let body =
        json!({"q": q, "look": look, "closest": closest, "under": under(&names, within), "limit": limit});
    let found: Hits = ai.post(&config.ai, "/search", &body)?;
    Ok(found.here(&names))
}

/// Items that look like `item`, best first. `closest`: those that
/// hardly do too, after them.
pub fn similar(
    ai: &Ai,
    config: &Config,
    item: &Target,
    closest: bool,
    within: &[PathBuf],
    limit: usize,
) -> Result<Found, String> {
    ai.ensure(&config.ai)?;
    let names = Names::here(&config.server);
    let body = json!({
        "path": names.canonical(&item.colour_key()), "closest": closest,
        "under": under(&names, within), "limit": limit,
    });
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

    #[test]
    fn frames_are_spread_over_an_item() {
        assert_eq!(spread(10.0, 2), vec![2.5, 7.5]);
        assert_eq!(spread(3.0, 1), vec![1.5]);
        // A short clip gets one; a long one at most MOST_FRAMES.
        assert_eq!(how_many(1.5, EVERY), 1);
        assert_eq!(how_many(20.0, EVERY), 5);
        assert_eq!(how_many(3600.0, EVERY), MOST_FRAMES);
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

        let look = |q: &str, closest: bool, within: &[PathBuf]| {
            search(&ai, &config, q, "all", closest, within, 10)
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
            let found = search(&ai, &config, q, "all", false, &[], 10).unwrap();
            assert!(found.hits.is_empty() && found.more, "{q}: {found:?}");
            assert_eq!(found.searched, 4);
            assert_eq!(look(q, true, &[]).len(), 4);
        }
        // Like the red disc: the other three, never itself.
        let like =
            similar(&ai, &config, &Target::Path(media.join("red_disc.png")), true, &[], 10).unwrap().hits;
        assert_eq!(like.len(), 3);
        assert!(like.iter().all(|(p, _)| !p.ends_with("red_disc.png")));
        assert!(like.iter().all(|(p, _)| p.exists()), "{like:?}");

        // Again: nothing changed, nothing looked at (fast), still done.
        let v = run(&tasks);
        assert_eq!((v.status, v.frames_done), (Status::Done, 4));
        ai.stop();
        drop(tasks);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
