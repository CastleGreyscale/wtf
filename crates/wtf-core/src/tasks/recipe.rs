//! Your own tasks (spec: tasks): `[[task]]` entries in config.toml, ffmpeg
//! run on each item with its arguments filled in. They go through the same
//! queue as the built-in tasks: progress, cancel, a part file renamed when
//! it's done, never overwriting.
//!
//! Tokens in `args` (a command is split into words first, as `[[open_with]]`
//! does, so a path with spaces stays one argument):
//! - `{input}`: ffmpeg's input options, as a word of its own: `-i clip.mov`;
//!   for a sequence its rate, first frame and pattern
//!   (`-framerate 24 -start_number 1001 -f image2 -i plate.%04d.exr`).
//! - `{out}`: where it writes, a word of its own. Needed.
//! - `{path}` (a file, or a sequence's first frame; `{first}` too),
//!   `{seq_printf}` (`plate.%04d.exr`, ready for ffmpeg), `{seq_hash}`,
//!   `{start}`, `{end}` (frame numbers; empty for a file), `{dir}`: as
//!   `[[open_with]]` has them.
//! - `{fps}` (`24`, `24000/1001`), `{frames}`, `{timecode}` (the first
//!   frame's, else `00:00:00:00`), `{name}` (`plate` for
//!   `plate.####.exr`), `{out_dir}` (the folder the output goes in).
//! - `{cube}`: the colour view as a `.cube`, for `lut3d=file={cube}`, for an
//!   item whose input colour is set (not EXR: a cube can't hold its light).
//!   ffmpeg then runs in the cache folder, so it's a plain name with nothing
//!   to escape.
//!
//! Otherwise ffmpeg runs in the output's folder: anything else it writes (a
//! two-pass log) lands there, never beside a source on a share.
//!
//! `output` is a file name with `{name}` filled in, in a subfolder if you
//! like. `####` or `%04d` in it makes frames, which go in a folder of their
//! own: `{name}_png/{name}.####.png`. A sequence with gaps is refused:
//! ffmpeg reads one in a go, up to the first missing frame.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use crate::config::{Config, Recipe};
use crate::item::{MediaClass, media_class};
use crate::launch::split_words;
use crate::ops::Target;
use crate::seq::PatternStyle;
use crate::thumbs::Thumbnailer;

use super::ffmpeg::{Place, Source, out_dir, rate_text};
use super::{Job, OUT, Output, Run, Step, writable};

/// A recipe's task id starts with this (`recipe:GIF for chat`).
pub const PREFIX: &str = "recipe:";

/// Where a recipe's outputs go when it doesn't say.
const FOLDER: &str = "_transcodes";

pub fn id(r: &Recipe) -> String {
    format!("{PREFIX}{}", r.name.trim())
}

/// The recipes for the menu: named ones, the first of a name.
pub fn listed(config: &Config) -> Vec<&Recipe> {
    let mut seen = HashSet::new();
    config.recipes.iter().filter(|r| !r.name.trim().is_empty() && seen.insert(r.name.trim())).collect()
}

/// The recipe task `id` is, or why it's gone; None when `id` isn't a
/// recipe's.
pub fn find<'a>(config: &'a Config, id: &str) -> Option<Result<&'a Recipe, String>> {
    let name = id.strip_prefix(PREFIX)?;
    Some(
        listed(config)
            .into_iter()
            .find(|r| r.name.trim() == name)
            .ok_or_else(|| format!("config.toml has no [[task]] “{name}” any more")),
    )
}

/// The subfolder beside the source its outputs go in by default.
pub fn folder(r: &Recipe) -> &str {
    match r.folder.trim() {
        "" => FOLDER,
        f => f,
    }
}

/// What it takes, lowercase: as written, else videos and sequences.
pub fn types(r: &Recipe) -> Vec<String> {
    let t: Vec<String> = r
        .types
        .iter()
        .map(|t| t.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    if t.is_empty() { vec!["video".into(), "sequence".into()] } else { t }
}

/// Does `r` take `target`? An extension takes files and sequences of it;
/// video, image and audio take files of that kind; sequence any sequence;
/// `*` anything but a folder.
pub fn takes(r: &Recipe, target: &Target) -> bool {
    let (ext, seq) = match target {
        Target::Path(p) if p.is_dir() => return false,
        Target::Path(p) => {
            (p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default(), false)
        }
        Target::Sequence { ext, .. } => (ext.to_ascii_lowercase(), true),
    };
    let class = media_class(&ext);
    types(r).iter().any(|t| match t.as_str() {
        "*" => true,
        "sequence" => seq,
        "video" => !seq && class == MediaClass::Video,
        "image" => !seq && class == MediaClass::Image,
        "audio" => !seq && class == MediaClass::Audio,
        e => e == ext,
    })
}

/// What the tokens stand for, for one item.
#[derive(Debug, Clone, Default, PartialEq)]
struct Facts {
    input: Vec<String>,
    /// The file, or a sequence's first frame.
    first: PathBuf,
    dir: PathBuf,
    /// The output name's start (`plate`).
    base: String,
    /// How the job list names it.
    text: String,
    /// A sequence's printf (escaped for ffmpeg) and `####` patterns, and
    /// its first and last numbers.
    seq: Option<(String, String, u64, u64)>,
    fps: Option<f64>,
    frames: u64,
    timecode: Option<String>,
    /// Scene-linear pictures (EXR): no cube for them.
    linear: bool,
}

impl Facts {
    fn of(target: &Target, thumbs: &Thumbnailer) -> Result<Facts, String> {
        let name = target.display_name();
        let s = |p: &Path| p.to_string_lossy().into_owned();
        match target {
            Target::Path(p) => {
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                let dir = p.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf);
                if matches!(media_class(ext), MediaClass::Video | MediaClass::Image) {
                    let src = Source::of(target, thumbs, true)?;
                    return Ok(Facts {
                        input: src.input,
                        first: src.first,
                        dir,
                        base: src.base,
                        text: src.text,
                        seq: None,
                        fps: (!src.still).then_some(src.fps),
                        frames: src.frames,
                        timecode: src.timecode,
                        linear: src.linear,
                    });
                }
                // Sound and the rest: nothing read, ffmpeg makes of it what it can.
                if !p.is_file() {
                    return Err(format!("{name}: not there any more"));
                }
                let base = p.file_stem().map_or_else(|| name.clone(), |s| s.to_string_lossy().into_owned());
                Ok(Facts {
                    input: vec!["-i".into(), s(p)],
                    first: p.clone(),
                    dir,
                    base,
                    text: s(p),
                    ..Facts::default()
                })
            }
            Target::Sequence { dir, prefix, padding, ext } => {
                let src = Source::of(target, thumbs, true)?;
                let runs = src.runs.as_deref().unwrap_or_default();
                let (Some(&(start, _)), Some(&(_, end))) = (runs.first(), runs.last()) else {
                    return Err(format!("{name}: no frames left"));
                };
                if runs.len() > 1 {
                    return Err(format!(
                        "{name}: frames are missing from it, and ffmpeg reads a sequence in one go, up to \
                         the first gap: fill them, or use a built-in task"
                    ));
                }
                let (rate, printf, layer) = src.seq.clone().ok_or_else(|| format!("{name}: no pattern"))?;
                let mut input = vec!["-framerate".into(), rate, "-start_number".into(), start.to_string()];
                if let Some(l) = layer {
                    input.extend(["-layer".into(), l]);
                }
                input.extend(["-f".into(), "image2".into(), "-i".into(), printf.clone()]);
                let hash = dir.join(format!("{prefix}{}.{ext}", PatternStyle::Hash.token(*padding)));
                Ok(Facts {
                    input,
                    first: src.first,
                    dir: dir.clone(),
                    base: src.base,
                    text: src.text,
                    seq: Some((printf, s(&hash), start, end)),
                    fps: Some(src.fps),
                    frames: src.frames,
                    timecode: src.timecode,
                    linear: src.linear,
                })
            }
        }
    }

    /// The value of `token`, or None if it isn't one (`out_dir` and `cube`
    /// are the job's).
    fn token(&self, token: &str, out_dir: &Path, cube: Option<&str>) -> Option<String> {
        let s = |p: &Path| p.to_string_lossy().into_owned();
        Some(match (token, &self.seq) {
            ("path" | "first", _) => s(&self.first),
            ("dir", _) => s(&self.dir),
            ("seq_printf", Some((printf, ..))) => printf.clone(),
            ("seq_hash", Some((_, hash, ..))) => hash.clone(),
            ("seq_printf" | "seq_hash", None) => s(&self.first),
            ("start", Some((.., a, _))) => a.to_string(),
            ("end", Some((.., b))) => b.to_string(),
            ("start" | "end", None) => String::new(),
            ("fps", _) => self.fps.map(rate_text).unwrap_or_default(),
            ("frames", _) => self.frames.to_string(),
            ("timecode", _) => self.timecode.clone().unwrap_or_else(|| "00:00:00:00".into()),
            ("name", _) => self.base.clone(),
            ("out_dir", _) => s(out_dir),
            ("cube", _) => cube?.to_owned(),
            _ => return None,
        })
    }
}

/// `args` as ffmpeg's argv: `{input}` as its options, `{out}` as `OUT`,
/// other tokens filled in, unknown ones left as written (ffmpeg's own
/// `%{pts}` and the like).
fn fill(args: &str, value: &dyn Fn(&str) -> Option<String>, input: &[String]) -> Result<Vec<String>, String> {
    let mut words = split_words(args).ok_or("its args have a quote that isn't closed")?;
    // "ffmpeg -i ..." written out in full.
    if words.first().is_some_and(|w| {
        Path::new(w).file_stem().is_some_and(|s| s.eq_ignore_ascii_case("ffmpeg")) && !w.starts_with('-')
    }) {
        words.remove(0);
    }
    let mut out = Vec::with_capacity(words.len() + input.len());
    let mut wrote = false;
    for w in words {
        match w.as_str() {
            "{input}" => out.extend(input.iter().cloned()),
            OUT => {
                out.push(OUT.to_owned());
                wrote = true;
            }
            _ if w.contains("{input}") || w.contains(OUT) => {
                return Err(format!("{{input}} and {{out}} go on their own, between spaces (in “{w}”)"));
            }
            _ => {
                let mut filled = String::new();
                let mut rest = w.as_str();
                while let Some(open) = rest.find('{') {
                    let Some(close) = rest[open..].find('}') else { break };
                    let token = &rest[open + 1..open + close];
                    filled.push_str(&rest[..open]);
                    match value(token) {
                        Some(v) => filled.push_str(&v),
                        None => filled.push_str(&rest[open..=open + close]),
                    }
                    rest = &rest[open + close + 1..];
                }
                filled.push_str(rest);
                out.push(filled);
            }
        }
    }
    if !wrote {
        return Err("its args never say {out}, where ffmpeg writes".into());
    }
    Ok(out)
}

/// The output `template` names for an item called `base`, in `dir`: a file,
/// or a folder of frames.
fn output_of(template: &str, base: &str, dir: &Path) -> Result<(PathBuf, Output), String> {
    let text = template.trim().replace("{name}", base);
    if text.is_empty() {
        return Err("config.toml gives it no output name".into());
    }
    let rel = Path::new(&text);
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(format!("its output “{template}” is a name, not a path: it goes in the output folder"));
    }
    let file = rel.file_name().and_then(|f| f.to_str()).ok_or("its output has no file name")?;
    let Some((prefix, pad, after)) = frame_mark(file) else {
        return Ok((dir.join(rel), Output::File));
    };
    let ext = after
        .strip_prefix('.')
        .filter(|e| !e.is_empty() && !e.contains(['.', '#', '%']))
        .ok_or("frames are named with the number, then the extension: name.####.png")?;
    let folder = rel
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or("frames go in a folder of their own: “{name}_png/{name}.####.png”")?;
    if prefix.contains('%') {
        return Err("a frame's name can't have % in it, but for the number".into());
    }
    Ok((
        dir.join(folder),
        Output::Frames { prefix: prefix.into(), pad, ext: ext.into(), renumber: Vec::new() },
    ))
}

/// The frame number in a file name: what's before it, its digits, what's
/// after (`####`, `%04d`, `%d`).
fn frame_mark(file: &str) -> Option<(&str, usize, &str)> {
    if let Some(at) = file.find('#') {
        let n = file[at..].bytes().take_while(|&b| b == b'#').count();
        return Some((&file[..at], n, &file[at + n..]));
    }
    let at = file.find('%')?;
    let digits = file[at + 1..].bytes().take_while(u8::is_ascii_digit).count();
    let rest = &file[at + 1 + digits..];
    let after = rest.strip_prefix('d')?;
    let pad = file[at + 1..at + 1 + digits].parse().unwrap_or(1).max(1);
    Some((&file[..at], pad, after))
}

/// The job for recipe `r` on `target`, its outputs placed by `place`. Its
/// output name may still be made unique when it's queued.
pub fn plan(
    target: &Target,
    r: &Recipe,
    place: &Place,
    thumbs: &Thumbnailer,
    config: &Config,
) -> Result<Job, String> {
    let name = target.display_name();
    let task = r.name.trim();
    if !takes(r, target) {
        return Err(format!("{name}: {task} takes {}", types(r).join(", ")));
    }
    if r.args.trim().is_empty() {
        return Err(format!("{task}: config.toml gives it no args"));
    }
    let facts = Facts::of(target, thumbs)?;
    let dir = out_dir(target, place, config);
    let (output, kind) = output_of(&r.output, &facts.base, &dir).map_err(|e| format!("{task}: {e}"))?;
    writable(&output)?;

    // The view's cube, by a plain name, with ffmpeg in the cache folder.
    let root = thumbs.cache_dir();
    let cube = if r.args.contains("{cube}") {
        let look = thumbs.look_for(&facts.first);
        let space = look.forced.filter(|_| !facts.linear).ok_or_else(|| {
            format!(
                "{name}: {{cube}} is for an item with its input colour set (in the large view), and not \
                 for EXR, whose light a cube can't hold"
            )
        })?;
        let c = thumbs.cube(look.view, space)?;
        if c.parent() != Some(&root.join("luts")) {
            return Err(format!("{}: not in the cache's luts folder", c.display()));
        }
        let file = c.file_name().and_then(|n| n.to_str()).ok_or("a cube needs a plain name")?;
        Some(format!("luts/{file}"))
    } else {
        None
    };
    let cwd = if cube.is_some() { root.to_path_buf() } else { dir.clone() };
    let value = |t: &str| facts.token(t, &dir, cube.as_deref());
    let args = fill(&r.args, &value, &facts.input).map_err(|e| format!("{task}: {e}"))?;
    Ok(Job {
        name,
        task: task.into(),
        source: facts.text,
        output,
        kind,
        frames: facts.frames,
        run: Run::Direct(vec![Step { args, cwd: Some(cwd) }]),
        replace: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Space;
    use crate::tasks::{Status, Tasker};
    use crate::thumbs::Cache;
    use crate::tools::{self, Tools};
    use std::time::{Duration, Instant};

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wtf-recipe-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn recipe(types: &[&str], args: &str, output: &str) -> Recipe {
        Recipe {
            name: "Mine".into(),
            types: types.iter().map(|t| t.to_string()).collect(),
            args: args.into(),
            output: output.into(),
            ..Recipe::default()
        }
    }

    fn beside() -> Place {
        Place::Beside("_mine".into())
    }

    #[test]
    fn types_and_names() {
        let r = recipe(&[], "", "");
        let seq = Target::Sequence { dir: "/s".into(), prefix: "p.".into(), padding: 4, ext: "EXR".into() };
        let mov = Target::Path("/s/a.MOV".into());
        let wav = Target::Path("/s/a.wav".into());
        assert!(takes(&r, &seq) && takes(&r, &mov) && !takes(&r, &wav));
        let r = recipe(&[".WAV", "exr"], "", "");
        assert!(takes(&r, &seq) && !takes(&r, &mov) && takes(&r, &wav));
        assert!(takes(&recipe(&["audio"], "", ""), &wav) && !takes(&recipe(&["image"], "", ""), &seq));
        assert!(takes(&recipe(&["*"], "", ""), &wav));
        assert_eq!(folder(&r), "_transcodes");

        let c = Config::parse(
            "[[task]]\nname = \"A\"\nargs = \"x\"\n[[task]]\nname = \"  \"\n[[task]]\nname = \"A\"\nargs = \"y\"\n",
        )
        .unwrap();
        assert_eq!(listed(&c).len(), 1);
        assert_eq!(find(&c, "recipe:A").unwrap().unwrap().args, "x");
        assert!(find(&c, "recipe:B").unwrap().unwrap_err().contains("no [[task]] “B”"));
        assert!(find(&c, "review").is_none());
    }

    #[test]
    fn outputs_are_names_in_the_folder() {
        let d = Path::new("/o");
        assert_eq!(
            output_of("{name}_chat.gif", "sh010", d).unwrap(),
            (d.join("sh010_chat.gif"), Output::File)
        );
        assert_eq!(output_of("web/{name}.mp4", "a", d).unwrap(), (d.join("web/a.mp4"), Output::File));
        let frames = |prefix: &str, pad, ext: &str| Output::Frames {
            prefix: prefix.into(),
            pad,
            ext: ext.into(),
            renumber: Vec::new(),
        };
        assert_eq!(
            output_of("{name}_png/{name}.####.png", "a", d).unwrap(),
            (d.join("a_png"), frames("a.", 4, "png"))
        );
        assert_eq!(output_of("f/x_%06d.jpg", "a", d).unwrap(), (d.join("f"), frames("x_", 6, "jpg")));
        assert_eq!(output_of("f/%d.tif", "a", d).unwrap(), (d.join("f"), frames("", 1, "tif")));
        for (bad, why) in [
            ("", "no output"),
            ("/abs/a.mov", "a name, not a path"),
            ("../a.mov", "a name, not a path"),
            ("{name}.####.png", "a folder of their own"),
            ("f/{name}.####", "the number, then the extension"),
            ("f/{name}.####_x.png", "the number, then the extension"),
        ] {
            let e = output_of(bad, "a", d).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
    }

    #[test]
    fn args_fill_in_as_words() {
        let facts = Facts {
            input: vec!["-framerate".into(), "24".into(), "-i".into(), "/s/my plate.%04d.exr".into()],
            first: "/s/my plate.1001.exr".into(),
            dir: "/s".into(),
            base: "my plate".into(),
            seq: Some(("/s/my plate.%04d.exr".into(), "/s/my plate.####.exr".into(), 1001, 1010)),
            fps: Some(24000.0 / 1001.0),
            frames: 10,
            ..Facts::default()
        };
        let value = |t: &str| facts.token(t, Path::new("/o"), None);
        let args = fill(
            "ffmpeg {input} -vf \"drawtext=text='%{pts}'\" -r {fps} -metadata title='{name} {start}-{end}' \
             -timecode {timecode} -frames {frames} -passlogfile {out_dir}/log {unknown} {cube} {out}",
            &value,
            &facts.input,
        )
        .unwrap();
        assert_eq!(
            args,
            [
                "-framerate",
                "24",
                "-i",
                "/s/my plate.%04d.exr",
                "-vf",
                "drawtext=text='%{pts}'",
                "-r",
                "24000/1001",
                "-metadata",
                "title=my plate 1001-1010",
                "-timecode",
                "00:00:00:00",
                "-frames",
                "10",
                "-passlogfile",
                "/o/log",
                "{unknown}",
                "{cube}",
                OUT,
            ]
        );
        assert!(fill("{input} -c copy", &value, &facts.input).unwrap_err().contains("never say {out}"));
        assert!(fill("-i x file:{out}", &value, &facts.input).unwrap_err().contains("on their own"));
        assert!(fill("-vf 'scale {out}", &value, &facts.input).unwrap_err().contains("quote"));
    }

    fn thumbnailer(dir: &Path) -> Thumbnailer {
        Thumbnailer::new(Cache::open(&dir.join(".cache"), 64 << 20).unwrap(), Tools::find())
    }

    fn make(t: &Thumbnailer, args: &[&str], out: &Path) {
        let mut cmd = t.tools.ffmpeg().unwrap();
        cmd.arg("-y").args(args).arg(out);
        tools::run(cmd, Duration::from_secs(60)).unwrap();
    }

    fn run(job: Job, t: &Thumbnailer) -> PathBuf {
        let tasker = Tasker::start(t.tools.clone(), 1, |_| {});
        let id = tasker.add(job).unwrap();
        let started = Instant::now();
        loop {
            let v = tasker.jobs().into_iter().find(|j| j.id == id).unwrap();
            if v.status.finished() {
                assert_eq!((v.status, v.error), (Status::Done, None));
                return v.output;
            }
            assert!(started.elapsed() < Duration::from_secs(120));
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn frames_in(t: &Thumbnailer, file: &Path) -> String {
        let mut cmd = t.tools.ffprobe().unwrap();
        cmd.args([
            "-v",
            "error",
            "-count_frames",
            "-show_entries",
            "stream=nb_read_frames",
            "-of",
            "csv=p=0",
        ])
        .arg(file);
        String::from_utf8(tools::run(cmd, Duration::from_secs(60)).unwrap()).unwrap().trim().to_owned()
    }

    #[test]
    fn recipes_run_in_the_queue() {
        let dir = temp("run");
        let t = thumbnailer(&dir);
        if t.tools.ffmpeg.is_none() {
            eprintln!("skipping: no ffmpeg");
            return;
        }
        let config = Config::default();
        // A sequence, from 1001, to a small movie.
        let plates = dir.join("plates");
        std::fs::create_dir_all(&plates).unwrap();
        make(
            &t,
            &["-f", "lavfi", "-i", "testsrc2=size=96x54:rate=24", "-frames:v", "5", "-start_number", "1001"],
            &plates.join("sh010.%04d.png"),
        );
        let seq =
            Target::Sequence { dir: plates.clone(), prefix: "sh010.".into(), padding: 4, ext: "png".into() };
        let r = recipe(&[], "{input} -vf scale=48:-2 -c:v mjpeg {out}", "{name}_small.avi");
        let job = plan(&seq, &r, &beside(), &t, &config).unwrap();
        assert_eq!((job.task.as_str(), job.frames), ("Mine", 5));
        let Run::Direct(steps) = &job.run else { panic!() };
        // It runs where it writes.
        assert_eq!(steps[0].cwd.as_deref(), Some(plates.join("_mine").as_path()));
        let out = run(job, &t);
        assert_eq!(out, plates.join("_mine/sh010_small.avi"));
        assert_eq!(frames_in(&t, &out), "5");

        // The example in config.rs's docs, as written.
        let r = recipe(&["video", "sequence"], "{input} -vf fps=12,scale=480:-2 {out}", "{name}_chat.gif");
        let gif = run(plan(&seq, &r, &beside(), &t, &config).unwrap(), &t);
        assert_eq!(gif, plates.join("_mine/sh010_chat.gif"));
        assert!(std::fs::metadata(&gif).unwrap().len() > 0);

        // A movie to frames in a folder, numbered as said.
        let r = recipe(&["avi"], "-i {path} -start_number 1001 {out}", "{name}_png/{name}.####.png");
        let out = run(plan(&Target::Path(out.clone()), &r, &beside(), &t, &config).unwrap(), &t);
        assert_eq!(out, plates.join("_mine/_mine/sh010_small_png"));
        let mut names: Vec<String> = std::fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into())
            .collect();
        names.sort();
        assert_eq!(names, (1001..=1005).map(|n| format!("sh010_small.{n}.png")).collect::<Vec<_>>());

        // Sound, which the built-in tasks don't take.
        let wav = dir.join("tone.wav");
        make(&t, &["-f", "lavfi", "-i", "sine=frequency=440:duration=0.5"], &wav);
        let r = recipe(&["audio"], "{input} -c:a pcm_s16le -ac 1 {out}", "{name}_mono.wav");
        let out = run(
            plan(&Target::Path(wav.clone()), &r, &Place::Folder(dir.join("out")), &t, &config).unwrap(),
            &t,
        );
        assert_eq!(out, dir.join("out/tone_mono.wav"));

        // A failing recipe says why, as a built-in task does.
        let r = recipe(&[], "{input} -c:v no_such_codec {out}", "{name}.mov");
        let job = plan(&seq, &r, &beside(), &t, &config).unwrap();
        let tasker = Tasker::start(t.tools.clone(), 1, |_| {});
        let id = tasker.add(job).unwrap();
        let v = loop {
            let v = tasker.jobs().into_iter().find(|j| j.id == id).unwrap();
            if v.status.finished() {
                break v;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(v.status, Status::Failed);
        assert!(v.error.as_deref().is_some_and(|e| e.contains("no_such_codec")), "{:?}", v.error);
        assert!(!plates.join("_mine/sh010.mov").exists());
        drop(tasker);
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn gaps_and_cubes_are_refused_with_a_reason() {
        let dir = temp("refuse");
        let t = thumbnailer(&dir);
        if t.tools.ffmpeg.is_none() {
            return;
        }
        let config = Config::default();
        for n in [1, 2, 4] {
            make(
                &t,
                &["-f", "lavfi", "-i", "color=c=red:size=32x18", "-frames:v", "1"],
                &dir.join(format!("g.{n:04}.png")),
            );
        }
        let seq = Target::Sequence { dir: dir.clone(), prefix: "g.".into(), padding: 4, ext: "png".into() };
        let r = recipe(&[], "{input} {out}", "{name}.mov");
        assert!(plan(&seq, &r, &beside(), &t, &config).unwrap_err().contains("frames are missing"));

        let mov = dir.join("log.mov");
        make(
            &t,
            &["-f", "lavfi", "-i", "testsrc2=size=64x36:rate=24", "-frames:v", "3", "-c:v", "mjpeg"],
            &mov,
        );
        let r = recipe(&[], "{input} -vf lut3d=file={cube} -c:v mjpeg {out}", "{name}_view.mov");
        let e = plan(&Target::Path(mov.clone()), &r, &beside(), &t, &config).unwrap_err();
        assert!(e.contains("input colour set"), "{e}");
        // With its colour set: through the cube, by a plain name, from the cache.
        t.set_colour(&mov, Some(Space::AcesCct)).unwrap();
        let job = plan(&Target::Path(mov.clone()), &r, &beside(), &t, &config).unwrap();
        let Run::Direct(steps) = &job.run else { panic!() };
        assert!(steps[0].args.contains(&"lut3d=file=luts/aces-1.0-sdr+acescct.cube".to_owned()), "{steps:?}");
        assert_eq!(steps[0].cwd.as_deref(), Some(dir.join(".cache").as_path()));
        assert_eq!(frames_in(&t, &run(job, &t)), "3");

        let e = plan(&Target::Path(dir.join("a.wav")), &r, &beside(), &t, &config).unwrap_err();
        assert!(e.contains("Mine takes video, sequence"), "{e}");
        let e = plan(&Target::Path(mov), &recipe(&[], " ", "x.mov"), &beside(), &t, &config).unwrap_err();
        assert!(e.contains("no args"), "{e}");
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
