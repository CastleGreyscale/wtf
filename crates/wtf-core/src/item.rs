//! What the browser shows: one `Item` per directory, plain file, or sequence.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use crate::seq::{self, PatternStyle};

#[derive(Debug, Clone)]
pub struct Item {
    /// Display name. For sequences, the `####` pattern (`shot_010.####.exr`).
    pub name: String,
    /// The file or directory. For sequences, the first frame.
    pub path: PathBuf,
    pub kind: ItemKind,
    /// Dot-file (hidden unless the user asks).
    pub hidden: bool,
}

#[derive(Debug, Clone)]
pub enum ItemKind {
    Dir,
    File,
    Sequence(Sequence),
}

/// A grouped frame sequence: the summary the UI needs, not the frame list.
#[derive(Debug, Clone)]
pub struct Sequence {
    pub dir: PathBuf,
    pub prefix: String,
    pub ext: String,
    pub padding: usize,
    pub first: u64,
    pub middle: u64,
    pub last: u64,
    pub count: usize,
    /// Missing frames between first and last, inclusive ranges.
    pub gaps: Vec<(u64, u64)>,
}

impl Sequence {
    pub fn frame_name(&self, frame: u64) -> String {
        format!("{}{:0width$}.{}", self.prefix, frame, self.ext, width = self.padding)
    }

    pub fn frame_path(&self, frame: u64) -> PathBuf {
        self.dir.join(self.frame_name(frame))
    }

    pub fn first_path(&self) -> PathBuf {
        self.frame_path(self.first)
    }

    pub fn middle_path(&self) -> PathBuf {
        self.frame_path(self.middle)
    }

    pub fn last_path(&self) -> PathBuf {
        self.frame_path(self.last)
    }

    /// Filename pattern in the given syntax: `shot_010.%04d.exr`.
    pub fn pattern(&self, style: PatternStyle) -> String {
        format!("{}{}.{}", self.prefix, style.token(self.padding), self.ext)
    }

    /// Full path pattern, ready to paste into an app.
    pub fn path_pattern(&self, style: PatternStyle) -> PathBuf {
        self.dir.join(self.pattern(style))
    }

    pub fn range(&self) -> (u64, u64) {
        (self.first, self.last)
    }

    /// Frames the range implies (first..=last), present or not.
    pub fn span(&self) -> u64 {
        self.last - self.first + 1
    }

    pub fn missing(&self) -> u64 {
        self.gaps.iter().map(|(a, b)| b - a + 1).sum()
    }
}

/// Broad media class from the extension, for icons and (later) metadata routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaClass {
    Image,
    Video,
    Audio,
    Scene,
    Other,
}

pub fn media_class(ext: &str) -> MediaClass {
    match ext.to_ascii_lowercase().as_str() {
        "exr" | "dpx" | "cin" | "tif" | "tiff" | "png" | "jpg" | "jpeg" | "tga" | "hdr" | "webp" | "bmp"
        | "gif" | "psd" | "avif" | "heic" | "jxl" | "dng" | "cr2" | "cr3" | "nef" | "arw" | "raf" | "orf"
        | "rw2" => MediaClass::Image,
        "mov" | "mp4" | "mxf" | "mkv" | "avi" | "webm" | "m4v" | "r3d" | "braw" | "ari" | "mts" => {
            MediaClass::Video
        }
        "wav" | "aif" | "aiff" | "flac" | "mp3" | "ogg" | "m4a" | "bwf" => MediaClass::Audio,
        "nk" | "blend" | "hip" | "hiplc" | "hipnc" | "ma" | "mb" | "c4d" | "usd" | "usda" | "usdc"
        | "usdz" | "abc" | "fbx" | "obj" | "drp" => MediaClass::Scene,
        _ => MediaClass::Other,
    }
}

impl Item {
    pub fn is_dir(&self) -> bool {
        matches!(self.kind, ItemKind::Dir)
    }

    pub fn sequence(&self) -> Option<&Sequence> {
        match &self.kind {
            ItemKind::Sequence(s) => Some(s),
            _ => None,
        }
    }

    /// Lowercase-agnostic extension, if any (sequences report theirs).
    pub fn ext(&self) -> Option<&str> {
        match &self.kind {
            ItemKind::Dir => None,
            ItemKind::Sequence(s) => Some(&s.ext),
            ItemKind::File => Path::new(&self.name).extension().and_then(|e| e.to_str()),
        }
    }

    pub fn media_class(&self) -> MediaClass {
        self.ext().map_or(MediaClass::Other, media_class)
    }

    /// `[1001–1240]`-style range text for sequences.
    pub fn range_text(&self) -> Option<String> {
        self.sequence().map(|s| seq::format_range(s.range()))
    }
}

/// Browser order: directories first, then natural, case-insensitive name order
/// (`shot_2` before `shot_10`).
pub fn compare_items(a: &Item, b: &Item) -> Ordering {
    b.is_dir()
        .cmp(&a.is_dir())
        .then_with(|| natord::compare_ignore_case(&a.name, &b.name))
        .then_with(|| a.name.cmp(&b.name))
}
