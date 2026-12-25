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

/// A picture's colour space, as WTF knows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Space {
    /// Linear, Rec.709 / sRGB primaries: Blender's and most renderers'
    /// default, and what an EXR without colour information is assumed to
    /// be unless `[color] untagged` says otherwise.
    #[default]
    LinRec709,
    /// Linear AP1, the ACES working space.
    AcesCg,
    /// Linear AP0, ACES interchange.
    Aces2065,
    LinRec2020,
    LinP3D65,
    /// sRGB-encoded Rec.709 in a float file (FUK's `fuk/colorSpace = sRGB`).
    SrgbEncoded,
}

impl Space {
    pub const ALL: [Space; 6] = [
        Space::LinRec709,
        Space::AcesCg,
        Space::Aces2065,
        Space::LinRec2020,
        Space::LinP3D65,
        Space::SrgbEncoded,
    ];

    /// As config.toml and the UI name it.
    pub fn name(self) -> &'static str {
        match self {
            Space::LinRec709 => "lin-rec709",
            Space::AcesCg => "acescg",
            Space::Aces2065 => "aces2065-1",
            Space::LinRec2020 => "lin-rec2020",
            Space::LinP3D65 => "lin-p3d65",
            Space::SrgbEncoded => "srgb",
        }
    }

    /// As a person reads it (OCIO's studio config names, shortened).
    pub fn label(self) -> &'static str {
        match self {
            Space::LinRec709 => "Linear Rec.709",
            Space::AcesCg => "ACEScg",
            Space::Aces2065 => "ACES2065-1",
            Space::LinRec2020 => "Linear Rec.2020",
            Space::LinP3D65 => "Linear P3-D65",
            Space::SrgbEncoded => "sRGB (encoded)",
        }
    }

    pub fn from_name(name: &str) -> Option<Space> {
        Space::ALL.into_iter().find(|s| s.name().eq_ignore_ascii_case(name.trim()))
    }

    fn to_acescg(self) -> [[f32; 3]; 3] {
        match self {
            Space::LinRec709 | Space::SrgbEncoded => LIN_REC709,
            Space::AcesCg => IDENTITY,
            Space::Aces2065 => ACES2065_1,
            Space::LinRec2020 => LIN_REC2020,
            Space::LinP3D65 => LIN_P3D65,
        }
    }
}

const IDENTITY: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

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

/// How scene-linear pictures are shown: the view, and the space an EXR
/// naming none is taken to be in (`[color]` in config.toml).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Look {
    pub view: View,
    pub untagged: Space,
}

impl Look {
    /// As the cache key and thumbd's `look=` hold it: `<view>+<untagged>`.
    pub fn tag(self) -> String {
        format!("{}+{}", self.view.name(), self.untagged.name())
    }

    pub fn from_tag(tag: &str) -> Option<Look> {
        let (v, s) = tag.split_once('+')?;
        Some(Look { view: View::from_name(v)?, untagged: Space::from_name(s)? })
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

/// A colour space name as apps write it into headers: FUK's keys, OCIO's
/// studio config names and their usual aliases.
fn space_from_label(label: &str) -> Option<Space> {
    let l = label.trim().to_ascii_lowercase();
    let l = l.strip_prefix("aces - ").unwrap_or(&l);
    Some(match l {
        "linear"
        | "linear rec.709"
        | "linear rec.709 (srgb)"
        | "lin_rec709"
        | "lin_srgb"
        | "scene_linear"
        | "linear srgb" => Space::LinRec709,
        "acescg" | "lin_ap1" | "aces cg" => Space::AcesCg,
        "aces2065-1" | "lin_ap0" | "aces" => Space::Aces2065,
        "linear rec.2020" | "lin_rec2020" => Space::LinRec2020,
        "linear p3-d65" | "lin_p3d65" => Space::LinP3D65,
        "srgb" | "srgb encoded rec.709 (srgb)" | "srgb_texture" | "srgb - texture" | "srgb_rec709" => {
            Space::SrgbEncoded
        }
        _ => return None,
    })
}

/// One input space through one view: built once per picture, applied to
/// every pixel.
pub struct Transform {
    m: [[f32; 3]; 3],
    decode_srgb: bool,
    table: Option<&'static [[f32; 3]]>,
}

impl Transform {
    pub fn new(input: Space, view: View) -> Transform {
        let table = view.table();
        // Un-tone-mapped goes straight to linear Rec.709: fold that in.
        let m = match table {
            Some(_) => input.to_acescg(),
            None => mul(ACESCG_TO_LIN_REC709, input.to_acescg()),
        };
        Transform { m, decode_srgb: input == Space::SrgbEncoded, table }
    }

    /// A pixel's display value (sRGB-encoded, 8-bit).
    pub fn apply(&self, rgb: [f32; 3]) -> [u8; 3] {
        let mut c = rgb.map(|v| if v.is_finite() { v } else { 0.0 });
        if self.decode_srgb {
            c = c.map(srgb_decode);
        }
        let c = apply3(&self.m, c);
        match self.table {
            Some(t) => tetrahedral(t, c.map(acescct)).map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8),
            None => c.map(srgb_encode_fast),
        }
    }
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
        let look = Look { view: View::Aces20Sdr, untagged: Space::AcesCg };
        assert_eq!(look.tag(), "aces-2.0-sdr+acescg");
        assert_eq!(Look::from_tag(&look.tag()), Some(look));
        assert_eq!(Look::from_tag("aces-2.0-sdr"), None);
    }
}
