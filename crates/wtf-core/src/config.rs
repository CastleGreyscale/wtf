//! `config.toml` in the WTF config folder (see `paths`). Every key is
//! optional; a missing or broken file means the defaults.
//!
//! ```toml
//! [cache]
//! max_mb = 2048                # thumbnail cache size before old ones go
//! [thumbs]
//! local_jobs = 0               # thumbnails made at once on local disks; 0 = auto
//! [server]
//! local_fallback_jobs = 2      # ... and on a server share, to go easy on it
//! local_fallback_max_mb = 200  # bigger images on a share wait for a click
//! poll_secs = 30               # re-read an open share folder this often; 0 = never
//!
//! [[open_with]]                # an app for the right-click menu (see `launch`)
//! name = "Nuke"
//! types = ["exr", "dpx", "sequence"]   # extensions, or sequence / folder / *
//! cmd = "nuke {seq_hash}"      # {path} {first} {seq_hash} {seq_printf} {start} {end} {dir}
//! default = false              # double-click opens with this one
//! ```
//!
//! Local folders need no setting: they're watched, so changes show at once.

use std::path::Path;

use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub cache: CacheConfig,
    pub thumbs: ThumbsConfig,
    pub server: ServerConfig,
    pub open_with: Vec<OpenWith>,
}

/// An `[[open_with]]` entry: an app and the command that opens an item in it.
#[derive(Debug, Clone, Deserialize)]
pub struct OpenWith {
    pub name: String,
    #[serde(default)]
    pub types: Vec<String>,
    pub cmd: String,
    #[serde(default)]
    pub default: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct CacheConfig {
    pub max_mb: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ThumbsConfig {
    /// 0 = auto, see `local_jobs()`.
    pub local_jobs: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub local_fallback_jobs: usize,
    pub local_fallback_max_mb: u64,
    pub poll_secs: u64,
}

impl Default for CacheConfig {
    fn default() -> Self {
        // Grid thumbnails measured 3-25 KB, previews 15-60 KB: room for
        // well over 50k items.
        CacheConfig { max_mb: 2048 }
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        // Spec: about 30 s. A poll is one readdir of the open folder, names
        // only: 0.3-0.8 ms for 900 entries over NFS. The NFS client caches
        // folders too (acdirmax, 60 s by default), so a server-side change
        // can take that much longer to show.
        ServerConfig { local_fallback_jobs: 2, local_fallback_max_mb: 200, poll_secs: 30 }
    }
}

impl Config {
    pub fn load(path: &Path) -> Config {
        match std::fs::read_to_string(path) {
            Ok(text) => Config::parse(&text).unwrap_or_else(|e| {
                eprintln!("wtf: ignoring {}: {e}", path.display());
                Config::default()
            }),
            Err(_) => Config::default(),
        }
    }

    pub fn parse(text: &str) -> Result<Config, toml::de::Error> {
        toml::from_str(text)
    }

    /// Thumbnail jobs at once on a local disk. Auto is half the cores, at
    /// most 6: decoding is CPU-bound, and the UI and listing need the rest.
    pub fn local_jobs(&self) -> usize {
        match self.thumbs.local_jobs {
            0 => std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 6)),
            n => n,
        }
    }

    pub fn remote_jobs(&self) -> usize {
        self.server.local_fallback_jobs.max(1)
    }

    pub fn cache_bytes(&self) -> u64 {
        self.cache.max_mb.saturating_mul(1 << 20)
    }

    /// How often an open share folder is re-read; zero = never.
    pub fn poll_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.server.poll_secs)
    }

    pub fn remote_max_bytes(&self) -> u64 {
        self.server.local_fallback_max_mb.saturating_mul(1 << 20)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_overrides() {
        let d = Config::parse("").unwrap();
        assert_eq!(
            (d.cache.max_mb, d.server.local_fallback_jobs, d.server.local_fallback_max_mb),
            (2048, 2, 200)
        );
        assert!((1..=6).contains(&d.local_jobs()));

        let c = Config::parse("[server]\nlocal_fallback_jobs = 1\n[thumbs]\nlocal_jobs = 3\n").unwrap();
        assert_eq!((c.remote_jobs(), c.local_jobs(), c.cache.max_mb), (1, 3, 2048));
        assert_eq!(d.poll_interval().as_secs(), 30);
        assert!(Config::parse("[server]\npoll_secs = 0\n").unwrap().poll_interval().is_zero());
        assert!(Config::parse("[cache]\nmax_mb = \"lots\"\n").is_err());
        let o = Config::parse("[[open_with]]\nname = \"mpv\"\ntypes = [\"mov\"]\ncmd = \"mpv {path}\"\n")
            .unwrap();
        assert_eq!((o.open_with[0].name.as_str(), o.open_with[0].default), ("mpv", false));
        assert!(d.open_with.is_empty());
    }
}
