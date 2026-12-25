//! Colour-managed previews (M6, OCIO). Scene-linear pictures (EXR, HDR)
//! are shown through an OCIO view for an sRGB display, as Resolve or Nuke
//! set up for ACES would show them, without linking OpenColorIO:
//!
//! 1. the input colour space (`Space`) is turned into ACEScg here: a 3x3
//!    matrix, after a decoding curve for an encoded space;
//! 2. ACEScg is encoded as ACEScct (a log curve: the view's table needs
//!    more steps in the shadows than in the highlights);
//! 3. a 65^3 table baked from OCIO's built-in ACES configs
//!    (`tools/color/bake.py`, output in `color/`) gives the display value,
//!    interpolated tetrahedrally. "Un-tone-mapped" needs no table: it's a
//!    matrix to linear Rec.709 and the sRGB curve.
//!
//! The matrices and the reference colours the tests check against come
//! from OCIO too (`color/generated.rs`), so this agrees with OCIO to within
//! the table's interpolation (99% of ordinary colours within 1 of 255).
//!
//! Which space an EXR is in: `detect` reads its header (FUK's
//! `fuk/colorSpace`, then the `chromaticities`); otherwise the config's
//! default for untagged files.

use std::sync::OnceLock;

use crate::meta::{ExrPart, primaries_name};

#[rustfmt::skip]
#[allow(clippy::excessive_precision)]
mod generated;
use generated::*;

pub use generated::Space;

impl Space {
    /// Every space, in the picker's order (`generated.rs`).
    pub const ALL: [Space; generated::ALL.len()] = generated::ALL;

    fn def(self) -> &'static Def {
        &DEFS[self as usize]
    }

    /// As config.toml and the UI name it.
    pub fn name(self) -> &'static str {
        self.def().name
    }

    /// As a person reads it (OCIO's studio config names, shortened).
    pub fn label(self) -> &'static str {
        self.def().label
    }

    /// "Scene-linear", "Encoded" or "Camera log": the picker's headings.
    pub fn group(self) -> &'static str {
        self.def().group
    }

    pub fn from_name(name: &str) -> Option<Space> {
        Space::ALL.into_iter().find(|s| s.name().eq_ignore_ascii_case(name.trim()))
    }

    /// Scene-linear already (a matrix away from ACEScg).
    pub fn is_linear(self) -> bool {
        self.def().curve.is_none() && self != Space::SrgbEncoded
    }
}

/// How a scene-linear picture is shown: an OCIO view on an sRGB display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum View {
    /// "ACES 1.0 - SDR Video" (ACES 1.3 configs): the filmic look Resolve
    /// and Nuke show in an ACES 1.x project.
    #[default]
    Aces10Sdr,
    /// "ACES 2.0 - SDR 100 nits (Rec.709)": ACES 2's output transform.
    Aces20Sdr,
    /// "Un-tone-mapped": the right gamut, the plain sRGB curve, highlights
    /// over 1 clip (WTF's view before OCIO, less the gamut).
    Untonemapped,
}

impl View {
    pub const ALL: [View; 3] = [View::Aces10Sdr, View::Aces20Sdr, View::Untonemapped];

    pub fn name(self) -> &'static str {
        match self {
            View::Aces10Sdr => "aces-1.0-sdr",
            View::Aces20Sdr => "aces-2.0-sdr",
            View::Untonemapped => "untonemapped",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            View::Aces10Sdr => "ACES 1.0 SDR",
            View::Aces20Sdr => "ACES 2.0 SDR",
            View::Untonemapped => "Un-tone-mapped",
        }
    }

    pub fn from_name(name: &str) -> Option<View> {
        View::ALL.into_iter().find(|v| v.name().eq_ignore_ascii_case(name.trim()))
    }

    fn table(self) -> Option<&'static [[f32; 3]]> {
        static ACES10: OnceLock<Vec<[f32; 3]>> = OnceLock::new();
        static ACES20: OnceLock<Vec<[f32; 3]>> = OnceLock::new();
        let (cell, bytes): (_, &'static [u8]) = match self {
            View::Aces10Sdr => (&ACES10, include_bytes!("color/aces-1.0-sdr.lut")),
            View::Aces20Sdr => (&ACES20, include_bytes!("color/aces-2.0-sdr.lut")),
            View::Untonemapped => return None,
        };
        Some(cell.get_or_init(|| {
            let codes = bytes.as_chunks::<2>().0;
            assert_eq!(codes.len(), LUT_N * LUT_N * LUT_N * 3, "a view table of the wrong size");
            codes
                .as_chunks::<3>()
                .0
                .iter()
                .map(|c| std::array::from_fn(|i| f32::from(u16::from_le_bytes(c[i])) / 65535.0))
                .collect()
        }))
    }
}

/// How pictures are shown: the view, the space an EXR naming none is taken
/// to be in (`[color]` in config.toml), and the space someone said one
/// item is in (the viewer's input picker), which beats what its header
/// says and makes even a video or a JPEG go through the view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Look {
    pub view: View,
    pub untagged: Space,
    pub forced: Option<Space>,
}

impl Look {
    /// As the cache key and thumbd's `look=` hold it:
    /// `<view>+<untagged>`, then `+<forced>` when there is one.
    pub fn tag(self) -> String {
        let mut t = format!("{}+{}", self.view.name(), self.untagged.name());
        if let Some(f) = self.forced {
            t = t + "+" + f.name();
        }
        t
    }

    pub fn from_tag(tag: &str) -> Option<Look> {
        let mut parts = tag.split('+');
        let view = View::from_name(parts.next()?)?;
        let untagged = Space::from_name(parts.next()?)?;
        let forced = match parts.next() {
            Some(f) => Some(Space::from_name(f)?),
            None => None,
        };
        parts.next().is_none().then_some(Look { view, untagged, forced })
    }

    pub fn with(self, forced: Option<Space>) -> Look {
        Look { forced, ..self }
    }
}

/// What an EXR part's header says its pixels are, if anything: FUK's
/// `fuk/colorSpace` (also `colorSpace` and OIIO's `oiio:ColorSpace`, by
/// name), else its chromaticities. Rec.709 chromaticities mean linear
/// Rec.709 (EXR has no transfer function: pixels are linear unless a
/// colour space name says otherwise).
pub fn detect(part: &ExrPart) -> Option<Space> {
    if let Some(s) = part.color_space.as_deref().and_then(space_from_label) {
        return Some(s);
    }
    match part.chromaticities.as_ref().and_then(primaries_name)? {
        "Rec.709 / sRGB" => Some(Space::LinRec709),
        "ACES AP0" => Some(Space::Aces2065),
        "ACES AP1" => Some(Space::AcesCg),
        "Rec.2020" => Some(Space::LinRec2020),
        "P3-D65" => Some(Space::LinP3D65),
        _ => None,
    }
}

/// A colour space name as apps write it into headers: OCIO's studio config
/// names and aliases, and FUK's keys.
fn space_from_label(label: &str) -> Option<Space> {
    let l = label.trim().to_ascii_lowercase();
    Space::ALL.into_iter().find(|s| s.name() == l || s.def().aliases.contains(&l.as_str()))
}

/// One input space through one view: built once per picture, applied to
/// every pixel.
pub struct Transform {
    decode: Decode,
    m: [[f32; 3]; 3],
    table: Option<&'static [[f32; 3]]>,
}

/// An encoded space's way back to linear.
enum Decode {
    None,
    Srgb,
    Curve(&'static [f32]),
}

impl Transform {
    pub fn new(input: Space, view: View) -> Transform {
        let def = input.def();
        let table = view.table();
        // Un-tone-mapped goes straight to linear Rec.709: fold that in.
        let m = match table {
            Some(_) => def.to_acescg,
            None => mul(ACESCG_TO_LIN_REC709, def.to_acescg),
        };
        let decode = match (input, def.curve) {
            (Space::SrgbEncoded, _) => Decode::Srgb,
            (_, Some(i)) => Decode::Curve(curve(i)),
            (_, None) => Decode::None,
        };
        Transform { decode, m, table }
    }

    /// A pixel's display value (sRGB-encoded, 8-bit).
    pub fn apply(&self, rgb: [f32; 3]) -> [u8; 3] {
        match self.table {
            Some(_) => self.display(rgb).map(|v| (v * 255.0 + 0.5) as u8),
            // The plain curve: from its table, straight to 8 bits.
            None => self.linear(rgb).map(srgb_encode_fast),
        }
    }

    /// A pixel's display value, 0..1.
    pub fn display(&self, rgb: [f32; 3]) -> [f32; 3] {
        let c = self.linear(rgb);
        match self.table {
            Some(t) => tetrahedral(t, c.map(acescct)).map(|v| v.clamp(0.0, 1.0)),
            None => c.map(|v| f32::from(crate::thumbs::srgb_encode(v)) / 255.0),
        }
    }

    /// ACEScg (linear Rec.709 for Un-tone-mapped).
    fn linear(&self, rgb: [f32; 3]) -> [f32; 3] {
        let c = rgb.map(|v| if v.is_finite() { v } else { 0.0 });
        let c = match self.decode {
            Decode::None => c,
            Decode::Srgb => c.map(srgb_decode),
            Decode::Curve(t) => c.map(|v| decode_curve(t, v)),
        };
        apply3(&self.m, c)
    }

    /// The whole transform as an `n`^3 `.cube` (code values 0..1 in,
    /// display values out), for ffmpeg's `lut3d` filter: how an encoded
    /// video plays through a picked space.
    pub fn cube(&self, n: usize) -> String {
        use std::fmt::Write;
        let mut out = format!("# WTF colour view\nLUT_3D_SIZE {n}\nDOMAIN_MIN 0 0 0\nDOMAIN_MAX 1 1 1\n");
        let at = |i: usize| i as f32 / (n - 1) as f32;
        // .cube runs red fastest.
        for b in 0..n {
            for g in 0..n {
                for r in 0..n {
                    let [x, y, z] = self.display([at(r), at(g), at(b)]);
                    let _ = writeln!(out, "{x:.6} {y:.6} {z:.6}");
                }
            }
        }
        out
    }
}

/// Curve `i` from `curves.bin`.
fn curve(i: usize) -> &'static [f32] {
    static ALL: OnceLock<Vec<f32>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let bytes: &[u8] = include_bytes!("color/curves.bin");
        bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect()
    });
    &all[i * CURVE_N..(i + 1) * CURVE_N]
}

/// A code value through a baked curve, interpolated; past either end, the
/// last step carried on (a log curve's ends are near straight in code).
fn decode_curve(t: &[f32], v: f32) -> f32 {
    let step = (CURVE_HI - CURVE_LO) / (CURVE_N - 1) as f32;
    let x = (v - CURVE_LO) / step;
    let i = (x.floor().max(0.0) as usize).min(CURVE_N - 2);
    t[i] + (t[i + 1] - t[i]) * (x - i as f32)
}

fn mul(a: [[f32; 3]; 3], b: [[f32; 3]; 3]) -> [[f32; 3]; 3] {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

fn apply3(m: &[[f32; 3]; 3], c: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| m[i][0] * c[0] + m[i][1] * c[1] + m[i][2] * c[2])
}

/// Steps in the curve tables over 0..1: finer than 8-bit output needs in
/// the shadows, where the curves are steepest, and a fraction of powf's
/// cost.
const CURVE_STEPS: usize = 4096;

/// The sRGB curve's inverse (piecewise, IEC 61966-2-1), mirrored below 0.
/// 0..1 from a table, interpolated; beyond that (HDR in an encoded file),
/// computed.
fn srgb_decode(v: f32) -> f32 {
    static TABLE: OnceLock<Vec<f32>> = OnceLock::new();
    let a = v.abs();
    let l = if a <= 1.0 {
        let t = TABLE.get_or_init(|| {
            (0..=CURVE_STEPS).map(|i| srgb_decode_exact(i as f32 / CURVE_STEPS as f32)).collect()
        });
        let x = a * CURVE_STEPS as f32;
        let i = (x as usize).min(CURVE_STEPS - 1);
        t[i] + (t[i + 1] - t[i]) * (x - i as f32)
    } else {
        srgb_decode_exact(a)
    };
    l.copysign(v)
}

fn srgb_decode_exact(a: f32) -> f32 {
    if a <= 0.04045 { a / 12.92 } else { ((a + 0.055) / 1.055).powf(2.4) }
}

/// `thumbs::srgb_encode` from a table: clamped to 0..1 first anyway.
fn srgb_encode_fast(v: f32) -> u8 {
    static TABLE: OnceLock<Vec<u8>> = OnceLock::new();
    let t = TABLE.get_or_init(|| {
        (0..=CURVE_STEPS).map(|i| crate::thumbs::srgb_encode(i as f32 / CURVE_STEPS as f32)).collect()
    });
    let v = if v > 0.0 { v.min(1.0) } else { 0.0 };
    t[(v * CURVE_STEPS as f32 + 0.5) as usize]
}

/// ACEScct (S-2016-001): linear toe below 2^-7, log2 above.
fn acescct(lin: f32) -> f32 {
    if lin <= 0.007_812_5 { 10.540_237 * lin + 0.072_905_53 } else { (lin.log2() + 9.72) / 17.52 }
}

/// Tetrahedral interpolation in an N^3 table (red slowest), input 0..1.
fn tetrahedral(t: &[[f32; 3]], c: [f32; 3]) -> [f32; 3] {
    let n = LUT_N;
    let top = (n - 1) as f32;
    let x = c.map(|v| v.clamp(0.0, 1.0) * top);
    let i = x.map(|v| (v as usize).min(n - 2));
    let (fr, fg, fb) = (x[0] - i[0] as f32, x[1] - i[1] as f32, x[2] - i[2] as f32);
    let at = |dr: usize, dg: usize, db: usize| t[((i[0] + dr) * n + i[1] + dg) * n + i[2] + db];
    // The cube's corner, its far corner, and the two between that bound
    // the tetrahedron holding the point, with their weights.
    let (c1, c2, w) = if fr >= fg {
        if fg >= fb {
            (at(1, 0, 0), at(1, 1, 0), [1.0 - fr, fr - fg, fg - fb, fb])
        } else if fr >= fb {
            (at(1, 0, 0), at(1, 0, 1), [1.0 - fr, fr - fb, fb - fg, fg])
        } else {
            (at(0, 0, 1), at(1, 0, 1), [1.0 - fb, fb - fr, fr - fg, fg])
        }
    } else if fb >= fg {
        (at(0, 0, 1), at(0, 1, 1), [1.0 - fb, fb - fg, fg - fr, fr])
    } else if fb >= fr {
        (at(0, 1, 0), at(0, 1, 1), [1.0 - fg, fg - fb, fb - fr, fr])
    } else {
        (at(0, 1, 0), at(1, 1, 0), [1.0 - fg, fg - fr, fr - fb, fb])
    };
    let (c0, c3) = (at(0, 0, 0), at(1, 1, 1));
    std::array::from_fn(|k| w[0] * c0[k] + w[1] * c1[k] + w[2] * c2[k] + w[3] * c3[k])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Within `tol` of OCIO on every channel of `want`'s samples, and
    /// within 1 on most.
    fn agrees(view: View, want: &[[u8; 3]], tol: u8) {
        let t = Transform::new(Space::AcesCg, view);
        let mut off = 0;
        for (s, w) in SAMPLES.iter().zip(want) {
            let got = t.apply(*s);
            for k in 0..3 {
                let d = got[k].abs_diff(w[k]);
                assert!(d <= tol, "{view:?} {s:?}: got {got:?}, OCIO {w:?}");
                off += usize::from(d > 1);
            }
        }
        assert!(off <= 2, "{view:?}: {off} channels more than 1 off");
    }

    #[test]
    fn views_agree_with_ocio() {
        agrees(View::Aces10Sdr, &WANT_ACES_1_0_SDR, 3);
        agrees(View::Aces20Sdr, &WANT_ACES_2_0_SDR, 3);
        agrees(View::Untonemapped, &WANT_UNTONEMAPPED, 1);
    }

    #[test]
    fn encoded_spaces_agree_with_ocio() {
        assert_eq!(WANT_CODES.len(), Space::ALL.iter().filter(|s| !s.is_linear()).count());
        for (space, want) in WANT_CODES {
            let t = Transform::new(*space, View::Aces10Sdr);
            for (c, w) in CODES.iter().zip(want) {
                let got = t.apply(*c);
                assert!(
                    got.iter().zip(w).all(|(a, b)| a.abs_diff(*b) <= 2),
                    "{space:?} {c:?}: {got:?} vs OCIO {w:?}"
                );
            }
        }
    }

    #[test]
    fn a_cube_holds_the_transform() {
        let t = Transform::new(Space::LogC3, View::Aces10Sdr);
        let cube = t.cube(5);
        let rows: Vec<Vec<f32>> = cube
            .lines()
            .filter(|l| l.starts_with(|c: char| c.is_ascii_digit()))
            .map(|l| l.split(' ').map(|v| v.parse().unwrap()).collect())
            .collect();
        assert!(cube.contains("LUT_3D_SIZE 5"));
        assert_eq!(rows.len(), 125);
        // Red runs fastest: row 1 is (0.25, 0, 0), row 5 is (0, 0.25, 0).
        assert_eq!(rows[1], t.display([0.25, 0.0, 0.0]).map(|v| (v * 1e6).round() / 1e6));
        assert_eq!(rows[5], t.display([0.0, 0.25, 0.0]).map(|v| (v * 1e6).round() / 1e6));
    }

    #[test]
    fn inputs_meet_in_acescg() {
        // Mid grey is mid grey in every linear space (same white).
        let aces = Transform::new(Space::AcesCg, View::Aces10Sdr).apply([0.18; 3]);
        for s in [Space::LinRec709, Space::LinRec2020, Space::LinP3D65] {
            let got = Transform::new(s, View::Aces10Sdr).apply([0.18; 3]);
            assert!(got.iter().zip(aces).all(|(a, b)| a.abs_diff(b) <= 1), "{s:?}: {got:?} vs {aces:?}");
        }
        // sRGB-encoded 0.5 is linear 0.214.
        let enc = Transform::new(Space::SrgbEncoded, View::Untonemapped).apply([0.5; 3]);
        assert_eq!(enc, [128; 3]);
        // Linear Rec.709 through Un-tone-mapped is the sRGB curve alone.
        let lin = Transform::new(Space::LinRec709, View::Untonemapped);
        assert_eq!(lin.apply([0.18, 1.0, 0.0]), [118, 255, 0]);
        assert_eq!(lin.apply([f32::NAN, -1.0, 7.0]), [0, 0, 255]);
    }

    #[test]
    fn curve_tables_match_the_curves() {
        for i in 0..=1000 {
            let v = i as f32 / 1000.0;
            assert!((srgb_decode(v) - srgb_decode_exact(v)).abs() < 2e-5, "{v}");
            assert!(srgb_encode_fast(v).abs_diff(crate::thumbs::srgb_encode(v)) <= 1, "{v}");
        }
        assert!((srgb_decode(-0.5) + srgb_decode_exact(0.5)).abs() < 2e-5);
        assert!((srgb_decode(1.5) - srgb_decode_exact(1.5)).abs() < 1e-6);
        assert_eq!((srgb_encode_fast(f32::NAN), srgb_encode_fast(9.0)), (0, 255));
    }

    #[test]
    fn headers_name_their_space() {
        let part = |cs: Option<&str>, chroma: Option<[f32; 8]>| ExrPart {
            color_space: cs.map(str::to_owned),
            chromaticities: chroma,
            ..ExrPart::default()
        };
        let rec709 = [0.64, 0.33, 0.30, 0.60, 0.15, 0.06, 0.3127, 0.3290];
        let ap1 = [0.713, 0.293, 0.165, 0.830, 0.128, 0.044, 0.32168, 0.33767];
        assert_eq!(detect(&part(None, None)), None);
        assert_eq!(detect(&part(None, Some(rec709))), Some(Space::LinRec709));
        assert_eq!(detect(&part(None, Some(ap1))), Some(Space::AcesCg));
        // FUK's name wins over its chromaticities (sRGB keeps Rec.709's).
        assert_eq!(detect(&part(Some("sRGB"), Some(rec709))), Some(Space::SrgbEncoded));
        assert_eq!(detect(&part(Some("ACEScg"), Some(rec709))), Some(Space::AcesCg));
        assert_eq!(detect(&part(Some("Linear"), None)), Some(Space::LinRec709));
        assert_eq!(detect(&part(Some("ACES - ACES2065-1"), None)), Some(Space::Aces2065));
        assert_eq!(detect(&part(Some("Something custom"), Some(ap1))), Some(Space::AcesCg));
        // OCIO's names and aliases, any case.
        assert_eq!(detect(&part(Some("ARRI LogC3 (EI800)"), None)), Some(Space::LogC3));
        assert_eq!(detect(&part(Some("acescct_ap1"), None)), Some(Space::AcesCct));
        assert_eq!(detect(&part(Some("Utility - sRGB - Texture"), None)), Some(Space::SrgbEncoded));
    }

    #[test]
    fn names_round_trip() {
        for s in Space::ALL {
            assert_eq!(Space::from_name(s.name()), Some(s));
        }
        for v in View::ALL {
            assert_eq!(View::from_name(v.name()), Some(v));
        }
        assert_eq!(View::from_name("nope"), None);
        let look = Look { view: View::Aces20Sdr, untagged: Space::AcesCg, forced: None };
        assert_eq!(look.tag(), "aces-2.0-sdr+acescg");
        assert_eq!(Look::from_tag(&look.tag()), Some(look));
        let forced = look.with(Some(Space::LogC3));
        assert_eq!(forced.tag(), "aces-2.0-sdr+acescg+arri-logc3");
        assert_eq!(Look::from_tag(&forced.tag()), Some(forced));
        assert_eq!(Look::from_tag("aces-2.0-sdr"), None);
        assert_eq!(Look::from_tag("aces-2.0-sdr+acescg+nope"), None);
        assert_eq!(Look::from_tag("aces-2.0-sdr+acescg+acescg+acescg"), None);
    }
}
