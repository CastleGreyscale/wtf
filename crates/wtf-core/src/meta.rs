//! Metadata from file headers only: never pixel data, so inspecting a 200 MB
//! EXR over the network costs a few KB of reads. EXR and DPX headers are
//! parsed here (small, fixed formats, and it gets attributes no library
//! surfaces); common images go through the `image` crate's header readers;
//! video and anything else ffmpeg knows goes through ffprobe.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::item::{MediaClass, media_class};
use crate::tools::{self, Tools};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    pub size: u64,
    pub modified_ms: Option<i64>,
    pub format: Format,
    /// Why the header couldn't be read; size and date still are.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Format {
    #[default]
    Unknown,
    Exr(ExrInfo),
    Dpx(DpxInfo),
    Image(ImageInfo),
    Video(VideoInfo),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExrInfo {
    pub multipart: bool,
    pub deep: bool,
    pub parts: Vec<ExrPart>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExrPart {
    pub name: Option<String>,
    /// xMin, yMin, xMax, yMax (inclusive).
    pub data_window: [i32; 4],
    pub display_window: [i32; 4],
    pub compression: String,
    pub dwa_level: Option<f32>,
    pub channels: Vec<ExrChannel>,
    /// Tile size, for tiled parts.
    pub tiles: Option<(u32, u32)>,
    pub pixel_aspect: Option<f32>,
    /// red xy, green xy, blue xy, white xy.
    pub chromaticities: Option<[f32; 8]>,
    /// A colour space named in the header: FUK's `fuk/colorSpace` first,
    /// else `colorSpace` or OIIO's `oiio:ColorSpace` (see `color::detect`).
    #[serde(default)]
    pub color_space: Option<String>,
    pub fps: Option<f64>,
    pub timecode: Option<String>,
    pub views: Vec<String>,
    /// owner, software, comments, capDate... in header order.
    pub notes: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExrChannel {
    pub name: String,
    /// "half" | "float" | "uint"
    pub pixel: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DpxInfo {
    pub big_endian: bool,
    pub version: String,
    pub width: u32,
    pub height: u32,
    pub elements: Vec<DpxElement>,
    pub timecode: Option<String>,
    pub fps: Option<f32>,
    pub creator: Option<String>,
    pub project: Option<String>,
    pub input_device: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DpxElement {
    pub descriptor: String,
    pub transfer: String,
    pub colorimetric: String,
    pub bits: u8,
    pub packing: u16,
    pub rle: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ImageInfo {
    /// "PNG", "TIFF"...
    pub format: String,
    pub width: u32,
    pub height: u32,
    /// "RGBA, 8-bit", or ffprobe's pixel format.
    pub color: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VideoInfo {
    pub container: String,
    pub duration: Option<f64>,
    pub bit_rate: Option<u64>,
    pub timecode: Option<String>,
    pub video: Option<VideoStream>,
    pub audio: Vec<AudioStream>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VideoStream {
    pub codec: String,
    pub profile: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: Option<f64>,
    pub frames: Option<u64>,
    pub pix_fmt: Option<String>,
    /// primaries / transfer / matrix, as ffprobe names them.
    pub color: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioStream {
    pub codec: String,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    pub layout: Option<String>,
}

impl Meta {
    /// Width and height of the image (the display window for EXR).
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        match &self.format {
            Format::Exr(e) => e.parts.first().map(|p| box_size(p.display_window)),
            Format::Dpx(d) => Some((d.width, d.height)),
            Format::Image(i) => Some((i.width, i.height)),
            Format::Video(v) => v.video.as_ref().map(|s| (s.width, s.height)),
            Format::Unknown => None,
        }
    }
}

pub fn box_size([x0, y0, x1, y1]: [i32; 4]) -> (u32, u32) {
    ((x1 - x0 + 1).max(0) as u32, (y1 - y0 + 1).max(0) as u32)
}

/// Size and modification time, as the cache keys on them.
pub fn stat(path: &Path) -> std::io::Result<(u64, i64)> {
    let m = std::fs::metadata(path)?;
    let modified =
        m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as i64);
    Ok((m.len(), modified))
}

/// Read what the header holds. Errors land in `Meta::error`, never panic.
pub fn read(path: &Path, tools: &Tools) -> Meta {
    let mut meta = Meta::default();
    match stat(path) {
        Ok((size, modified_ns)) => {
            meta.size = size;
            meta.modified_ms = (modified_ns > 0).then_some(modified_ns / 1_000_000);
        }
        Err(e) => {
            meta.error = Some(e.to_string());
            return meta;
        }
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let result = match ext.as_str() {
        "exr" => open(path).and_then(|r| parse_exr(r).map(Format::Exr)),
        "dpx" => read_head(path, DPX_HEADER).and_then(|b| parse_dpx(&b).map(Format::Dpx)),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tga" | "tif" | "tiff" => {
            image_header(path).or_else(|e| if tools.ffprobe.is_some() { probe(path, tools) } else { Err(e) })
        }
        _ => match media_class(&ext) {
            MediaClass::Video | MediaClass::Image | MediaClass::Audio => probe(path, tools),
            _ => Ok(Format::Unknown),
        },
    };
    match result {
        Ok(f) => meta.format = f,
        Err(e) => meta.error = Some(e),
    }
    meta
}

fn open(path: &Path) -> Result<BufReader<File>, String> {
    File::open(path).map(|f| BufReader::with_capacity(16 << 10, f)).map_err(|e| e.to_string())
}

fn read_head(path: &Path, n: usize) -> Result<Vec<u8>, String> {
    let mut buf = Vec::with_capacity(n);
    File::open(path).and_then(|f| f.take(n as u64).read_to_end(&mut buf)).map_err(|e| e.to_string())?;
    Ok(buf)
}

// ── OpenEXR ─────────────────────────────────────────────────────────────

const EXR_MAGIC: [u8; 4] = [0x76, 0x2f, 0x31, 0x01];
/// No real header comes near this; it bounds the damage of a corrupt file.
const EXR_HEADER_MAX: usize = 4 << 20;
const EXR_NOTES: [&str; 6] = ["software", "owner", "comments", "capDate", "writer", "renderer"];

struct Bytes<R> {
    r: R,
    used: usize,
}

impl<R: Read> Bytes<R> {
    fn take(&mut self, n: usize) -> Result<Vec<u8>, String> {
        self.used += n;
        if self.used > EXR_HEADER_MAX {
            return Err("header too large".into());
        }
        let mut v = vec![0; n];
        self.r.read_exact(&mut v).map_err(|_| "header ended early".to_owned())?;
        Ok(v)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    /// A NUL-terminated name (attribute name, type, channel).
    fn cstr(&mut self) -> Result<String, String> {
        let mut s = Vec::new();
        loop {
            match self.u8()? {
                0 => return Ok(String::from_utf8_lossy(&s).into_owned()),
                c if s.len() < 256 => s.push(c),
                _ => return Err("bad attribute name".into()),
            }
        }
    }
}

fn le_i32(b: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn le_u32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn le_f32(b: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

pub fn parse_exr(r: impl Read) -> Result<ExrInfo, String> {
    let mut r = Bytes { r, used: 0 };
    let head = r.take(8)?;
    if head[..4] != EXR_MAGIC {
        return Err("not an OpenEXR file".into());
    }
    let flags = le_u32(&head, 4);
    let mut info = ExrInfo { multipart: flags & 0x1000 != 0, deep: flags & 0x800 != 0, parts: Vec::new() };
    let tiled = flags & 0x200 != 0;
    loop {
        let mut part = ExrPart::default();
        let mut attrs = 0;
        loop {
            let name = r.cstr()?;
            if name.is_empty() {
                break;
            }
            let ty = r.cstr()?;
            let size = le_i32(&r.take(4)?, 0);
            let size = usize::try_from(size).map_err(|_| "bad attribute size")?;
            let v = r.take(size)?;
            exr_attr(&mut part, &name, &ty, &v);
            attrs += 1;
        }
        // An empty header ends a multi-part file's list.
        if attrs == 0 {
            break;
        }
        if tiled && part.tiles.is_none() {
            part.tiles = Some((0, 0));
        }
        info.parts.push(part);
        if !info.multipart {
            break;
        }
    }
    if info.parts.is_empty() {
        return Err("no header".into());
    }
    Ok(info)
}

fn exr_attr(p: &mut ExrPart, name: &str, ty: &str, v: &[u8]) {
    let text = || String::from_utf8_lossy(v).trim_end_matches('\0').to_owned();
    match (name, ty) {
        ("channels", "chlist") => {
            let mut i = 0;
            while i < v.len() && v[i] != 0 {
                let end = v[i..].iter().position(|&c| c == 0).map_or(v.len(), |n| i + n);
                let name = String::from_utf8_lossy(&v[i..end]).into_owned();
                // name\0, pixel type i32, pLinear u8, 3 reserved, x/y sampling i32.
                if end + 17 > v.len() {
                    break;
                }
                let pixel = match le_i32(v, end + 1) {
                    0 => "uint",
                    1 => "half",
                    2 => "float",
                    _ => "?",
                };
                p.channels.push(ExrChannel { name, pixel: pixel.into() });
                i = end + 17;
            }
        }
        ("compression", "compression") if !v.is_empty() => {
            const NAMES: [&str; 12] = [
                "None", "RLE", "ZIPS", "ZIP", "PIZ", "PXR24", "B44", "B44A", "DWAA", "DWAB", "HTJ2K256",
                "HTJ2K32",
            ];
            p.compression =
                NAMES.get(usize::from(v[0])).map_or_else(|| format!("type {}", v[0]), |n| (*n).into());
        }
        ("dataWindow", "box2i") if v.len() >= 16 => {
            p.data_window = [le_i32(v, 0), le_i32(v, 4), le_i32(v, 8), le_i32(v, 12)];
        }
        ("displayWindow", "box2i") if v.len() >= 16 => {
            p.display_window = [le_i32(v, 0), le_i32(v, 4), le_i32(v, 8), le_i32(v, 12)];
        }
        ("pixelAspectRatio", "float") if v.len() >= 4 => p.pixel_aspect = Some(le_f32(v, 0)),
        ("dwaCompressionLevel", "float") if v.len() >= 4 => p.dwa_level = Some(le_f32(v, 0)),
        ("chromaticities", "chromaticities") if v.len() >= 32 => {
            p.chromaticities = Some(std::array::from_fn(|i| le_f32(v, i * 4)));
        }
        ("tiles", "tiledesc") if v.len() >= 8 => p.tiles = Some((le_u32(v, 0), le_u32(v, 4))),
        ("framesPerSecond", "rational") if v.len() >= 8 => {
            let (n, d) = (le_i32(v, 0), le_u32(v, 4));
            p.fps = (d != 0).then(|| f64::from(n) / f64::from(d));
        }
        ("timeCode", "timecode") if v.len() >= 4 => p.timecode = Some(exr_timecode(le_u32(v, 0))),
        ("name", "string") => p.name = Some(text()),
        ("fuk/colorSpace", "string") => p.color_space = Some(text()),
        ("colorSpace" | "oiio:ColorSpace", "string") if p.color_space.is_none() => {
            p.color_space = Some(text())
        }
        ("multiView", "stringvector") => {
            let mut i = 0;
            while i + 4 <= v.len() {
                let n = le_i32(v, i).max(0) as usize;
                let end = (i + 4 + n).min(v.len());
                p.views.push(String::from_utf8_lossy(&v[i + 4..end]).into_owned());
                i = end;
            }
        }
        (n, "string") if EXR_NOTES.contains(&n) => {
            let mut t = text();
            if t.len() > 300 {
                t.truncate(t.floor_char_boundary(300));
                t.push('…');
            }
            if !t.trim().is_empty() {
                p.notes.push((n.to_owned(), t));
            }
        }
        _ => {}
    }
}

/// SMPTE 12M as OpenEXR packs it: BCD digits plus the drop-frame flag.
fn exr_timecode(t: u32) -> String {
    let d = |shift: u32, bits: u32| (t >> shift) & ((1 << bits) - 1);
    let (h, m, s, f) =
        (d(28, 2) * 10 + d(24, 4), d(20, 3) * 10 + d(16, 4), d(12, 3) * 10 + d(8, 4), d(4, 2) * 10 + d(0, 4));
    let sep = if t & (1 << 6) != 0 { ';' } else { ':' };
    format!("{h:02}:{m:02}:{s:02}{sep}{f:02}")
}

/// Known primaries an EXR's chromaticities match, within rounding.
pub fn primaries_name(c: &[f32; 8]) -> Option<&'static str> {
    const KNOWN: [(&str, [f32; 8]); 5] = [
        ("Rec.709 / sRGB", [0.64, 0.33, 0.30, 0.60, 0.15, 0.06, 0.3127, 0.3290]),
        ("ACES AP0", [0.7347, 0.2653, 0.0, 1.0, 0.0001, -0.077, 0.32168, 0.33767]),
        ("ACES AP1", [0.713, 0.293, 0.165, 0.830, 0.128, 0.044, 0.32168, 0.33767]),
        ("Rec.2020", [0.708, 0.292, 0.170, 0.797, 0.131, 0.046, 0.3127, 0.3290]),
        ("P3-D65", [0.680, 0.320, 0.265, 0.690, 0.150, 0.060, 0.3127, 0.3290]),
    ];
    KNOWN.iter().find(|(_, k)| k.iter().zip(c).all(|(a, b)| (a - b).abs() < 0.002)).map(|(n, _)| *n)
}

// ── DPX (SMPTE 268M) ────────────────────────────────────────────────────

/// File + image + orientation + film + TV headers.
const DPX_HEADER: usize = 2048;

pub fn parse_dpx(b: &[u8]) -> Result<DpxInfo, String> {
    if b.len() < 1972 {
        return Err("not a DPX file (too short)".into());
    }
    let big_endian = match &b[0..4] {
        b"SDPX" => true,
        b"XPDS" => false,
        _ => return Err("not a DPX file".into()),
    };
    let u32_at = |at: usize| {
        let a: [u8; 4] = b[at..at + 4].try_into().unwrap();
        if big_endian { u32::from_be_bytes(a) } else { u32::from_le_bytes(a) }
    };
    let u16_at = |at: usize| {
        let a: [u8; 2] = b[at..at + 2].try_into().unwrap();
        if big_endian { u16::from_be_bytes(a) } else { u16::from_le_bytes(a) }
    };
    // Unset fields are all ones (and NaN for floats).
    // Where the picture starts. ffmpeg's start at 1664, with no film or TV
    // header: what's at their fields is pixels.
    let data = Some(u32_at(4) as usize).filter(|d| (1..2048).contains(d)).unwrap_or(2048);
    let set_u32 = |at: usize| Some(u32_at(at)).filter(|&v| at + 4 <= data && v != u32::MAX);
    let set_f32 = |at: usize| set_u32(at).map(f32::from_bits).filter(|v| v.is_finite() && *v > 0.0);
    let text = |at: usize, len: usize| {
        let raw = &b[at..at + len];
        let end = raw.iter().position(|&c| c == 0).unwrap_or(len);
        let s = String::from_utf8_lossy(&raw[..end]).trim().to_owned();
        (!s.is_empty() && !raw[..end].iter().all(|&c| c == 0xff)).then_some(s)
    };

    let count = (u16_at(770) as usize).clamp(1, 8);
    let elements = (0..count)
        .map(|i| {
            let e = 780 + i * 72;
            DpxElement {
                descriptor: dpx_descriptor(b[e + 20]),
                transfer: dpx_transfer(b[e + 21]),
                colorimetric: dpx_transfer(b[e + 22]),
                bits: b[e + 23],
                packing: u16_at(e + 24),
                rle: u16_at(e + 26) == 1,
            }
        })
        .collect();
    Ok(DpxInfo {
        big_endian,
        version: text(8, 8).unwrap_or_default(),
        width: u32_at(772),
        height: u32_at(776),
        elements,
        // BCD hh mm ss ff, one byte each: hex digits are the decimal ones.
        timecode: set_u32(1920).map(|t| {
            let [h, m, s, f] = t.to_be_bytes();
            format!("{h:02x}:{m:02x}:{s:02x}:{f:02x}")
        }),
        // The TV header's rate, else the film header's.
        fps: set_f32(1940).or_else(|| set_f32(1724)),
        creator: text(160, 100),
        project: text(260, 200),
        input_device: text(1556, 32),
    })
}

fn dpx_descriptor(d: u8) -> String {
    match d {
        0 => "User-defined",
        1 => "Red",
        2 => "Green",
        3 => "Blue",
        4 => "Alpha",
        6 => "Luma (Y)",
        7 => "Chroma (CbCr)",
        8 => "Depth (Z)",
        50 => "RGB",
        51 => "RGBA",
        52 => "ABGR",
        100 => "CbYCrY 4:2:2",
        101 => "CbYaCrYa 4:2:2:4",
        102 => "CbYCr 4:4:4",
        103 => "CbYCrA 4:4:4:4",
        n => return format!("code {n}"),
    }
    .into()
}

fn dpx_transfer(t: u8) -> String {
    match t {
        0 => "User-defined",
        1 => "Printing density",
        2 => "Linear",
        3 => "Logarithmic",
        4 => "Unspecified video",
        5 => "SMPTE 274M",
        6 => "Rec.709",
        7 => "Rec.601 (625)",
        8 => "Rec.601 (525)",
        9 => "NTSC",
        10 => "PAL",
        11 => "Z linear",
        12 => "Z homogeneous",
        13 => "SMPTE ADX",
        14 => "Rec.2020 NCL",
        15 => "Rec.2020 CL",
        16 => "IEC 61966-2-4",
        17 => "SMPTE 2084 (PQ)",
        18 => "ARIB STD-B67 (HLG)",
        n => return format!("code {n}"),
    }
    .into()
}

// ── Common images, through the image crate (header only) ───────────────

fn image_header(path: &Path) -> Result<Format, String> {
    use image::ImageDecoder;
    let reader = image::ImageReader::open(path).map_err(|e| e.to_string())?;
    let reader = reader.with_guessed_format().map_err(|e| e.to_string())?;
    let format = reader.format().map(|f| format!("{f:?}").to_uppercase()).unwrap_or_default();
    let decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let (width, height) = decoder.dimensions();
    Ok(Format::Image(ImageInfo { format, width, height, color: color_text(decoder.color_type()) }))
}

fn color_text(c: image::ColorType) -> String {
    use image::ColorType as C;
    let (layout, depth) = match c {
        C::L8 => ("Gray", "8-bit"),
        C::La8 => ("Gray + alpha", "8-bit"),
        C::Rgb8 => ("RGB", "8-bit"),
        C::Rgba8 => ("RGBA", "8-bit"),
        C::L16 => ("Gray", "16-bit"),
        C::La16 => ("Gray + alpha", "16-bit"),
        C::Rgb16 => ("RGB", "16-bit"),
        C::Rgba16 => ("RGBA", "16-bit"),
        C::Rgb32F => ("RGB", "32-bit float"),
        C::Rgba32F => ("RGBA", "32-bit float"),
        other => return format!("{other:?}"),
    };
    format!("{layout}, {depth}")
}

// ── ffprobe: video, and images ffmpeg reads that the rest don't ─────────

const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

fn probe(path: &Path, tools: &Tools) -> Result<Format, String> {
    let mut cmd = tools.ffprobe()?;
    cmd.args(["-show_format", "-show_streams", "-of", "json"]).arg(path);
    let out = tools::run(cmd, PROBE_TIMEOUT)?;
    let v: Value = serde_json::from_slice(&out).map_err(|e| format!("ffprobe: {e}"))?;
    Ok(parse_probe(&v))
}

/// ffprobe writes many numbers as strings; take either.
fn num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}

fn rate(v: &Value) -> Option<f64> {
    let (n, d) = v.as_str()?.split_once('/')?;
    let (n, d): (f64, f64) = (n.parse().ok()?, d.parse().ok()?);
    (n > 0.0 && d > 0.0).then_some(n / d)
}

fn string(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned).filter(|s| !s.is_empty() && s != "unknown")
}

pub fn parse_probe(v: &Value) -> Format {
    let streams = v["streams"].as_array().cloned().unwrap_or_default();
    let fmt = &v["format"];
    let video = streams.iter().find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1);

    // A still image: ffmpeg calls its demuxer image2 (or *_pipe).
    let format_name = fmt["format_name"].as_str().unwrap_or("");
    let still = format_name.contains("image2") || format_name.ends_with("_pipe");
    if still && let Some(s) = video {
        return Format::Image(ImageInfo {
            format: s["codec_name"].as_str().unwrap_or("").to_uppercase(),
            width: num(&s["width"]).unwrap_or(0.0) as u32,
            height: num(&s["height"]).unwrap_or(0.0) as u32,
            color: string(&s["pix_fmt"]).unwrap_or_default(),
        });
    }

    let timecode = std::iter::once(&fmt["tags"]["timecode"])
        .chain(streams.iter().map(|s| &s["tags"]["timecode"]))
        .find_map(string);
    Format::Video(VideoInfo {
        container: string(&fmt["format_long_name"])
            .or_else(|| string(&fmt["format_name"]))
            .unwrap_or_default(),
        duration: num(&fmt["duration"]),
        bit_rate: num(&fmt["bit_rate"]).map(|b| b as u64),
        timecode,
        video: video.map(|s| {
            let color = [&s["color_primaries"], &s["color_transfer"], &s["color_space"]]
                .map(|c| string(c).unwrap_or_else(|| "?".into()));
            VideoStream {
                codec: string(&s["codec_name"]).unwrap_or_default(),
                profile: string(&s["profile"]),
                width: num(&s["width"]).unwrap_or(0.0) as u32,
                height: num(&s["height"]).unwrap_or(0.0) as u32,
                fps: rate(&s["avg_frame_rate"]).or_else(|| rate(&s["r_frame_rate"])),
                frames: num(&s["nb_frames"]).map(|n| n as u64),
                pix_fmt: string(&s["pix_fmt"]),
                color: (color.iter().any(|c| c != "?")).then(|| color.join(" / ")),
            }
        }),
        audio: streams
            .iter()
            .filter(|s| s["codec_type"] == "audio")
            .map(|s| AudioStream {
                codec: string(&s["codec_name"]).unwrap_or_default(),
                sample_rate: num(&s["sample_rate"]).map(|r| r as u32),
                channels: num(&s["channels"]).map(|c| c as u32),
                layout: string(&s["channel_layout"]),
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn attr(out: &mut Vec<u8>, name: &str, ty: &str, v: &[u8]) {
        out.extend(name.as_bytes());
        out.push(0);
        out.extend(ty.as_bytes());
        out.push(0);
        out.extend((v.len() as i32).to_le_bytes());
        out.extend(v);
    }

    fn box2i(b: [i32; 4]) -> Vec<u8> {
        b.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn chlist(chs: &[(&str, i32)]) -> Vec<u8> {
        let mut v = Vec::new();
        for (n, t) in chs {
            v.extend(n.as_bytes());
            v.push(0);
            v.extend(t.to_le_bytes());
            v.extend([0, 0, 0, 0]);
            v.extend(1i32.to_le_bytes());
            v.extend(1i32.to_le_bytes());
        }
        v.push(0);
        v
    }

    fn exr_header(parts: &[Vec<(&str, &str, Vec<u8>)>]) -> Vec<u8> {
        let mut out = EXR_MAGIC.to_vec();
        let flags: u32 = 2 | if parts.len() > 1 { 0x1000 } else { 0 };
        out.extend(flags.to_le_bytes());
        for p in parts {
            for (n, t, v) in p {
                attr(&mut out, n, t, v);
            }
            out.push(0);
        }
        if parts.len() > 1 {
            out.push(0);
        }
        out.extend([0xAB; 64]); // offset table and pixels: never read
        out
    }

    #[test]
    fn exr_single_part() {
        // BCD 10:23:04:17, no drop-frame / colour-frame flags.
        let tc: u32 = 0x1023_0417;
        let mut fps = 24000i32.to_le_bytes().to_vec();
        fps.extend(1001u32.to_le_bytes());
        let chroma: Vec<u8> = [0.7347f32, 0.2653, 0.0, 1.0, 0.0001, -0.077, 0.32168, 0.33767]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let b = exr_header(&[vec![
            ("channels", "chlist", chlist(&[("A", 1), ("B", 1), ("G", 1), ("R", 1), ("depth.Z", 2)])),
            ("compression", "compression", vec![8]),
            ("dataWindow", "box2i", box2i([-64, -36, 1983, 1115])),
            ("displayWindow", "box2i", box2i([0, 0, 1919, 1079])),
            ("dwaCompressionLevel", "float", 45f32.to_le_bytes().to_vec()),
            ("chromaticities", "chromaticities", chroma),
            ("framesPerSecond", "rational", fps),
            ("timeCode", "timecode", [tc.to_le_bytes(), 0u32.to_le_bytes()].concat()),
            ("software", "string", b"Nuke 16.0v3".to_vec()),
            ("nuke/node_hash", "string", b"abc".to_vec()),
        ]]);
        let info = parse_exr(&b[..]).unwrap();
        assert!(!info.multipart);
        let p = &info.parts[0];
        assert_eq!(p.compression, "DWAA");
        assert_eq!(p.dwa_level, Some(45.0));
        assert_eq!(box_size(p.display_window), (1920, 1080));
        assert_eq!(box_size(p.data_window), (2048, 1152));
        assert_eq!(p.channels.len(), 5);
        assert_eq!((p.channels[4].name.as_str(), p.channels[4].pixel.as_str()), ("depth.Z", "float"));
        assert_eq!(primaries_name(p.chromaticities.as_ref().unwrap()), Some("ACES AP0"));
        assert!((p.fps.unwrap() - 23.976).abs() < 0.001);
        assert_eq!(p.timecode.as_deref(), Some("10:23:04:17"));
        assert_eq!(p.notes, vec![("software".to_owned(), "Nuke 16.0v3".to_owned())]);
    }

    #[test]
    fn exr_colour_space_names_fuk_first() {
        let base = || {
            vec![
                ("channels", "chlist", chlist(&[("R", 1), ("G", 1), ("B", 1)])),
                ("dataWindow", "box2i", box2i([0, 0, 9, 9])),
            ]
        };
        let mut a = base();
        a.push(("colorSpace", "string", b"ACEScg".to_vec()));
        a.push(("fuk/colorSpace", "string", b"sRGB".to_vec()));
        a.push(("oiio:ColorSpace", "string", b"lin_rec709".to_vec()));
        let info = parse_exr(&exr_header(&[a])[..]).unwrap();
        assert_eq!(info.parts[0].color_space.as_deref(), Some("sRGB"));
        let mut b = base();
        b.push(("oiio:ColorSpace", "string", b"lin_rec709".to_vec()));
        let info = parse_exr(&exr_header(&[b])[..]).unwrap();
        assert_eq!(info.parts[0].color_space.as_deref(), Some("lin_rec709"));
        assert_eq!(parse_exr(&exr_header(&[base()])[..]).unwrap().parts[0].color_space, None);
    }

    #[test]
    fn exr_multi_part_and_garbage() {
        let part = |name: &str| {
            vec![
                ("name", "string", name.as_bytes().to_vec()),
                ("channels", "chlist", chlist(&[("R", 1), ("G", 1), ("B", 1)])),
                ("compression", "compression", vec![3]),
                ("dataWindow", "box2i", box2i([0, 0, 99, 49])),
                ("displayWindow", "box2i", box2i([0, 0, 99, 49])),
            ]
        };
        let info = parse_exr(&exr_header(&[part("beauty"), part("crypto")])[..]).unwrap();
        assert!(info.multipart);
        let names: Vec<_> = info.parts.iter().map(|p| p.name.clone().unwrap()).collect();
        assert_eq!(names, ["beauty", "crypto"]);

        assert!(parse_exr(&b"not an exr at all"[..]).is_err());
        let cut = exr_header(&[part("x")]);
        assert_eq!(parse_exr(&cut[..30]).unwrap_err(), "header ended early");
    }

    fn dpx(big: bool) -> Vec<u8> {
        let mut b = vec![0xffu8; 2048];
        let put32 = |b: &mut Vec<u8>, at: usize, v: u32| {
            b[at..at + 4].copy_from_slice(&if big { v.to_be_bytes() } else { v.to_le_bytes() })
        };
        let put16 = |b: &mut Vec<u8>, at: usize, v: u16| {
            b[at..at + 2].copy_from_slice(&if big { v.to_be_bytes() } else { v.to_le_bytes() })
        };
        b[0..4].copy_from_slice(if big { b"SDPX" } else { b"XPDS" });
        b[8..16].copy_from_slice(b"V2.0\0\0\0\0");
        b[160..260].fill(0);
        b[160..167].copy_from_slice(b"Resolve");
        b[260..460].fill(0);
        put16(&mut b, 770, 1);
        put32(&mut b, 772, 4096);
        put32(&mut b, 776, 2160);
        let e = 780;
        b[e + 20] = 50; // RGB
        b[e + 21] = 3; // log
        b[e + 22] = 1; // printing density
        b[e + 23] = 10;
        put16(&mut b, e + 24, 1);
        put16(&mut b, e + 26, 0);
        put32(&mut b, 1920, 0x0100_2312);
        put32(&mut b, 1940, 24f32.to_bits());
        b
    }

    #[test]
    fn dpx_both_endians() {
        for big in [true, false] {
            let d = parse_dpx(&dpx(big)).unwrap();
            assert_eq!(d.big_endian, big);
            assert_eq!((d.width, d.height, d.version.as_str()), (4096, 2160, "V2.0"));
            let e = &d.elements[0];
            assert_eq!((e.descriptor.as_str(), e.transfer.as_str(), e.bits), ("RGB", "Logarithmic", 10));
            assert_eq!(e.colorimetric, "Printing density");
            assert_eq!(d.timecode.as_deref(), Some("01:00:23:12"));
            assert_eq!(d.fps, Some(24.0));
            assert_eq!(d.creator.as_deref(), Some("Resolve"));
            // Unset (all 0xff) fields stay unset.
            assert_eq!(d.input_device, None);
            assert_eq!(d.project, None);
        }
        assert!(parse_dpx(&[0; 100]).is_err());
    }

    #[test]
    fn probe_video_and_still() {
        let v = json!({
            "streams": [
                {"codec_type": "video", "codec_name": "prores", "profile": "HQ", "width": 1920, "height": 1080,
                 "avg_frame_rate": "24000/1001", "nb_frames": "240", "pix_fmt": "yuv422p10le",
                 "color_primaries": "bt709", "color_transfer": "bt709", "color_space": "bt709",
                 "tags": {"timecode": "01:00:00:00"}},
                {"codec_type": "audio", "codec_name": "pcm_s24le", "sample_rate": "48000", "channels": 2,
                 "channel_layout": "stereo"}
            ],
            "format": {"format_name": "mov,mp4,m4a,3gp,3g2,mj2", "format_long_name": "QuickTime / MOV",
                       "duration": "10.010000", "bit_rate": "176000000"}
        });
        let Format::Video(info) = parse_probe(&v) else { panic!() };
        let s = info.video.unwrap();
        assert_eq!((s.codec.as_str(), s.profile.as_deref(), s.frames), ("prores", Some("HQ"), Some(240)));
        assert!((s.fps.unwrap() - 23.976).abs() < 0.001);
        assert_eq!(s.color.as_deref(), Some("bt709 / bt709 / bt709"));
        assert_eq!(info.timecode.as_deref(), Some("01:00:00:00"));
        assert_eq!(info.audio[0].sample_rate, Some(48000));
        assert_eq!(info.container, "QuickTime / MOV");

        let still = json!({
            "streams": [{"codec_type": "video", "codec_name": "psd", "width": 800, "height": 600, "pix_fmt": "rgb24"}],
            "format": {"format_name": "psd_pipe"}
        });
        assert_eq!(
            parse_probe(&still),
            Format::Image(ImageInfo { format: "PSD".into(), width: 800, height: 600, color: "rgb24".into() })
        );
    }

    #[test]
    fn meta_roundtrips_through_json() {
        let m = Meta {
            size: 10,
            modified_ms: Some(5),
            format: Format::Dpx(parse_dpx(&dpx(true)).unwrap()),
            error: None,
        };
        let back: Meta = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(back, m);
    }
}
