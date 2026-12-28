//! `config.toml` in the WTF config folder (see `paths`). Every key is
//! optional; a missing or broken file means the defaults.
//!
//! ```toml
//! [cache]
//! max_mb = 2048                # thumbnail cache size before old ones go
//! full_mb = 4096               # full frames the viewer loaded at 100%, kept apart
//! ram_mb = 0                   # RAM for frames of the clip being played; 0 = a quarter of the RAM
//! [thumbs]
//! local_jobs = 0               # thumbnails made at once on local disks; 0 = auto
//! [server]
//! local_fallback_jobs = 2      # ... and on a server share, to go easy on it
//! local_fallback_max_mb = 200  # bigger images on a share wait for a click
//! poll_secs = 30               # re-read an open share folder this often; 0 = never
//! thumb_service = "http://192.168.4.24:8484"  # thumbd on the file server; "" = none
//! [server.thumb_map]           # optional: local folder → its path on the server, where the
//! "/mnt/studio" = "/srv/studio"   # mount doesn't say (SMB, Windows drives); NFS needs none
//!
//! [color]                     # how EXR and HDR previews are shown (OCIO, sRGB display)
//! view = "aces-1.0-sdr"        # or "aces-2.0-sdr", "untonemapped"
//! untagged = "lin-rec709"      # an EXR naming no colour space: or "acescg", "aces2065-1",
//!                              # "lin-rec2020", "lin-p3d65", "srgb"
//!
//! [project]
//! markers = ["01_projects", "02_assets"]  # a folder holding all of these is a project
//!
//! [pull]                       # where "Pull to project" puts things, in the project
//! images = "02_assets/02_images"   # stills and image sequences
//! video = "02_assets/06_stock"
//! audio = "02_assets/03_audio"
//! other = "02_assets/06_stock"     # everything else, folders included
//! sequence_folders = true      # a sequence lands in its own folder
//! verify = "size"              # or "xxhash": read the copy back and compare
//!
//! [tasks]                      # transcodes and the like (see `tasks`)
//! jobs = 2                     # run at once; each ffmpeg uses several cores itself
//! start_frame = 1001           # a movie made into frames is numbered from here
//! shot_pattern = '^[A-Za-z]*\d+'             # burn-ins' {shot} (first group, else the match)
//! version_pattern = '(?:^|[._\- ])([vV]\d+)' # and {version}
//!
//! [ai]                         # the AI backend: search and transcripts (see `ai`)
//! service = "http://127.0.0.1:8485"  # "" = none; another host = a shared one
//! start = true                 # start it here when an AI feature is first used
//! command = []                 # how; [] = WTF's ai/.venv python -m wtf_ai serve
//! index_dir = ""               # "" = WTF's data folder
//! exclude = ["cache/", "preview.png", "*.thumb.jpg"]  # left out of indexing and searches
//!
//! [[open_with]]                # an app for the right-click menu (see `launch`)
//! name = "Nuke"
//! types = ["exr", "dpx", "sequence"]   # extensions, or sequence / folder / *
//! cmd = "nuke {seq_hash}"      # {path} {first} {seq_hash} {seq_printf} {start} {end} {dir}
//! default = false              # double-click opens with this one
//!
//! [[task]]                     # your own task: ffmpeg, in the task queue (see `tasks::recipe`)
//! name = "GIF for chat"
//! types = ["video", "sequence"]  # extensions, or video / image / audio / sequence / *
//! args = "{input} -vf fps=12,scale=480:-2 {out}"  # ffmpeg's arguments, {tokens} filled in
//! output = "{name}_chat.gif"   # or frames, in a folder: "{name}_png/{name}.####.png"
//! folder = "_transcodes"       # the subfolder beside the source it goes in
//! note = "Small, loops"        # a line in the dialog
//! ```
//!
//! Local folders need no setting: they're watched, so changes show at once.

use std::path::Path;

use serde::Deserialize;

use crate::color::{Look, Space, View};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub cache: CacheConfig,
    pub thumbs: ThumbsConfig,
    pub server: ServerConfig,
    pub project: ProjectConfig,
    pub pull: PullConfig,
    pub color: ColorConfig,
    pub tasks: TasksConfig,
    pub ai: AiConfig,
    pub open_with: Vec<OpenWith>,
    /// `[[task]]` entries: your own tasks.
    #[serde(rename = "task")]
    pub recipes: Vec<Recipe>,
}

/// The task queue (`tasks`).
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct TasksConfig {
    /// Jobs run at once.
    pub jobs: usize,
    /// A movie made into frames starts at this number.
    pub start_frame: u64,
    /// Burn-ins' `{shot}` and `{version}`: found in the name by these
    /// (the first group if there is one, else the whole match).
    pub shot_pattern: String,
    pub version_pattern: String,
}

impl Default for TasksConfig {
    fn default() -> Self {
        // An encoder already uses several cores: two keeps the machine
        // busy without a pile of half-done files.
        TasksConfig {
            jobs: 2,
            start_frame: 1001,
            // sh010_comp_v003: sh010, v003.
            shot_pattern: r"^[A-Za-z]*\d+".into(),
            version_pattern: r"(?:^|[._\- ])([vV]\d+)".into(),
        }
    }
}

/// The AI backend (`ai`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct AiConfig {
    /// Its address; "" = no AI features.
    pub service: String,
    /// Start it on this machine (when `service` is local) once an AI
    /// feature is used, and stop it on the way out.
    pub start: bool,
    /// The command that starts it, `--port`, `--parent-pid` and
    /// `--index-dir` added; empty = the python of WTF's `ai/.venv`.
    pub command: Vec<String>,
    /// Where it keeps the index; "" = its default, WTF's data folder.
    pub index_dir: String,
    /// Left out of indexing, transcribing folders and searches (`ai::exclude`).
    pub exclude: Vec<String>,
}

impl Default for AiConfig {
    fn default() -> Self {
        AiConfig {
            service: "http://127.0.0.1:8485".into(),
            start: true,
            command: Vec::new(),
            index_dir: String::new(),
            // FUK's generations go in `cache/`: every try, with its inputs,
            // passes and previews. They were two thirds of a real index.
            exclude: ["cache/", "preview.png", "*.thumb.jpg"].map(String::from).to_vec(),
        }
    }
}

/// The colour view for scene-linear previews (see `color`), by name.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ColorConfig {
    pub view: Option<String>,
    pub untagged: Option<String>,
}

impl ColorConfig {
    /// The view and untagged space named, the defaults for a name WTF
    /// doesn't know (said once on stderr).
    pub fn look(&self) -> Look {
        let mut look = Look::default();
        if let Some(n) = &self.view {
            match View::from_name(n) {
                Some(v) => look.view = v,
                None => eprintln!(
                    "wtf: config.toml: [color] view {n:?} isn't one of {:?}",
                    View::ALL.map(View::name)
                ),
            }
        }
        if let Some(n) = &self.untagged {
            match Space::from_name(n) {
                Some(s) => look.untagged = s,
                None => {
                    eprintln!(
                        "wtf: config.toml: [color] untagged {n:?} isn't one of {:?}",
                        Space::ALL.map(Space::name)
                    )
                }
            }
        }
        look
    }
}

/// What makes a folder a project. A `.wtf` folder always does.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ProjectConfig {
    pub markers: Vec<String>,
}

impl Default for ProjectConfig {
    fn default() -> Self {
        // Brad's project template: every project has these at its top.
        ProjectConfig { markers: vec!["01_projects".into(), "02_assets".into()] }
    }
}

/// Where pulls land, relative to the project, by kind of item.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct PullConfig {
    pub images: String,
    pub video: String,
    pub audio: String,
    pub other: String,
    pub sequence_folders: bool,
    pub verify: Verify,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verify {
    /// The copy's size matches the source's.
    #[default]
    Size,
    /// ...and its xxHash, read back from the disk, matches the source's.
    Xxhash,
}

impl Default for PullConfig {
    fn default() -> Self {
        PullConfig {
            images: "02_assets/02_images".into(),
            video: "02_assets/06_stock".into(),
            audio: "02_assets/03_audio".into(),
            other: "02_assets/06_stock".into(),
            sequence_folders: true,
            verify: Verify::Size,
        }
    }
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

/// A `[[task]]` entry: ffmpeg's arguments for a task of your own. Every
/// key may be left out here: what's missing is said when it's run.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Recipe {
    pub name: String,
    /// What it takes: extensions, or video / image / audio / sequence / *;
    /// none = videos and sequences.
    pub types: Vec<String>,
    /// ffmpeg's arguments, `{tokens}` filled in (see `tasks::recipe`).
    pub args: String,
    /// The file it makes, `{name}` the source's; frames go in a folder.
    pub output: String,
    /// The subfolder beside the source it goes in; "" = `_transcodes`.
    pub folder: String,
    pub note: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct CacheConfig {
    pub max_mb: u64,
    pub full_mb: u64,
    /// The playback cache, in RAM (see `play`); 0 = a quarter of the RAM.
    pub ram_mb: u64,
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
    /// thumbd's address (`http://host:port`); empty = make everything here.
    pub thumb_service: String,
    /// Local folder → the same folder's path on the thumbd machine. NFS
    /// mounts are mapped from mountinfo without this.
    pub thumb_map: std::collections::BTreeMap<String, String>,
}

impl Default for CacheConfig {
    fn default() -> Self {
        // Grid thumbnails measured 3-25 KB, previews 15-60 KB: room for
        // well over 50k items.
        // Full frames: a 4K PNG is about 5-25 MB, so a few hundred of them.
        CacheConfig { max_mb: 2048, full_mb: 4096, ram_mb: 0 }
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        // Spec: about 30 s. A poll is one readdir of the open folder, names
        // only: 0.3-0.8 ms for 900 entries over NFS. The NFS client caches
        // folders too (acdirmax, 60 s by default), so a server-side change
        // can take that much longer to show.
        ServerConfig {
            local_fallback_jobs: 2,
            local_fallback_max_mb: 200,
            poll_secs: 30,
            thumb_service: String::new(),
            thumb_map: Default::default(),
        }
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

    pub fn full_cache_bytes(&self) -> u64 {
        self.cache.full_mb.saturating_mul(1 << 20)
    }

    /// The playback cache's RAM budget: as set, else a quarter of the
    /// machine's (4 GB when that can't be read).
    pub fn ram_cache_bytes(&self) -> u64 {
        match self.cache.ram_mb {
            0 => crate::play::total_memory().map_or(4 << 30, |m| m / 4),
            mb => mb.saturating_mul(1 << 20),
        }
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
    fn the_example_in_the_docs_is_a_config() {
        let doc: String = include_str!("config.rs")
            .lines()
            .filter_map(|l| l.strip_prefix("//!"))
            .skip_while(|l| !l.contains("```toml"))
            .skip(1)
            .take_while(|l| !l.contains("```"))
            .map(|l| format!("{}\n", l.strip_prefix(' ').unwrap_or(l)))
            .collect();
        let c = Config::parse(&doc).unwrap();
        let r = &c.recipes[0];
        assert_eq!(
            (r.name.as_str(), r.output.as_str(), r.folder.as_str()),
            ("GIF for chat", "{name}_chat.gif", "_transcodes")
        );
        assert_eq!((c.open_with[0].name.as_str(), c.tasks.start_frame), ("Nuke", 1001));
        assert_eq!(c.ai, AiConfig::default());
    }

    #[test]
    fn the_burn_in_patterns_as_written_in_the_docs() {
        let c = Config::parse(
            "[tasks]\nshot_pattern = '^[A-Za-z]*\\d+'\nversion_pattern = '(?:^|[._\\- ])([vV]\\d+)'\n",
        )
        .unwrap();
        let d = TasksConfig::default();
        assert_eq!((c.tasks.shot_pattern, c.tasks.version_pattern), (d.shot_pattern, d.version_pattern));
    }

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
        assert_eq!((d.pull.images.as_str(), d.pull.verify), ("02_assets/02_images", Verify::Size));
        let p = Config::parse("[pull]\nverify = \"xxhash\"\nother = \"stock\"\n").unwrap();
        assert_eq!(
            (p.pull.verify, p.pull.other.as_str(), p.pull.video.as_str()),
            (Verify::Xxhash, "stock", "02_assets/06_stock")
        );
        assert_eq!(d.project.markers, ["01_projects", "02_assets"]);
        assert!(d.server.thumb_service.is_empty() && d.server.thumb_map.is_empty());
        let t = Config::parse(
            "[server]\nthumb_service = \"http://wopr:8484\"\n[server.thumb_map]\n\"Z:\\\\assets\" = \"/mnt/raid/assets\"\n",
        )
        .unwrap();
        assert_eq!(t.server.thumb_service, "http://wopr:8484");
        assert_eq!(t.server.thumb_map["Z:\\assets"], "/mnt/raid/assets");
        assert_eq!(d.color.look(), Look::default());
        let c = Config::parse("[color]\nview = \"untonemapped\"\nuntagged = \"ACEScg\"\n").unwrap();
        assert_eq!(c.color.look(), Look { view: View::Untonemapped, untagged: Space::AcesCg, forced: None });
        let bad = Config::parse("[color]\nview = \"filmic\"\n").unwrap();
        assert_eq!(bad.color.look().view, View::Aces10Sdr, "an unknown name keeps the default");
    }
}
