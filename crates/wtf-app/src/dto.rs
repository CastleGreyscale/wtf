//! What crosses the IPC boundary: the UI's view of the core's types, with
//! the display strings worked out here (next to the tests) instead of
//! re-implemented in JS.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use wtf_core::color::{self, Look, Space};
use wtf_core::engine::ThumbJob;
use wtf_core::item::media_class;
use wtf_core::meta::{DpxInfo, ExrInfo, ExrPart, ImageInfo, VideoInfo, box_size, primaries_name};
use wtf_core::nuke::{self, nuke_path};
use wtf_core::play::{Clip, seek_time};
use wtf_core::seq::format_gaps;
use wtf_core::thumbs::{Route, route};
use wtf_core::view::sample;
use wtf_core::{
    Event, Format, Item, ItemKind, ListingStats, MediaClass, Meta, Outcome, PatternStyle, Place, Storage,
    Target, ThumbSize,
};

/// Gaps listed before "…": enough for the detail panel, short for a tooltip.
const GAPS_SHOWN: usize = 12;
/// EXR layers listed before "… N more".
const LAYERS_SHOWN: usize = 24;
/// Gap ranges sent for the viewer's scrub bar. Past this the bar shows the
/// first ones only; a missing frame is still flagged when stepped onto.
const GAP_RANGES_SENT: usize = 256;

pub fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemDto {
    name: String,
    path: String,
    /// "dir" | "file" | "seq"
    kind: &'static str,
    hidden: bool,
    ext: Option<String>,
    /// "image" | "video" | "audio" | "scene" | "other"
    media: &'static str,
    /// The file a thumbnail is drawn from (a sequence's middle frame); None
    /// when this type gets no preview.
    thumb: Option<String>,
    seq: Option<SeqDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeqDto {
    range: String,
    count: usize,
    span: u64,
    missing: u64,
    gaps: String,
    /// The frame numbers the range runs over, and the missing ones in it
    /// (inclusive ranges, the first `GAP_RANGES_SENT`): the viewer steps
    /// and scrubs over these.
    first: u64,
    last: u64,
    gap_list: Vec<[u64; 2]>,
    padding: usize,
    dir: String,
    /// Everything before the frame number (`sh010.`): with `padding`, the
    /// item's `ext` and `dir`, what file operations name the sequence by.
    prefix: String,
    patterns: Vec<PatternDto>,
}

#[derive(Serialize)]
pub struct PatternDto {
    label: &'static str,
    name: String,
    full: String,
}

impl From<Item> for ItemDto {
    fn from(item: Item) -> Self {
        let media = match item.media_class() {
            MediaClass::Image => "image",
            MediaClass::Video => "video",
            MediaClass::Audio => "audio",
            MediaClass::Scene => "scene",
            MediaClass::Other => "other",
        };
        let ext = item.ext().map(str::to_owned);
        let range = item.range_text();
        let previewable = ext.as_deref().and_then(route).is_some();
        let (kind, thumb, seq) = match &item.kind {
            ItemKind::Dir => ("dir", None, None),
            ItemKind::File => ("file", previewable.then(|| path_str(&item.path)), None),
            ItemKind::Sequence(s) => (
                "seq",
                previewable.then(|| path_str(&s.middle_path())),
                Some(SeqDto {
                    range: range.unwrap_or_default(),
                    count: s.count,
                    span: s.span(),
                    missing: s.missing(),
                    gaps: format_gaps(&s.gaps, GAPS_SHOWN),
                    first: s.first,
                    last: s.last,
                    gap_list: s.gaps.iter().take(GAP_RANGES_SENT).map(|&(a, b)| [a, b]).collect(),
                    padding: s.padding,
                    dir: path_str(&s.dir),
                    prefix: s.prefix.clone(),
                    patterns: PatternStyle::ALL
                        .iter()
                        .map(|&st| PatternDto {
                            label: st.label(),
                            name: s.pattern(st),
                            full: path_str(&s.path_pattern(st)),
                        })
                        .collect(),
                }),
            ),
        };
        ItemDto {
            name: item.name,
            path: path_str(&item.path),
            kind,
            hidden: item.hidden,
            ext,
            media,
            thumb,
            seq,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsDto {
    entries: usize,
    items: usize,
    dirs: usize,
    files: usize,
    sequences: usize,
    frames: usize,
}

impl From<ListingStats> for StatsDto {
    fn from(s: ListingStats) -> Self {
        StatsDto {
            entries: s.entries,
            items: s.items,
            dirs: s.dirs,
            files: s.files,
            sequences: s.sequences,
            frames: s.frames,
        }
    }
}

/// One fact row in the detail panel. `v` may hold newlines (EXR layers).
#[derive(Serialize, Debug, PartialEq)]
pub struct FactDto {
    k: String,
    v: String,
}

fn fact(k: &str, v: impl Into<String>) -> FactDto {
    FactDto { k: k.to_owned(), v: v.into() }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaDto {
    /// The file these facts are about (a sequence's first frame).
    path: String,
    /// "OpenEXR", "DPX V2.0", "QuickTime / MOV"... empty when unknown.
    heading: String,
    facts: Vec<FactDto>,
    size: u64,
    modified_ms: Option<i64>,
    error: Option<String>,
    /// Width and height (EXR: the display window): the viewer's 100%.
    dims: Option<[u32; 2]>,
    /// A video's length, for the viewer's scrub bar.
    video: Option<ClipDto>,
    /// The input colour space set for it by hand (`Space::name`), if any.
    colour: Option<&'static str>,
    /// What it's shown as otherwise: "ACEScg", "Linear Rec.709 (assumed)",
    /// "As stored".
    colour_auto: String,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct SpaceDto {
    name: &'static str,
    label: &'static str,
    group: &'static str,
}

/// The input colour spaces, in the picker's order.
pub fn spaces() -> Vec<SpaceDto> {
    Space::ALL.iter().map(|s| SpaceDto { name: s.name(), label: s.label(), group: s.group() }).collect()
}

#[derive(Serialize, Debug, PartialEq)]
pub struct ClipDto {
    duration: Option<f64>,
    fps: Option<f64>,
    frames: Option<u64>,
    /// It has an audio stream: the large view plays it.
    audio: bool,
}

impl MetaDto {
    pub fn new(path: &Path, m: Meta, colour: Option<Space>) -> MetaDto {
        let (heading, mut facts) = match &m.format {
            Format::Exr(e) => exr_facts(e),
            Format::Dpx(d) => dpx_facts(d),
            Format::Image(i) => image_facts(i),
            Format::Video(v) => video_facts(v),
            Format::Unknown => (String::new(), Vec::new()),
        };
        let colour_auto = colour_auto(path, &m);
        if let Some(s) = colour {
            let set = format!("{} (set by hand)", s.label());
            match facts.iter_mut().find(|f| f.k == "Colour space") {
                Some(f) => f.v = set,
                None => {
                    facts.push(fact("Colour space", set));
                    facts.push(fact("View", look().view.label()));
                }
            }
        }
        MetaDto {
            path: path_str(path),
            heading,
            facts,
            dims: m.dimensions().map(|(w, h)| [w, h]),
            video: match &m.format {
                Format::Video(v) => Some(ClipDto {
                    duration: v.duration,
                    fps: v.video.as_ref().and_then(|s| s.fps),
                    frames: v.video.as_ref().and_then(|s| s.frames),
                    audio: !v.audio.is_empty(),
                }),
                _ => None,
            },
            size: m.size,
            modified_ms: m.modified_ms,
            error: m.error,
            colour: colour.map(Space::name),
            colour_auto,
        }
    }
}

/// What `path`'s pixels are taken to be with no space set by hand.
fn colour_auto(path: &Path, m: &Meta) -> String {
    let assumed = || format!("{} (assumed)", look().untagged.label());
    match &m.format {
        Format::Exr(e) => {
            e.parts.first().and_then(color::detect).map_or_else(assumed, |s| s.label().to_owned())
        }
        _ if path.extension().and_then(|e| e.to_str()).and_then(route) == Some(Route::Linear) => assumed(),
        _ => "As stored".into(),
    }
}

fn wxh((w, h): (u32, u32)) -> String {
    format!("{w} × {h}")
}

fn fps_text(fps: f64) -> String {
    if (fps - fps.round()).abs() < 0.001 { format!("{}", fps.round()) } else { format!("{fps:.3}") }
}

/// How EXR and HDR are shown (`[color]`), set once at startup: the facts
/// name the view, and the space assumed for an EXR that names none.
pub static LOOK: std::sync::OnceLock<Look> = std::sync::OnceLock::new();

fn look() -> Look {
    LOOK.get().copied().unwrap_or_default()
}

fn exr_facts(e: &ExrInfo) -> (String, Vec<FactDto>) {
    let mut heading = "OpenEXR".to_owned();
    if e.multipart {
        heading += &format!(" · {} parts", e.parts.len());
    }
    if e.deep {
        heading += " · deep";
    }
    let mut f = Vec::new();
    let Some(p) = e.parts.first() else { return (heading, f) };
    f.push(fact("Resolution", wxh(box_size(p.display_window))));
    if p.data_window != p.display_window {
        let [x0, y0, ..] = p.data_window;
        f.push(fact("Data window", format!("{} at {x0}, {y0}", wxh(box_size(p.data_window)))));
    }
    if let Some(a) = p.pixel_aspect.filter(|a| (a - 1.0).abs() > 1e-4) {
        f.push(fact("Pixel aspect", format!("{a}")));
    }
    if !p.channels.is_empty() {
        f.push(fact(if layers(p).len() > 1 { "Layers" } else { "Channels" }, layer_text(p)));
        f.push(fact("Pixel type", pixel_types(p)));
    }
    let mut comp = p.compression.clone();
    if let Some(l) = p.dwa_level.filter(|_| comp.starts_with("DWA")) {
        comp += &format!(" · level {l}");
    }
    f.push(fact("Compression", comp));
    if let Some((w, h)) = p.tiles {
        f.push(fact("Storage", if w > 0 { format!("Tiled {w} × {h}") } else { "Tiled".into() }));
    }
    f.push(fact(
        "Primaries",
        match &p.chromaticities {
            Some(c) => primaries_name(c).map_or_else(|| "Custom".into(), str::to_owned),
            None => "Not set (Rec.709 by default)".into(),
        },
    ));
    let look = look();
    f.push(fact(
        "Colour space",
        match color::detect(p) {
            Some(s) => s.label().to_owned(),
            None => format!("{} (assumed)", look.untagged.label()),
        },
    ));
    f.push(fact("View", look.view.label()));
    if let Some(fps) = p.fps {
        f.push(fact("Frame rate", fps_text(fps)));
    }
    if let Some(tc) = &p.timecode {
        f.push(fact("Timecode", tc.clone()));
    }
    if !p.views.is_empty() {
        f.push(fact("Views", p.views.join(", ")));
    }
    if e.multipart {
        let names: Vec<String> = e
            .parts
            .iter()
            .enumerate()
            .map(|(i, p)| p.name.clone().unwrap_or_else(|| format!("part {i}")))
            .collect();
        f.push(fact("Parts", names.join(", ")));
    }
    for (k, v) in &p.notes {
        let label = match k.as_str() {
            "capDate" => "Captured".to_owned(),
            other => {
                let mut c = other.chars();
                c.next().map_or_else(String::new, |first| first.to_uppercase().chain(c).collect())
            }
        };
        f.push(fact(&label, v.clone()));
    }
    (heading, f)
}

/// Channels grouped by layer, base layer first: [("", [R, G, B, A]), ("depth", [Z])].
fn layers(p: &ExrPart) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for c in &p.channels {
        let (layer, ch) = c.name.rsplit_once('.').map_or(("", c.name.as_str()), |(l, ch)| (l, ch));
        match out.iter_mut().find(|(l, _)| l == layer) {
            Some((_, chs)) => chs.push(ch.to_owned()),
            None => out.push((layer.to_owned(), vec![ch.to_owned()])),
        }
    }
    // EXR stores channels alphabetically (A B G R); show them the way
    // artists say them.
    let rank = |c: &str| ["R", "G", "B", "A"].iter().position(|x| x.eq_ignore_ascii_case(c)).unwrap_or(4);
    for (_, chs) in &mut out {
        chs.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
    }
    out.sort_by_key(|(l, _)| !l.is_empty());
    out
}

fn layer_text(p: &ExrPart) -> String {
    let all = layers(p);
    let mut lines: Vec<String> = all
        .iter()
        .take(LAYERS_SHOWN)
        .map(|(l, chs)| if l.is_empty() { chs.join(" ") } else { format!("{l}: {}", chs.join(" ")) })
        .collect();
    if all.len() > LAYERS_SHOWN {
        lines.push(format!("… {} more", all.len() - LAYERS_SHOWN));
    }
    lines.join("\n")
}

fn pixel_types(p: &ExrPart) -> String {
    let mut kinds: Vec<(&str, usize)> = Vec::new();
    for c in &p.channels {
        match kinds.iter_mut().find(|(k, _)| *k == c.pixel) {
            Some((_, n)) => *n += 1,
            None => kinds.push((&c.pixel, 1)),
        }
    }
    match kinds.as_slice() {
        [(k, _)] => (*k).to_owned(),
        many => many.iter().map(|(k, n)| format!("{k} ×{n}")).collect::<Vec<_>>().join(", "),
    }
}

fn dpx_facts(d: &DpxInfo) -> (String, Vec<FactDto>) {
    let heading = if d.version.is_empty() { "DPX".to_owned() } else { format!("DPX {}", d.version) };
    let mut f = vec![fact("Resolution", wxh((d.width, d.height)))];
    if let Some(e) = d.elements.first() {
        let mut px = format!("{} · {}-bit", e.descriptor, e.bits);
        if e.rle {
            px += " · RLE";
        }
        f.push(fact("Pixels", px));
        f.push(fact("Transfer", e.transfer.clone()));
        f.push(fact("Colorimetric", e.colorimetric.clone()));
    }
    if d.elements.len() > 1 {
        f.push(fact("Elements", d.elements.len().to_string()));
    }
    f.push(fact("Byte order", if d.big_endian { "Big-endian" } else { "Little-endian" }));
    if let Some(fps) = d.fps {
        f.push(fact("Frame rate", fps_text(f64::from(fps))));
    }
    for (k, v) in [
        ("Timecode", &d.timecode),
        ("Creator", &d.creator),
        ("Project", &d.project),
        ("Input device", &d.input_device),
    ] {
        if let Some(v) = v {
            f.push(fact(k, v.clone()));
        }
    }
    (heading, f)
}

fn image_facts(i: &ImageInfo) -> (String, Vec<FactDto>) {
    let mut f = vec![fact("Resolution", wxh((i.width, i.height)))];
    if !i.color.is_empty() {
        f.push(fact("Colour", i.color.clone()));
    }
    (i.format.clone(), f)
}

fn duration_text(s: f64) -> String {
    let total = s.max(0.0);
    let (h, m) = ((total / 3600.0) as u64, ((total % 3600.0) / 60.0) as u64);
    format!("{h:02}:{m:02}:{:05.2}", total % 60.0)
}

fn video_facts(v: &VideoInfo) -> (String, Vec<FactDto>) {
    let mut f = Vec::new();
    if let Some(s) = &v.video {
        f.push(fact(
            "Codec",
            s.profile.as_ref().map_or_else(|| s.codec.clone(), |p| format!("{} · {p}", s.codec)),
        ));
        f.push(fact("Resolution", wxh((s.width, s.height))));
        if let Some(fps) = s.fps {
            f.push(fact("Frame rate", fps_text(fps)));
        }
    }
    if let Some(d) = v.duration {
        let frames = v.video.as_ref().and_then(|s| s.frames);
        f.push(fact(
            "Duration",
            frames.map_or_else(|| duration_text(d), |n| format!("{} · {n} frames", duration_text(d))),
        ));
    }
    if let Some(s) = &v.video {
        if let Some(p) = &s.pix_fmt {
            f.push(fact("Pixel format", p.clone()));
        }
        if let Some(c) = &s.color {
            f.push(fact("Colour", c.clone()));
        }
    }
    if let Some(tc) = &v.timecode {
        f.push(fact("Timecode", tc.clone()));
    }
    if let Some(b) = v.bit_rate {
        f.push(fact("Bit rate", format!("{:.1} Mb/s", b as f64 / 1e6)));
    }
    let audio: Vec<String> = v
        .audio
        .iter()
        .map(|a| {
            let mut parts = vec![a.codec.clone()];
            if let Some(r) = a.sample_rate {
                parts.push(format!("{} kHz", f64::from(r) / 1000.0));
            }
            if let Some(l) = &a.layout {
                parts.push(l.clone());
            } else if let Some(c) = a.channels {
                parts.push(format!("{c} ch"));
            }
            parts.join(" · ")
        })
        .collect();
    if !audio.is_empty() {
        f.push(fact("Audio", audio.join("\n")));
    }
    (v.container.clone(), f)
}

/// The open folder's storage, for the header and footer.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageDto {
    remote: bool,
    fs: Option<String>,
    /// "Local" | "Server · NFS · read-only"
    label: String,
}

impl From<&Storage> for StorageDto {
    fn from(s: &Storage) -> Self {
        match s {
            Storage::Local => StorageDto { remote: false, fs: None, label: "Local".into() },
            Storage::Remote { fs } => {
                let name = if fs.starts_with("nfs") {
                    "NFS"
                } else if fs == "cifs" || fs.starts_with("smb") {
                    "SMB"
                } else if fs == "autofs" {
                    "automount"
                } else {
                    fs.strip_prefix("fuse.").unwrap_or(fs)
                };
                StorageDto {
                    remote: true,
                    fs: Some(fs.clone()),
                    label: format!("Server · {name} · read-only"),
                }
            }
        }
    }
}

/// A thumbnail the UI asks for.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobDto {
    slot: usize,
    source: String,
    #[serde(default)]
    force: bool,
}

impl From<JobDto> for ThumbJob {
    fn from(j: JobDto) -> Self {
        ThumbJob { slot: j.slot, source: PathBuf::from(j.source), force: j.force }
    }
}

fn size_name(s: ThumbSize) -> &'static str {
    s.name()
}

/// One listing's events, sent down the Channel the UI passed to `open_dir`.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum UiEvent {
    /// New items at `start..start+added.len()`; `updated` replaces existing
    /// slots (a sequence that grew). Slots are positions in arrival order.
    Batch {
        req: u64,
        start: usize,
        added: Vec<ItemDto>,
        updated: Vec<(usize, ItemDto)>,
    },
    Done {
        req: u64,
        stats: StatsDto,
        elapsed_ms: f64,
        errors: usize,
    },
    Failed {
        req: u64,
        dir: String,
        error: String,
    },
    Meta {
        req: u64,
        slot: usize,
        meta: MetaDto,
    },
    /// `size` is "grid" | "preview"; `file` is a JPEG in the cache folder.
    Thumb {
        req: u64,
        slot: usize,
        size: &'static str,
        source: String,
        file: String,
    },
    ThumbFailed {
        req: u64,
        slot: usize,
        size: &'static str,
        source: String,
        reason: String,
    },
    ThumbSkipped {
        req: u64,
        slot: usize,
        size: &'static str,
        source: String,
        reason: String,
    },
    /// The folder changed on disk; the UI lists it again in place.
    Changed {
        req: u64,
    },
}

impl UiEvent {
    /// None for events the UI has no use for.
    pub fn from_core(ev: Event) -> Option<UiEvent> {
        Some(match ev {
            // open_dir's reply already carried the folder and its storage.
            Event::Listing { .. } => return None,
            Event::Batch { req, start, added, updated } => UiEvent::Batch {
                req,
                start,
                added: added.into_iter().map(ItemDto::from).collect(),
                updated: updated.into_iter().map(|(i, it)| (i, ItemDto::from(it))).collect(),
            },
            Event::ListingDone { req, stats, elapsed, errors } => {
                UiEvent::Done { req, stats: stats.into(), elapsed_ms: elapsed.as_secs_f64() * 1000.0, errors }
            }
            Event::ListingFailed { req, dir, error } => UiEvent::Failed { req, dir: path_str(&dir), error },
            Event::Meta { req, slot, path, meta, colour } => {
                UiEvent::Meta { req, slot, meta: MetaDto::new(&path, *meta, colour) }
            }
            Event::Thumb { req, slot, size, source, file } => UiEvent::Thumb {
                req,
                slot,
                size: size_name(size),
                source: path_str(&source),
                file: path_str(&file),
            },
            Event::ThumbFailed { req, slot, size, source, reason } => {
                UiEvent::ThumbFailed { req, slot, size: size_name(size), source: path_str(&source), reason }
            }
            Event::ThumbSkipped { req, slot, size, source, reason } => {
                UiEvent::ThumbSkipped { req, slot, size: size_name(size), source: path_str(&source), reason }
            }
            Event::Changed { req } => UiEvent::Changed { req },
        })
    }
}

#[derive(Serialize)]
pub struct PlaceDto {
    label: String,
    /// "home" | "drive" | "bookmark"
    kind: &'static str,
    path: String,
}

impl From<Place> for PlaceDto {
    fn from(p: Place) -> Self {
        PlaceDto { label: p.label, kind: p.kind.name(), path: path_str(&p.path) }
    }
}

/// An item a file operation acts on, as the UI has it: a file or folder by
/// `path`, a sequence by its parts (the core lists its frames itself).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetDto {
    path: String,
    seq: Option<SeqTargetDto>,
}

#[derive(Deserialize)]
pub struct SeqTargetDto {
    dir: String,
    prefix: String,
    padding: usize,
    ext: String,
}

impl TargetDto {
    /// The file the viewer shows: a sequence's `frame` (an error naming it
    /// when it's one of the gaps), else the item's own path.
    pub fn view_source(&self, frame: Option<u64>) -> Result<PathBuf, String> {
        let path = match (&self.seq, frame) {
            (Some(s), Some(f)) => {
                PathBuf::from(&s.dir).join(format!("{}{f:0w$}.{}", s.prefix, s.ext, w = s.padding))
            }
            (Some(_), None) => return Err("which frame of the sequence?".into()),
            (None, _) => PathBuf::from(&self.path),
        };
        match path.try_exists() {
            Ok(true) => Ok(path),
            Ok(false) if frame.is_some() => Err(format!("Frame {} is missing", frame.unwrap_or(0))),
            Ok(false) => Err(format!("{} is gone", path.display())),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }
}

/// A clip opened for playback (`play_open`).
#[derive(Serialize, Debug, PartialEq)]
pub struct PlayDto {
    pub session: u64,
    pub first: u64,
    pub last: u64,
    pub fps: f64,
}

impl TargetDto {
    /// What plays for this target: a sequence over `first..=last`, or the
    /// video at `path` by its metadata (`meta`, of the file named by
    /// `meta_path`: a sequence's first frame, for its frame rate). Its fps
    /// comes back too: the file's, else 24.
    pub fn clip(&self, first: u64, last: u64, meta: &Meta) -> Result<(Clip, f64), String> {
        let rate = |r: Option<f64>| r.filter(|f| f.is_finite() && *f > 0.0).unwrap_or(24.0);
        match (&self.seq, &meta.format) {
            (Some(s), format) => {
                let fps = rate(match format {
                    Format::Exr(e) => e.parts.first().and_then(|p| p.fps),
                    Format::Dpx(d) => d.fps.map(f64::from),
                    _ => None,
                });
                let clip = Clip::Sequence {
                    dir: PathBuf::from(&s.dir),
                    prefix: s.prefix.clone(),
                    padding: s.padding,
                    ext: s.ext.clone(),
                    first,
                    last: last.max(first),
                };
                Ok((clip, fps))
            }
            (None, Format::Video(v)) => {
                let fps = rate(v.video.as_ref().and_then(|s| s.fps));
                let frames = v
                    .video
                    .as_ref()
                    .and_then(|s| s.frames)
                    .filter(|&n| n > 0)
                    .or_else(|| v.duration.map(|d| (d * fps).round() as u64).filter(|&n| n > 0))
                    .ok_or("can't tell how long this video is")?;
                Ok((Clip::Video { path: PathBuf::from(&self.path), fps, frames }, fps))
            }
            (None, _) => Err(meta.error.clone().unwrap_or_else(|| "not a video or a sequence".into())),
        }
    }
}

/// An item for "Copy for Nuke": a sequence comes with the range the UI
/// lists it over.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NukeItemDto {
    #[serde(flatten)]
    pub target: TargetDto,
    pub first: Option<u64>,
    pub last: Option<u64>,
}

/// Read nodes to paste into Nuke, and how many items were left out.
#[derive(Serialize, Debug, PartialEq)]
pub struct NukeDto {
    pub text: String,
    pub count: usize,
    pub skipped: usize,
}

impl NukeItemDto {
    /// Its Read node: None for what a Read doesn't take (sound, folders,
    /// scenes). `meta` is asked about a video, for its length, and about an
    /// EXR, for whether it's deep.
    pub fn read(&self, meta: impl Fn(&Path) -> Meta) -> Result<Option<nuke::Read>, String> {
        let deep = |m: &Meta| matches!(&m.format, Format::Exr(e) if e.deep);
        let exr = |ext: &str| ext.eq_ignore_ascii_case("exr");
        let t = &self.target;
        if let Some(s) = &t.seq {
            let (first, last) = match (self.first, self.last) {
                (Some(a), Some(b)) => (a, b.max(a)),
                _ => return Err(format!("{} came without its frame range", t.path)),
            };
            let file = format!(
                "{}/{}{}.{}",
                s.dir.trim_end_matches(['/', '\\']),
                s.prefix,
                "#".repeat(s.padding.max(1)),
                s.ext
            );
            let deep = exr(&s.ext) && t.view_source(Some(first)).is_ok_and(|p| deep(&meta(&p)));
            return Ok(Some(nuke::Read { file: nuke_path(&file), range: Some((first, last)), deep }));
        }
        let path = Path::new(&t.path);
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let read = match media_class(ext) {
            // Nuke numbers a video's frames from 1; one whose length can't
            // be told still gets its node, and Nuke works the range out.
            MediaClass::Video => {
                let range = match t.clip(0, 0, &meta(path)) {
                    Ok((Clip::Video { frames, .. }, _)) => Some((1, frames)),
                    _ => None,
                };
                nuke::Read { file: nuke_path(&t.path), range, deep: false }
            }
            MediaClass::Image => {
                nuke::Read { file: nuke_path(&t.path), range: None, deep: exr(ext) && deep(&meta(path)) }
            }
            _ => return Ok(None),
        };
        Ok(Some(read))
    }
}

/// A hover-scrub picture (`scrub_frame`): its file in the cache, and the
/// frame it shows.
#[derive(Serialize, Debug, PartialEq)]
pub struct ScrubDto {
    pub file: String,
    pub frame: u64,
}

/// How far either side of a missing sample frame to look for one there.
const SCRUB_REACH: u64 = 32;

impl TargetDto {
    /// What names this item's clip to the scrub queue.
    pub fn key(&self) -> String {
        self.path.clone()
    }

    /// Hover-scrub's sample `k` of `n` (`view::sample`): the file to show,
    /// how far into it for a video, and the frame. A sequence spans
    /// `first..=last` and steps off a gap to the nearest frame there; a
    /// video's length and rate come from `meta` (asked for its path only
    /// for a video).
    pub fn scrub_source(
        &self,
        (first, last): (u64, u64),
        (k, n): (u64, u64),
        meta: impl FnOnce(&Path) -> Meta,
    ) -> Result<(PathBuf, Option<f64>, u64), String> {
        if self.seq.is_some() {
            let last = last.max(first);
            let f = sample(first, last, k, n);
            let reach = ((last - first + 1) / (2 * n.max(1))).clamp(1, SCRUB_REACH);
            for d in 0..=reach {
                let near = [f.checked_sub(d).filter(|&g| g >= first), Some(f + d).filter(|&g| g <= last)];
                for g in near.into_iter().flatten() {
                    match self.view_source(Some(g)) {
                        Ok(p) => return Ok((p, None, g)),
                        Err(e) if !e.ends_with("is missing") => return Err(e),
                        Err(_) => {}
                    }
                }
            }
            return Err(format!("Frame {f} is missing"));
        }
        let path = PathBuf::from(&self.path);
        let (clip, fps) = self.clip(0, 0, &meta(&path))?;
        let (a, b) = clip.range();
        let f = sample(a, b, k, n);
        Ok((path, Some(seek_time(f, fps)), f))
    }
}

/// `wtfframe://localhost/<session>/<frame>[?ahead]`: a frame's JPEG from
/// RAM, waiting for it to be made. 404 with the reason when it has no
/// picture, 409 when another clip was opened since, 503 when it's still
/// being made (ask again).
pub fn frame_response(core: &wtf_core::Core, uri: &tauri::http::Uri) -> tauri::http::Response<Vec<u8>> {
    use tauri::http::{Response, header};
    let mut parts = uri.path().trim_matches('/').split('/').map(str::parse::<u64>);
    let ahead = uri.query().is_some_and(|q| q.split('&').any(|p| p == "ahead"));
    let reply = |status: u16, kind: &str, body: Vec<u8>| {
        Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, kind)
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            // A session's frames never change: let the webview keep them.
            .header(header::CACHE_CONTROL, if status == 200 { "private, max-age=600" } else { "no-store" })
            .body(body)
            .expect("a valid response")
    };
    let (Some(Ok(session)), Some(Ok(frame)), None) = (parts.next(), parts.next(), parts.next()) else {
        return reply(400, "text/plain", b"expected /<session>/<frame>".to_vec());
    };
    match core.player().frame(session, frame, ahead, std::time::Duration::from_secs(20)) {
        Ok(jpeg) => reply(200, "image/jpeg", jpeg.as_ref().clone()),
        Err(e) if e == "closed" => reply(409, "text/plain", e.into_bytes()),
        Err(e) if e == "not yet" => reply(503, "text/plain", e.into_bytes()),
        Err(e) => reply(404, "text/plain", e.into_bytes()),
    }
}

impl From<TargetDto> for Target {
    fn from(t: TargetDto) -> Self {
        match t.seq {
            Some(s) => Target::Sequence {
                dir: PathBuf::from(s.dir),
                prefix: s.prefix,
                padding: s.padding,
                ext: s.ext,
            },
            None => Target::Path(PathBuf::from(t.path)),
        }
    }
}

/// A finished operation: a toast line, and what to select in `dir` once
/// it's listed (the renamed item, the moved ones, what undo brought back).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeDto {
    message: String,
    dir: Option<String>,
    select: Vec<String>,
}

impl From<Outcome> for OutcomeDto {
    fn from(o: Outcome) -> Self {
        OutcomeDto { message: o.message, dir: o.dir.as_deref().map(path_str), select: o.select }
    }
}

/// What's on the clipboard to paste.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PasteDto {
    /// Items: a sequence copied here is one, another app's files one each.
    count: usize,
    cut: bool,
    /// Put there by this window.
    ours: bool,
}

impl From<crate::clip::Held> for PasteDto {
    fn from(h: crate::clip::Held) -> Self {
        PasteDto { count: h.targets.len(), cut: h.cut, ours: h.ours }
    }
}

/// An app in the Open with menu.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceDto {
    id: String,
    name: String,
    /// From config.toml: shown in the menu itself, not under "Open with".
    configured: bool,
    default: bool,
}

impl From<wtf_core::launch::Choice> for ChoiceDto {
    fn from(c: wtf_core::launch::Choice) -> Self {
        ChoiceDto { id: c.id, name: c.name, configured: c.configured, default: c.default }
    }
}

/// The project pulls go into.
#[derive(Serialize)]
pub struct ProjectDto {
    root: String,
    name: String,
}

impl From<wtf_core::project::Project> for ProjectDto {
    fn from(p: wtf_core::project::Project) -> Self {
        ProjectDto { root: path_str(&p.root), name: p.name }
    }
}

/// A transfer, sent whole on every change (the `pull` app event).
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PullJobDto {
    id: u64,
    /// "pull" | "copy" (a paste)
    kind: &'static str,
    name: String,
    source: String,
    dest: String,
    project: Option<String>,
    /// "queued" | "scanning" | "copying" | "paused" | "done" | "failed" | "cancelled"
    status: &'static str,
    files: u64,
    files_done: u64,
    files_skipped: u64,
    bytes: u64,
    bytes_done: u64,
    /// Bytes per second.
    rate: u64,
    error: Option<String>,
}

impl From<&wtf_core::pull::JobView> for PullJobDto {
    fn from(v: &wtf_core::pull::JobView) -> Self {
        PullJobDto {
            id: v.id,
            kind: v.kind.name(),
            name: v.name.clone(),
            source: v.source.clone(),
            dest: path_str(&v.dest),
            project: v.project.as_deref().map(path_str),
            status: v.status.name(),
            files: v.files,
            files_done: v.files_done,
            files_skipped: v.files_skipped,
            bytes: v.bytes,
            bytes_done: v.bytes_done,
            rate: v.rate,
            error: v.error.clone(),
        }
    }
}

// ── Tasks ──────────────────────────────────────────────────────────────

/// A built-in task, for the dialog: its codecs, the first by default.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PresetDto {
    id: String,
    label: String,
    note: String,
    /// "As shown" by default.
    shown: bool,
    /// The subfolder beside the source it goes in by default.
    folder: String,
    /// It takes pictures too, not only videos and sequences.
    stills: bool,
    /// None for a recipe: its args say.
    codecs: Vec<CodecDto>,
    /// The size it starts on ("original", "half"...).
    size: &'static str,
    /// Outputs keep the source's name: fresh ones skipped, old ones replaced.
    keep_name: bool,
    /// A `[[task]]` from config.toml: what it runs, and what it takes
    /// (extensions, or video / image / audio / sequence / *).
    recipe: Option<RecipeDto>,
    /// Subtitles: its "codecs" are file formats, it takes videos and sound
    /// files, and it has a language and speakers instead of size and colour.
    subtitles: bool,
    /// One of FUK's (`wtf_core::fuk`): its "codecs" are EXR colour spaces
    /// (SDR → HDR) or movie / frames (Upres).
    fuk: Option<FukDto>,
}

/// A FUK task's own settings, and whether it can run now.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FukDto {
    /// "hdr" | "upres"
    task: &'static str,
    /// Why it can't run now (FUK isn't running...); None: it can.
    off: Option<String>,
    /// Upres: the upscalers this FUK has.
    models: Vec<ModelDto>,
    scales: Vec<u32>,
    /// What's worth knowing (SeedVR2 not downloaded...).
    hint: Option<String>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct ModelDto {
    id: &'static str,
    label: &'static str,
}

impl PresetDto {
    /// The subtitles task (`ai::transcribe`), as the dialog lists it.
    pub fn subtitles() -> PresetDto {
        use wtf_core::ai::transcribe::{FORMATS, SUBTITLES};
        PresetDto {
            id: SUBTITLES.into(),
            label: "Subtitles".into(),
            note: "What's said, as a file beside the clip: transcribed first if need be".into(),
            shown: false,
            folder: String::new(),
            stills: false,
            codecs: FORMATS
                .iter()
                .map(|(id, label)| CodecDto { id, label, ext: id, kind: "subtitles", display: false })
                .collect(),
            size: "original",
            keep_name: false,
            recipe: None,
            subtitles: true,
            fuk: None,
        }
    }

    /// SDR → HDR in FUK, as the dialog lists it, given how FUK is.
    pub fn fuk_hdr(state: &wtf_core::fuk::State) -> PresetDto {
        use wtf_core::fuk::{HDR, State};
        const SPACES: [(&str, &str); 3] =
            [("acescg", "ACEScg"), ("srgb_linear", "Linear Rec.709"), ("acescct", "ACEScct")];
        let (off, spaces) = match state {
            State::Off(why) => (Some(why.clone()), Vec::new()),
            State::Ready(c) => match &c.hdr {
                Ok(spaces) => (None, spaces.clone()),
                Err(why) => (Some(why.clone()), Vec::new()),
            },
        };
        PresetDto {
            id: HDR.into(),
            label: "SDR → HDR (FUK)".into(),
            note: "An 8-bit movie or still made HDR by FUK: EXR frames and an HLG master".into(),
            shown: false,
            folder: String::new(),
            stills: true,
            codecs: SPACES
                .iter()
                .filter(|(id, _)| spaces.is_empty() || spaces.iter().any(|s| s == id))
                .map(|&(id, label)| CodecDto { id, label, ext: "exr", kind: "frames", display: false })
                .collect(),
            size: "original",
            keep_name: false,
            recipe: None,
            subtitles: false,
            fuk: Some(FukDto { task: "hdr", off, models: Vec::new(), scales: Vec::new(), hint: None }),
        }
    }

    /// Upres in FUK.
    pub fn fuk_upres(state: &wtf_core::fuk::State) -> PresetDto {
        use wtf_core::fuk::{State, UPRES};
        const MODELS: [(&str, &str); 2] = [("realesrgan", "Real-ESRGAN"), ("seedvr2", "SeedVR2")];
        let (off, models, hint) = match state {
            State::Off(why) => (Some(why.clone()), vec![MODELS[0]], None),
            State::Ready(c) => {
                let models: Vec<_> =
                    MODELS.into_iter().filter(|(id, _)| c.upscalers.iter().any(|m| m == id)).collect();
                let off = models.is_empty().then(|| "This FUK has no video upscaler".to_owned());
                (off, models, c.seedvr2_off.clone())
            }
        };
        PresetDto {
            id: UPRES.into(),
            label: "Upres (FUK)".into(),
            note: "A movie made ×2 or ×4 the size by FUK".into(),
            shown: false,
            folder: String::new(),
            stills: false,
            codecs: vec![
                CodecDto { id: "mp4", label: "Movie", ext: "mp4", kind: "movie", display: false },
                CodecDto { id: "png", label: "PNG frames", ext: "png", kind: "frames", display: false },
            ],
            size: "original",
            keep_name: false,
            recipe: None,
            subtitles: false,
            fuk: Some(FukDto {
                task: "upres",
                off,
                models: models.into_iter().map(|(id, label)| ModelDto { id, label }).collect(),
                scales: vec![2, 4],
                hint,
            }),
        }
    }
}

#[derive(Serialize, Debug, PartialEq)]
pub struct RecipeDto {
    args: String,
    output: String,
    types: Vec<String>,
}

impl From<&wtf_core::config::Recipe> for PresetDto {
    fn from(r: &wtf_core::config::Recipe) -> Self {
        use wtf_core::tasks::recipe;
        let types = recipe::types(r);
        PresetDto {
            id: recipe::id(r),
            label: r.name.trim().to_owned(),
            note: if r.note.trim().is_empty() {
                "Yours, from config.toml".into()
            } else {
                r.note.trim().to_owned()
            },
            shown: false,
            folder: recipe::folder(r).to_owned(),
            stills: types.iter().any(|t| t == "image" || t == "*"),
            codecs: Vec::new(),
            size: "original",
            keep_name: false,
            recipe: Some(RecipeDto {
                args: r.args.trim().to_owned(),
                output: r.output.trim().to_owned(),
                types,
            }),
            subtitles: false,
            fuk: None,
        }
    }
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CodecDto {
    id: &'static str,
    label: &'static str,
    ext: &'static str,
    /// "frames": a file per frame; "movie".
    kind: &'static str,
    /// "As shown" means something for it (not for EXR out).
    display: bool,
}

impl From<&wtf_core::tasks::ffmpeg::Preset> for PresetDto {
    fn from(p: &wtf_core::tasks::ffmpeg::Preset) -> Self {
        use wtf_core::tasks::ffmpeg::{Kind, codec};
        let codecs = p
            .codecs
            .iter()
            .filter_map(|id| codec(id))
            .map(|c| CodecDto {
                id: c.id,
                label: c.label,
                ext: c.ext,
                kind: if c.kind == Kind::Frames { "frames" } else { "movie" },
                display: c.display,
            })
            .collect();
        PresetDto {
            id: p.id.into(),
            label: p.label.into(),
            note: p.note.into(),
            shown: p.shown,
            folder: p.folder.into(),
            stills: p.stills,
            codecs,
            size: p.size,
            keep_name: p.keep_name,
            recipe: None,
            subtitles: false,
            fuk: None,
        }
    }
}

/// How the dialog says to run a task: `place` "beside" (in the subfolder
/// `folder`), "project" (the project at `project`) or "folder" (`folder`).
#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SpecDto {
    preset: String,
    codec: Option<String>,
    shown: bool,
    /// "original" | "half" | "quarter" | "width" (with `width`) | "hd" | "uhd"
    #[serde(default)]
    size: String,
    width: Option<u32>,
    place: String,
    folder: Option<String>,
    project: Option<String>,
    /// Text on every frame; null for none.
    burn: Option<BurnDto>,
    /// Subtitles: the language spoken (null: worked out), and whether to
    /// tell the speakers apart.
    #[serde(default)]
    language: Option<String>,
    #[serde(default = "yes")]
    speakers: bool,
    /// FUK's Upres: the upscaler and the factor.
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    scale: Option<u32>,
    /// FUK's SDR → HDR: twice the frames, steadier.
    #[serde(default)]
    high_quality: bool,
}

fn yes() -> bool {
    true
}

/// A burn-in as the dialog sets it.
#[derive(Deserialize, Debug, Default)]
#[serde(default)]
pub struct BurnDto {
    /// Top left, top centre, top right, bottom left, bottom centre, bottom
    /// right; missing ones empty.
    slots: Vec<String>,
    watermark: String,
    opacity: Option<f32>,
    date: String,
    project: String,
}

impl From<BurnDto> for wtf_core::tasks::burn::Burn {
    fn from(b: BurnDto) -> Self {
        let mut slots: [String; 6] = Default::default();
        for (slot, text) in slots.iter_mut().zip(b.slots) {
            *slot = text;
        }
        wtf_core::tasks::burn::Burn {
            slots,
            watermark: b.watermark,
            opacity: b.opacity.unwrap_or(0.25),
            date: b.date,
            project: b.project,
        }
    }
}

impl SpecDto {
    /// Is it the subtitles task (not ffmpeg's)?
    pub fn is_subtitles(&self) -> bool {
        self.preset == wtf_core::ai::transcribe::SUBTITLES
    }

    /// Is it one of FUK's?
    pub fn is_fuk(&self) -> bool {
        self.preset == wtf_core::fuk::HDR || self.preset == wtf_core::fuk::UPRES
    }

    /// Is it FUK's SDR → HDR (else its Upres)?
    pub fn is_hdr(&self) -> bool {
        self.preset == wtf_core::fuk::HDR
    }

    /// SDR → HDR's settings.
    pub fn hdr_opts(&self) -> wtf_core::fuk::HdrOpts {
        wtf_core::fuk::HdrOpts {
            colorspace: self.codec.clone().unwrap_or_else(|| "acescg".into()),
            high_quality: self.high_quality,
        }
    }

    /// Upres's settings.
    pub fn upres_opts(&self) -> wtf_core::fuk::UpresOpts {
        wtf_core::fuk::UpresOpts {
            model: self.model.clone().unwrap_or_else(|| "realesrgan".into()),
            scale: self.scale.unwrap_or(2),
            frames: self.codec.as_deref() == Some("png"),
        }
    }

    /// The format (or codec) asked for.
    pub fn codec(&self) -> Option<&str> {
        self.codec.as_deref()
    }

    /// How subtitles are to be transcribed.
    pub fn transcribe_opts(&self) -> wtf_core::ai::transcribe::Opts {
        wtf_core::ai::transcribe::Opts {
            language: self.language.as_deref().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned),
            speakers: self.speakers,
        }
    }

    pub fn spec(self) -> Result<wtf_core::tasks::ffmpeg::Spec, String> {
        use wtf_core::tasks::ffmpeg::{Place, Size, Spec};
        let place = match (self.place.as_str(), self.folder, self.project) {
            ("beside", sub, _) => Place::Beside(sub.unwrap_or_default().trim().to_owned()),
            ("project", _, Some(root)) => Place::Project(PathBuf::from(root)),
            ("project", _, None) => return Err("No project yet".into()),
            ("folder", Some(dir), _) if !dir.trim().is_empty() => Place::Folder(PathBuf::from(dir.trim())),
            ("folder", _, _) => return Err("Which folder?".into()),
            (other, _, _) => return Err(format!("No place {other:?}")),
        };
        let size = Size::from_name(&self.size, self.width)?;
        Ok(Spec {
            preset: self.preset,
            codec: self.codec,
            shown: self.shown,
            size,
            place,
            burn: self.burn.map(Into::into),
        })
    }
}

/// One item's output in the dialog's summary, or why it can't run.
#[derive(Serialize, Debug, PartialEq)]
pub struct TaskPreviewDto {
    pub name: String,
    pub output: Option<String>,
    pub error: Option<String>,
    /// Its output is there already, newer than it: left alone (a proxy).
    pub skip: bool,
    /// It makes again an output that's older than it, under the same name.
    pub replaces: bool,
}

// ── AI backend ─────────────────────────────────────────────────────────

/// A search, by words or like an item, within a folder or everywhere.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchDto {
    pub q: Option<String>,
    pub like: Option<TargetDto>,
    /// The folder searched within; None: the whole index.
    pub within: Option<String>,
    /// Words: in pictures ("seen"), what's said ("said"), or both ("all").
    #[serde(default)]
    pub look: Option<String>,
    /// Weak matches too.
    #[serde(default)]
    pub closest: bool,
    /// What `[ai] exclude` leaves out too.
    #[serde(default)]
    pub excluded: bool,
    /// Not a search: what in `within` isn't indexed.
    #[serde(default)]
    pub unindexed: bool,
}

/// What a search found, as a listing (its items arrive on the Channel, in
/// score order), with each slot's score and where in it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultsDto {
    pub req: u64,
    /// "“wet street at night”", "Like sh010.mov"
    pub name: String,
    pub within: Option<String>,
    pub storage: StorageDto,
    pub hits: Vec<HitDto>,
    /// Found but gone from disk since it was indexed.
    pub missing: usize,
    /// How many matched, what was left out, how many there were to look in.
    #[serde(flatten)]
    pub counts: wtf_core::ai::search::Counts,
    /// What isn't indexed: out of how many.
    pub of: Option<usize>,
}

#[derive(Serialize)]
pub struct HitDto {
    pub slot: usize,
    pub score: f64,
    /// Seconds into a video, a sequence's frame number; None for a still.
    pub t: Option<f64>,
    /// Found in what's said: the line.
    pub line: Option<wtf_core::ai::search::HitLine>,
    /// Near-copies share one.
    pub stack: Option<usize>,
}

/// The AI backend for the footer: "ready", "starting", "off" (with why),
/// or "none" when config.toml names no backend.
#[derive(Serialize, Debug, PartialEq)]
pub struct AiStatusDto {
    pub state: &'static str,
    pub reason: Option<String>,
    pub version: Option<String>,
    pub gpu: Option<String>,
    pub models: Vec<AiModelDto>,
    /// The keys of the models on the GPU now.
    pub loaded: Vec<String>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct AiModelDto {
    key: String,
    purpose: String,
    licence: String,
    gated: bool,
    present: bool,
}

impl AiStatusDto {
    pub fn of(status: wtf_core::ai::Status, config: &wtf_core::config::AiConfig) -> Self {
        use wtf_core::ai::Status;
        let empty = |state, reason| AiStatusDto {
            state,
            reason,
            version: None,
            gpu: None,
            models: Vec::new(),
            loaded: Vec::new(),
        };
        match status {
            _ if config.service.trim().is_empty() => empty("none", None),
            Status::Starting => empty("starting", None),
            Status::Off(why) => empty("off", Some(why)),
            Status::Ready(h) => AiStatusDto {
                state: "ready",
                reason: None,
                version: Some(h.version),
                loaded: h.loaded,
                gpu: h.gpu,
                models: h
                    .models
                    .into_iter()
                    .map(|m| AiModelDto {
                        key: m.key,
                        purpose: m.purpose,
                        licence: m.licence,
                        gated: m.gated,
                        present: m.present,
                    })
                    .collect(),
            },
        }
    }
}

/// A task job as the UI sees it.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TaskJobDto {
    id: u64,
    name: String,
    task: String,
    source: String,
    output: String,
    /// The folder it lands in.
    dest: String,
    /// "queued" | "running" | "done" | "failed" | "cancelled"
    status: &'static str,
    frames: u64,
    frames_done: u64,
    /// What frames counts: "frames", or "items" (Index for search).
    unit: &'static str,
    /// Running, but held up, and by what.
    waiting: Option<String>,
    error: Option<String>,
    /// The items it couldn't do, once it's over.
    failures: Vec<FailureDto>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct FailureDto {
    name: String,
    path: String,
    why: String,
}

impl From<&wtf_core::tasks::JobView> for TaskJobDto {
    fn from(v: &wtf_core::tasks::JobView) -> Self {
        TaskJobDto {
            id: v.id,
            name: v.name.clone(),
            task: v.task.clone(),
            source: v.source.clone(),
            output: path_str(&v.output),
            dest: v.output.parent().map(path_str).unwrap_or_default(),
            status: v.status.name(),
            frames: v.frames,
            frames_done: v.frames_done,
            unit: v.unit,
            waiting: v.waiting.clone(),
            error: v.error.clone(),
            // Not with every step of the progress.
            failures: v
                .failures
                .iter()
                .filter(|_| v.status.finished())
                .map(|f| FailureDto { name: f.name.clone(), path: path_str(&f.path), why: f.why.clone() })
                .collect(),
        }
    }
}

/// Where a navigation landed: the folder plus what the header needs.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    pub req: u64,
    pub dir: String,
    pub name: String,
    pub parent: Option<String>,
    pub storage: StorageDto,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use wtf_core::engine::Settings;
    use wtf_core::meta::{DpxElement, ExrChannel};
    use wtf_core::{Config, Core, Events};

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wtf-dto-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn core(root: &Path) -> (Core, Events) {
        Core::start_with(Settings {
            cache_dir: root.join(".cache"),
            config: Config::default(),
            tools: wtf_core::tools::Tools::default(),
        })
    }

    /// A real listing through the core, as the UI receives it: the field
    /// names and shapes ui/src relies on.
    #[test]
    fn listing_reaches_the_ui_in_its_shape() {
        let root = temp("listing");
        let dir = root.join("shots");
        std::fs::create_dir_all(dir.join("plates")).unwrap();
        for f in [1001, 1002, 1004, 1005] {
            std::fs::write(dir.join(format!("sh010.{f:04}.exr")), b"").unwrap();
        }
        std::fs::write(dir.join("notes.txt"), b"").unwrap();
        std::fs::write(dir.join(".hidden"), b"").unwrap();
        image::RgbImage::new(8, 8).save(dir.join("still.png")).unwrap();

        let (core, mut events) = core(&root);
        let opened = core.open_dir(&dir);
        assert_eq!(serde_json::to_value(StorageDto::from(&opened.storage)).unwrap()["remote"], false);
        let req = opened.req;
        let mut items: Vec<Value> = Vec::new();
        let done = loop {
            let ev = events.blocking_recv().expect("core alive");
            assert_eq!(ev.req(), req);
            let Some(ui) = UiEvent::from_core(ev) else { continue };
            let v = serde_json::to_value(&ui).unwrap();
            match v["type"].as_str().unwrap() {
                "batch" => {
                    assert_eq!(v["start"].as_u64().unwrap() as usize, items.len());
                    items.extend(v["added"].as_array().unwrap().iter().cloned());
                    for u in v["updated"].as_array().unwrap() {
                        items[u[0].as_u64().unwrap() as usize] = u[1].clone();
                    }
                }
                "done" => break v,
                other => panic!("unexpected {other}: {v}"),
            }
        };

        assert_eq!(done["stats"]["sequences"], 1);
        assert!(done["elapsedMs"].is_number());
        let by_name = |n: &str| items.iter().find(|i| i["name"] == n).unwrap_or_else(|| panic!("{n}"));
        let slot_of = |n: &str| items.iter().position(|i| i["name"] == n).unwrap();
        assert_eq!(by_name("plates")["kind"], "dir");
        assert_eq!(by_name("plates")["thumb"], Value::Null);
        assert_eq!(by_name(".hidden")["hidden"], true);
        let notes = by_name("notes.txt");
        assert_eq!(
            (notes["kind"].as_str(), notes["ext"].as_str(), notes["media"].as_str()),
            (Some("file"), Some("txt"), Some("other"))
        );
        assert_eq!(notes["thumb"], Value::Null);
        let seq = by_name("sh010.####.exr");
        assert_eq!(seq["kind"], "seq");
        assert_eq!(seq["media"], "image");
        // Thumbnails come from the middle frame on disk; metadata from
        // `path`, the first.
        assert!(seq["thumb"].as_str().unwrap().ends_with("sh010.1004.exr"));
        assert!(seq["path"].as_str().unwrap().ends_with("sh010.1001.exr"));
        let s = &seq["seq"];
        assert_eq!(
            (s["count"].clone(), s["span"].clone(), s["missing"].clone(), s["padding"].clone()),
            (json!(4), json!(5), json!(1), json!(4))
        );
        assert_eq!(s["gaps"], "1003");
        // The viewer's scrub bar.
        assert_eq!((s["first"].clone(), s["last"].clone()), (json!(1001), json!(1005)));
        assert_eq!(s["gapList"], json!([[1003, 1003]]));
        assert_eq!(s["patterns"][1]["name"], "sh010.%04d.exr");
        assert_eq!(s["prefix"], "sh010.");
        // ...which is how the UI names it back for a file operation.
        let target: TargetDto = serde_json::from_value(json!({
            "path": seq["path"], "seq": {"dir": s["dir"], "prefix": s["prefix"], "padding": s["padding"], "ext": seq["ext"]},
        }))
        .unwrap();
        assert_eq!(
            Target::from(target),
            Target::Sequence { dir: dir.clone(), prefix: "sh010.".into(), padding: 4, ext: "exr".into() }
        );
        // The viewer names a frame of it, and hears when it's a gap.
        let view: TargetDto = serde_json::from_value(json!({
            "path": seq["path"], "seq": {"dir": s["dir"], "prefix": s["prefix"], "padding": s["padding"], "ext": seq["ext"]},
        }))
        .unwrap();
        assert_eq!(view.view_source(Some(1004)), Ok(dir.join("sh010.1004.exr")));
        assert_eq!(view.view_source(Some(1003)), Err("Frame 1003 is missing".into()));
        let file: TargetDto = serde_json::from_value(json!({"path": notes["path"], "seq": null})).unwrap();
        assert_eq!(file.view_source(None), Ok(dir.join("notes.txt")));
        assert_eq!(Target::from(file), Target::Path(dir.join("notes.txt")));
        assert!(s["patterns"][2]["full"].as_str().unwrap().ends_with("sh010.$F4.exr"));

        // Inspect the PNG: metadata, then its preview, as the UI gets them.
        let png = by_name("still.png");
        let (slot, path) = (slot_of("still.png"), PathBuf::from(png["path"].as_str().unwrap()));
        core.inspect(req, slot, path.clone(), Some(ThumbJob { slot, source: path, force: false }));
        let mut got = Vec::new();
        while got.len() < 2 {
            let v =
                serde_json::to_value(UiEvent::from_core(events.blocking_recv().unwrap()).unwrap()).unwrap();
            assert_eq!((v["req"].as_u64(), v["slot"].as_u64()), (Some(req), Some(slot as u64)));
            got.push(v);
        }
        let meta = got.iter().find(|v| v["type"] == "meta").expect("meta event");
        assert_eq!(meta["meta"]["heading"], "PNG");
        assert_eq!(meta["meta"]["facts"][0], json!({"k": "Resolution", "v": "8 × 8"}));
        assert!(meta["meta"]["modifiedMs"].is_number());
        assert_eq!(
            (meta["meta"]["dims"].clone(), meta["meta"]["video"].clone()),
            (json!([8, 8]), Value::Null)
        );
        let thumb = got.iter().find(|v| v["type"] == "thumb").expect("thumb event");
        assert_eq!(thumb["size"], "preview");
        assert!(thumb["file"].as_str().unwrap().ends_with(".jpg"));
        assert!(Path::new(thumb["file"].as_str().unwrap()).starts_with(core.cache_dir()));

        // The viewer: large is a JPEG, full a PNG in its own folder, both
        // where the UI may load images from.
        let png_path = PathBuf::from(png["path"].as_str().unwrap());
        let large = core.view(png_path.clone(), ThumbSize::Large, None, false).recv().unwrap().unwrap();
        let full = core.view(png_path, ThumbSize::Full, None, false).recv().unwrap().unwrap();
        assert_eq!(large.extension().unwrap(), "jpg");
        assert!(large.starts_with(core.cache_dir()));
        assert!(full.starts_with(core.cache_dir().join("full")), "{}", full.display());
        assert_eq!(image::image_dimensions(&full).unwrap(), (8, 8));

        // A new file in the open (local, so watched) folder.
        std::fs::write(dir.join("sh010.1003.exr"), b"").unwrap();
        let v = serde_json::to_value(UiEvent::from_core(events.blocking_recv().unwrap()).unwrap()).unwrap();
        assert_eq!(v, json!({"type": "changed", "req": req}));
        core.close();
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Playback: a clip from a target, then its frames over `wtfframe://`
    /// as the webview fetches them.
    #[test]
    fn playback_frames_over_the_protocol() {
        let root = temp("play");
        let dir = root.join("shots");
        std::fs::create_dir_all(&dir).unwrap();
        for f in [1, 2, 3, 5] {
            image::RgbImage::from_pixel(64, 32, image::Rgb([f * 40, 0, 0]))
                .save(dir.join(format!("p.{f:04}.png")))
                .unwrap();
        }
        let (core, _events) = core(&root);
        let target: TargetDto = serde_json::from_value(json!({
            "path": path_str(&dir.join("p.0001.png")),
            "seq": {"dir": path_str(&dir), "prefix": "p.", "padding": 4, "ext": "png"},
        }))
        .unwrap();
        let meta = core.thumbnailer().meta(&dir.join("p.0001.png"));
        let (clip, fps) = target.clip(1, 5, &meta).unwrap();
        assert_eq!(fps, 24.0, "no rate in a PNG: 24");
        let o = core.player().open(clip, 1, usize::MAX);
        let get = |path: &str| {
            let r = frame_response(&core, &path.parse().unwrap());
            (r.status().as_u16(), r.headers().get("access-control-allow-origin").is_some(), r.into_body())
        };
        let (status, cors, body) = get(&format!("wtfframe://localhost/{}/2", o.session));
        assert_eq!((status, cors), (200, true));
        assert_eq!(image::load_from_memory(&body).unwrap().width(), 64);
        let (status, _, body) = get(&format!("wtfframe://localhost/{}/4", o.session));
        assert_eq!((status, String::from_utf8(body).unwrap().as_str()), (404, "Frame 4 is missing"));
        assert_eq!(get(&format!("wtfframe://localhost/{}/9", o.session)).0, 404, "outside the range");
        // What the UI asks when an image load fails (it can't read the 404).
        let why = |f| core.player().reason(o.session, f);
        assert_eq!((why(4), why(2)), (Some("Frame 4 is missing".to_owned()), None));
        assert_eq!(get("wtfframe://localhost/nope").0, 400);
        // The UI's cached line.
        let t0 = std::time::Instant::now();
        while core.player().cached(o.session) != [(1, 3), (5, 5)] {
            assert!(t0.elapsed().as_secs() < 30, "{:?}", core.player().cached(o.session));
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // Another clip opened: the old session's frames answer 409.
        let still: TargetDto =
            serde_json::from_value(json!({"path": path_str(&dir.join("p.0001.png")), "seq": null})).unwrap();
        assert!(still.clip(0, 0, &meta).is_err(), "a still doesn't play");
        let o2 = core.player().open(
            Clip::Sequence {
                dir: dir.clone(),
                prefix: "p.".into(),
                padding: 4,
                ext: "png".into(),
                first: 5,
                last: 5,
            },
            5,
            1,
        );
        assert_eq!(get(&format!("wtfframe://localhost/{}/2", o.session)).0, 409);
        assert_eq!(core.player().reason(o.session, 2).as_deref(), Some("closed"));
        assert_eq!(get(&format!("wtfframe://localhost/{}/5", o2.session)).0, 200);
        core.close();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_video_clip_from_its_metadata() {
        use wtf_core::meta::VideoStream;
        let target: TargetDto = serde_json::from_value(json!({"path": "/v/a.mov", "seq": null})).unwrap();
        let video = |duration: Option<f64>, fps: Option<f64>, frames: Option<u64>| Meta {
            format: Format::Video(VideoInfo {
                duration,
                video: Some(VideoStream { fps, frames, ..VideoStream::default() }),
                ..VideoInfo::default()
            }),
            ..Meta::default()
        };
        let (clip, fps) = target.clip(0, 0, &video(Some(10.0), Some(25.0), None)).unwrap();
        assert_eq!((clip, fps), (Clip::Video { path: "/v/a.mov".into(), fps: 25.0, frames: 250 }, 25.0));
        let (clip, _) = target.clip(0, 0, &video(Some(10.0), None, Some(239))).unwrap();
        assert_eq!(
            clip,
            Clip::Video { path: "/v/a.mov".into(), fps: 24.0, frames: 239 },
            "the stream's count wins"
        );
        assert!(target.clip(0, 0, &video(None, Some(25.0), None)).is_err());
    }

    #[test]
    fn scrub_samples_step_off_gaps_and_seek_videos() {
        let dir = std::env::temp_dir().join(format!("wtf-scrub-dto-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Frames 1..=40 but 3..=6.
        for f in (1..=40).filter(|f| !(3..=6).contains(f)) {
            std::fs::write(dir.join(format!("sh.{f:04}.exr")), b"").unwrap();
        }
        let seq: TargetDto = serde_json::from_value(json!({
            "path": dir.join("sh.####.exr"),
            "seq": {"dir": dir, "prefix": "sh.", "padding": 4, "ext": "exr"},
        }))
        .unwrap();
        let no_meta = |_: &Path| -> Meta { panic!("a sequence needs no metadata") };
        // Sample 0 of 10 is frame 2 (present); sample 1 is frame 6, a gap:
        // frame 7 is nearest.
        let (p, at, f) = seq.scrub_source((1, 40), (0, 10), no_meta).unwrap();
        assert_eq!((p.file_name().unwrap().to_str().unwrap(), at, f), ("sh.0002.exr", None, 2));
        let (_, _, f) = seq.scrub_source((1, 40), (1, 10), no_meta).unwrap();
        assert_eq!(f, 7);
        // A share that's nothing but gap.
        let err = seq.scrub_source((100, 200), (0, 10), no_meta).unwrap_err();
        assert!(err.ends_with("is missing"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();

        use wtf_core::meta::VideoStream;
        let video: TargetDto = serde_json::from_value(json!({"path": "/v/a.mov", "seq": null})).unwrap();
        let meta = |p: &Path| {
            assert_eq!(p, Path::new("/v/a.mov"));
            Meta {
                format: Format::Video(VideoInfo {
                    duration: Some(10.0),
                    video: Some(VideoStream { fps: Some(25.0), ..VideoStream::default() }),
                    ..VideoInfo::default()
                }),
                ..Meta::default()
            }
        };
        // 250 frames in 20 shares: the last sample is frame 243.
        let (p, at, f) = video.scrub_source((0, 0), (19, 20), meta).unwrap();
        assert_eq!((p, f), (PathBuf::from("/v/a.mov"), 243));
        assert_eq!(at, Some(seek_time(243, 25.0)));
    }

    fn facts(f: &[FactDto]) -> Vec<(&str, &str)> {
        f.iter().map(|f| (f.k.as_str(), f.v.as_str())).collect()
    }

    #[test]
    fn exr_facts_read_like_a_compositor() {
        let ch = |n: &str, p: &str| ExrChannel { name: n.into(), pixel: p.into() };
        let part = ExrPart {
            data_window: [-64, -36, 1983, 1115],
            display_window: [0, 0, 1919, 1079],
            compression: "DWAA".into(),
            dwa_level: Some(45.0),
            channels: vec![
                ch("A", "half"),
                ch("B", "half"),
                ch("G", "half"),
                ch("R", "half"),
                ch("depth.Z", "float"),
                ch("diffuse.B", "half"),
                ch("diffuse.G", "half"),
                ch("diffuse.R", "half"),
            ],
            chromaticities: Some([0.713, 0.293, 0.165, 0.830, 0.128, 0.044, 0.32168, 0.33767]),
            fps: Some(24.0),
            notes: vec![("capDate".into(), "2026:12:01 10:00:00".into())],
            ..ExrPart::default()
        };
        let (heading, f) = exr_facts(&ExrInfo { multipart: false, deep: false, parts: vec![part] });
        assert_eq!(heading, "OpenEXR");
        assert_eq!(
            facts(&f),
            [
                ("Resolution", "1920 × 1080"),
                ("Data window", "2048 × 1152 at -64, -36"),
                ("Layers", "R G B A\ndepth: Z\ndiffuse: R G B"),
                ("Pixel type", "half ×7, float ×1"),
                ("Compression", "DWAA · level 45"),
                ("Primaries", "ACES AP1"),
                ("Colour space", "ACEScg"),
                ("View", "ACES 1.0 SDR"),
                ("Frame rate", "24"),
                ("Captured", "2026:12:01 10:00:00"),
            ]
        );
    }

    #[test]
    fn a_colour_space_set_by_hand_shows() {
        let fact = |m: &serde_json::Value| {
            m["facts"].as_array().unwrap().iter().find(|f| f["k"] == "Colour space").map(|f| f["v"].clone())
        };
        let video = Meta { format: Format::Video(VideoInfo::default()), ..Meta::default() };
        let plain = serde_json::to_value(MetaDto::new(Path::new("/v/a.mov"), video.clone(), None)).unwrap();
        assert_eq!((plain["colour"].clone(), plain["colourAuto"].clone()), (json!(null), json!("As stored")));
        assert_eq!(fact(&plain), None);
        let set =
            serde_json::to_value(MetaDto::new(Path::new("/v/a.mov"), video, Some(Space::LogC3))).unwrap();
        assert_eq!(set["colour"], "arri-logc3");
        assert_eq!(fact(&set), Some(json!("ARRI LogC3 (EI800) (set by hand)")));

        let exr = Meta {
            format: Format::Exr(ExrInfo { multipart: false, deep: false, parts: vec![ExrPart::default()] }),
            ..Meta::default()
        };
        let auto = serde_json::to_value(MetaDto::new(Path::new("/p/a.exr"), exr.clone(), None)).unwrap();
        assert_eq!(auto["colourAuto"], "Linear Rec.709 (assumed)");
        assert_eq!(fact(&auto), Some(json!("Linear Rec.709 (assumed)")));
        let set =
            serde_json::to_value(MetaDto::new(Path::new("/p/a.exr"), exr, Some(Space::AcesCg))).unwrap();
        assert_eq!(fact(&set), Some(json!("ACEScg (set by hand)")), "in place of the header's");
        let hdr = serde_json::to_value(MetaDto::new(Path::new("/p/sky.hdr"), Meta::default(), None)).unwrap();
        assert_eq!(hdr["colourAuto"], "Linear Rec.709 (assumed)");
        assert_eq!(spaces().len(), Space::ALL.len());
    }

    #[test]
    fn dpx_and_storage_labels() {
        let d = DpxInfo {
            big_endian: true,
            version: "V2.0".into(),
            width: 4096,
            height: 2160,
            elements: vec![DpxElement {
                descriptor: "RGB".into(),
                transfer: "Logarithmic".into(),
                colorimetric: "Printing density".into(),
                bits: 10,
                packing: 1,
                rle: false,
            }],
            fps: Some(23.976),
            timecode: Some("01:00:00:00".into()),
            ..DpxInfo::default()
        };
        let (heading, f) = dpx_facts(&d);
        assert_eq!(heading, "DPX V2.0");
        assert_eq!(f[1], fact("Pixels", "RGB · 10-bit"));
        assert!(facts(&f).contains(&("Frame rate", "23.976")));
        let label = |fs: &str| StorageDto::from(&Storage::Remote { fs: fs.into() }).label;
        assert_eq!(label("nfs4"), "Server · NFS · read-only");
        assert_eq!(label("cifs"), "Server · SMB · read-only");
        assert_eq!(label("fuse.sshfs"), "Server · sshfs · read-only");
        assert_eq!(duration_text(3723.5), "01:02:03.50");
    }

    #[test]
    fn a_pull_reaches_the_ui_in_its_shape() {
        use wtf_core::pull::{JobView, Kind, Status};
        let view = JobView {
            id: 7,
            kind: Kind::Pull,
            name: "plate.####.exr".into(),
            source: "/srv/plate.####.exr".into(),
            dest: "/p/02_assets/02_images/plate".into(),
            project: Some("/p".into()),
            status: Status::Copying,
            files: 10,
            files_done: 4,
            files_skipped: 1,
            bytes: 1000,
            bytes_done: 400,
            rate: 50,
            error: None,
        };
        let v = serde_json::to_value(PullJobDto::from(&view)).unwrap();
        // The keys Transfers.jsx reads.
        let keys = [
            "id",
            "kind",
            "name",
            "source",
            "dest",
            "project",
            "status",
            "files",
            "filesDone",
            "filesSkipped",
            "bytes",
            "bytesDone",
            "rate",
            "error",
        ];
        let got: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(got.len(), keys.len(), "{got:?}");
        for k in keys {
            assert!(v.get(k).is_some(), "no {k} in {v}");
        }
        assert_eq!(v["status"], "copying");
        assert_eq!([Kind::Pull, Kind::Copy].map(Kind::name), ["pull", "copy"]);
        // Every status Transfers.jsx knows.
        let names: Vec<&str> = [
            Status::Queued,
            Status::Scanning,
            Status::Copying,
            Status::Paused,
            Status::Done,
            Status::Failed,
            Status::Cancelled,
        ]
        .into_iter()
        .map(Status::name)
        .collect();
        assert_eq!(names, ["queued", "scanning", "copying", "paused", "done", "failed", "cancelled"]);
        let p = serde_json::to_value(ProjectDto::from(wtf_core::project::Project::at(Path::new("/x/demo"))))
            .unwrap();
        assert_eq!(p, json!({ "root": "/x/demo", "name": "demo" }));
    }
    #[test]
    fn nuke_reads_for_each_kind() {
        use wtf_core::meta::VideoStream;
        let dir = temp("nuke");
        std::fs::write(dir.join("plate.1001.exr"), b"").unwrap();
        let d = path_str(&dir);
        let item = |v: Value| -> NukeItemDto { serde_json::from_value(v).unwrap() };
        let deep = |p: &Path| Meta {
            format: Format::Exr(ExrInfo { deep: p.ends_with("plate.1001.exr"), ..ExrInfo::default() }),
            ..Meta::default()
        };
        let seq = item(json!({
            "path": format!("{d}/plate.1001.exr"), "first": 1001, "last": 1100,
            "seq": { "dir": d, "prefix": "plate.", "padding": 4, "ext": "exr" },
        }));
        let r = seq.read(deep).unwrap().unwrap();
        assert_eq!(
            (r.file, r.range, r.deep),
            (nuke_path(&format!("{d}/plate.####.exr")), Some((1001, 1100)), true)
        );

        let no_range = item(
            json!({ "path": "/a/p.1.exr", "seq": { "dir": "/a", "prefix": "p.", "padding": 1, "ext": "exr" } }),
        );
        assert!(no_range.read(deep).is_err());

        let video = |frames: Option<u64>| {
            move |_: &Path| Meta {
                format: Format::Video(VideoInfo {
                    video: Some(VideoStream { fps: Some(24.0), frames, ..VideoStream::default() }),
                    ..VideoInfo::default()
                }),
                ..Meta::default()
            }
        };
        let mov = item(json!({ "path": "/v/ref.MOV", "seq": null }));
        assert_eq!(mov.read(video(Some(240))).unwrap().unwrap().range, Some((1, 240)));
        assert_eq!(mov.read(video(None)).unwrap().unwrap().range, None);

        let still = item(json!({ "path": "/v/still.png", "seq": null }));
        assert_eq!(
            still.read(|_| Meta::default()).unwrap(),
            Some(nuke::Read { file: "/v/still.png".into(), range: None, deep: false })
        );
        for skip in ["/v/tone.wav", "/v/comp.nk", "/v/notes.txt", "/v/folder"] {
            assert_eq!(item(json!({ "path": skip, "seq": null })).read(|_| Meta::default()).unwrap(), None);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn task_specs_and_jobs() {
        use wtf_core::tasks::ffmpeg::{Place, Size, Spec};
        let spec = |v: Value| serde_json::from_value::<SpecDto>(v).unwrap().spec();
        assert_eq!(
            spec(json!({ "preset": "review", "shown": true, "place": "beside", "folder": " _transcodes " })),
            Ok(Spec {
                preset: "review".into(),
                codec: None,
                shown: true,
                size: Size::Original,
                place: Place::Beside("_transcodes".into()),
                burn: None,
            })
        );
        assert_eq!(
            spec(json!({ "preset": "p", "shown": false, "place": "project", "project": "/x/demo" }))
                .unwrap()
                .place,
            Place::Project("/x/demo".into())
        );
        assert!(spec(json!({ "preset": "p", "shown": false, "place": "project" })).is_err());
        assert!(spec(json!({ "preset": "p", "shown": false, "place": "folder", "folder": "  " })).is_err());
        let s = spec(json!({
            "preset": "p", "codec": "h265", "shown": false, "size": "width", "width": 1280, "place": "beside",
        }));
        assert_eq!(s.as_ref().map(|s| (s.codec.as_deref(), s.size)), Ok((Some("h265"), Size::Width(1280))));
        assert!(spec(json!({ "preset": "p", "shown": false, "size": "width", "place": "beside" })).is_err());
        let b = spec(json!({
            "preset": "p", "shown": false, "place": "beside",
            "burn": { "slots": ["{shot}", "", "", "", "", "{frame}", "past six"], "watermark": "FOR REVIEW", "date": "2026-12-25" },
        }))
        .unwrap()
        .burn
        .unwrap();
        assert_eq!((b.slots[0].as_str(), b.slots[5].as_str(), b.opacity), ("{shot}", "{frame}", 0.25));
        assert_eq!(
            (b.watermark.as_str(), b.date.as_str(), b.project.as_str()),
            ("FOR REVIEW", "2026-12-25", "")
        );

        let v = wtf_core::tasks::JobView {
            id: 3,
            name: "plate.####.exr".into(),
            task: "Review · H.264".into(),
            source: "/s/plate.####.exr".into(),
            output: "/s/_transcodes/plate_review.mp4".into(),
            status: wtf_core::tasks::Status::Running,
            frames: 100,
            frames_done: 40,
            unit: "frames",
            error: None,
            failed: 0,
            waiting: None,
            failures: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(TaskJobDto::from(&v)).unwrap(),
            json!({
                "id": 3, "name": "plate.####.exr", "task": "Review · H.264", "source": "/s/plate.####.exr",
                "output": "/s/_transcodes/plate_review.mp4", "dest": "/s/_transcodes", "status": "running",
                "frames": 100, "framesDone": 40, "unit": "frames", "waiting": null, "error": null, "failures": [],
            })
        );
        let p = serde_json::to_value(PresetDto::from(&wtf_core::tasks::ffmpeg::PRESETS[0])).unwrap();
        assert_eq!(p["id"], "review");
        assert_eq!(
            p["codecs"][0],
            json!({ "id": "h264", "label": "H.264", "ext": "mp4", "kind": "movie", "display": true })
        );
        assert_eq!(p["folder"], "_transcodes");
        let proxy = wtf_core::tasks::ffmpeg::preset("proxy").unwrap();
        let p = serde_json::to_value(PresetDto::from(proxy)).unwrap();
        assert_eq!(
            (&p["size"], &p["keepName"], &p["folder"]),
            (&json!("half"), &json!(true), &json!("Proxy"))
        );
        assert_eq!(p["recipe"], Value::Null);
        let r = wtf_core::config::Recipe {
            name: " GIF ".into(),
            types: vec!["Video".into()],
            args: "{input} {out}".into(),
            output: "{name}.gif".into(),
            ..Default::default()
        };
        let p = serde_json::to_value(PresetDto::from(&r)).unwrap();
        assert_eq!(
            (&p["id"], &p["label"], &p["folder"]),
            (&json!("recipe:GIF"), &json!("GIF"), &json!("_transcodes"))
        );
        assert_eq!(
            p["recipe"],
            json!({ "args": "{input} {out}", "output": "{name}.gif", "types": ["video"] })
        );
        assert_eq!((&p["codecs"], &p["stills"]), (&json!([]), &json!(false)));
    }

    #[test]
    fn ai_status_for_the_footer() {
        use wtf_core::ai::{Health, ModelState, Status};
        use wtf_core::config::AiConfig;
        let on = AiConfig::default();
        let none = AiConfig { service: String::new(), ..AiConfig::default() };
        let v = |s, c| serde_json::to_value(AiStatusDto::of(s, c)).unwrap();
        assert_eq!(v(Status::Off("no".into()), &none)["state"], "none");
        assert_eq!(
            v(Status::Off("not set up".into()), &on),
            json!({ "state": "off", "reason": "not set up",
            "version": null, "gpu": null, "models": [], "loaded": [] })
        );
        let h = Health {
            version: "0.1.0".into(),
            api: 1,
            gpu: Some("RTX 4090".into()),
            index_dir: "/i".into(),
            models: vec![ModelState {
                key: "whisper".into(),
                repo: "openai/whisper-large-v3-turbo".into(),
                purpose: "Transcription".into(),
                licence: "MIT".into(),
                gated: false,
                present: true,
            }],
            loaded: vec!["whisper".into()],
        };
        let r = v(Status::Ready(h), &on);
        assert_eq!(
            (&r["state"], &r["gpu"], &r["models"][0]["present"]),
            (&json!("ready"), &json!("RTX 4090"), &json!(true))
        );
    }
}
