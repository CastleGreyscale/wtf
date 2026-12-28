//! A task for an item, as a `Job`: its preset and codec, its input (a
//! video, an image sequence read by ffmpeg's image2 a run of frames at a
//! time, or a still), its size, its colour, and where its files go.
//!
//! Colour follows the large view. "As shown" puts a linear picture (EXR)
//! through the view in process (`Run::Piped`), and an encoded one that has
//! an input space set by hand through the view's `.cube` (`lut3d`, as
//! playback does); anything else goes as stored. An RGB picture becoming
//! YUV is converted with the Rec.709 matrix and tagged so (ffmpeg would
//! use Rec.601), and "as shown" output is tagged with the sRGB curve: it's
//! what an sRGB monitor shows.
//!
//! A movie from a sequence with missing frames holds the frame before
//! each gap (piped, so the held frames are copied here); frames out of
//! one keep their numbers, gaps and all. A movie from a sequence starts at
//! the timecode of its first frame; one from a video keeps the video's.
//!
//! Resolve links a proxy by name and timecode as it imports the source
//! (tried in 21.2.2, on Linux). A sequence's name is the one Resolve shows,
//! range and padding included: `Proxy/plate.[1001-1024].mov`; `plate.mov`
//! and `plate..mov` (what its own Generate Proxy writes) aren't found. Its
//! timecode is the frames' own, else zero; a proxy starting at the frame
//! number's is refused even when linked by hand. H.264 is found in a .mov,
//! not an .mp4, though a video's is in either.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use crate::ai::exclude::Excludes;
use crate::ai::names::Names;
use crate::color::{Space, View};
use crate::config::Config;
use crate::item::{MediaClass, media_class};
use crate::meta::{Format, Meta};
use crate::ops::Target;
use crate::project::{self, Project};
use crate::thumbs::{Route, Thumbnailer, route};

use super::burn::{self, Burn, Vars};
use super::recipe;
use super::{Job, OUT, Output, Pix, Run, Segment, Step, writable};

/// What a codec makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// One movie file.
    Movie,
    /// A file per frame (or one, for a still).
    Frames,
}

/// One way to encode: the codec's options and what it needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Codec {
    pub id: &'static str,
    pub label: &'static str,
    /// Added to the output's name: `plate_prores_hq.mov`.
    pub tag: &'static str,
    pub ext: &'static str,
    pub kind: Kind,
    /// Whether "as shown" means anything for it (not for EXR out).
    pub display: bool,
    args: &'static [&'static str],
    /// Its pixel format, and the one that keeps alpha; None = ffmpeg picks.
    pix: Option<&'static str>,
    alpha_pix: Option<&'static str>,
    /// YUV out: RGB in is converted with the Rec.709 matrix.
    yuv: bool,
    /// Width and height are made a multiple of this.
    align: u32,
    /// Its sound, for a video's; empty = none.
    audio: &'static [&'static str],
}

const AAC: &[&str] = &["-c:a", "aac", "-b:a", "192k"];
const PCM: &[&str] = &["-c:a", "pcm_s24le"];

#[allow(clippy::too_many_arguments)]
const fn movie(
    id: &'static str,
    label: &'static str,
    tag: &'static str,
    ext: &'static str,
    args: &'static [&'static str],
    pix: &'static str,
    alpha_pix: Option<&'static str>,
    audio: &'static [&'static str],
) -> Codec {
    Codec {
        id,
        label,
        tag,
        ext,
        kind: Kind::Movie,
        display: true,
        args,
        pix: Some(pix),
        alpha_pix,
        yuv: true,
        align: 2,
        audio,
    }
}

const fn frames(
    id: &'static str,
    label: &'static str,
    tag: &'static str,
    ext: &'static str,
    args: &'static [&'static str],
    pix: &'static str,
    alpha_pix: &'static str,
) -> Codec {
    Codec {
        id,
        label,
        tag,
        ext,
        kind: Kind::Frames,
        display: true,
        args,
        pix: Some(pix),
        alpha_pix: Some(alpha_pix),
        yuv: false,
        align: 1,
        audio: &[],
    }
}

const PRORES_422: &str = "yuv422p10le";
const PRORES_444: &str = "yuv444p10le";

pub const CODECS: &[Codec] = &[
    movie(
        "h264",
        "H.264",
        "review",
        "mp4",
        &["-c:v", "libx264", "-crf", "18", "-preset", "medium", "-movflags", "+faststart"],
        "yuv420p",
        None,
        AAC,
    ),
    movie(
        "h265",
        "H.265 (10-bit)",
        "review_h265",
        "mp4",
        &[
            "-c:v",
            "libx265",
            "-crf",
            "20",
            "-preset",
            "medium",
            "-tag:v",
            "hvc1",
            "-x265-params",
            "log-level=error",
            "-movflags",
            "+faststart",
        ],
        "yuv420p10le",
        None,
        AAC,
    ),
    movie(
        "av1",
        "AV1 (10-bit)",
        "review_av1",
        "mp4",
        &["-c:v", "libsvtav1", "-crf", "30", "-preset", "6", "-movflags", "+faststart"],
        "yuv420p10le",
        None,
        AAC,
    ),
    movie(
        "prores_hq",
        "ProRes 422 HQ (ffmpeg)",
        "prores_hq",
        "mov",
        &["-c:v", "prores_ks", "-profile:v", "3", "-vendor", "apl0"],
        PRORES_422,
        None,
        PCM,
    ),
    movie(
        "prores_422",
        "ProRes 422 (ffmpeg)",
        "prores",
        "mov",
        &["-c:v", "prores_ks", "-profile:v", "2", "-vendor", "apl0"],
        PRORES_422,
        None,
        PCM,
    ),
    movie(
        "prores_lt",
        "ProRes 422 LT (ffmpeg)",
        "prores_lt",
        "mov",
        &["-c:v", "prores_ks", "-profile:v", "1", "-vendor", "apl0"],
        PRORES_422,
        None,
        PCM,
    ),
    movie(
        "prores_proxy",
        "ProRes 422 Proxy (ffmpeg)",
        "prores_proxy",
        "mov",
        &["-c:v", "prores_ks", "-profile:v", "0", "-vendor", "apl0"],
        PRORES_422,
        None,
        PCM,
    ),
    movie(
        "prores_4444",
        "ProRes 4444 (ffmpeg)",
        "prores_4444",
        "mov",
        &["-c:v", "prores_ks", "-profile:v", "4", "-vendor", "apl0", "-alpha_bits", "16"],
        PRORES_444,
        Some("yuva444p10le"),
        PCM,
    ),
    movie(
        "prores_4444xq",
        "ProRes 4444 XQ (ffmpeg)",
        "prores_4444xq",
        "mov",
        &["-c:v", "prores_ks", "-profile:v", "5", "-vendor", "apl0", "-alpha_bits", "16"],
        PRORES_444,
        Some("yuva444p10le"),
        PCM,
    ),
    movie(
        "dnxhr_hq",
        "DNxHR HQ",
        "dnxhr_hq",
        "mov",
        &["-c:v", "dnxhd", "-profile:v", "dnxhr_hq"],
        "yuv422p",
        None,
        PCM,
    ),
    movie(
        "dnxhr_sq",
        "DNxHR SQ",
        "dnxhr_sq",
        "mov",
        &["-c:v", "dnxhd", "-profile:v", "dnxhr_sq"],
        "yuv422p",
        None,
        PCM,
    ),
    movie(
        "dnxhr_lb",
        "DNxHR LB",
        "dnxhr_lb",
        "mov",
        &["-c:v", "dnxhd", "-profile:v", "dnxhr_lb"],
        "yuv422p",
        None,
        PCM,
    ),
    movie(
        "dnxhr_hqx",
        "DNxHR HQX (10-bit)",
        "dnxhr_hqx",
        "mov",
        &["-c:v", "dnxhd", "-profile:v", "dnxhr_hqx"],
        "yuv422p10le",
        None,
        PCM,
    ),
    movie(
        "dnxhr_444",
        "DNxHR 444 (10-bit)",
        "dnxhr_444",
        "mov",
        &["-c:v", "dnxhd", "-profile:v", "dnxhr_444"],
        "yuv444p10le",
        None,
        PCM,
    ),
    Codec {
        id: "ffv1",
        label: "FFV1 (lossless)",
        tag: "ffv1",
        ext: "mkv",
        kind: Kind::Movie,
        display: true,
        args: &["-c:v", "ffv1", "-level", "3", "-g", "1", "-slices", "16", "-slicecrc", "1"],
        pix: None,
        alpha_pix: None,
        yuv: false,
        align: 1,
        audio: &["-c:a", "flac"],
    },
    Codec {
        id: "hap_q",
        label: "HAP Q",
        tag: "hap",
        ext: "mov",
        kind: Kind::Movie,
        display: true,
        args: &["-c:v", "hap", "-format", "hap_q"],
        pix: None,
        alpha_pix: None,
        yuv: false,
        align: 4,
        audio: &[],
    },
    Codec {
        display: false,
        ..frames(
            "exr_half",
            "EXR half (ZIP)",
            "exr",
            "exr",
            &["-c:v", "exr", "-format", "half", "-compression", "zip16"],
            "gbrpf32le",
            "gbrapf32le",
        )
    },
    Codec {
        display: false,
        ..frames(
            "exr_float",
            "EXR float (ZIP)",
            "exr32",
            "exr",
            &["-c:v", "exr", "-format", "float", "-compression", "zip16"],
            "gbrpf32le",
            "gbrapf32le",
        )
    },
    frames("dpx10", "DPX 10-bit", "dpx", "dpx", &["-c:v", "dpx"], "gbrp10le", "rgba64le"),
    frames(
        "tiff16",
        "TIFF 16-bit",
        "tif",
        "tif",
        &["-c:v", "tiff", "-compression_algo", "deflate"],
        "rgb48le",
        "rgba64le",
    ),
    frames("png16", "PNG 16-bit", "png", "png", &["-c:v", "png"], "rgb48be", "rgba64be"),
    frames("png8", "PNG 8-bit", "png8", "png", &["-c:v", "png"], "rgb24", "rgba"),
    frames("jpeg", "JPEG", "jpg", "jpg", &["-c:v", "mjpeg", "-q:v", "2"], "yuvj444p", "yuvj444p"),
];

pub fn codec(id: &str) -> Option<&'static Codec> {
    CODECS.iter().find(|c| c.id == id)
}

/// A built-in task: what it's for, and the codecs it offers (the first by
/// default).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    /// What it's for, a line in the dialog.
    pub note: &'static str,
    /// "As shown" unless said otherwise.
    pub shown: bool,
    /// The subfolder beside the source it goes in by default.
    pub folder: &'static str,
    /// It takes single pictures too (not only videos and sequences).
    pub stills: bool,
    pub codecs: &'static [&'static str],
    /// The size the dialog starts on (`Size::from_name`).
    pub size: &'static str,
    /// Outputs take the name and timecode Resolve matches the source by
    /// (`Proxy/ref.mov`; `Proxy/plate.[1001-1024].mov` for a sequence): one that's newer than its source is skipped, an older
    /// one replaced.
    pub keep_name: bool,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "review",
        label: "Review",
        note: "A movie to watch and send: small, plays anywhere",
        shown: true,
        folder: "_transcodes",
        stills: false,
        codecs: &["h264", "h265", "av1"],
        size: "original",
        keep_name: false,
    },
    Preset {
        id: "proxy",
        label: "Proxies",
        note: "Small stand-ins to cut with, in Proxy/ under the name Resolve looks for",
        shown: true,
        folder: "Proxy",
        stills: false,
        codecs: &["prores_proxy", "h264", "dnxhr_lb"],
        size: "half",
        keep_name: true,
    },
    Preset {
        id: "editorial",
        label: "Editorial",
        note: "For the edit: 10-bit, light to decode, sound as PCM",
        shown: true,
        folder: "_transcodes",
        stills: false,
        codecs: &["prores_hq", "prores_422", "prores_lt", "prores_proxy", "dnxhr_hq", "dnxhr_sq", "dnxhr_lb"],
        size: "original",
        keep_name: false,
    },
    Preset {
        id: "master",
        label: "Master",
        note: "The most a movie holds: 4:4:4, alpha kept where there is one",
        shown: true,
        folder: "_transcodes",
        stills: false,
        codecs: &["prores_4444", "prores_4444xq", "dnxhr_444", "dnxhr_hqx"],
        size: "original",
        keep_name: false,
    },
    Preset {
        id: "archive",
        label: "Archive",
        note: "Lossless: every bit kept, in a fraction of the space",
        shown: false,
        folder: "_transcodes",
        stills: false,
        codecs: &["ffv1"],
        size: "original",
        keep_name: false,
    },
    Preset {
        id: "realtime",
        label: "Realtime playback",
        note: "HAP: decoded by the graphics card, for media servers and live shows",
        shown: true,
        folder: "_transcodes",
        stills: false,
        codecs: &["hap_q"],
        size: "original",
        keep_name: false,
    },
    Preset {
        id: "frames",
        label: "Frames",
        note: "A file per frame in another format, from a movie, a sequence or a still",
        shown: true,
        folder: "_converted",
        stills: true,
        codecs: &["exr_half", "exr_float", "dpx10", "tiff16", "png16", "png8", "jpeg"],
        size: "original",
        keep_name: false,
    },
];

pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

/// The output's size; the picture's shape is always kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Size {
    #[default]
    Original,
    Half,
    Quarter,
    /// This wide.
    Width(u32),
    /// Fitted inside 1920×1080, the rest black.
    Hd,
    /// Fitted inside 3840×2160, the rest black.
    Uhd,
}

impl Size {
    /// "original", "half", "quarter", "hd", "uhd"; "width" with `width`.
    pub fn from_name(name: &str, width: Option<u32>) -> Result<Size, String> {
        Ok(match (name, width) {
            ("original" | "", _) => Size::Original,
            ("half", _) => Size::Half,
            ("quarter", _) => Size::Quarter,
            ("hd", _) => Size::Hd,
            ("uhd", _) => Size::Uhd,
            ("width", Some(w)) if (16..=16384).contains(&w) => Size::Width(w),
            ("width", _) => return Err("A width from 16 to 16384".into()),
            _ => return Err(format!("No size {name:?}")),
        })
    }

    /// The picture's size for a `w`×`h` source, and the frame it sits in
    /// (bigger only for HD and UHD), in multiples of `align`.
    pub fn fit(self, w: u32, h: u32, align: u32) -> ((u32, u32), (u32, u32)) {
        let a = |v: f64| ((v.round() as u32) / align * align).max(align);
        let (w, h) = (f64::from(w.max(1)), f64::from(h.max(1)));
        let by = |s: f64| (a(w * s), a(h * s));
        let pic = match self {
            Size::Original => by(1.0),
            Size::Half => by(0.5),
            Size::Quarter => by(0.25),
            Size::Width(n) => by(f64::from(n) / w),
            Size::Hd | Size::Uhd => {
                let (bw, bh) = if self == Size::Hd { (1920, 1080) } else { (3840, 2160) };
                return (by((f64::from(bw) / w).min(f64::from(bh) / h)), (bw, bh));
            }
        };
        (pic, pic)
    }
}

/// How a task is to run, as the dialog sets it.
#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub preset: String,
    /// One of the preset's codecs; None = its first.
    pub codec: Option<String>,
    /// Through the view, as the large view shows it; else as stored.
    pub shown: bool,
    pub size: Size,
    pub place: Place,
    /// Text drawn on every frame (movies only).
    pub burn: Option<Burn>,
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

/// The colour a job's pictures go through.
enum Colour {
    Stored,
    /// The view's `.cube` for a space, in `lut3d` (ffmpeg runs in the cache).
    Cube(PathBuf, Space, View),
    /// The view, here (`Pix::Display`).
    Linear(Space, View),
}

/// The job for running `spec` on `target`. Its output name may still be
/// made unique when it's queued (`Tasker::add`).
pub fn plan(target: &Target, spec: &Spec, thumbs: &Thumbnailer, config: &Config) -> Result<Job, String> {
    if let Some(r) = recipe::find(config, &spec.preset) {
        return recipe::plan(target, r?, &spec.place, thumbs, config);
    }
    let preset = preset(&spec.preset).ok_or_else(|| format!("No task {:?}", spec.preset))?;
    let codec_id = spec.codec.as_deref().unwrap_or(preset.codecs[0]);
    if !preset.codecs.contains(&codec_id) {
        return Err(format!("{} has no codec {codec_id:?}", preset.label));
    }
    let codec = codec(codec_id).ok_or_else(|| format!("No codec {codec_id:?}"))?;
    let mut src = Source::of(target, thumbs, preset.stills)?;
    if preset.keep_name && src.runs.is_some() {
        let own = header_timecode(&thumbs.meta(&src.first));
        src.timecode = Some(own.unwrap_or_else(|| timecode(0, src.fps)));
    }
    let src = src;
    let name = target.display_name();
    if src.w == 0 || src.h == 0 {
        return Err(format!("{name}: can't tell its size"));
    }
    let ((w, h), (fw, fh)) = spec.size.fit(src.w, src.h, codec.align);
    let gaps = src.runs.as_ref().is_some_and(|r| r.len() > 1);

    // Where it goes: a movie or a still is a file; frames, a folder of
    // them (a sequence's keep its own names and padding).
    let dir = out_dir(target, &spec.place, config);
    let (output, kind) = if codec.kind == Kind::Frames && !src.still {
        let pad = if src.runs.is_some() { src.pad } else { 4 };
        let kind =
            Output::Frames { prefix: src.prefix.clone(), pad, ext: codec.ext.into(), renumber: Vec::new() };
        (dir.join(format!("{}_{}", src.base, codec.tag)), kind)
    } else if preset.keep_name {
        let file = match (src.numbers.first(), src.numbers.last()) {
            (Some(a), Some(b)) => {
                let ext = if codec.ext == "mp4" { "mov" } else { codec.ext };
                format!("{}[{a:0w$}-{b:0w$}].{ext}", src.prefix, w = src.pad)
            }
            _ => format!("{}.{}", src.base, codec.ext),
        };
        (dir.join(file), Output::File)
    } else {
        (dir.join(format!("{}_{}.{}", src.base, codec.tag, codec.ext)), Output::File)
    };
    writable(&output)?;

    // Its colour.
    let look = thumbs.look_for(&src.first);
    let shown = spec.shown && codec.display;
    let colour = match look.forced {
        _ if shown && src.linear => Colour::Linear(thumbs.input_space(&src.first, look), look.view),
        Some(space) if shown => Colour::Cube(thumbs.cube(look.view, space)?, space, look.view),
        _ => Colour::Stored,
    };
    let cube = matches!(colour, Colour::Cube(..));
    let burn = spec.burn.as_ref().filter(|b| !b.is_empty());
    if burn.is_some() && codec.kind == Kind::Frames {
        return Err(format!("{}: burn-ins go on movies, not frames", codec.label));
    }
    let alpha = src.alpha && codec.alpha_pix.is_some();
    let piped = matches!(colour, Colour::Linear(..)) || (codec.kind == Kind::Movie && gaps);

    // The picture: scaled, through the cube, framed.
    let mut picture = Vec::new();
    if (w, h) != (src.w, src.h) || cube {
        picture.push(if src.linear && thumbs.tools.has_zscale() {
            format!("zscale=w={w}:h={h}:filter=bilinear")
        } else {
            format!("scale={w}:{h}{}", if cube { ":flags=accurate_rnd" } else { "" })
        });
    }
    // ffmpeg runs in the cache folder when the graph names files there:
    // plain relative names, nothing in them to escape.
    let root = thumbs.cache_dir();
    let mut cwd = None;
    if let Colour::Cube(c, ..) = &colour {
        let file = c.file_name().and_then(|n| n.to_str()).ok_or("a cube needs a plain name")?;
        if c.parent() != Some(&root.join("luts")) {
            return Err(format!("{}: not in the cache's luts folder", c.display()));
        }
        picture.push(format!("format=rgb48le,lut3d=file=luts/{file}:interp=tetrahedral"));
        cwd = Some(root.to_path_buf());
    }
    if (fw, fh) != (w, h) {
        picture.push(format!("pad={fw}:{fh}:(ow-iw)/2:(oh-ih)/2"));
    }
    // The burn-in, on the whole frame (bars too).
    let burned = match burn {
        Some(b) => {
            cwd = Some(root.to_path_buf());
            burn::filters(b, &vars(&src, target, &colour, codec, config)?, fh, root)?
        }
        None => Vec::new(),
    };

    // Into the codec. RGB going to YUV: the Rec.709 matrix; ffmpeg 9 takes
    // colour tags from the frames, not -color_trc and the like, so they're
    // set on the frames, after the matrix.
    let rgb_in = piped || src.runs.is_some() || src.still || cube;
    let mut encode = Vec::new();
    if codec.yuv && rgb_in {
        let trc = if matches!(colour, Colour::Stored) { "unknown" } else { "iec61966-2-1" };
        encode.push(format!(
            "scale=out_color_matrix=bt709:out_range=tv:flags=accurate_rnd+full_chroma_int,\
             setparams=colorspace=bt709:color_primaries=bt709:color_trc={trc}:range=tv"
        ));
    }
    let mut codec_args: Vec<String> = codec.args.iter().map(|s| s.to_string()).collect();
    if let Some(pix) = if alpha { codec.alpha_pix } else { codec.pix } {
        codec_args.extend(["-pix_fmt".into(), pix.into()]);
    }
    let mut out_opts: Vec<String> = Vec::new();
    match (&kind, codec.kind) {
        (Output::File, Kind::Movie) => {
            if let Some(tc) = &src.timecode {
                out_opts.extend(["-timecode".into(), tc.clone()]);
            }
        }
        (Output::File, Kind::Frames) => {
            out_opts.extend(["-frames:v", "1", "-update", "1", "-f", "image2"].map(String::from));
        }
        (Output::Frames { .. }, _) => out_opts.extend(["-f".into(), "image2".into()]),
        (Output::None, _) => {}
    }
    let sound = codec.kind == Kind::Movie && src.audio && !codec.audio.is_empty();
    let frames_out = matches!(kind, Output::Frames { .. });

    let (run, frames) = if piped {
        let pix = match colour {
            Colour::Linear(space, view) => Pix::Display { space, view, alpha },
            _ => Pix::Rgb16 { alpha },
        };
        let raw = match (pix, alpha) {
            (Pix::Display { .. }, false) => "gbrpf32le",
            (Pix::Display { .. }, true) => "gbrapf32le",
            (Pix::Rgb16 { .. }, false) => "rgb48le",
            (Pix::Rgb16 { .. }, true) => "rgba64le",
        };
        let chain = picture.iter().cloned().chain([format!("format={raw}")]).collect::<Vec<_>>().join(",");
        let runs: Vec<Option<(u64, u64)>> = match &src.runs {
            Some(r) => r.iter().map(|&r| Some(r)).collect(),
            None => vec![None],
        };
        let decode = runs
            .iter()
            .enumerate()
            .map(|(i, run)| {
                let mut args = src.input(*run);
                args.extend(["-map", "0:v:0", "-vf", &chain, "-f", "rawvideo", "-"].map(String::from));
                // A movie holds the frame before a gap until the next run.
                let hold = match (run, runs.get(i + 1)) {
                    (Some((_, b)), Some(Some((next, _)))) if !frames_out => next - b - 1,
                    _ => 0,
                };
                Segment { step: Step { args, cwd: cwd.clone() }, hold }
            })
            .collect();
        let raw_out = if alpha { "rgba64le" } else { "rgb48le" };
        let mut args: Vec<String> =
            ["-f", "rawvideo", "-pix_fmt", raw_out, "-s", &format!("{fw}x{fh}")].map(String::from).to_vec();
        args.extend(["-framerate".into(), rate_text(src.fps), "-i".into(), "-".into()]);
        args.extend(["-map", "0:v", "-an"].map(String::from));
        // Burnt in here, where `n` counts the movie's frames, held ones too.
        let tail: Vec<String> = burned.iter().chain(&encode).cloned().collect();
        if !tail.is_empty() {
            args.extend(["-vf".into(), tail.join(",")]);
        }
        args.extend(codec_args);
        args.extend(out_opts);
        let first = src.numbers.first().copied();
        if frames_out {
            args.extend(["-start_number".into(), first.unwrap_or(config.tasks.start_frame).to_string()]);
        }
        args.push(OUT.into());
        // Held frames count too.
        let frames = match (first, src.numbers.last()) {
            (Some(a), Some(b)) if !frames_out => b - a + 1,
            _ => src.frames,
        };
        let encode = Step { args, cwd: if burned.is_empty() { None } else { cwd.clone() } };
        (Run::Piped { decode, encode, w: fw, h: fh, pix }, frames)
    } else {
        // One step; frames out of a gappy sequence, one per run.
        let runs: Vec<Option<(u64, u64)>> = match &src.runs {
            Some(r) => r.iter().map(|&r| Some(r)).collect(),
            None => vec![None],
        };
        let chain = picture.iter().chain(&burned).chain(&encode).cloned().collect::<Vec<_>>().join(",");
        let steps = runs
            .into_iter()
            .map(|run| {
                let mut args = src.input(run);
                args.extend(["-map".into(), "0:v:0".into()]);
                if sound {
                    args.extend(["-map".into(), "0:a?".into()]);
                    args.extend(codec.audio.iter().map(|s| s.to_string()));
                } else {
                    args.push("-an".into());
                }
                if !chain.is_empty() {
                    args.extend(["-vf".into(), chain.clone()]);
                }
                args.extend(codec_args.iter().cloned());
                args.extend(out_opts.iter().cloned());
                if frames_out {
                    let start = run.map_or(config.tasks.start_frame, |r| r.0);
                    args.extend(["-start_number".into(), start.to_string()]);
                }
                args.push(OUT.into());
                Step { args, cwd: cwd.clone() }
            })
            .collect();
        (Run::Direct(steps), src.frames)
    };
    // Frames piped out of a gappy sequence come out one after another:
    // they get their own numbers back at the end.
    let kind = match kind {
        Output::Frames { prefix, pad, ext, .. } if piped && gaps => {
            Output::Frames { prefix, pad, ext, renumber: src.numbers.clone() }
        }
        k => k,
    };
    Ok(Job {
        name,
        task: format!("{} · {}{}", preset.label, codec.label, if burn.is_some() { " + burn-in" } else { "" }),
        source: src.text,
        output,
        kind,
        frames,
        run,
        replace: preset.keep_name,
    })
}

/// What a burn-in's tokens stand for, for `src`.
fn vars(
    src: &Source,
    target: &Target,
    colour: &Colour,
    codec: &Codec,
    config: &Config,
) -> Result<Vars, String> {
    let find = |key: &str, pattern: &str| -> Result<String, String> {
        let re = regex::Regex::new(pattern).map_err(|e| format!("[tasks] {key}: {e}"))?;
        Ok(re
            .captures(&src.base)
            .and_then(|c| c.get(1).or_else(|| c.get(0)))
            .map(|m| m.as_str().to_owned())
            .unwrap_or_default())
    };
    let (first, last) = match (src.numbers.first(), src.numbers.last()) {
        (Some(&a), Some(&b)) => (a, b),
        _ => (config.tasks.start_frame, config.tasks.start_frame + src.frames.max(1) - 1),
    };
    let rate = (src.fps.round() as u64).max(1);
    // The timecode the movie starts at.
    let tc_start = src.timecode.as_deref().and_then(|tc| timecode_frames(tc, rate)).unwrap_or(0);
    let fps = if (src.fps - src.fps.round()).abs() < 0.001 {
        format!("{}", src.fps.round())
    } else {
        format!("{:.3}", src.fps)
    };
    Ok(Vars {
        name: src.base.clone(),
        file: target.display_name(),
        shot: find("shot_pattern", &config.tasks.shot_pattern)?,
        version: find("version_pattern", &config.tasks.version_pattern)?,
        range: format!("{first}-{last}"),
        fps,
        res: format!("{}×{}", src.w, src.h),
        colour: match colour {
            Colour::Linear(space, view) | Colour::Cube(_, space, view) => {
                format!("{} → {}", space.label(), view.label())
            }
            Colour::Stored => "as stored".into(),
        },
        codec: codec.label.into(),
        first,
        tc_start,
        rate,
    })
}

/// `HH:MM:SS:FF` (or `;FF`, counted as non-drop) as frames at `rate`.
fn timecode_frames(tc: &str, rate: u64) -> Option<u64> {
    let p: Vec<u64> = tc.split([':', ';', '.']).map(|n| n.trim().parse().ok()).collect::<Option<_>>()?;
    let [h, m, s, f] = p[..] else { return None };
    Some(((h * 60 + m) * 60 + s) * rate + f)
}

/// `job`'s output is there already and newer than everything it's made
/// from (each frame of a sequence): a run with `keep_name` skips it.
pub fn up_to_date(target: &Target, job: &Job) -> bool {
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let Some(made) = modified(&job.output) else { return false };
    let newest = match target {
        Target::Path(p) => modified(p),
        Target::Sequence { dir, .. } => {
            target.frames().ok().and_then(|f| f.iter().filter_map(|(_, n)| modified(&dir.join(n))).max())
        }
    };
    newest.is_some_and(|n| made >= n)
}

/// The most items a run on folders takes.
pub const MOST: usize = 2000;

/// Folders the expansion never goes into: what the tasks make.
fn made_here(name: &str, config: &Config) -> bool {
    PRESETS.iter().any(|p| p.folder == name)
        || recipe::listed(config).iter().any(|r| recipe::folder(r) == name)
}

/// The items a run of task `id` (built in or a recipe) takes: `targets`,
/// each folder swapped for what's in it, all the way down, that the task
/// takes, in name order. Hidden folders, links and the tasks' own output
/// folders (`Proxy`, `_transcodes`, a recipe's...) are left out.
pub fn targets_for(targets: Vec<Target>, id: &str, config: &Config) -> Result<Vec<Target>, String> {
    let made = |name: &str| made_here(name, config);
    match recipe::find(config, id) {
        Some(r) => {
            let r = r?;
            expand_with(targets, &made, &|t| recipe::takes(r, t), MOST)
        }
        None => expand_with(targets, &made, &takes(preset(id)), MOST),
    }
}

/// What indexing or transcribing found in the folders it was given.
#[derive(Debug, Default)]
pub struct Media {
    pub items: Vec<Target>,
    /// There, but left out by `[ai] exclude`.
    pub excluded: Vec<Target>,
    /// Every folder read that has something in it: an empty one may be a
    /// share that's down.
    pub folders: Vec<PathBuf>,
    /// Folders that couldn't be, and why.
    pub unread: Vec<(PathBuf, String)>,
}

/// The pictures, videos and image sequences in `targets`, at most `most` of
/// them: what indexing for search looks at. Folders are walked as
/// `targets_for` does, but for what `[ai] exclude` leaves out; a link to a
/// file counts as one, and a folder that can't be read doesn't stop it.
pub fn media_in(targets: &[Target], most: usize, config: &Config) -> Result<Media, String> {
    look_in(targets, most, config, &|t| match t {
        Target::Sequence { ext, .. } => matches!(class_of(ext), MediaClass::Video | MediaClass::Image),
        Target::Path(p) => matches!(class_at(p), MediaClass::Video | MediaClass::Image),
    })
}

/// The videos and sound files in `targets`, as `media_in` looks for them:
/// what transcribing looks at.
pub fn sound_in(targets: &[Target], most: usize, config: &Config) -> Result<Media, String> {
    look_in(targets, most, config, &|t| match t {
        Target::Sequence { .. } => false,
        Target::Path(p) => matches!(class_at(p), MediaClass::Video | MediaClass::Audio),
    })
}

fn class_of(ext: &str) -> MediaClass {
    media_class(&ext.to_lowercase())
}

fn class_at(p: &Path) -> MediaClass {
    p.extension().map_or(MediaClass::Other, |e| class_of(&e.to_string_lossy()))
}

fn look_in(
    targets: &[Target],
    most: usize,
    config: &Config,
    takes: &dyn Fn(&Target) -> bool,
) -> Result<Media, String> {
    let names = Names::here(&config.server);
    let left_out = Excludes::new(&config.ai.exclude, &names);
    let mut all = Media::default();
    for t in targets {
        // Each is its own root: what's picked is never excluded itself.
        let root = names.canonical(&t.colour_key());
        let excluded = RefCell::new(Vec::new());
        let skip = |dir: &Path| {
            let name = dir.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
            made_here(&name, config) || left_out.skips(&format!("{}/", names.canonical(dir)), &root)
        };
        let keep = |t: &Target| {
            if !takes(t) {
                return false;
            }
            let out = left_out.skips(&names.canonical(&t.colour_key()), &root);
            if out {
                excluded.borrow_mut().push(t.clone());
            }
            !out
        };
        let mut w = Walk { skip: &skip, keep: &keep, most, lenient: true, found: std::mem::take(&mut all) };
        w.expand(t.clone())?;
        all = w.found;
        all.excluded.extend(excluded.into_inner());
    }
    Ok(all)
}

/// What `keep` keeps in `targets` (folders walked as `targets_for` does),
/// at most `most`: what FUK's tasks look at.
pub fn kept_in(
    targets: Vec<Target>,
    most: usize,
    config: &Config,
    keep: &dyn Fn(&Target) -> bool,
) -> Result<Vec<Target>, String> {
    let made = |name: &str| made_here(name, config);
    expand_with(targets, &made, keep, most)
}

/// What `preset` takes from a folder: sequences and videos, and pictures
/// for one that takes stills.
fn takes(preset: Option<&Preset>) -> impl Fn(&Target) -> bool {
    let stills = preset.is_some_and(|p| p.stills);
    move |t| match t {
        Target::Sequence { .. } => true,
        Target::Path(p) => {
            let class =
                media_class(&p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default());
            class == MediaClass::Video || (stills && class == MediaClass::Image)
        }
    }
}

/// `targets`, each folder swapped for what's in it that `keep` keeps, not
/// going into folders `skip` names.
fn expand_with(
    targets: Vec<Target>,
    skip: &dyn Fn(&str) -> bool,
    keep: &dyn Fn(&Target) -> bool,
    most: usize,
) -> Result<Vec<Target>, String> {
    let skip = |dir: &Path| dir.file_name().is_some_and(|n| skip(&n.to_string_lossy()));
    let mut w = Walk { skip: &skip, keep, most, lenient: false, found: Media::default() };
    for t in targets {
        w.expand(t)?;
    }
    Ok(w.found.items)
}

/// Folders swapped for what's in them, all the way down.
struct Walk<'a> {
    skip: &'a dyn Fn(&Path) -> bool,
    keep: &'a dyn Fn(&Target) -> bool,
    most: usize,
    /// A folder further down that can't be read is noted, not the end of
    /// it; and links to files count.
    lenient: bool,
    found: Media,
}

impl Walk<'_> {
    fn expand(&mut self, t: Target) -> Result<(), String> {
        match &t {
            Target::Path(p) if std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()) => self.walk(p, true),
            _ => self.push(t),
        }
    }

    fn push(&mut self, t: Target) -> Result<(), String> {
        self.found.items.push(t);
        match self.found.items.len() > self.most {
            true => Err(format!("More than {} items: pick fewer folders, or ones further down", self.most)),
            false => Ok(()),
        }
    }

    fn walk(&mut self, dir: &Path, picked: bool) -> Result<(), String> {
        use crate::item::ItemKind;
        let mut items = match self.read(dir) {
            Ok(items) => items,
            Err(e) if self.lenient && !picked => {
                self.found.unread.push((dir.to_path_buf(), e.to_string()));
                return Ok(());
            }
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        };
        if !items.is_empty() {
            self.found.folders.push(dir.to_path_buf());
        }
        items.sort_by(|a, b| a.name.cmp(&b.name));
        for item in items {
            if item.hidden {
                continue;
            }
            let t = match item.kind {
                ItemKind::Dir => {
                    if !(self.skip)(&item.path) {
                        self.walk(&item.path, false)?;
                    }
                    continue;
                }
                ItemKind::Sequence(s) => {
                    Target::Sequence { dir: s.dir, prefix: s.prefix, padding: s.padding, ext: s.ext }
                }
                ItemKind::File => Target::Path(item.path),
            };
            if (self.keep)(&t) {
                self.push(t)?;
            }
        }
        Ok(())
    }

    fn read(&self, dir: &Path) -> std::io::Result<Vec<crate::item::Item>> {
        use crate::group::{EntryFlags, Grouper};
        let mut g = Grouper::new(dir);
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let (name, lossy) = match entry.file_name().into_string() {
                Ok(n) => (n, false),
                Err(n) => (n.to_string_lossy().into_owned(), true),
            };
            let Ok(kind) = entry.file_type() else { continue };
            let flags = EntryFlags { lossy, os_hidden: false };
            // Links to folders aren't followed: one to a folder above would
            // never end.
            let linked = || {
                self.lenient
                    && kind.is_symlink()
                    && std::fs::metadata(entry.path()).is_ok_and(|m| m.is_file())
            };
            if kind.is_dir() {
                g.push_dir(name, entry.path(), flags);
            } else if kind.is_file() || linked() {
                g.push_file(name, entry.path(), flags);
            }
        }
        Ok(g.items())
    }
}

/// An item as ffmpeg reads it.
pub(super) struct Source {
    /// A video's or a still's input options, through `-i`; a sequence's
    /// are made per run of frames (`input`).
    pub(super) input: Vec<String>,
    /// A sequence: its rate, folder pattern and layer, for `input`.
    pub(super) seq: Option<(String, String, Option<String>)>,
    /// A sequence's runs of frames without a gap, first to last.
    pub(super) runs: Option<Vec<(u64, u64)>>,
    /// A sequence's frame numbers.
    pub(super) numbers: Vec<u64>,
    /// The file its metadata and colour come from (a sequence's first frame).
    pub(super) first: PathBuf,
    /// How the UI and job list name it.
    pub(super) text: String,
    /// The output name's start: `plate` for `plate.####.exr`.
    pub(super) base: String,
    /// Frames out are named with this: a sequence's own prefix (`plate.`).
    pub(super) prefix: String,
    pub(super) pad: usize,
    pub(super) fps: f64,
    pub(super) frames: u64,
    pub(super) w: u32,
    pub(super) h: u32,
    /// Scene-linear float pictures (EXR, HDR).
    pub(super) linear: bool,
    pub(super) alpha: bool,
    pub(super) audio: bool,
    pub(super) still: bool,
    pub(super) timecode: Option<String>,
}

impl Source {
    /// ffmpeg's input options for the run `a..=b` of a sequence (and how
    /// many frames to take); a video's or still's own.
    fn input(&self, run: Option<(u64, u64)>) -> Vec<String> {
        match (&self.seq, run) {
            (Some((rate, pattern, layer)), Some((a, b))) => {
                let mut args = vec!["-framerate".into(), rate.clone(), "-start_number".into(), a.to_string()];
                if let Some(l) = layer {
                    args.extend(["-layer".into(), l.clone()]);
                }
                args.extend(["-f".into(), "image2".into(), "-i".into(), pattern.clone()]);
                args.extend(["-frames:v".into(), (b - a + 1).to_string()]);
                args
            }
            _ => self.input.clone(),
        }
    }

    pub(super) fn of(target: &Target, thumbs: &Thumbnailer, stills: bool) -> Result<Source, String> {
        let name = target.display_name();
        match target {
            Target::Path(p) => {
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or(name.clone());
                let class = media_class(ext);
                if class == MediaClass::Image && stills {
                    let meta = thumbs.meta(p);
                    let (w, h) = meta.dimensions().ok_or_else(|| {
                        meta.error.clone().unwrap_or_else(|| format!("{name}: can't read its size"))
                    })?;
                    let layer = thumbs.exr_layer(p);
                    let mut input = Vec::new();
                    if let Some(l) = &layer {
                        input.extend(["-layer".into(), l.clone()]);
                    }
                    input.extend(["-i".into(), p.to_string_lossy().into_owned()]);
                    return Ok(Source {
                        input,
                        seq: None,
                        runs: None,
                        numbers: Vec::new(),
                        first: p.clone(),
                        text: p.to_string_lossy().into_owned(),
                        base: stem.clone(),
                        prefix: format!("{stem}."),
                        pad: 4,
                        fps: 24.0,
                        frames: 1,
                        w,
                        h,
                        linear: route(ext) == Some(Route::Linear),
                        alpha: has_alpha(&meta, layer.as_deref()),
                        audio: false,
                        still: true,
                        timecode: None,
                    });
                }
                if class != MediaClass::Video {
                    let what = if stills {
                        "videos, image sequences and pictures"
                    } else {
                        "videos and image sequences"
                    };
                    return Err(format!("{name}: this task takes {what}"));
                }
                let meta = thumbs.meta(p);
                let Format::Video(v) = &meta.format else {
                    return Err(meta.error.unwrap_or_else(|| format!("{name}: can't read it as a video")));
                };
                let stream = v.video.as_ref().ok_or_else(|| format!("{name}: no picture in it"))?;
                let fps = stream.fps.filter(|f| f.is_finite() && *f > 0.0).unwrap_or(24.0);
                let frames =
                    stream.frames.or_else(|| v.duration.map(|d| (d * fps).round() as u64)).unwrap_or(0);
                Ok(Source {
                    input: vec!["-i".into(), p.to_string_lossy().into_owned()],
                    seq: None,
                    runs: None,
                    numbers: Vec::new(),
                    first: p.clone(),
                    text: p.to_string_lossy().into_owned(),
                    base: stem.clone(),
                    prefix: format!("{stem}."),
                    pad: 4,
                    fps,
                    frames,
                    w: stream.width,
                    h: stream.height,
                    linear: false,
                    alpha: stream.pix_fmt.as_deref().is_some_and(pix_has_alpha),
                    audio: !v.audio.is_empty(),
                    still: false,
                    timecode: v.timecode.clone().filter(|t| !t.is_empty()),
                })
            }
            Target::Sequence { dir, prefix, padding, ext } => {
                let frames = target.frames()?;
                let numbers: Vec<u64> = frames.iter().map(|f| f.0).collect();
                let runs = runs_of(&numbers);
                let Some(a) = frames.first() else {
                    return Err(format!("{name}: no frames left"));
                };
                let first_file = dir.join(&a.1);
                let meta = thumbs.meta(&first_file);
                let (w, h) = meta.dimensions().ok_or_else(|| {
                    meta.error.clone().unwrap_or_else(|| format!("{name}: can't read its size"))
                })?;
                let fps = sequence_fps(&meta);
                let layer = thumbs.exr_layer(&first_file);
                let digits = if *padding > 1 { format!("%0{padding}d") } else { "%d".into() };
                let pattern =
                    dir.join(format!("{}{digits}.{}", prefix.replace('%', "%%"), ext.replace('%', "%%")));
                let base = prefix.trim_end_matches(['.', '_', '-', ' ']);
                Ok(Source {
                    input: Vec::new(),
                    alpha: has_alpha(&meta, layer.as_deref()),
                    seq: Some((rate_text(fps), pattern.to_string_lossy().into_owned(), layer)),
                    timecode: Some(timecode(a.0, fps)),
                    runs: Some(runs),
                    numbers,
                    first: first_file,
                    text: dir.join(&name).to_string_lossy().into_owned(),
                    base: if base.is_empty() { "sequence".into() } else { base.into() },
                    prefix: prefix.clone(),
                    pad: (*padding).max(1),
                    fps,
                    frames: frames.len() as u64,
                    w,
                    h,
                    linear: route(ext) == Some(Route::Linear),
                    audio: false,
                    still: false,
                })
            }
        }
    }
}

/// Runs of consecutive numbers: `[1, 2, 3, 5, 6]` → `[(1, 3), (5, 6)]`.
pub fn runs_of(numbers: &[u64]) -> Vec<(u64, u64)> {
    let mut runs: Vec<(u64, u64)> = Vec::new();
    for &n in numbers {
        match runs.last_mut() {
            Some(r) if n == r.1 + 1 => r.1 = n,
            _ => runs.push((n, n)),
        }
    }
    runs
}

/// The timecode in a frame's header (EXR, DPX).
fn header_timecode(meta: &Meta) -> Option<String> {
    match &meta.format {
        Format::Exr(e) => e.parts.iter().find_map(|p| p.timecode.clone()),
        Format::Dpx(d) => d.timecode.clone(),
        _ => None,
    }
    .filter(|t| timecode_frames(t, 24).is_some())
}

/// Frame `frame` as timecode, counting at `fps` rounded (non-drop: 23.976
/// counts as 24, as editors do).
pub fn timecode(frame: u64, fps: f64) -> String {
    let base = (fps.round() as u64).max(1);
    let (ff, secs) = (frame % base, frame / base);
    format!("{:02}:{:02}:{:02}:{ff:02}", (secs / 3600) % 24, (secs / 60) % 60, secs % 60)
}

/// An ffmpeg pixel format with an alpha plane.
fn pix_has_alpha(pix: &str) -> bool {
    let p = pix.to_ascii_lowercase();
    ["yuva", "rgba", "bgra", "argb", "abgr", "gbrap", "ya"].iter().any(|a| p.starts_with(a))
}

/// The picture has an alpha channel (in `layer`, for an EXR of layers).
fn has_alpha(meta: &Meta, layer: Option<&str>) -> bool {
    match &meta.format {
        Format::Exr(e) => {
            let want = layer.map_or_else(|| "A".to_owned(), |l| format!("{l}.A"));
            e.parts.first().is_some_and(|p| p.channels.iter().any(|c| c.name == want))
        }
        Format::Dpx(d) => d.elements.iter().any(|e| e.descriptor.contains("RGBA")),
        Format::Image(i) => i.color.contains("RGBA") || i.color.contains("alpha") || pix_has_alpha(&i.color),
        Format::Video(v) => v.video.as_ref().and_then(|s| s.pix_fmt.as_deref()).is_some_and(pix_has_alpha),
        Format::Unknown => false,
    }
}

/// A sequence's rate from its first frame's header, else 24.
fn sequence_fps(meta: &Meta) -> f64 {
    let fps = match &meta.format {
        Format::Exr(e) => e.parts.first().and_then(|p| p.fps),
        Format::Dpx(d) => d.fps.map(f64::from),
        _ => None,
    };
    // Below 1 it's not a rate (metadata cached when a DPX's pixels were read as one).
    fps.filter(|f| f.is_finite() && *f >= 1.0).unwrap_or(24.0)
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
        // The picture's stream: a movie with timecode has a data one too.
        let select = if entries.starts_with("stream") { ["-select_streams", "v:0"] } else { ["-v", "error"] };
        cmd.args(select).args(["-count_frames", "-show_entries", entries, "-of", "csv=p=0"]).arg(file);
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

    fn spec(preset: &str, codec: Option<&str>, shown: bool) -> Spec {
        Spec {
            preset: preset.into(),
            codec: codec.map(String::from),
            shown,
            size: Size::Original,
            place: Place::Beside("_transcodes".into()),
            burn: None,
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut n: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        n.sort();
        n
    }

    #[test]
    fn every_codec_is_in_a_preset_and_every_preset_codec_exists() {
        for p in PRESETS {
            for c in p.codecs {
                assert!(codec(c).is_some(), "{} names {c}", p.id);
            }
        }
        for c in CODECS {
            assert!(PRESETS.iter().any(|p| p.codecs.contains(&c.id)), "{} is in no preset", c.id);
            assert!(!c.label.contains("ProRes") || c.label.ends_with("(ffmpeg)"), "say it's ffmpeg's ProRes");
        }
    }

    #[test]
    fn sizes_keep_the_shape() {
        assert_eq!(Size::Original.fit(4096, 2160, 2), ((4096, 2160), (4096, 2160)));
        assert_eq!(Size::Original.fit(161, 91, 2), ((160, 90), (160, 90)));
        assert_eq!(Size::Half.fit(4096, 2160, 2), ((2048, 1080), (2048, 1080)));
        assert_eq!(Size::Quarter.fit(4096, 2160, 1), ((1024, 540), (1024, 540)));
        assert_eq!(Size::Width(1280).fit(4096, 2160, 2), ((1280, 674), (1280, 674)));
        // Wider than 16:9: full width, bars above and below.
        assert_eq!(Size::Hd.fit(4096, 1716, 2), ((1920, 804), (1920, 1080)));
        // Narrower: full height, bars at the sides; small ones go up.
        assert_eq!(Size::Uhd.fit(1440, 1080, 4), ((2880, 2160), (3840, 2160)));
        assert_eq!(Size::from_name("width", Some(8)), Err("A width from 16 to 16384".into()));
        assert_eq!(Size::from_name("hd", None), Ok(Size::Hd));
    }

    #[test]
    fn rates_runs_and_timecodes() {
        assert_eq!(rate_text(23.976023), "24000/1001");
        assert_eq!(rate_text(29.97), "30000/1001");
        assert_eq!(rate_text(25.0), "25");
        assert_eq!(rate_text(12.5), "12.500000");
        assert_eq!(
            runs_of(&[1001, 1002, 1003, 1005, 1009, 1010]),
            vec![(1001, 1003), (1005, 1005), (1009, 1010)]
        );
        assert_eq!(timecode(1001, 24.0), "00:00:41:17");
        assert_eq!(timecode(86400, 23.976), "01:00:00:00");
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
        let job = plan(&seq, &spec("review", None, true), &t, &Config::default()).unwrap();
        assert!(matches!(job.run, Run::Piped { w: 160, h: 90, .. }), "{:?}", job.run);
        assert_eq!((job.frames, job.output.clone()), (6, shot.join("_transcodes/plate_review.mp4")));
        assert_eq!(job.task, "Review · H.264");
        let out = run(job, &t);
        assert_eq!(
            probe(
                &t,
                &out,
                "stream=codec_name,width,height,color_space,color_transfer,color_primaries,nb_read_frames"
            ),
            "h264,160,90,bt709,iec61966-2-1,bt709,6"
        );
        // Its first frame's timecode: 1001 at 24.
        assert_eq!(probe(&t, &out, "stream_tags=timecode"), "00:00:41:17");

        // As stored goes straight through ffmpeg; a second run gets its own name.
        let job = plan(&seq, &spec("review", None, false), &t, &Config::default()).unwrap();
        assert!(matches!(job.run, Run::Direct(_)));
        assert_eq!(run(job, &t), shot.join("_transcodes/plate_review (2).mp4"));
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_gappy_sequence_holds_frames_in_a_movie_and_keeps_its_numbers_as_frames() {
        let dir = temp("gaps");
        let t = thumbnailer(&dir);
        if t.tools.ffmpeg.is_none() {
            return;
        }
        make(
            &t,
            &["-f", "lavfi", "-i", "testsrc2=size=64x36:rate=24", "-frames:v", "8", "-start_number", "1001"],
            &dir.join("p.%04d.png"),
        );
        for f in [1003, 1004, 1007] {
            std::fs::remove_file(dir.join(format!("p.{f}.png"))).unwrap();
        }
        let seq = Target::Sequence { dir: dir.clone(), prefix: "p.".into(), padding: 4, ext: "png".into() };
        // A movie: 1001..=1008, the gaps held.
        let job = plan(&seq, &spec("editorial", Some("prores_lt"), false), &t, &Config::default()).unwrap();
        let Run::Piped { decode, pix: Pix::Rgb16 { alpha: false }, .. } = &job.run else {
            panic!("{:?}", job.run)
        };
        assert_eq!(decode.iter().map(|s| s.hold).collect::<Vec<_>>(), vec![2, 1, 0]);
        assert_eq!(job.frames, 8);
        let out = run(job, &t);
        assert_eq!(probe(&t, &out, "stream=codec_name,profile,nb_read_frames"), "prores,LT,8");

        // Frames: the five there are, under their own numbers.
        let job = plan(&seq, &spec("frames", Some("dpx10"), false), &t, &Config::default()).unwrap();
        assert!(matches!(&job.run, Run::Direct(steps) if steps.len() == 3));
        let out = run(job, &t);
        assert_eq!(out, dir.join("_transcodes/p_dpx"));
        assert_eq!(names(&out), ["p.1001.dpx", "p.1002.dpx", "p.1005.dpx", "p.1006.dpx", "p.1008.dpx"]);
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_gappy_exr_sequence_to_frames_through_the_view_is_renumbered() {
        let dir = temp("gapexr");
        let t = thumbnailer(&dir);
        if t.tools.ffmpeg.is_none() {
            return;
        }
        make(
            &t,
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=64x36:rate=24",
                "-frames:v",
                "5",
                "-start_number",
                "1",
                "-pix_fmt",
                "gbrpf32le",
            ],
            &dir.join("r_%d.exr"),
        );
        std::fs::remove_file(dir.join("r_3.exr")).unwrap();
        let seq = Target::Sequence { dir: dir.clone(), prefix: "r_".into(), padding: 1, ext: "exr".into() };
        let job = plan(&seq, &spec("frames", Some("png8"), true), &t, &Config::default()).unwrap();
        assert!(matches!(&job.kind, Output::Frames { renumber, .. } if renumber == &[1, 2, 4, 5]));
        let out = run(job, &t);
        assert_eq!(names(&out), ["r_1.png", "r_2.png", "r_4.png", "r_5.png"]);
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_video_becomes_prores_with_its_sound_and_timecode() {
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
                "-timecode",
                "01:00:00:00",
            ],
            &src,
        );
        let job =
            plan(&Target::Path(src.clone()), &spec("editorial", None, true), &t, &Config::default()).unwrap();
        assert!(matches!(&job.run, Run::Direct(s) if !s[0].args.iter().any(|a| a.contains("lut3d"))));
        let out = run(job, &t);
        assert_eq!(out, dir.join("_transcodes/ref_prores_hq.mov"));
        assert_eq!(probe(&t, &out, "stream=codec_name,profile,r_frame_rate"), "prores,HQ,24000/1001");
        assert!(probe(&t, &out, "format=nb_streams").parse::<u32>().unwrap() >= 2);
        let mut cmd = t.tools.ffprobe().unwrap();
        cmd.args(["-select_streams", "a:0", "-show_entries", "stream=codec_name", "-of", "csv=p=0"])
            .arg(&out);
        assert_eq!(
            String::from_utf8(tools::run(cmd, Duration::from_secs(30)).unwrap()).unwrap().trim(),
            "pcm_s24le"
        );
        assert!(probe(&t, &out, "stream_tags=timecode").contains("01:00:00:00"));

        // Movie to frames: numbered from 1001, half size.
        let mut s = spec("frames", Some("jpeg"), true);
        s.size = Size::Half;
        let out = run(plan(&Target::Path(src), &s, &t, &Config::default()).unwrap(), &t);
        assert_eq!(out, dir.join("_transcodes/ref_jpg"));
        let n = names(&out);
        assert_eq!((n.first().unwrap().as_str(), n.len()), ("ref.1001.jpg", 24));
        assert_eq!(image::image_dimensions(out.join("ref.1001.jpg")).unwrap(), (160, 90));
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn alpha_is_kept_where_the_codec_can() {
        let dir = temp("alpha");
        let t = thumbnailer(&dir);
        if t.tools.ffmpeg.is_none() {
            return;
        }
        make(
            &t,
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=64x36:rate=24,format=gbrapf32le",
                "-frames:v",
                "3",
                "-start_number",
                "1001",
                "-pix_fmt",
                "gbrapf32le",
            ],
            &dir.join("fg.%04d.exr"),
        );
        let seq = Target::Sequence { dir: dir.clone(), prefix: "fg.".into(), padding: 4, ext: "exr".into() };
        let job = plan(&seq, &spec("master", None, true), &t, &Config::default()).unwrap();
        assert!(matches!(job.run, Run::Piped { pix: Pix::Display { alpha: true, .. }, .. }));
        let out = run(job, &t);
        // ffmpeg's decoder says 12-bit for any 4444: the alpha plane is the point.
        assert!(probe(&t, &out, "stream=codec_name,pix_fmt").starts_with("prores,yuva444p"));
        // H.264 has none: dropped.
        let job = plan(&seq, &spec("review", None, true), &t, &Config::default()).unwrap();
        assert!(matches!(job.run, Run::Piped { pix: Pix::Display { alpha: false, .. }, .. }));
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn hd_fits_and_pads() {
        let dir = temp("hd");
        let t = thumbnailer(&dir);
        if t.tools.ffmpeg.is_none() {
            return;
        }
        let src = dir.join("scope.mov");
        make(
            &t,
            &["-f", "lavfi", "-i", "color=c=white:size=480x200:rate=24", "-frames:v", "2", "-c:v", "mjpeg"],
            &src,
        );
        let mut s = spec("review", Some("h265"), false);
        s.size = Size::Hd;
        let out = run(plan(&Target::Path(src), &s, &t, &Config::default()).unwrap(), &t);
        assert_eq!(probe(&t, &out, "stream=codec_name,width,height"), "hevc,1920,1080");
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_still_converts_to_one_file() {
        let dir = temp("still");
        let t = thumbnailer(&dir);
        if t.tools.ffmpeg.is_none() {
            return;
        }
        make(
            &t,
            &["-f", "lavfi", "-i", "testsrc2=size=96x54", "-frames:v", "1", "-pix_fmt", "gbrpf32le"],
            &dir.join("hdri.exr"),
        );
        let job = plan(
            &Target::Path(dir.join("hdri.exr")),
            &spec("frames", Some("tiff16"), true),
            &t,
            &Config::default(),
        )
        .unwrap();
        assert_eq!(job.kind, Output::File);
        let out = run(job, &t);
        assert_eq!(out, dir.join("_transcodes/hdri_tif.tif"));
        assert_eq!(image::image_dimensions(&out).unwrap(), (96, 54));
        // EXR out is always as stored.
        let job =
            plan(&Target::Path(dir.join("hdri.exr")), &spec("frames", None, true), &t, &Config::default())
                .unwrap();
        assert!(matches!(job.run, Run::Direct(_)));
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
        t.set_colour(&src, Some(Space::AcesCct)).unwrap();
        let job = plan(&Target::Path(src), &spec("review", None, true), &t, &Config::default()).unwrap();
        let Run::Direct(steps) = &job.run else { panic!("{:?}", job.run) };
        assert!(
            steps[0].args.iter().any(|a| a.contains("lut3d=file=luts/aces-1.0-sdr+acescct.cube")),
            "{steps:?}"
        );
        assert_eq!(steps[0].cwd.as_deref(), Some(dir.join(".cache").as_path()));
        let out = run(job, &t);
        assert_eq!(probe(&t, &out, "stream=nb_read_frames"), "3");
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refused_up_front() {
        let dir = temp("refuse");
        let t = thumbnailer(&dir);
        let seq = Target::Sequence { dir: dir.clone(), prefix: "p.".into(), padding: 4, ext: "exr".into() };
        let e = plan(&seq, &spec("review", None, true), &t, &Config::default()).unwrap_err();
        assert!(e.contains("no frames left"), "{e}");
        let e = plan(&Target::Path(dir.join("a.wav")), &spec("review", None, true), &t, &Config::default())
            .unwrap_err();
        assert!(e.contains("takes videos and image sequences"), "{e}");
        let e = plan(&Target::Path(dir.join("a.png")), &spec("review", None, true), &t, &Config::default())
            .unwrap_err();
        assert!(e.contains("takes videos and image sequences"), "{e}");
        let e = plan(&seq, &spec("nope", None, true), &t, &Config::default()).unwrap_err();
        assert!(e.contains("No task"), "{e}");
        let e = plan(&seq, &spec("review", Some("dpx10"), true), &t, &Config::default()).unwrap_err();
        assert!(e.contains("has no codec"), "{e}");
        // Windows won't delete the cache while it's open.
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_proxy_keeps_the_name_is_skipped_when_fresh_and_replaced_when_stale() {
        let dir = temp("proxy");
        let t = thumbnailer(&dir);
        if t.tools.ffmpeg.is_none() {
            return;
        }
        let src = dir.join("ref.mp4");
        make(&t, &["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=24", "-t", "1", "-c:v", "mjpeg"], &src);
        let proxy = Spec {
            preset: "proxy".into(),
            codec: None,
            shown: true,
            size: Size::from_name(preset("proxy").unwrap().size, None).unwrap(),
            place: Place::Beside("Proxy".into()),
            burn: None,
        };
        let target = Target::Path(src.clone());
        let job = plan(&target, &proxy, &t, &Config::default()).unwrap();
        assert!(job.replace && !up_to_date(&target, &job));
        assert_eq!(run(job, &t), dir.join("Proxy/ref.mov"));
        assert_eq!(
            probe(&t, &dir.join("Proxy/ref.mov"), "stream=codec_name,profile,width"),
            "prores,Proxy,160"
        );

        // Made since the source: skipped.
        let job = plan(&target, &proxy, &t, &Config::default()).unwrap();
        assert!(up_to_date(&target, &job));
        // Older than the source: made again under the same name.
        let old = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000);
        std::fs::File::options().write(true).open(&job.output).unwrap().set_modified(old).unwrap();
        assert!(!up_to_date(&target, &job));
        assert_eq!(run(job, &t), dir.join("Proxy/ref.mov"));
        assert_eq!(names(&dir.join("Proxy")), ["ref.mov"]);
        let made = std::fs::metadata(dir.join("Proxy/ref.mov")).unwrap().modified().unwrap();
        assert!(made > old);

        // A sequence's: newer than its newest frame.
        let seq_dir = dir.join("plates");
        std::fs::create_dir(&seq_dir).unwrap();
        make(
            &t,
            &["-f", "lavfi", "-i", "testsrc2=size=64x36:rate=24", "-frames:v", "3", "-start_number", "1001"],
            &seq_dir.join("bg.%04d.png"),
        );
        let seq =
            Target::Sequence { dir: seq_dir.clone(), prefix: "bg.".into(), padding: 4, ext: "png".into() };
        let job = plan(&seq, &proxy, &t, &Config::default()).unwrap();
        assert_eq!(job.output, seq_dir.join("Proxy/bg.[1001-1003].mov"), "as Resolve names it");
        let out = run(job, &t);
        assert_eq!(probe(&t, &out, "stream_tags=timecode"), "00:00:00:00", "not frame 1001's");
        let job = plan(&seq, &proxy, &t, &Config::default()).unwrap();
        assert!(up_to_date(&seq, &job));
        let later = std::time::SystemTime::now() + Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(seq_dir.join("bg.1002.png"))
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert!(!up_to_date(&seq, &job), "{} is older than a frame", out.display());
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// ffmpeg's DPX have no film or TV header: their pixels aren't a rate or a timecode.
    #[test]
    fn a_dpx_without_a_tv_header_makes_a_proxy_from_zero() {
        let dir = temp("proxydpx");
        let t = thumbnailer(&dir);
        if t.tools.ffmpeg.is_none() {
            return;
        }
        make(
            &t,
            &["-f", "lavfi", "-i", "testsrc2=size=64x36:rate=24", "-frames:v", "2", "-start_number", "1001"],
            &dir.join("bg.%04d.dpx"),
        );
        let Format::Dpx(d) = t.meta(&dir.join("bg.1001.dpx")).format else { panic!("not a DPX") };
        assert_eq!((d.timecode, d.fps), (None, None));
        let seq = Target::Sequence { dir: dir.clone(), prefix: "bg.".into(), padding: 4, ext: "dpx".into() };
        let spec = Spec {
            preset: "proxy".into(),
            codec: None,
            shown: true,
            size: Size::from_name("half", None).unwrap(),
            place: Place::Beside("Proxy".into()),
            burn: None,
        };
        let out = run(plan(&seq, &spec, &t, &Config::default()).unwrap(), &t);
        assert_eq!(out, dir.join("Proxy/bg.[1001-1002].mov"));
        assert_eq!(probe(&t, &out, "stream_tags=timecode"), "00:00:00:00");
        // H.264 for a sequence: a .mov too.
        let h264 = Spec { codec: Some("h264".into()), ..spec };
        let out = run(plan(&seq, &h264, &t, &Config::default()).unwrap(), &t);
        assert_eq!(out, dir.join("Proxy/bg.[1001-1002].mov"));
        assert_eq!(probe(&t, &out, "stream=codec_name"), "h264");
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Frames that carry a timecode: the proxy starts there, as Resolve reads it.
    #[test]
    fn a_sequences_proxy_takes_the_frames_own_timecode() {
        let dir = temp("proxytc");
        let t = thumbnailer(&dir);
        if t.tools.ffmpeg.is_none() {
            return;
        }
        make(
            &t,
            &["-f", "lavfi", "-i", "testsrc2=size=64x36:rate=24", "-frames:v", "2", "-start_number", "1001"],
            &dir.join("sh_%04d.dpx"),
        );
        for n in [1001, 1002] {
            let f = dir.join(format!("sh_{n}.dpx"));
            let mut b = std::fs::read(&f).unwrap();
            // ffmpeg writes no TV header (its pixels start at 1664): make room for one.
            assert_eq!(b[4..8], 1664u32.to_le_bytes());
            b.splice(1664..1664, [0; 2048 - 1664]);
            b[4..8].copy_from_slice(&2048u32.to_le_bytes());
            let size = (b.len() as u32).to_le_bytes();
            b[16..20].copy_from_slice(&size);
            b[1920..1924].copy_from_slice(&[(n - 1001) as u8, 0x30, 0x20, 0x10]);
            std::fs::write(&f, b).unwrap();
        }
        let seq = Target::Sequence { dir: dir.clone(), prefix: "sh_".into(), padding: 4, ext: "dpx".into() };
        let spec = Spec {
            preset: "proxy".into(),
            codec: None,
            shown: true,
            size: Size::from_name("half", None).unwrap(),
            place: Place::Beside("Proxy".into()),
            burn: None,
        };
        let out = run(plan(&seq, &spec, &t, &Config::default()).unwrap(), &t);
        assert_eq!(out, dir.join("Proxy/sh_[1001-1002].mov"));
        assert_eq!(probe(&t, &out, "stream_tags=timecode"), "10:20:30:00");
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn folders_expand_to_what_the_task_takes() {
        let dir = temp("expand");
        let touch = |p: &str| {
            let p = dir.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"x").unwrap();
        };
        for f in [
            "shot/plate.1001.exr",
            "shot/plate.1002.exr",
            "shot/ref.mov",
            "shot/still.jpg",
            "shot/notes.txt",
            "shot/comp/v2/out.0001.dpx",
            "shot/comp/v2/out.0002.dpx",
            "shot/Proxy/ref.mov",
            "shot/_transcodes/ref_review.mp4",
            "shot/_gifs/ref_chat.gif",
            "shot/mix.wav",
            "shot/.cache/x.mov",
            "a.mp4",
        ] {
            touch(f);
        }
        let shown = |ts: Vec<Target>| {
            ts.iter()
                .map(|t| {
                    let at = match t {
                        Target::Path(p) => p.parent().unwrap().to_path_buf(),
                        Target::Sequence { dir, .. } => dir.clone(),
                    };
                    format!(
                        "{}/{}",
                        at.strip_prefix(&dir).unwrap().to_string_lossy().replace('\\', "/"),
                        t.display_name()
                    )
                })
                .collect::<Vec<_>>()
        };
        let picked = vec![Target::Path(dir.join("shot")), Target::Path(dir.join("a.mp4"))];
        let config = Config::parse(
            "[[task]]\nname = \"GIF\"\nfolder = \"_gifs\"\n[[task]]\nname = \"Mono\"\ntypes = [\"wav\", \"exr\"]\n",
        )
        .unwrap();
        let expand = |id: &str| shown(targets_for(picked.clone(), id, &config).unwrap());
        assert_eq!(
            expand("proxy"),
            ["shot/comp/v2/out.####.dpx", "shot/plate.####.exr", "shot/ref.mov", "/a.mp4"]
        );
        assert_eq!(
            expand("frames"),
            ["shot/comp/v2/out.####.dpx", "shot/plate.####.exr", "shot/ref.mov", "shot/still.jpg", "/a.mp4"]
        );
        // A recipe: what its types take; its folder, like the built-in ones', left alone.
        assert_eq!(expand("recipe:Mono"), ["shot/mix.wav", "shot/plate.####.exr", "/a.mp4"]);
        assert_eq!(expand("recipe:GIF"), expand("proxy"));
        assert!(targets_for(picked.clone(), "recipe:Gone", &config).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn indexing_leaves_out_what_config_says() {
        let dir = temp("media");
        std::fs::create_dir_all(dir.join("p/share")).unwrap();
        for f in [
            "p/a.png",
            "p/preview.png",
            "p/clip.mov",
            "p/talk.wav",
            "p/cache/shot/generated.png",
            "p/cache/shot/preview.png",
            "p/Proxy/clip.mov",
            "p/data.0001.json",
            "p/data.0002.json",
        ] {
            let f = dir.join(f);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b"x").unwrap();
        }
        let names = |ts: &[Target]| ts.iter().map(Target::display_name).collect::<Vec<_>>();
        let look = |at: &str, config: &Config| media_in(&[Target::Path(dir.join(at))], 100, config).unwrap();
        let config = Config::default();
        let m = look("p", &config);
        assert_eq!(names(&m.items), ["a.png", "clip.mov"]);
        assert_eq!(names(&m.excluded), ["preview.png"]);
        assert_eq!(m.folders, [dir.join("p")], "nor cache, nor what's empty");
        // Picked itself, it is.
        assert_eq!(names(&look("p/cache", &config).items), ["generated.png"]);
        assert_eq!(names(&look("p/cache/shot/preview.png", &config).items), ["preview.png"]);
        let all = Config::parse("[ai]\nexclude = []").unwrap();
        assert_eq!(
            names(&look("p", &all).items),
            ["a.png", "generated.png", "preview.png", "clip.mov", "preview.png"]
        );
        let sound = sound_in(&[Target::Path(dir.join("p"))], 100, &config).unwrap();
        assert_eq!(names(&sound.items), ["clip.mov", "talk.wav"]);
        assert!(media_in(&[Target::Path(dir.join("p"))], 1, &config).is_err(), "too many");
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            symlink(dir.join("p/a.png"), dir.join("p/linked.png")).unwrap();
            symlink(dir.join("p"), dir.join("p/around")).unwrap();
            std::fs::create_dir(dir.join("p/shut")).unwrap();
            std::fs::set_permissions(dir.join("p/shut"), PermissionsExt::from_mode(0o000)).unwrap();
            let m = look("p", &config);
            assert_eq!(names(&m.items), ["a.png", "clip.mov", "linked.png"]);
            // (Root reads it all the same.)
            if std::fs::read_dir(dir.join("p/shut")).is_err() {
                assert_eq!(m.unread.len(), 1);
            }
            std::fs::set_permissions(dir.join("p/shut"), PermissionsExt::from_mode(0o755)).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The first frame of `file` as grey pixels, `w` wide.
    fn first_frame(t: &Thumbnailer, file: &Path) -> Vec<u8> {
        let mut cmd = t.tools.ffmpeg().unwrap();
        cmd.args(["-v", "error", "-i"]).arg(file).args([
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "gray",
            "-",
        ]);
        tools::run(cmd, Duration::from_secs(60)).unwrap()
    }

    #[test]
    fn burn_ins_go_on_movies_from_sequences_and_videos() {
        let dir = temp("burn");
        let t = thumbnailer(&dir);
        if t.tools.ffmpeg.is_none() {
            return;
        }
        // Flat grey, with a gap: the piped route.
        make(
            &t,
            &[
                "-f",
                "lavfi",
                "-i",
                "color=c=0x404040:size=320x180:rate=24",
                "-frames:v",
                "6",
                "-start_number",
                "1001",
            ],
            &dir.join("sh010_comp_v003.%04d.png"),
        );
        std::fs::remove_file(dir.join("sh010_comp_v003.1003.png")).unwrap();
        let seq = Target::Sequence {
            dir: dir.clone(),
            prefix: "sh010_comp_v003.".into(),
            padding: 4,
            ext: "png".into(),
        };
        let mut b = Burn { date: "2026-12-25".into(), project: "demo".into(), ..Burn::default() };
        b.slots[0] = "{shot} {version}".into();
        b.slots[5] = "{timecode} {frame}".into();
        let burnt = Spec { burn: Some(b.clone()), ..spec("review", None, false) };
        let job = plan(&seq, &burnt, &t, &Config::default()).unwrap();
        assert_eq!(job.task, "Review · H.264 + burn-in");
        let Run::Piped { encode, .. } = &job.run else { panic!("{:?}", job.run) };
        assert_eq!(encode.cwd.as_deref(), Some(dir.join(".cache").as_path()));
        assert!(encode.args.iter().any(|a| a.starts_with("drawtext=fontfile=fonts/")), "{encode:?}");
        let out = run(job, &t);
        assert_eq!(probe(&t, &out, "stream=nb_read_frames"), "6");
        let px = first_frame(&t, &out);
        let at = |x: usize, y: usize| px[y * 320 + x];
        assert!((4..60).any(|x| (4..14).any(|y| at(x, y) > 200)), "top left");
        assert!((200..316).any(|x| (164..176).any(|y| at(x, y) > 200)), "bottom right");
        assert!(at(160, 90).abs_diff(0x40) < 8, "the middle: {}", at(160, 90));

        let src = Source::of(&seq, &t, false).unwrap();
        let v = vars(&src, &seq, &Colour::Stored, codec("h264").unwrap(), &Config::default()).unwrap();
        assert_eq!(
            (v.shot.as_str(), v.version.as_str(), v.range.as_str(), v.fps.as_str(), v.res.as_str()),
            ("sh010", "v003", "1001-1006", "24", "320×180")
        );
        assert_eq!((v.first, v.tc_start, v.rate, v.colour.as_str()), (1001, 1001, 24, "as stored"));

        // A video, straight through: counted from its own timecode.
        let mov = dir.join("ref.mov");
        make(
            &t,
            &["-f", "lavfi", "-i", "color=c=0x404040:size=320x180:rate=25", "-t", "0.4", "-c:v", "mjpeg"],
            &mov,
        );
        let mut cmd = t.tools.ffmpeg().unwrap();
        let tagged = dir.join("tc.mov");
        cmd.args(["-v", "error", "-i"])
            .arg(&mov)
            .args(["-c", "copy", "-timecode", "10:00:00:12"])
            .arg(&tagged);
        tools::run(cmd, Duration::from_secs(60)).unwrap();
        let video = Target::Path(tagged.clone());
        let job =
            plan(&video, &Spec { burn: Some(b), ..spec("editorial", None, false) }, &t, &Config::default())
                .unwrap();
        let Run::Direct(steps) = &job.run else { panic!("{:?}", job.run) };
        assert!(steps[0].args.iter().any(|a| a.contains("drawtext")) && steps[0].cwd.is_some());
        let src = Source::of(&video, &t, false).unwrap();
        let v = vars(&src, &video, &Colour::Stored, codec("prores_hq").unwrap(), &Config::default()).unwrap();
        assert_eq!((v.first, v.tc_start, v.rate), (1001, (10 * 3600) * 25 + 12, 25));
        let out = run(job, &t);
        assert_eq!(probe(&t, &out, "stream=codec_name,nb_read_frames"), "prores,10");

        // Frames take none.
        let frames = Spec { burn: burnt.burn.clone(), ..spec("frames", Some("png16"), false) };
        assert_eq!(
            plan(&seq, &frames, &t, &Config::default()),
            Err("PNG 16-bit: burn-ins go on movies, not frames".into())
        );
        // An empty one is none at all.
        let empty = Spec { burn: Some(Burn::default()), ..spec("frames", Some("png16"), false) };
        assert!(plan(&seq, &empty, &t, &Config::default()).is_ok());
        assert_eq!(timecode_frames("01:00:00;02", 30), Some(108_002));
        assert_eq!(timecode_frames("bad", 24), None);
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
