//! Burn-ins: a line of text in each of six places on every frame, and a
//! watermark across the middle, drawn by ffmpeg's drawtext in JetBrains
//! Mono (SIL OFL 1.1, shipped in the binary with its licence beside it in
//! `assets/fonts`).
//!
//! No text goes into the filtergraph itself: each text is written to a
//! file in the cache, named for what's in it, and ffmpeg runs in the
//! cache folder, so the graph only names `fonts/...` and `burn/...`
//! (nothing to escape, drive letters included). Only drawtext's own
//! expansion applies to what's in the files: `\` and `%` are escaped
//! there, and `{frame}` and `{timecode}` become `%{eif:...}` sums on `n`,
//! the frame being drawn.

use std::path::Path;

use xxhash_rust::xxh3::xxh3_64;

pub const FONT: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf");
const FONT_FILE: &str = "fonts/JetBrainsMono-Regular.ttf";

/// The tokens a burn-in or watermark can use, for the dialog.
pub const TOKENS: &[&str] = &[
    "name", "file", "shot", "version", "frame", "timecode", "range", "fps", "res", "colour", "codec", "date",
    "project", "user",
];

/// What to draw. `slots` go top left, top centre, top right, bottom left,
/// bottom centre, bottom right; empty ones are left out.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Burn {
    pub slots: [String; 6],
    pub watermark: String,
    /// The watermark's opacity, 0..1.
    pub opacity: f32,
    /// Today, by the user's clock (the app knows it; UTC if not given).
    pub date: String,
    /// The project's name.
    pub project: String,
}

impl Burn {
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(|s| s.trim().is_empty()) && self.watermark.trim().is_empty()
    }
}

/// What the tokens stand for, for one item.
#[derive(Debug, Clone, Default)]
pub struct Vars {
    /// `plate` (a sequence's prefix without its separator, a file's stem).
    pub name: String,
    /// `plate.####.exr`, `ref.mov`.
    pub file: String,
    pub shot: String,
    pub version: String,
    pub range: String,
    pub fps: String,
    pub res: String,
    pub colour: String,
    pub codec: String,
    /// The first frame's number, for `{frame}`.
    pub first: u64,
    /// The first frame's timecode as a count of frames at `rate` a second.
    pub tc_start: u64,
    /// Timecode frames a second (the rate rounded: 23.976 counts as 24).
    pub rate: u64,
}

/// `template` with its tokens filled in, as drawtext reads text: `\` and
/// `%` escaped, `{frame}` and `{timecode}` counting with each frame. An
/// unknown `{token}` stays as written.
pub fn fill(template: &str, v: &Vars, b: &Burn) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        out.push_str(&esc(&rest[..i]));
        let after = &rest[i + 1..];
        let Some(j) = after.find('}') else {
            out.push_str(&esc(&rest[i..]));
            return out;
        };
        match value(&after[..j], v, b) {
            Some(text) => out.push_str(&text),
            None => out.push_str(&esc(&rest[i..i + j + 2])),
        }
        rest = &after[j + 1..];
    }
    out.push_str(&esc(rest));
    out
}

/// drawtext's expansion: a backslash takes the next character as it is.
fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('%', "\\%")
}

fn value(token: &str, v: &Vars, b: &Burn) -> Option<String> {
    let plain = match token {
        "name" => v.name.clone(),
        "file" => v.file.clone(),
        "shot" => v.shot.clone(),
        "version" => v.version.clone(),
        "range" => v.range.clone(),
        "fps" => v.fps.clone(),
        "res" => v.res.clone(),
        "colour" | "color" => v.colour.clone(),
        "codec" => v.codec.clone(),
        "date" if b.date.trim().is_empty() => utc_date(std::time::SystemTime::now()),
        "date" => b.date.trim().to_owned(),
        "project" => b.project.clone(),
        "user" => std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default(),
        "frame" => return Some(format!("%{{eif:n+{}:d}}", v.first)),
        "timecode" => {
            let (n, r) = (format!("(n+{})", v.tc_start), v.rate.max(1));
            let part = |e: String| format!("%{{eif:{e}:d:2}}");
            return Some(
                [
                    part(format!("mod(trunc({n}/{}),24)", r * 3600)),
                    part(format!("mod(trunc({n}/{}),60)", r * 60)),
                    part(format!("mod(trunc({n}/{r}),60)")),
                    part(format!("mod({n},{r})")),
                ]
                .join(":"),
            );
        }
        _ => return None,
    };
    Some(esc(&plain))
}

/// `YYYY-MM-DD` in UTC.
fn utc_date(t: std::time::SystemTime) -> String {
    let days = t.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() / 86400) as i64;
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The drawtext filters for `burn` on a frame `h` high, their font and
/// texts written under `root` (where ffmpeg will run).
pub fn filters(burn: &Burn, v: &Vars, h: u32, root: &Path) -> Result<Vec<String>, String> {
    cached(root, FONT_FILE, FONT)?;
    let size = (h / 40).max(10);
    let margin = (h / 40).max(8);
    let border = (size / 4).max(2);
    let mut out = Vec::new();
    for (i, t) in burn.slots.iter().enumerate() {
        if t.trim().is_empty() {
            continue;
        }
        let file = text_file(root, &fill(t.trim(), v, burn))?;
        let x = match i % 3 {
            0 => format!("{margin}"),
            1 => "(w-text_w)/2".to_owned(),
            _ => format!("w-text_w-{margin}"),
        };
        // By the line's height, so a row of slots shares one baseline.
        let y = if i < 3 { format!("{margin}") } else { format!("h-line_h-{margin}") };
        out.push(format!(
            "drawtext=fontfile={FONT_FILE}:textfile={file}:fontsize={size}:fontcolor=white:\
             box=1:boxcolor=black@0.5:boxborderw={border}:x={x}:y={y}"
        ));
    }
    if !burn.watermark.trim().is_empty() {
        let file = text_file(root, &fill(burn.watermark.trim(), v, burn))?;
        let opacity = burn.opacity.clamp(0.0, 1.0);
        out.push(format!(
            "drawtext=fontfile={FONT_FILE}:textfile={file}:fontsize={}:fontcolor=white@{opacity:.2}:\
             x=(w-text_w)/2:y=(h-text_h)/2",
            (h / 10).max(12)
        ));
    }
    Ok(out)
}

/// A text's file, `burn/<hash>.txt` under `root`.
fn text_file(root: &Path, text: &str) -> Result<String, String> {
    let name = format!("burn/{:016x}.txt", xxh3_64(text.as_bytes()));
    cached(root, &name, text.as_bytes())?;
    Ok(name)
}

/// `bytes` at `root/rel`, written unless it's there already.
fn cached(root: &Path, rel: &str, bytes: &[u8]) -> Result<(), String> {
    let file = root.join(rel);
    if std::fs::metadata(&file).is_ok_and(|m| m.len() == bytes.len() as u64) {
        return Ok(());
    }
    let dir = file.parent().expect("a cached file has a folder");
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = dir.join(format!(".{}.{}.tmp", xxh3_64(rel.as_bytes()), std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    // Another WTF on this cache may have written it (and have it open).
    if let Err(e) = std::fs::rename(&tmp, &file) {
        let _ = std::fs::remove_file(&tmp);
        if !file.exists() {
            return Err(format!("{}: {e}", file.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars() -> Vars {
        Vars {
            name: "sh010_comp_v003".into(),
            file: "sh010_comp_v003.####.exr".into(),
            shot: "sh010".into(),
            version: "v003".into(),
            range: "1001-1240".into(),
            fps: "24".into(),
            res: "4096×2160".into(),
            colour: "ACEScg → ACES 1.0 SDR".into(),
            codec: "H.264".into(),
            first: 1001,
            tc_start: 1001,
            rate: 24,
        }
    }

    #[test]
    fn tokens_fill_and_the_rest_is_escaped() {
        let b = Burn { date: "2026-12-25".into(), project: "demo".into(), ..Burn::default() };
        let v = vars();
        assert_eq!(fill("{shot} {version} · {date}", &v, &b), "sh010 v003 · 2026-12-25");
        assert_eq!(fill("50% \\ {nope} {", &v, &b), "50\\% \\\\ {nope} {");
        assert_eq!(fill("{frame}", &v, &b), "%{eif:n+1001:d}");
        assert_eq!(
            fill("{timecode}", &v, &b),
            "%{eif:mod(trunc((n+1001)/86400),24):d:2}:%{eif:mod(trunc((n+1001)/1440),60):d:2}:\
             %{eif:mod(trunc((n+1001)/24),60):d:2}:%{eif:mod((n+1001),24):d:2}"
        );
        // A value is text, never an expansion.
        let odd = Vars { name: "100%{x}".into(), ..vars() };
        assert_eq!(fill("{name}", &odd, &b), "100\\%{x}");
        assert_eq!(
            utc_date(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_798_200_000)),
            "2026-12-25"
        );
        assert_eq!(utc_date(std::time::UNIX_EPOCH), "1970-01-01");
    }

    #[test]
    fn filters_name_only_files_under_the_root() {
        let root = std::env::temp_dir().join(format!("wtf-burn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut b = Burn { watermark: "FOR REVIEW".into(), opacity: 0.3, ..Burn::default() };
        b.slots[0] = "{name}".into();
        b.slots[5] = "C:\\path: it's [a,b];c".into();
        let f = filters(&b, &vars(), 1080, &root).unwrap();
        assert_eq!(f.len(), 3);
        assert!(f[0].contains("fontsize=27") && f[0].contains(":x=27:y=27"), "{}", f[0]);
        assert!(f[1].contains("x=w-text_w-27:y=h-line_h-27"), "{}", f[1]);
        assert!(f[2].contains("fontcolor=white@0.30") && f[2].contains("fontsize=108"), "{}", f[2]);
        for f in &f {
            assert!(!f.contains('\'') && !f.contains('[') && !f.contains(','), "nothing to escape: {f}");
        }
        assert_eq!(std::fs::read(root.join(FONT_FILE)).unwrap().len(), FONT.len());
        let texts: Vec<String> = std::fs::read_dir(root.join("burn"))
            .unwrap()
            .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap())
            .collect();
        assert!(texts.contains(&"C:\\\\path: it's [a,b];c".to_owned()), "{texts:?}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// `filters` drawn on `frames` black 320×180 frames, in `root`: each
    /// frame's pixels.
    fn render(root: &Path, filters: &[String], frames: u32) -> Option<Vec<Vec<u8>>> {
        use crate::tools::{self, Tools};
        let tools = Tools::find();
        let mut cmd = tools.ffmpeg().ok()?;
        cmd.current_dir(root).args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=320x180:r=24",
        ]);
        cmd.args([
            "-frames:v",
            &frames.to_string(),
            "-vf",
            &filters.join(","),
            "-f",
            "rawvideo",
            "-pix_fmt",
            "gray",
        ]);
        cmd.arg("frames.raw");
        tools::run(cmd, std::time::Duration::from_secs(60)).unwrap();
        let raw = std::fs::read(root.join("frames.raw")).unwrap();
        Some(raw.chunks(320 * 180).map(<[u8]>::to_vec).collect())
    }

    /// The same filter reading `text` as it is, drawtext's expansion off.
    fn literal(root: &Path, filter: &str, text: &str, n: usize) -> String {
        std::fs::write(root.join(format!("literal{n}.txt")), text).unwrap();
        let at = filter.find("textfile=").unwrap();
        let end = at + filter[at..].find(':').unwrap();
        format!("{}textfile=literal{n}.txt:expansion=none{}", &filter[..at], &filter[end..])
    }

    #[test]
    fn ffmpeg_draws_the_text_as_written_and_counts_frames() {
        let root = std::env::temp_dir().join(format!("wtf-burn-draw-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut b = Burn::default();
        // Everything a filtergraph or drawtext would trip on.
        b.slots[0] = "50% it's \\ [a,b];c:d {nope} %{pts}".into();
        b.slots[5] = "{timecode} {frame}".into();
        let f = filters(&b, &vars(), 180, &root).unwrap();
        let Some(drawn) = render(&root, &f, 2) else { return };
        let top = literal(&root, &f[0], "50% it's \\ [a,b];c:d {nope} %{pts}", 0);
        // Ours, frame by frame, against the text as it should come out.
        for (i, want) in ["00:00:41:17 1001", "00:00:41:18 1002"].iter().enumerate() {
            let bottom = literal(&root, &f[1], want, i + 1);
            let expect = render(&root, &[top.clone(), bottom], 2).unwrap();
            assert!(expect[i] == drawn[i], "frame {i}: not {want:?}");
        }
        // Something was drawn, in the corners only.
        let px = |x: usize, y: usize| drawn[0][y * 320 + x];
        assert!((0..60).any(|x| (4..14).any(|y| px(x, y) > 128)), "top left");
        assert!((260..316).any(|x| (166..176).any(|y| px(x, y) > 128)), "bottom right");
        assert_eq!(px(160, 90), 0, "the middle");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
