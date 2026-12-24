//! Projects (spec: pull to project): which folder is one, where a pull
//! lands in it, and its manifest of what was pulled.
//!
//! - A project is a local folder holding a `.wtf` folder, or all of the
//!   configured markers (`01_projects` and `02_assets`: Brad's template).
//!   The UI makes the one you're browsing in current and keeps it while you
//!   browse the server.
//! - A pull lands by kind: image files and sequences in `[pull] images`,
//!   video in `video`, audio in `audio`, the rest (folders too) in `other`.
//!   A sequence gets a folder of its own there.
//! - `<project>/.wtf/pulls.toml` records every finished pull; the UI badges
//!   server items found in it as "in project".

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::{Config, PullConfig};
use crate::item::{MediaClass, media_class};
use crate::ops::Target;
use crate::storage;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub root: PathBuf,
    pub name: String,
}

impl Project {
    pub fn at(root: &Path) -> Project {
        let name =
            root.file_name().map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned());
        Project { root: root.to_path_buf(), name }
    }

    fn wtf_dir(&self) -> PathBuf {
        self.root.join(".wtf")
    }

    pub fn manifest_path(&self) -> PathBuf {
        self.wtf_dir().join("pulls.toml")
    }
}

/// Is `dir` itself a project root?
pub fn is_project(dir: &Path, config: &Config) -> bool {
    dir.join(".wtf").is_dir()
        || (!config.project.markers.is_empty() && config.project.markers.iter().all(|m| dir.join(m).is_dir()))
}

/// The project `dir` is in: it or its nearest ancestor that is one. Only on
/// local disks (a project is written to), and never the home folder or a
/// drive root, whatever they hold.
pub fn find(dir: &Path, config: &Config) -> Option<Project> {
    if storage::classify(dir).is_remote() {
        return None;
    }
    let home = crate::places::home_dir();
    let mut cur = Some(dir);
    while let Some(d) = cur {
        if d == home || d.parent().is_none() {
            return None;
        }
        if is_project(d, config) {
            return Some(Project::at(d));
        }
        cur = d.parent();
    }
    None
}

/// The folder (relative to the project) a pull of `target` goes to by
/// default, before any sequence folder.
fn route<'a>(target: &Target, is_dir: bool, pull: &'a PullConfig) -> &'a str {
    if is_dir {
        return &pull.other;
    }
    let ext = match target {
        Target::Path(p) => p.extension().and_then(|e| e.to_str()).unwrap_or(""),
        Target::Sequence { ext, .. } => ext,
    };
    match media_class(ext) {
        MediaClass::Image => &pull.images,
        MediaClass::Video => &pull.video,
        MediaClass::Audio => &pull.audio,
        MediaClass::Scene | MediaClass::Other => &pull.other,
    }
}

/// A sequence's own folder name: its name before the frame number, without
/// the separator (`plate_v2.####.exr` → `plate_v2`).
pub fn sequence_folder(prefix: &str) -> String {
    let name = prefix.trim_end_matches(['.', '_', '-', ' ']);
    if name.is_empty() { "sequence".into() } else { name.to_owned() }
}

/// Where `target`'s files go when pulled into the folder `base`: the folder
/// itself for a file, the sequence's own folder (if configured) for a
/// sequence, `base/<name>` for a folder.
pub fn landing(target: &Target, base: &Path, pull: &PullConfig) -> PathBuf {
    match target {
        Target::Path(p) if p.is_dir() => base.join(p.file_name().unwrap_or_default()),
        Target::Path(_) => base.to_path_buf(),
        Target::Sequence { prefix, .. } if pull.sequence_folders => base.join(sequence_folder(prefix)),
        Target::Sequence { .. } => base.to_path_buf(),
    }
}

/// The default folder `target` is pulled into in `project` (before
/// `landing`).
pub fn default_base(target: &Target, project: &Project, pull: &PullConfig) -> PathBuf {
    let is_dir = matches!(target, Target::Path(p) if p.is_dir());
    project.root.join(route(target, is_dir, pull))
}

/// One finished pull, as `pulls.toml` keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pulled {
    /// The file, the folder, or the sequence's `####` path.
    pub source: String,
    /// Where its files went.
    pub dest: String,
    /// "file" | "sequence" | "folder"
    pub kind: String,
    /// `1001-1240`, sequences only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<String>,
    pub files: u64,
    pub bytes: u64,
    /// UTC, RFC 3339.
    pub at: String,
    /// "size" | "xxhash"
    pub verified: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Manifest {
    #[serde(default)]
    pull: Vec<Pulled>,
}

/// Every pull recorded in `project`, oldest first. A missing or unreadable
/// manifest is an empty one.
pub fn pulls(project: &Project) -> Vec<Pulled> {
    let Ok(text) = std::fs::read_to_string(project.manifest_path()) else { return Vec::new() };
    match toml::from_str::<Manifest>(&text) {
        Ok(m) => m.pull,
        Err(e) => {
            eprintln!("wtf: ignoring {}: {e}", project.manifest_path().display());
            Vec::new()
        }
    }
}

/// Add a pull to the manifest. Appended as text, so an entry written by
/// hand (or a newer WTF) is never rewritten.
pub fn record(project: &Project, entry: &Pulled) -> Result<(), String> {
    let path = project.manifest_path();
    std::fs::create_dir_all(project.wtf_dir())
        .map_err(|e| format!("{}: {e}", project.wtf_dir().display()))?;
    let text = toml::to_string(&Manifest { pull: vec![entry.clone()] }).map_err(|e| e.to_string())?;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let sep = if f.metadata().is_ok_and(|m| m.len() > 0) { "\n" } else { "" };
    f.write_all(format!("{sep}{text}").as_bytes()).map_err(|e| format!("{}: {e}", path.display()))
}

/// `2026-12-24T22:30:05Z` for Unix seconds (no date crate for one format).
pub fn rfc3339(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wtf-project-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn projects_are_found_from_inside() {
        let root = temp("find");
        let proj = root.join("halloween2026");
        for d in ["01_projects/04_comp/shots", "02_assets", "03_pre_pro"] {
            std::fs::create_dir_all(proj.join(d)).unwrap();
        }
        let other = root.join("scratch/.wtf");
        std::fs::create_dir_all(&other).unwrap();
        let cfg = Config::default();
        assert_eq!(find(&proj.join("01_projects/04_comp/shots"), &cfg), Some(Project::at(&proj)));
        assert_eq!(find(&proj, &cfg).unwrap().name, "halloween2026");
        assert_eq!(find(&root.join("scratch"), &cfg), Some(Project::at(&root.join("scratch"))));
        assert_eq!(find(&root, &cfg), None);
        // Markers are all-or-nothing.
        let half = root.join("half");
        std::fs::create_dir_all(half.join("02_assets")).unwrap();
        assert_eq!(find(&half, &cfg), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn pulls_route_by_kind() {
        let root = temp("route");
        std::fs::create_dir_all(root.join("lib/Burning_Flesh")).unwrap();
        let p = Project::at(&root.join("proj"));
        let pull = PullConfig::default();
        let seq = Target::Sequence {
            dir: root.join("lib"),
            prefix: "plate_v2.".into(),
            padding: 4,
            ext: "exr".into(),
        };
        let base = default_base(&seq, &p, &pull);
        assert_eq!(base, p.root.join("02_assets/02_images"));
        assert_eq!(landing(&seq, &base, &pull), p.root.join("02_assets/02_images/plate_v2"));
        let mov = Target::Path(root.join("lib/ref.MOV"));
        assert_eq!(default_base(&mov, &p, &pull), p.root.join("02_assets/06_stock"));
        let wav = Target::Path(root.join("lib/vo.wav"));
        assert_eq!(landing(&wav, &default_base(&wav, &p, &pull), &pull), p.root.join("02_assets/03_audio"));
        let dir = Target::Path(root.join("lib/Burning_Flesh"));
        let base = default_base(&dir, &p, &pull);
        assert_eq!(landing(&dir, &base, &pull), p.root.join("02_assets/06_stock/Burning_Flesh"));
        let flat = PullConfig { sequence_folders: false, ..PullConfig::default() };
        assert_eq!(landing(&seq, &base, &flat), base);
        assert_eq!(sequence_folder("."), "sequence");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn manifest_appends_and_reads_back() {
        let root = temp("manifest");
        let p = Project::at(&root);
        assert!(pulls(&p).is_empty());
        let entry = |n: u64| Pulled {
            source: format!("/mnt/lib/\"quoted\" {n}.####.exr"),
            dest: "/p/02_assets/02_images/x".into(),
            kind: "sequence".into(),
            frames: Some("1001-1240".into()),
            files: 240,
            bytes: n,
            at: rfc3339(1_766_615_405),
            verified: "size".into(),
        };
        record(&p, &entry(1)).unwrap();
        record(&p, &entry(2)).unwrap();
        assert_eq!(pulls(&p), [entry(1), entry(2)]);
        let text = std::fs::read_to_string(p.manifest_path()).unwrap();
        assert_eq!(text.matches("[[pull]]").count(), 2);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn timestamps_are_utc_rfc3339() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(1_766_615_405), "2025-12-24T22:30:05Z");
    }
}
