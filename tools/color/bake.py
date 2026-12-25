#!/usr/bin/env python3
"""Bake WTF's colour spaces and views from OpenColorIO's built-in configs.

WTF applies OCIO views without linking OCIO: an input is turned into
ACEScg in Rust (a per-channel curve for an encoded space, then a matrix),
encoded as ACEScct, and looked up in a 65^3 table baked here from the
config's display/view for an sRGB display. This writes, under
crates/wtf-core/src/color/:

- <view>.lut: 65^3 RGB, red slowest, blue fastest, u16 little-endian
  (0..65535 = display code value 0..1).
- curves.bin: each encoded space's curve, code value -> linear, as
  CURVE_N f32 (little-endian) over CURVE_LO..CURVE_HI, one after another.
- generated.rs: the `Space` enum and its table (name, label, group, the
  names headers use for it, the matrix to ACEScg, its curve), and
  reference colours (input -> 8-bit display value, straight from OCIO) the
  Rust tests compare against.

Every space is checked here to be exactly a curve then a matrix (to within
0.5%), so the Rust side's two steps are OCIO's transform.

Needs PyOpenColorIO 2.4+ (the built-in configs). Run from the repo root:
    python3 tools/color/bake.py
The output is committed: WTF's build doesn't need OCIO.
"""

import pathlib

import numpy as np
import PyOpenColorIO as ocio

OUT = pathlib.Path(__file__).resolve().parents[2] / "crates/wtf-core/src/color"
N = 65
DISPLAY = "sRGB - Display"
ACES13 = "studio-config-v2.2.0_aces-v1.3_ocio-v2.4"
ACES20 = "studio-config-v4.0.0_aces-v2.0_ocio-v2.5"
CURVE_N, CURVE_LO, CURVE_HI = 4097, -0.125, 1.125

# (file stem, config, view): the views baked as tables. "Un-tone-mapped"
# is exact in Rust (a matrix and the sRGB curve) and needs no table.
VIEWS = [
    ("aces-1.0-sdr", ACES13, "ACES 1.0 - SDR Video"),
    ("aces-2.0-sdr", ACES20, "ACES 2.0 - SDR 100 nits (Rec.709)"),
]
UNTONEMAPPED = (ACES13, "Un-tone-mapped")

# The spaces WTF knows, in menu order: (Rust variant, OCIO name, WTF name,
# label, group, kind). kind: "linear" (a matrix), "curve" (baked curve and
# a matrix), "srgb" (the sRGB curve, exact in Rust: an encoded EXR can hold
# HDR values past 1, where a table would only extrapolate).
SPACES = [
    ("LinRec709", "Linear Rec.709 (sRGB)", "lin-rec709", "Linear Rec.709", "Scene-linear", "linear"),
    ("AcesCg", "ACEScg", "acescg", "ACEScg", "Scene-linear", "linear"),
    ("Aces2065", "ACES2065-1", "aces2065-1", "ACES2065-1", "Scene-linear", "linear"),
    ("LinRec2020", "Linear Rec.2020", "lin-rec2020", "Linear Rec.2020", "Scene-linear", "linear"),
    ("LinP3D65", "Linear P3-D65", "lin-p3d65", "Linear P3-D65", "Scene-linear", "linear"),
    ("SrgbEncoded", "sRGB Encoded Rec.709 (sRGB)", "srgb", "sRGB (encoded)", "Encoded", "srgb"),
    ("CameraRec709", "Camera Rec.709", "camera-rec709", "Camera Rec.709", "Encoded", "curve"),
    ("AcesCct", "ACEScct", "acescct", "ACEScct", "Encoded", "curve"),
    ("AppleLog", "Apple Log", "apple-log", "Apple Log", "Camera log", "curve"),
    ("LogC3", "ARRI LogC3 (EI800)", "arri-logc3", "ARRI LogC3 (EI800)", "Camera log", "curve"),
    ("LogC4", "ARRI LogC4", "arri-logc4", "ARRI LogC4", "Camera log", "curve"),
    ("BmdFilmGen5", "BMDFilm WideGamut Gen5", "bmdfilm-gen5", "BMD Film Gen5", "Camera log", "curve"),
    ("DavinciIntermediate", "DaVinci Intermediate WideGamut", "davinci-intermediate",
     "DaVinci Intermediate", "Camera log", "curve"),
    ("CanonLog2", "CanonLog2 CinemaGamut D55", "canon-log2", "Canon Log 2", "Camera log", "curve"),
    ("CanonLog3", "CanonLog3 CinemaGamut D55", "canon-log3", "Canon Log 3", "Camera log", "curve"),
    ("VLog", "V-Log V-Gamut", "v-log", "Panasonic V-Log", "Camera log", "curve"),
    ("Log3G10", "Log3G10 REDWideGamutRGB", "red-log3g10", "RED Log3G10", "Camera log", "curve"),
    ("SLog3SGamut3", "S-Log3 S-Gamut3", "slog3-sgamut3", "Sony S-Log3 S-Gamut3", "Camera log", "curve"),
    ("SLog3SGamut3Cine", "S-Log3 S-Gamut3.Cine", "slog3-sgamut3cine", "Sony S-Log3 S-Gamut3.Cine",
     "Camera log", "curve"),
]
# Header names beyond OCIO's own aliases: FUK's `fuk/colorSpace` keys.
EXTRA_ALIASES = {
    "LinRec709": ["linear", "linear rec.709", "linear srgb", "scene_linear"],
    "SrgbEncoded": ["srgb"],
}


def config(name):
    return ocio.Config.CreateFromBuiltinConfig(name)


def apply(proc, rgb):
    a = np.ascontiguousarray(rgb, dtype=np.float32).copy()
    proc.applyRGB(a.reshape(-1))
    return a


def view_proc(cfg, src, view):
    t = ocio.DisplayViewTransform(src=src, display=DISPLAY, view=view)
    return config(cfg).getProcessor(t).getDefaultCPUProcessor()


def to_acescg(space):
    return config(ACES13).getProcessor(space, "ACEScg").getDefaultCPUProcessor()


def decompose(space, kind):
    """(curve samples or None, matrix to ACEScg) for `space`, checked."""
    proc = to_acescg(space)
    v = np.linspace(CURVE_LO, CURVE_HI, CURVE_N, dtype=np.float32)
    if kind == "linear":
        curve = None
        f = lambda x: x  # noqa: E731
    else:
        grey = apply(proc, np.stack([v, v, v], 1))
        # Neutral in, neutral out: the matrix's rows sum to 1, so the grey
        # axis is the curve itself.
        assert np.abs(grey - grey[:, :1]).max() < 1e-3, f"{space}: not neutral"
        curve = grey[:, 0].astype(np.float64)
        if kind == "srgb":
            f = lambda x: np.where(np.abs(x) <= 0.04045, x / 12.92,  # noqa: E731
                                   np.sign(x) * ((np.abs(x) + 0.055) / 1.055) ** 2.4)
        else:
            f = lambda x: np.interp(x, v, curve)  # noqa: E731
    lo, hi = 0.3, 0.7
    base = apply(proc, [[lo, lo, lo]])[0]
    step = f(np.float64(hi)) - f(np.float64(lo))
    m = np.stack([(apply(proc, [[hi if i == j else lo for i in range(3)]])[0] - base) / step
                  for j in range(3)], 1).astype(np.float64)
    x = np.random.default_rng(0).uniform(0.0, 1.0, (2000, 3)).astype(np.float32)
    want = apply(proc, x)
    got = f(x.astype(np.float64)) @ m.T
    err = (np.abs(got - want) / (np.abs(want) + 1e-3)).max()
    assert err < 5e-3, f"{space}: curve + matrix is {err:.1e} off OCIO"
    return (curve if kind == "curve" else None), m


def aliases(variant, space):
    cs = config(ACES13).getColorSpace(space)
    names = [space, *cs.getAliases(), *EXTRA_ALIASES.get(variant, [])]
    seen = []
    for n in names:
        if n.lower() not in seen:
            seen.append(n.lower())
    return seen


def rust_matrix(m):
    return "[" + ", ".join("[" + ", ".join(f"{v:.10f}" for v in r) + "]" for r in m) + "]"


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    g = np.linspace(0.0, 1.0, N, dtype=np.float32)
    grid = np.stack(np.meshgrid(g, g, g, indexing="ij"), -1).reshape(-1, 3)
    for stem, cfg, view in VIEWS:
        out = apply(view_proc(cfg, "ACEScct", view), grid)
        codes = np.round(np.clip(out, 0.0, 1.0) * 65535.0).astype("<u2")
        (OUT / f"{stem}.lut").write_bytes(codes.tobytes())
        print(f"{stem}.lut: {view} ({cfg}), {codes.nbytes} bytes")

    rs = [
        "// @generated by tools/color/bake.py from OpenColorIO's built-in configs\n",
        f"// ({ACES13}, {ACES20}). Don't edit: run the script.\n\n",
        f"/// Points per side of each baked view table.\npub const LUT_N: usize = {N};\n",
        f"/// Each curve in `curves.bin`: this many samples over CURVE_LO..=CURVE_HI.\n",
        f"pub const CURVE_N: usize = {CURVE_N};\npub const CURVE_LO: f32 = {CURVE_LO};\n",
        f"pub const CURVE_HI: f32 = {CURVE_HI};\n\n",
        "/// A picture's colour space, as WTF knows them (OCIO's studio config).\n",
        "#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]\npub enum Space {\n",
    ]
    for i, (variant, space, *_rest) in enumerate(SPACES):
        rs.append(f"    /// `{space}`.\n" + ("    #[default]\n" if i == 0 else "") + f"    {variant},\n")
    rs.append("}\n\n")
    rs.append("/// What WTF knows of a space: `Space as usize` indexes this.\n")
    rs.append("pub struct Def {\n    pub name: &'static str,\n    pub label: &'static str,\n")
    rs.append("    pub group: &'static str,\n    /// Lower-case names headers may use for it (OCIO's).\n")
    rs.append("    pub aliases: &'static [&'static str],\n    pub to_acescg: [[f32; 3]; 3],\n")
    rs.append("    /// Its curve's index in `curves.bin`; None for linear (and sRGB, exact).\n")
    rs.append("    pub curve: Option<usize>,\n}\n\n")
    rs.append(f"pub const ALL: [Space; {len(SPACES)}] = [" + ", ".join(f"Space::{s[0]}" for s in SPACES) + "];\n\n")
    rs.append(f"pub const DEFS: [Def; {len(SPACES)}] = [\n")
    curves = []
    for variant, space, name, label, group, kind in SPACES:
        curve, m = decompose(space, kind)
        index = "None"
        if curve is not None:
            index = f"Some({len(curves)})"
            curves.append(curve)
        names = ", ".join(f'"{a}"' for a in aliases(variant, space))
        rs.append(f'    Def {{\n        name: "{name}",\n        label: "{label}",\n        group: "{group}",\n')
        rs.append(f"        aliases: &[{names}],\n        to_acescg: {rust_matrix(m)},\n        curve: {index},\n    }},\n")
        print(f"{name}: {kind}")
    rs.append("];\n\n")
    (OUT / "curves.bin").write_bytes(np.concatenate(curves).astype("<f4").tobytes())
    rs.append("/// ACEScg to `Linear Rec.709 (sRGB)` (the Un-tone-mapped view's gamut).\n")
    rs.append("pub const ACESCG_TO_LIN_REC709: [[f32; 3]; 3] = "
              + rust_matrix(np.linalg.inv(decompose("Linear Rec.709 (sRGB)", "linear")[1])) + ";\n")

    # Reference colours: scene-linear ACEScg values from deep shadow to
    # well over 1, some saturated, and what OCIO shows for each view.
    rng = np.random.default_rng(7)
    y = np.exp(rng.uniform(np.log(0.003), np.log(12.0), (24, 1)))
    samples = np.vstack([
        [[0.18, 0.18, 0.18], [0.0, 0.0, 0.0], [1.0, 1.0, 1.0], [4.0, 4.0, 4.0], [0.5, 0.1, 0.02]],
        y * rng.uniform(0.6, 1.6, (24, 3)),
    ]).astype(np.float32)
    rs.append("\n/// ACEScg samples for the tests.\n#[cfg(test)]\n")
    rs.append(f"pub const SAMPLES: [[f32; 3]; {len(samples)}] = [\n")
    rs += [f"    [{a:.6f}, {b:.6f}, {c:.6f}],\n" for a, b, c in samples]
    rs.append("];\n")
    for stem, cfg, view in VIEWS + [("untonemapped", *UNTONEMAPPED)]:
        want = np.round(np.clip(apply(view_proc(cfg, "ACEScg", view), samples), 0, 1) * 255).astype(int)
        const = stem.upper().replace("-", "_").replace(".", "_")
        rs.append(f"\n/// `SAMPLES` through \"{view}\", as OCIO shows them (8-bit).\n#[cfg(test)]\n")
        rs.append(f"pub const WANT_{const}: [[u8; 3]; {len(samples)}] = [\n")
        rs += [f"    [{a}, {b}, {c}],\n" for a, b, c in want]
        rs.append("];\n")

    # Code values through every encoded space and ACES 1.0 SDR: a grey
    # ramp plus colours, as OCIO shows them.
    codes = np.array([[0.1, 0.1, 0.1], [0.4, 0.4, 0.4], [0.6, 0.6, 0.6], [0.8, 0.8, 0.8],
                      [0.55, 0.42, 0.33], [0.3, 0.5, 0.62]], dtype=np.float32)
    rs.append("\n/// Code values for the encoded spaces' tests.\n#[cfg(test)]\n")
    rs.append(f"pub const CODES: [[f32; 3]; {len(codes)}] = [\n")
    rs += [f"    [{a}, {b}, {c}],\n" for a, b, c in codes]
    rs.append("];\n\n/// `CODES` in each encoded space through ACES 1.0 SDR, as OCIO shows them.\n")
    rs.append("#[cfg(test)]\npub const WANT_CODES: &[(Space, [[u8; 3]; %d])] = &[\n" % len(codes))
    for variant, space, _n, _l, _g, kind in SPACES:
        if kind == "linear":
            continue
        want = np.round(np.clip(apply(view_proc(ACES13, space, VIEWS[0][2]), codes), 0, 1) * 255).astype(int)
        rows = ", ".join(f"[{a}, {b}, {c}]" for a, b, c in want)
        rs.append(f"    (Space::{variant}, [{rows}]),\n")
    rs.append("];\n")
    (OUT / "generated.rs").write_text("".join(rs))
    print("generated.rs, curves.bin")


if __name__ == "__main__":
    main()
