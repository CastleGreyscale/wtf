//! A task for an item, as a `Job`: its preset, its input (a video, or an
//! image sequence read by ffmpeg's image2), its colour, and where its file
//! goes.
//!
//! Colour follows the large view. "As shown" puts a linear picture (EXR)
//! through the view in process (`Run::Piped`), and an encoded one that has
//! an input space set by hand through the view's `.cube` (`lut3d`, as
//! playback does); anything else goes as stored. An RGB picture becoming
//! YUV is converted with the Rec.709 matrix and tagged so (ffmpeg would
//! use Rec.601), and "as shown" output is tagged with the sRGB curve: it's
//! what an sRGB monitor shows.

use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::item::{MediaClass, media_class};
use crate::meta::{Format, Meta};
use crate::ops::Target;
use crate::project::{self, Project};
use crate::thumbs::{Route, Thumbnailer, route};

use super::{Job, OUT, Run, writable};

/// A built-in task: what it's called, the file it makes and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    /// What it's for, a line in the dialog.
    pub note: &'static str,
    /// Added to the output's name: `plate_review.mp4`.
    pub tag: &'static str,
    pub ext: &'static str,
    /// "As shown" unless said otherwise.
    pub shown: bool,
    /// The subfolder beside the source it goes in by default.
    pub folder: &'static str,
    video: &'static [&'static str],
    audio: &'static [&'static str],
}

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "review-h264",
        label: "Review · H.264",
        note: "An mp4 to watch and send: small, plays anywhere",
        tag: "review",
        ext: "mp4",
        shown: true,
        folder: "_transcodes",
        video: &[
            "-c:v",
            "libx264",
            "-crf",
            "18",
            "-preset",
            "medium",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ],
        audio: &["-c:a", "aac", "-b:a", "192k"],
    },
    Preset {
        id: "editorial-prores-hq",
        label: "Editorial · ProRes 422 HQ (ffmpeg)",
        note: "A mov for the edit: 10-bit, light to decode",
        tag: "prores_hq",
        ext: "mov",
        shown: true,
        folder: "_transcodes",
        video: &["-c:v", "prores_ks", "-profile:v", "3", "-vendor", "apl0", "-pix_fmt", "yuv422p10le"],
        audio: &["-c:a", "pcm_s24le"],
    },
];

pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

/// How a task is to run, as the dialog sets it.
#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub preset: String,
    /// Through the view, as the large view shows it; else as stored.
    pub shown: bool,
    pub place: Place,
}

/// Where outputs go.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    /// A subfolder beside each source ("" = beside it).
    Beside(String),
    /// The project at this root, in the folder a pull would use.
    Project(PathBuf),
    /// One folder for all.
    Folder(PathBuf),
}

/// The folder `target`'s output goes in.
pub fn out_dir(target: &Target, place: &Place, config: &Config) -> PathBuf {
    match place {
        Place::Beside(sub) => {
            let dir = match target {
                Target::Path(p) => p.parent().unwrap_or(Path::new(".")).to_path_buf(),
                Target::Sequence { dir, .. } => dir.clone(),
            };
            if sub.is_empty() { dir } else { dir.join(sub) }
        }
        Place::Project(root) => project::default_base(target, &Project::at(root), &config.pull),
        Place::Folder(dir) => dir.clone(),
    }
}

/// The job for running `spec` on `target`. Its output name may still be
/// made unique when it's queued (`Tasker::add`).
pub fn plan(target: &Target, spec: &Spec, thumbs: &Thumbnailer, config: &Config) -> Result<Job, String> {
    let preset = preset(&spec.preset).ok_or_else(|| format!("No task {:?}", spec.preset))?;
    let src = Source::of(target, thumbs)?;
    let output =
        out_dir(target, &spec.place, config).join(format!("{}_{}.{}", src.base, preset.tag, preset.ext));
    writable(&output)?;
    let look = thumbs.look_for(&src.first);
    let (w, h) = (src.w & !1, src.h & !1);
    if w == 0 || h == 0 {
        return Err(format!("{}: too small to encode", target.display_name()));
    }
    let rate = rate_text(src.fps);
    // ffmpeg 9 takes colour tags from the frames, not -color_trc and the
    // like: set them on the frames, after the matrix.
    let yuv = |trc: &str| {
        format!(
            "scale=out_color_matrix=bt709:out_range=tv:flags=accurate_rnd+full_chroma_int,\
             setparams=colorspace=bt709:color_primaries=bt709:color_trc={trc}:range=tv"
        )
    };
    let run = if spec.shown && src.linear {
        let scale = if thumbs.tools.has_zscale() {
            format!("zscale=w={w}:h={h}:filter=bilinear")
        } else {
            format!("scale={w}:{h}")
        };
        let mut decode = src.input.clone();
        decode.extend(
            ["-map", "0:v:0", "-vf", &format!("{scale},format=gbrpf32le"), "-f", "rawvideo", "-"]
                .map(String::from),
        );
        let mut encode: Vec<String> = [
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb48le",
            "-s",
            &format!("{w}x{h}"),
            "-framerate",
            &rate,
            "-i",
            "-",
        ]
        .map(String::from)
        .to_vec();
        encode.extend(["-map".into(), "0:v".into(), "-an".into(), "-vf".into(), yuv("iec61966-2-1")]);
        encode.extend(preset.video.iter().map(|s| s.to_string()));
        encode.push(OUT.into());
        Run::Piped { decode, encode, w, h, space: thumbs.input_space(&src.first, look), view: look.view }
    } else {
        let mut args = src.input.clone();
        args.extend(["-map", "0:v:0"].map(String::from));
        if src.audio {
            args.extend(["-map", "0:a?"].map(String::from));
            args.extend(preset.audio.iter().map(|s| s.to_string()));
        } else {
            args.push("-an".into());
        }
        let mut cwd = None;
        let cube = match look.forced {
            Some(space) if spec.shown && !src.linear => Some(thumbs.cube(look.view, space)?),
            _ => None,
        };
        let mut vf = Vec::new();
        if let Some(c) = &cube {
            let name = c.file_name().and_then(|n| n.to_str()).ok_or("a cube needs a plain name")?;
            vf.push(format!(
                "scale={w}:{h}:flags=accurate_rnd,format=rgb48le,lut3d=file={name}:interp=tetrahedral"
            ));
            cwd = c.parent().map(Path::to_path_buf);
        } else if (w, h) != (src.w, src.h) {
            vf.push(format!("scale={w}:{h}"));
        }
        // RGB in (a sequence, or the cube's output): Rec.709 YUV out. A
        // video as stored keeps what it was.
        // The curve: sRGB once through the view; as stored, unsaid.
        if cube.is_some() {
            vf.push(yuv("iec61966-2-1"));
        } else if src.frames_in.is_some() {
            vf.push(yuv("unknown"));
        }
        if !vf.is_empty() {
            args.extend(["-vf".to_owned(), vf.join(",")]);
        }
        args.extend(preset.video.iter().map(|s| s.to_string()));
        args.push(OUT.into());
        Run::Direct { args, cwd }
    };
    Ok(Job {
        name: target.display_name(),
        task: preset.label.into(),
        source: src.text,
        output,
        frames: src.frames,
        run,
    })
}

/// An item as ffmpeg reads it.
struct Source {
    /// ffmpeg's input options, through `-i`.
    input: Vec<String>,
    /// The file its metadata and colour come from (a sequence's first frame).
    first: PathBuf,
    /// How the UI and job list name it.
    text: String,
    /// The output name's start: `plate` for `plate.####.exr`.
    base: String,
    fps: f64,
    frames: u64,
    w: u32,
    h: u32,
    /// Scene-linear float pictures (EXR, HDR).
    linear: bool,
    audio: bool,
    /// A sequence's first and last frame.
    frames_in: Option<(u64, u64)>,
}

impl Source {
    fn of(target: &Target, thumbs: &Thumbnailer) -> Result<Source, String> {
        let name = target.display_name();
        match target {
            Target::Path(p) => {
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                if media_class(ext) != MediaClass::Video {
                    return Err(format!("{name}: only videos and image sequences, for now"));
                }
                let meta = thumbs.meta(p);
                let Format::Video(v) = &meta.format else {
                    return Err(meta.error.unwrap_or_else(|| format!("{name}: can't read it as a video")));
                };
                let stream = v.video.as_ref().ok_or_else(|| format!("{name}: no picture in it"))?;
                let fps = stream.fps.filter(|f| f.is_finite() && *f > 0.0).unwrap_or(24.0);
                let frames =
                    stream.frames.or_else(|| v.duration.map(|d| (d * fps).round() as u64)).unwrap_or(0);
                let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or(name.clone());
                Ok(Source {
                    input: vec!["-i".into(), p.to_string_lossy().into_owned()],
                    first: p.clone(),
                    text: p.to_string_lossy().into_owned(),
                    base: stem,
                    fps,
                    frames,
                    w: stream.width,
                    h: stream.height,
                    linear: false,
                    audio: !v.audio.is_empty(),
                    frames_in: None,
                })
            }
            Target::Sequence { dir, prefix, padding, ext } => {
                let frames = target.frames()?;
                let (Some(a), Some(b)) = (frames.first(), frames.last()) else {
                    return Err(format!("{name}: no frames left"));
                };
                let (first, last) = (a.0, b.0);
                let missing = (last - first + 1) - frames.len() as u64;
                if missing > 0 {
                    return Err(format!("{name}: {missing} frames missing between {first} and {last}"));
                }
                let first_file = dir.join(&a.1);
                let meta = thumbs.meta(&first_file);
                let (w, h) = meta.dimensions().ok_or_else(|| {
                    meta.error.clone().unwrap_or_else(|| format!("{name}: can't read its size"))
                })?;
                let mut input = vec![
                    "-framerate".into(),
                    rate_text(sequence_fps(&meta)),
                    "-start_number".into(),
                    first.to_string(),
                ];
                if let Some(layer) = thumbs.exr_layer(&first_file) {
                    input.extend(["-layer".into(), layer]);
                }
                let digits = if *padding > 1 { format!("%0{padding}d") } else { "%d".into() };
                let pattern =
                    dir.join(format!("{}{digits}.{}", prefix.replace('%', "%%"), ext.replace('%', "%%")));
                input.extend([
                    "-f".into(),
                    "image2".into(),
                    "-i".into(),
                    pattern.to_string_lossy().into_owned(),
                ]);
                let base = prefix.trim_end_matches(['.', '_', '-', ' ']);
                Ok(Source {
                    input,
                    first: first_file,
                    text: dir.join(&name).to_string_lossy().into_owned(),
                    base: if base.is_empty() { "sequence".into() } else { base.into() },
                    fps: sequence_fps(&meta),
                    frames: frames.len() as u64,
                    w,
                    h,
                    linear: route(ext) == Some(Route::Linear),
                    audio: false,
                    frames_in: Some((first, last)),
                })
            }
        }
    }
}

/// A sequence's rate from its first frame's header, else 24.
fn sequence_fps(meta: &Meta) -> f64 {
    let fps = match &meta.format {
        Format::Exr(e) => e.parts.first().and_then(|p| p.fps),
        Format::Dpx(d) => d.fps.map(f64::from),
        _ => None,
    };
    fps.filter(|f| f.is_finite() && *f > 0.0).unwrap_or(24.0)
}

/// A frame rate as ffmpeg should take it: the NTSC rates exactly (23.976
/// is 24000/1001, which a decimal never quite is), whole rates whole.
pub fn rate_text(fps: f64) -> String {
    for base in [24.0, 30.0, 48.0, 60.0, 120.0] {
        if (fps - base * 1000.0 / 1001.0).abs() < 0.002 {
            return format!("{}/1001", base as u64 * 1000);
        }
    }
    if (fps - fps.round()).abs() < 0.001 { format!("{}", fps.round() as u64) } else { format!("{fps:.6}") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::{Status, Tasker};
    use crate::thumbs::Cache;
    use crate::tools::{self, Tools};
    use std::time::{Duration, Instant};

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wtf-taskplan-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn thumbnailer(dir: &Path) -> Thumbnailer {
        Thumbnailer::new(Cache::open(&dir.join(".cache"), 64 << 20).unwrap(), Tools::find())
    }

    fn make(t: &Thumbnailer, args: &[&str], out: &Path) {
        let mut cmd = t.tools.ffmpeg().unwrap();
        cmd.arg("-y").args(args).arg(out);
        tools::run(cmd, Duration::from_secs(60)).unwrap();
    }

    fn probe(t: &Thumbnailer, file: &Path, entries: &str) -> String {
        let mut cmd = t.tools.ffprobe().unwrap();
        cmd.args(["-count_frames", "-show_entries", entries, "-of", "csv=p=0"]).arg(file);
        String::from_utf8(tools::run(cmd, Duration::from_secs(60)).unwrap()).unwrap().trim().to_owned()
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

    fn spec(preset: &str, shown: bool) -> Spec {
        Spec { preset: preset.into(), shown, place: Place::Beside("_transcodes".into()) }
    }

    #[test]
    fn ntsc_rates_are_exact() {
        assert_eq!(rate_text(23.976023), "24000/1001");
        assert_eq!(rate_text(29.97), "30000/1001");
        assert_eq!(rate_text(25.0), "25");
        assert_eq!(rate_text(12.5), "12.500000");
    }

    #[test]
    fn places() {
        let config = Config::default();
        let seq = Target::Sequence {
            dir: "/s/sh010".into(),
            prefix: "plate.".into(),
            padding: 4,
            ext: "exr".into(),
        };
        assert_eq!(
            out_dir(&seq, &Place::Beside("_transcodes".into()), &config),
            Path::new("/s/sh010/_transcodes")
        );
        assert_eq!(out_dir(&seq, &Place::Beside(String::new()), &config), Path::new("/s/sh010"));
        assert_eq!(out_dir(&seq, &Place::Folder("/out".into()), &config), Path::new("/out"));
        assert_eq!(
            out_dir(&seq, &Place::Project("/p".into()), &config),
            Path::new("/p").join(&config.pull.images)
        );
    }

    #[test]
    fn an_exr_sequence_becomes_a_review_mp4_through_the_view() {
        let dir = temp("exr");
        let t = thumbnailer(&dir);
        if t.tools.ffmpeg.is_none() {
            eprintln!("skipping: no ffmpeg");
            return;
        }
        let shot = dir.join("sh 010");
        std::fs::create_dir_all(&shot).unwrap();
        // Odd-sized, so it's made even.
        make(
            &t,
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=161x91:rate=24",
                "-frames:v",
                "6",
                "-start_number",
                "1001",
                "-pix_fmt",
                "gbrpf32le",
            ],
            &shot.join("plate.%04d.exr"),
        );
        let seq =
            Target::Sequence { dir: shot.clone(), prefix: "plate.".into(), padding: 4, ext: "exr".into() };
        let job = plan(&seq, &spec("review-h264", true), &t, &Config::default()).unwrap();
        assert!(matches!(job.run, Run::Piped { w: 160, h: 90, .. }), "{:?}", job.run);
        assert_eq!((job.frames, job.output.clone()), (6, shot.join("_transcodes/plate_review.mp4")));
        let out = run(job, &t);
        assert_eq!(
            probe(
                &t,
                &out,
                "stream=codec_name,width,height,color_space,color_transfer,color_primaries,nb_read_frames"
            ),
            "h264,160,90,bt709,iec61966-2-1,bt709,6"
        );

        // As stored goes straight through ffmpeg; a second run gets its own name.
        let job = plan(&seq, &spec("review-h264", false), &t, &Config::default()).unwrap();
        assert!(matches!(job.run, Run::Direct { .. }));
        assert_eq!(run(job, &t), shot.join("_transcodes/plate_review (2).mp4"));
        // Windows won't delete the cache while it's open.
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_video_becomes_prores_with_its_sound() {
        let dir = temp("mov");
        let t = thumbnailer(&dir);
        if t.tools.ffmpeg.is_none() {
            return;
        }
        let src = dir.join("ref.mov");
        make(
            &t,
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=24000/1001",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000",
                "-t",
                "1",
                "-c:v",
                "mjpeg",
                "-c:a",
                "pcm_s16le",
            ],
            &src,
        );
        let job =
            plan(&Target::Path(src), &spec("editorial-prores-hq", true), &t, &Config::default()).unwrap();
        assert!(matches!(&job.run, Run::Direct { args, .. } if !args.iter().any(|a| a.contains("lut3d"))));
        let out = run(job, &t);
        assert_eq!(out, dir.join("_transcodes/ref_prores_hq.mov"));
        let streams = probe(&t, &out, "stream=codec_name,profile,r_frame_rate");
        assert!(streams.starts_with("prores,HQ,24000/1001"), "{streams}");
        assert!(streams.contains("pcm_s24le"), "{streams}");
        // Windows won't delete the cache while it's open.
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_video_with_its_space_set_goes_through_the_cube() {
        let dir = temp("forced");
        let t = thumbnailer(&dir);
        if t.tools.ffmpeg.is_none() {
            return;
        }
        let src = dir.join("log.mov");
        make(
            &t,
            &["-f", "lavfi", "-i", "testsrc2=size=128x72:rate=24", "-frames:v", "3", "-c:v", "mjpeg"],
            &src,
        );
        t.set_colour(&src, Some(crate::color::Space::AcesCct)).unwrap();
        let job = plan(&Target::Path(src), &spec("review-h264", true), &t, &Config::default()).unwrap();
        let Run::Direct { args, cwd } = &job.run else { panic!("{:?}", job.run) };
        assert!(args.iter().any(|a| a.contains("lut3d=file=aces-1.0-sdr+acescct.cube")), "{args:?}");
        assert_eq!(cwd.as_deref(), Some(dir.join(".cache/luts").as_path()));
        let out = run(job, &t);
        assert_eq!(probe(&t, &out, "stream=nb_read_frames"), "3");
        // Windows won't delete the cache while it's open.
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refused_up_front() {
        let dir = temp("refuse");
        let t = thumbnailer(&dir);
        std::fs::write(dir.join("p.1001.exr"), b"").unwrap();
        std::fs::write(dir.join("p.1003.exr"), b"").unwrap();
        let gappy = Target::Sequence { dir: dir.clone(), prefix: "p.".into(), padding: 4, ext: "exr".into() };
        let e = plan(&gappy, &spec("review-h264", true), &t, &Config::default()).unwrap_err();
        assert!(e.contains("1 frames missing"), "{e}");
        let e = plan(&Target::Path(dir.join("a.wav")), &spec("review-h264", true), &t, &Config::default())
            .unwrap_err();
        assert!(e.contains("only videos and image sequences"), "{e}");
        let e = plan(&gappy, &spec("nope", true), &t, &Config::default()).unwrap_err();
        assert!(e.contains("No task"), "{e}");
        // Windows won't delete the cache while it's open.
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
