//! `/etc/thumbd.toml`. Only `roots` is required:
//!
//! ```toml
//! bind = "0.0.0.0:8484"       # better: the LAN address, e.g. "192.168.4.24:8484"
//! roots = ["/mnt/raid/assets", "/mnt/raid/archive"]   # the only folders it reads
//! cache_dir = "/var/cache/thumbd"
//! cache_max_gb = 100          # thumbnails past this go, least recently used first
//! full_cache_gb = 20          # full frames for WTF's viewer at 100%, kept apart
//! meta_rows = 2000000         # metadata entries kept
//! workers = 8                 # requests at once; each makes what it was asked for
//! background_jobs = 4         # enqueued and scanned thumbnails made at once
//! ```

use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub bind: String,
    pub roots: Vec<PathBuf>,
    pub cache_dir: PathBuf,
    pub cache_max_gb: u64,
    pub full_cache_gb: u64,
    pub meta_rows: u64,
    pub workers: usize,
    pub background_jobs: usize,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            bind: "0.0.0.0:8484".into(),
            roots: Vec::new(),
            cache_dir: "/var/cache/thumbd".into(),
            // About 65 KB an item (grid + preview + metadata): 1.5M items.
            cache_max_gb: 100,
            // A 4K PNG is about 5-25 MB: a thousand frames or more.
            full_cache_gb: 20,
            meta_rows: 2_000_000,
            workers: 8,
            background_jobs: 4,
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Config, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Config::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Config, String> {
        toml::from_str(text).map_err(|e| e.to_string())
    }

    /// The roots as real paths (symlinks resolved), skipping and reporting
    /// any that aren't there. An error when none are left: thumbd would
    /// have nothing to serve.
    pub fn real_roots(&self) -> Result<Vec<PathBuf>, String> {
        let mut out = Vec::new();
        for r in &self.roots {
            match std::fs::canonicalize(r) {
                Ok(p) if p.is_dir() => out.push(p),
                Ok(p) => eprintln!("thumbd: root {} is not a folder; skipped", p.display()),
                Err(e) => eprintln!("thumbd: root {}: {e}; skipped", r.display()),
            }
        }
        if out.is_empty() {
            return Err("no usable roots: list the folders thumbd may read under `roots`".into());
        }
        Ok(out)
    }

    pub fn cache_bytes(&self) -> u64 {
        self.cache_max_gb.saturating_mul(1 << 30)
    }

    pub fn full_cache_bytes(&self) -> u64 {
        self.full_cache_gb.saturating_mul(1 << 30)
    }
}

/// Why a path is refused, as an HTTP status and a line of text.
#[derive(Debug, PartialEq, Eq)]
pub struct Refused(pub u16, pub String);

/// `raw` as a real file under one of `roots`, or why not. Symlinks are
/// resolved first, so a link inside a root that points outside is refused
/// like any other outside path, and `..` can't climb out.
pub fn allowed(roots: &[PathBuf], raw: &str) -> Result<PathBuf, Refused> {
    let p = Path::new(raw);
    if raw.is_empty() || !p.is_absolute() {
        return Err(Refused(400, "path must be absolute".into()));
    }
    let real = std::fs::canonicalize(p).map_err(|e| Refused(404, format!("{raw}: {e}")))?;
    if !roots.iter().any(|r| real.starts_with(r)) {
        return Err(Refused(403, format!("{raw} is outside the folders thumbd serves")));
    }
    if !real.is_file() {
        return Err(Refused(404, format!("{raw} is not a file")));
    }
    Ok(real)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_unknown_keys() {
        let c = Config::parse("roots = [\"/srv\"]\n").unwrap();
        assert_eq!((c.bind.as_str(), c.workers, c.cache_max_gb), ("0.0.0.0:8484", 8, 100));
        assert_eq!(c.roots, [PathBuf::from("/srv")]);
        // A typo shouldn't silently fall back to a default.
        assert!(Config::parse("root = [\"/srv\"]\n").is_err());
        assert!(Config::default().real_roots().is_err());
    }

    #[test]
    fn the_shipped_example_parses() {
        let c = Config::parse(include_str!("../../../deploy/thumbd/thumbd.toml")).unwrap();
        assert_eq!(c.roots.len(), 3);
        assert!(c.roots.iter().all(|r| !r.to_string_lossy().contains("secure")));
    }

    #[test]
    fn only_files_under_the_roots() {
        let base = std::env::temp_dir().join(format!("thumbd-allowed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/a.png"), b"x").unwrap();
        std::fs::write(base.join("secret.png"), b"x").unwrap();
        let roots = vec![std::fs::canonicalize(&root).unwrap()];
        let s = |p: &Path| p.to_str().unwrap().to_owned();

        assert!(allowed(&roots, &s(&root.join("sub/a.png"))).is_ok());
        assert_eq!(allowed(&roots, &s(&base.join("secret.png"))).unwrap_err().0, 403);
        assert_eq!(allowed(&roots, &s(&root.join("sub/../../secret.png"))).unwrap_err().0, 403);
        assert_eq!(allowed(&roots, &s(&root.join("sub"))).unwrap_err().0, 404);
        assert_eq!(allowed(&roots, &s(&root.join("nope.png"))).unwrap_err().0, 404);
        assert_eq!(allowed(&roots, "sub/a.png").unwrap_err().0, 400);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(base.join("secret.png"), root.join("link.png")).unwrap();
            assert_eq!(allowed(&roots, &s(&root.join("link.png"))).unwrap_err().0, 403);
        }
        std::fs::remove_dir_all(&base).unwrap();
    }
}
