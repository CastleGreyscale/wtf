//! Transcripts: what's said in videos and sound files, and by whom.
//!
//! - **Transcribe** is a task (`Run::Work`, no file): its folders are walked
//!   for videos and sound files (`ffmpeg::sound_in`); each one's key is
//!   asked about in batches, and only new or changed ones (or ones without
//!   the language or speakers asked for) are done again. ffmpeg makes a
//!   16 kHz mono WAV of its sound into the scratch folder, which goes to
//!   the backend as the request's body (so a backend on another machine
//!   works the same) and is deleted after. A video with no sound is left
//!   alone. Cancel stops ffmpeg at once; a file the backend is on finishes.
//! - **Subtitles** are a task of the task dialog (`SUBTITLES`): one job per
//!   item making `clip.srt` / `.vtt` / `.txt` where the dialog says,
//!   transcribed first if need be, written by the backend's renderer.
//! - The large view reads an item's transcript (`transcript`) and renames
//!   its speakers (`name_speaker`).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::Ai;
use super::names::Names;
use super::search::Indexer;
use crate::config::Config;
use crate::item::{MediaClass, media_class};
use crate::meta::Format;
use crate::ops::Target;
use crate::tasks::ffmpeg::{self, Place};
use crate::tasks::{Job, Output, Progress, Run, Work};

/// The task dialog's id for subtitles.
pub const SUBTITLES: &str = "subtitles";
/// Subtitle formats: id (= extension), label.
pub const FORMATS: &[(&str, &str)] = &[("srt", "SRT"), ("vtt", "WebVTT"), ("txt", "Text")];
/// The most a run of Transcribe takes.
pub const MOST_ITEMS: usize = 20_000;
const CHECK_BATCH: usize = 256;

/// How to transcribe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opts {
    /// Whisper's code ("en", "fr"); None: worked out from the first 30 s.
    pub language: Option<String>,
    /// Tell the speakers apart (needs pyannote downloaded).
    pub speakers: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Opts { language: None, speakers: true }
    }
}

/// An item's transcript, as the large view shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transcript {
    pub language: String,
    pub diarized: bool,
    pub lines: Vec<Line>,
    pub speakers: Vec<Speaker>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub speaker: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Speaker {
    pub label: String,
    pub name: String,
}

/// The Transcribe job for `targets` (folders are walked when it runs).
pub fn transcribe_job(targets: Vec<Target>, ix: Arc<Indexer>, config: Config, opts: Opts) -> Job {
    let name = match targets.as_slice() {
        [one] => one.display_name(),
        many => format!("{} items", many.len()),
    };
    let source = targets.first().map(|t| t.colour_key().to_string_lossy().into_owned()).unwrap_or_default();
    Job {
        name,
        task: "Transcribe".into(),
        source,
        output: PathBuf::new(),
        kind: Output::None,
        frames: 0,
        run: Run::Work(Work::new("items", move |p| transcribe_all(&targets, &ix, &config, &opts, p))),
        replace: false,
    }
}

fn transcribe_all(
    targets: &[Target],
    ix: &Indexer,
    config: &Config,
    opts: &Opts,
    p: &Progress,
) -> Result<(), String> {
    ix.ai.ensure(&config.ai)?;
    let names = Names::here(&config.server);
    let found = ffmpeg::sound_in(targets, MOST_ITEMS, config)?;
    let items = found.items;
    p.total(items.len() as u64);
    for (dir, why) in found.unread {
        p.failed(&Target::Path(dir), &why);
    }
    let mut done = 0u64;
    for batch in items.chunks(CHECK_BATCH) {
        let mut keyed = Vec::new();
        for t in batch {
            match super::search::key(t) {
                Ok(k) => keyed.push((t, names.canonical(&t.colour_key()), k)),
                Err(e) => p.failed(t, &e),
            }
        }
        let todo = check(ix, config, opts, keyed.iter().map(|(_, n, k)| (n.as_str(), k.as_str())))?;
        for (t, name, key) in &keyed {
            if p.cancelled() {
                return Ok(());
            }
            if todo.contains(name) {
                match transcribe_one(t, name, key, ix, config, opts, p) {
                    Ok(_) => {}
                    Err(_) if p.cancelled() => return Ok(()),
                    Err(e) if e.starts_with("Can't reach") => return Err(e),
                    Err(e) => p.failed(t, &e),
                }
            }
            done += 1;
            p.done(done);
        }
        done += (batch.len() - keyed.len()) as u64;
        p.done(done);
    }
    p.outcome("transcribed")
}

/// Of `items` (name, key), the names still to transcribe as `opts` asks.
fn check<'a>(
    ix: &Indexer,
    config: &Config,
    opts: &Opts,
    items: impl Iterator<Item = (&'a str, &'a str)>,
) -> Result<std::collections::HashSet<String>, String> {
    #[derive(Deserialize)]
    struct Todo {
        todo: Vec<String>,
    }
    let body = json!({
        "items": items.map(|(n, k)| json!({"path": n, "key": k})).collect::<Vec<_>>(),
        "language": opts.language,
        "speakers": opts.speakers,
    });
    let todo: Todo = ix.ai.post(&config.ai, "/transcripts/check", &body)?;
    Ok(todo.todo.into_iter().collect())
}

/// What became of one item.
#[derive(Debug, PartialEq, Eq)]
pub enum Done {
    Transcribed,
    /// A video with no sound.
    Silent,
}

fn transcribe_one(
    t: &Target,
    name: &str,
    key: &str,
    ix: &Indexer,
    config: &Config,
    opts: &Opts,
    p: &Progress,
) -> Result<Done, String> {
    let Target::Path(src) = t else { return Err("a sequence has no sound".into()) };
    let ext = src.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let video = media_class(&ext) == MediaClass::Video;
    if video
        && let Format::Video(v) = ix.thumbs.meta(src).format
        && v.audio.is_empty()
    {
        return Ok(Done::Silent);
    }
    let wav = sound(src, ix, &|| p.cancelled())?;
    let bytes = std::fs::read(&wav).map_err(|e| format!("{}: {e}", wav.display()));
    let _ = std::fs::remove_file(&wav);
    let bytes = bytes?;
    let speakers = if opts.speakers { "true" } else { "false" };
    let mut query = vec![
        ("path", name),
        ("key", key),
        ("kind", if video { "video" } else { "audio" }),
        ("speakers", speakers),
    ];
    if let Some(l) = opts.language.as_deref() {
        query.push(("language", l));
    }
    ix.wait_for_gpu(&config.ai, p);
    if p.cancelled() {
        return Err("cancelled".into());
    }
    ix.ai.post_wav::<serde_json::Value>(&config.ai, "/transcribe", &query, &bytes)?;
    Ok(Done::Transcribed)
}

/// `src`'s first sound track as a 16 kHz mono 16-bit WAV in the scratch
/// folder; ffmpeg is killed if `cancelled` says so.
fn sound(src: &Path, ix: &Indexer, cancelled: &dyn Fn() -> bool) -> Result<PathBuf, String> {
    std::fs::create_dir_all(&ix.scratch).map_err(|e| format!("{}: {e}", ix.scratch.display()))?;
    let hash = xxhash_rust::xxh3::xxh3_64(src.as_os_str().as_encoded_bytes());
    let out = ix.scratch.join(format!("{hash:016x}-{}.wav", std::process::id()));
    let mut cmd = ix.thumbs.tools.ffmpeg()?;
    cmd.args(["-nostdin", "-y", "-loglevel", "error", "-i"])
        .arg(src)
        .args(["-map", "0:a:0", "-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le", "-f", "wav"])
        .arg(&out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("Couldn't start ffmpeg: {e}"))?;
    let mut err = child.stderr.take();
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        if cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&out);
            return Err("cancelled".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    if !status.success() {
        let mut text = String::new();
        if let Some(e) = err.as_mut() {
            let _ = e.read_to_string(&mut text);
        }
        let _ = std::fs::remove_file(&out);
        let text = text.trim();
        return Err(if text.contains("matches no streams") {
            "no sound in it".into()
        } else {
            format!("ffmpeg couldn't read its sound: {}", text.lines().last().unwrap_or("failed"))
        });
    }
    Ok(out)
}

/// The subtitle file job for `target`: `format` ("srt", "vtt", "txt"),
/// where `place` says, transcribed first if need be.
pub fn subtitles_job(
    target: &Target,
    format: &str,
    place: &Place,
    opts: Opts,
    ix: Arc<Indexer>,
    config: Config,
) -> Result<Job, String> {
    let (ext, label) = FORMATS
        .iter()
        .find(|(id, _)| *id == format)
        .ok_or_else(|| format!("No subtitle format {format:?}: srt, vtt or txt"))?;
    let Target::Path(src) = target else {
        return Err(format!("{}: a sequence has no sound", target.display_name()));
    };
    let class = media_class(&src.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default());
    if !matches!(class, MediaClass::Video | MediaClass::Audio) {
        return Err(format!("{}: subtitles are for videos and sound files", target.display_name()));
    }
    let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let output = ffmpeg::out_dir(target, place, &config).join(format!("{stem}.{ext}"));
    crate::tasks::writable(&output)?;
    let t = target.clone();
    let format = (*ext).to_owned();
    Ok(Job {
        name: target.display_name(),
        task: format!("Subtitles · {label}"),
        source: src.to_string_lossy().into_owned(),
        output,
        kind: Output::File,
        frames: 0,
        run: Run::Work(Work::new("items", move |p| subtitles(&t, &format, &opts, &ix, &config, p))),
        replace: false,
    })
}

fn subtitles(
    t: &Target,
    format: &str,
    opts: &Opts,
    ix: &Indexer,
    config: &Config,
    p: &Progress,
) -> Result<(), String> {
    ix.ai.ensure(&config.ai)?;
    let names = Names::here(&config.server);
    let name = names.canonical(&t.colour_key());
    let key = super::search::key(t)?;
    if check(ix, config, opts, std::iter::once((name.as_str(), key.as_str())))?.contains(&name)
        && transcribe_one(t, &name, &key, ix, config, opts, p)? == Done::Silent
    {
        return Err("no sound in it".into());
    }
    if p.cancelled() {
        return Ok(());
    }
    #[derive(Deserialize)]
    struct Text {
        text: String,
    }
    let body = json!({"path": name, "format": format, "speakers": opts.speakers});
    let text: Text = ix.ai.post(&config.ai, "/transcript/render", &body)?;
    let part = p.part().ok_or("no file to write")?;
    std::fs::write(part, text.text).map_err(|e| format!("{}: {e}", part.display()))
}

/// `target`'s transcript; None if it has none (or isn't a video or sound
/// file).
pub fn transcript(ai: &Ai, config: &Config, target: &Target) -> Result<Option<Transcript>, String> {
    ai.ensure(&config.ai)?;
    let name = Names::here(&config.server).canonical(&target.colour_key());
    ai.get(&config.ai, "/transcript", &[("path", &name)])
}

/// Call `target`'s speaker `label` `name` (empty: "Speaker N" again).
pub fn name_speaker(
    ai: &Ai,
    config: &Config,
    target: &Target,
    label: &str,
    name: &str,
) -> Result<(), String> {
    let path = Names::here(&config.server).canonical(&target.colour_key());
    ai.post::<serde_json::Value>(
        &config.ai,
        "/speakers",
        &json!({"path": path, "label": label, "name": name}),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AiConfig;
    use crate::tasks::{Status, Tasker};
    use crate::thumbs::{Cache, Thumbnailer};
    use crate::tools::Tools;
    use std::process::Command;

    /// Speech by espeak-ng, two voices (one pitched up and echoed so
    /// pyannote hears two people), through the real backend: Transcribe,
    /// the transcript, a speaker renamed, a silent video left alone, and an
    /// SRT made beside the file. Run with
    /// `cargo test -p wtf-core -- --ignored real_transcribe`.
    #[test]
    #[ignore = "needs ai/.venv, Whisper and pyannote downloaded, espeak-ng and ffmpeg"]
    fn real_transcribe_and_subtitles() {
        let dir = std::env::temp_dir().join(format!("wtf-ai-real-transcribe-{}", std::process::id()));
        let media = dir.join("media");
        std::fs::create_dir_all(&media).unwrap();
        let run = |args: &[&str]| {
            let ok = Command::new(args[0]).args(&args[1..]).current_dir(&dir).status().unwrap().success();
            assert!(ok, "{args:?}");
        };
        run(&[
            "espeak-ng",
            "-v",
            "en-us+m1",
            "-p",
            "20",
            "-s",
            "140",
            "-w",
            "a1.wav",
            "Welcome to the show. Today we talk about visual effects.",
        ]);
        run(&[
            "espeak-ng",
            "-v",
            "en-gb+f4",
            "-p",
            "70",
            "-s",
            "160",
            "-w",
            "b1.wav",
            "Thanks for having me. I have been compositing for twelve years.",
        ]);
        run(&[
            "espeak-ng",
            "-v",
            "en-us+m1",
            "-p",
            "20",
            "-s",
            "140",
            "-w",
            "a2.wav",
            "What was the hardest shot you ever worked on?",
        ]);
        run(&[
            "espeak-ng",
            "-v",
            "en-gb+f4",
            "-p",
            "70",
            "-s",
            "160",
            "-w",
            "b2.wav",
            "The night exterior with the wet street and the explosion.",
        ]);
        let ffmpeg = |args: &[&str]| {
            let mut a = vec!["ffmpeg", "-loglevel", "error", "-y"];
            a.extend_from_slice(args);
            run(&a);
        };
        for b in ["b1", "b2"] {
            ffmpeg(&[
                "-i",
                &format!("{b}.wav"),
                "-af",
                "asetrate=22050*1.45,aresample=22050,atempo=0.75,aecho=0.6:0.5:40:0.3",
                &format!("{b}x.wav"),
            ]);
        }
        ffmpeg(&[
            "-i",
            "a1.wav",
            "-i",
            "b1x.wav",
            "-i",
            "a2.wav",
            "-i",
            "b2x.wav",
            "-filter_complex",
            "[0]apad=pad_dur=0.7[a];[1]apad=pad_dur=0.7[b];[2]apad=pad_dur=0.7[c];[a][b][c][3]concat=n=4:v=0:a=1",
            "-c:a",
            "aac",
            "media/interview.m4a",
        ]);
        ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=320x180:rate=24:duration=2",
            "-pix_fmt",
            "yuv420p",
            "media/silent.mp4",
        ]);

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
        let wait = |id| {
            let begun = std::time::Instant::now();
            loop {
                let v = tasks.jobs().into_iter().find(|j| j.id == id).unwrap();
                if v.status.finished() {
                    return v;
                }
                assert!(begun.elapsed().as_secs() < 600, "never finished");
                std::thread::sleep(Duration::from_millis(100));
            }
        };

        let id = tasks
            .add(transcribe_job(
                vec![Target::Path(media.clone())],
                ix.clone(),
                config.clone(),
                Opts::default(),
            ))
            .unwrap();
        let v = wait(id);
        assert_eq!((v.status, v.error.as_deref(), v.frames_done), (Status::Done, None, 2));
        // The WAVs sent are gone.
        assert_eq!(std::fs::read_dir(dir.join("scratch")).unwrap().count(), 0);

        let interview = Target::Path(media.join("interview.m4a"));
        let t = transcript(&ai, &config, &interview).unwrap().expect("a transcript");
        assert_eq!((t.language.as_str(), t.diarized), ("en", true));
        let text = t.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ").to_lowercase();
        for w in ["welcome", "visual effects", "compositing", "explosion"] {
            assert!(text.contains(w), "{w} not in {text}");
        }
        assert_eq!(t.speakers.len(), 2, "{t:?}");
        assert_eq!(t.speakers[0].name, "Speaker 1");
        assert!(transcript(&ai, &config, &Target::Path(media.join("silent.mp4"))).unwrap().is_none());

        // Searching what's said: its words, then their meaning.
        let found = |q: &str| {
            let reach = super::super::search::Reach { closest: false, excluded: false, limit: 10 };
            super::super::search::search(&ai, &config, q, "said", &[], reach).unwrap().hits
        };
        let hits = found("compositing");
        assert_eq!(hits.len(), 1, "{hits:?}");
        let (path, hit) = &hits[0];
        assert_eq!(path, &media.join("interview.m4a"));
        let line = hit.line.as_ref().expect("the line");
        assert!(line.text.to_lowercase().contains("compositing"), "{line:?}");
        assert_eq!(hit.t, Some(line.start));
        // No word in common with the line: found by meaning alone.
        let hits = found("a fiery blast on a rainy road");
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert!(hits[0].1.line.as_ref().unwrap().text.contains("explosion"), "{hits:?}");
        assert!(found("pizza recipe").is_empty(), "{:?}", found("pizza recipe"));

        name_speaker(&ai, &config, &interview, &t.speakers[1].label, "Ana").unwrap();
        let spec = |f: &str| {
            subtitles_job(
                &interview,
                f,
                &Place::Beside(String::new()),
                Opts::default(),
                ix.clone(),
                config.clone(),
            )
            .unwrap()
        };
        let v = wait(tasks.add(spec("srt")).unwrap());
        assert_eq!((v.status, v.error.as_deref()), (Status::Done, None));
        assert_eq!(v.output, media.join("interview.srt"));
        let srt = std::fs::read_to_string(&v.output).unwrap();
        assert!(srt.starts_with("1\n00:00:00,"), "{srt}");
        assert!(srt.contains("Speaker 1: ") && srt.contains("Ana: "), "{srt}");
        // Again: beside it, never over it.
        let v = wait(tasks.add(spec("srt")).unwrap());
        assert_eq!(v.output, media.join("interview (2).srt"));
        let v = wait(tasks.add(spec("vtt")).unwrap());
        assert!(std::fs::read_to_string(&v.output).unwrap().contains("<v Ana>"));
        // Nothing to say in a silent video.
        let silent = Target::Path(media.join("silent.mp4"));
        let job = subtitles_job(
            &silent,
            "srt",
            &Place::Beside(String::new()),
            Opts::default(),
            ix.clone(),
            config.clone(),
        )
        .unwrap();
        let v = wait(tasks.add(job).unwrap());
        assert_eq!((v.status, v.error.as_deref()), (Status::Failed, Some("no sound in it")));

        ai.stop();
        drop(tasks);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
