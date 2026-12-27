//! Sequence detection from filenames alone — no stat, no reads — so grouping
//! runs at network listing speed.
//!
//! A frame file is `prefix + digits + "." + ext` where `digits` is the last run
//! of digits before the extension. Frames group by (prefix, padding, ext), so
//! `1001` and `10001` land in different groups (spec: mixed padding is grouped
//! by width).

use crate::item::{MediaClass, media_class};

/// A filename split into its sequence parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameName<'a> {
    /// Everything before the frame digits, separator included (`shot_010.`).
    pub prefix: &'a str,
    /// The frame digits exactly as written (`0042`).
    pub digits: &'a str,
    /// Extension without the dot (`exr`).
    pub ext: &'a str,
}

impl FrameName<'_> {
    pub fn frame(&self) -> u64 {
        // parse_frame caps digits at 18, which always fits a u64.
        self.digits.parse().expect("digits validated by parse_frame")
    }

    pub fn padding(&self) -> usize {
        self.digits.len()
    }
}

/// Longest digit run treated as a frame number. 18 digits always fit a u64;
/// anything longer is a hash or timestamp, not a frame.
const MAX_FRAME_DIGITS: usize = 18;

/// Split `name` into sequence parts, or `None` if it isn't a frame file.
pub fn parse_frame(name: &str) -> Option<FrameName<'_>> {
    let dot = name.rfind('.')?;
    let ext = &name[dot + 1..];
    // An extension has at least one letter: `foo.001` (split archive) and
    // `foo.` are not frame files.
    if ext.is_empty()
        || !ext.bytes().all(|b| b.is_ascii_alphanumeric())
        || !ext.bytes().any(|b| b.is_ascii_alphabetic())
    {
        return None;
    }

    // A numbered movie or sound file is a clip, not a frame: take01.mov and
    // take02.mov are two. (ARRIRAW's .ari is a camera format, but a frame.)
    if matches!(media_class(ext), MediaClass::Video | MediaClass::Audio) && !ext.eq_ignore_ascii_case("ari") {
        return None;
    }

    let stem = &name[..dot];
    let digits_start = stem.bytes().rposition(|b| !b.is_ascii_digit()).map_or(0, |i| i + 1);
    let digits = &stem[digits_start..];
    if digits.is_empty() || digits.len() > MAX_FRAME_DIGITS {
        return None;
    }
    let prefix = &stem[..digits_start];

    // `shot_v003.exr` is a version, not frame 3: a `v` directly before the
    // digits, itself not part of a word (`prev003` is still a frame).
    let pb = prefix.as_bytes();
    if let Some(&last) = pb.last()
        && (last == b'v' || last == b'V')
        && pb.len().checked_sub(2).is_none_or(|i| !pb[i].is_ascii_alphabetic())
    {
        return None;
    }

    Some(FrameName { prefix, digits, ext })
}

/// Missing frames between the first and last, as inclusive ranges.
/// `sorted` must be sorted ascending without duplicates.
pub fn gaps(sorted: &[u64]) -> Vec<(u64, u64)> {
    sorted.windows(2).filter(|w| w[1] > w[0] + 1).map(|w| (w[0] + 1, w[1] - 1)).collect()
}

/// `1107, 1180–1182`, truncated after `max` ranges with a `(+N more)` tail.
pub fn format_gaps(gaps: &[(u64, u64)], max: usize) -> String {
    let mut out: Vec<String> = gaps.iter().take(max).map(|&r| format_range(r)).collect();
    if gaps.len() > max {
        out.push(format!("(+{} more)", gaps.len() - max));
    }
    out.join(", ")
}

/// `1001–1240`, or just `1001` for a single frame.
pub fn format_range((a, b): (u64, u64)) -> String {
    if a == b { a.to_string() } else { format!("{a}–{b}") }
}

/// Frame-number syntaxes that apps expect in a sequence path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatternStyle {
    /// `####` — Nuke, RV, DJV.
    Hash,
    /// `%04d` — ffmpeg, Nuke, OIIO.
    Printf,
    /// `$F4` — Houdini.
    Houdini,
}

impl PatternStyle {
    pub const ALL: [PatternStyle; 3] = [PatternStyle::Hash, PatternStyle::Printf, PatternStyle::Houdini];

    pub fn label(self) -> &'static str {
        match self {
            PatternStyle::Hash => "####",
            PatternStyle::Printf => "%04d",
            PatternStyle::Houdini => "$F4",
        }
    }

    /// The frame token for a given padding width. Width 1 means unpadded,
    /// which printf and Houdini spell without a width.
    pub fn token(self, padding: usize) -> String {
        match (self, padding) {
            (PatternStyle::Hash, p) => "#".repeat(p.max(1)),
            (PatternStyle::Printf, 0 | 1) => "%d".into(),
            (PatternStyle::Printf, p) => format!("%0{p}d"),
            (PatternStyle::Houdini, 0 | 1) => "$F".into(),
            (PatternStyle::Houdini, p) => format!("$F{p}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(name: &str) -> Option<(&str, &str, &str)> {
        parse_frame(name).map(|f| (f.prefix, f.digits, f.ext))
    }

    #[test]
    fn parses_common_frame_names() {
        assert_eq!(parts("shot_010.1001.exr"), Some(("shot_010.", "1001", "exr")));
        assert_eq!(parts("shot_010_1001.exr"), Some(("shot_010_", "1001", "exr")));
        assert_eq!(parts("render0001.png"), Some(("render", "0001", "png")));
        // Blender's default output: no prefix at all.
        assert_eq!(parts("0001.png"), Some(("", "0001", "png")));
        assert_eq!(parts("plate.v003.1001.exr"), Some(("plate.v003.", "1001", "exr")));
    }

    #[test]
    fn rejects_non_frames() {
        assert_eq!(parts("readme.txt"), None);
        assert_eq!(parts(".bashrc"), None);
        assert_eq!(parts("noext"), None);
        assert_eq!(parts("archive.001"), None, "numeric extension");
        assert_eq!(parts("trailing."), None);
        assert_eq!(parts("hash_1234567890123456789.bin"), None, "19 digits is not a frame");
    }

    #[test]
    fn numbered_clips_are_not_frames() {
        for name in ["fukIntro01.mov", "DSCF2135.MOV", "take_0001.mp4", "clip.1001.webm", "take01.wav"] {
            assert_eq!(parts(name), None, "{name}");
        }
        assert_eq!(parts("A001C001.0001.ari"), Some(("A001C001.", "0001", "ari")));
    }

    #[test]
    fn versions_are_not_frames() {
        assert_eq!(parts("shot_v003.exr"), None);
        assert_eq!(parts("shot.V12.nk"), None);
        assert_eq!(parts("v001.exr"), None);
        // `v` inside a word is just a letter.
        assert_eq!(parts("prev003.exr"), Some(("prev", "003", "exr")));
    }

    #[test]
    fn gap_detection() {
        assert_eq!(gaps(&[1, 2, 3]), vec![]);
        assert_eq!(gaps(&[1001, 1002, 1004, 1008]), vec![(1003, 1003), (1005, 1007)]);
        assert_eq!(gaps(&[]), vec![]);
        assert_eq!(gaps(&[5]), vec![]);
    }

    #[test]
    fn gap_formatting() {
        let g = [(1107, 1107), (1180, 1182)];
        assert_eq!(format_gaps(&g, 10), "1107, 1180–1182");
        assert_eq!(format_gaps(&g, 1), "1107, (+1 more)");
    }

    #[test]
    fn pattern_tokens() {
        assert_eq!(PatternStyle::Hash.token(4), "####");
        assert_eq!(PatternStyle::Printf.token(4), "%04d");
        assert_eq!(PatternStyle::Houdini.token(4), "$F4");
        assert_eq!(PatternStyle::Printf.token(1), "%d");
        assert_eq!(PatternStyle::Houdini.token(1), "$F");
        assert_eq!(PatternStyle::Hash.token(1), "#");
    }
}
