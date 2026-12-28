//! Thumbnails and the cache behind them (spec: thumbnail pipeline v1).
//!
//! Common display-referred formats (PNG, JPEG, TIFF...) decode in process
//! with the `image` crate. Everything else goes through ffmpeg, which
//! scales on its side and pipes back a small PNM image:
//! - EXR and HDR come back as linear float (PFM), and go through the
//!   colour view here (`color`).
//! - DPX, video and the rest come back as 8-bit RGB (PPM), shown as stored:
//!   log DPX looks flat, which is honest about what's on disk.
//! - Audio files come back as a waveform picture (ffmpeg's showwavespic),
//!   always made here: thumbd before audio would only refuse them.
//! - Unless someone set the item's input colour space (the viewer's picker,
//!   kept in `index.sqlite`): then it goes through the view too, by ffmpeg's
//!   `lut3d` and a `.cube` written here, or in process for what the `image`
//!   crate reads.
//!
//! On a share served by thumbd (see `service`), the server makes them and
//! sends the JPEG; this module only falls back to doing it here.
//!
//! Cache: `<cache>/thumbs/ab/<key>.jpg`, keyed on (path, size, mtime, edge
//! length), so a changed file simply misses. `index.sqlite` records
//! bytes and last use for least-recently-used eviction, and caches metadata.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use image::{DynamicImage, ImageDecoder, ImageEncoder, RgbImage};
use rusqlite::{Connection, OptionalExtension, params};

use crate::color::{self, Look, Space, Transform, View};
use crate::group;
use crate::item::{MediaClass, media_class};
use crate::meta::{self, Format, Meta};
use crate::ops::Target;
use crate::seq;
use crate::service::{Fetch, Service};
use crate::storage;
use crate::tools::{self, Tools};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThumbSize {
    /// Grid cells: 176 px wells, at 2x for HiDPI.
    Grid,
    /// The detail panel.
    Preview,
    /// The viewer, fitted to the window: sharp on a 4K screen.
    Large,
    /// The viewer at 100%: every pixel, losslessly (PNG). Kept in its own
    /// cache (`Thumbnailer::full`), so a scrub at 100% can't push out the
    /// thumbnails.
    Full,
}

impl ThumbSize {
    /// The longest edge; Full is never scaled.
    pub fn px(self) -> u32 {
        match self {
            ThumbSize::Grid => 352,
            ThumbSize::Preview => 768,
            ThumbSize::Large => 2560,
            ThumbSize::Full => u32::MAX,
        }
    }

    /// As thumbd's API and the UI name it.
    pub fn name(self) -> &'static str {
        match self {
            ThumbSize::Grid => "grid",
            ThumbSize::Preview => "preview",
            ThumbSize::Large => "large",
            ThumbSize::Full => "full",
        }
    }

    pub fn from_name(name: &str) -> Option<ThumbSize> {
        match name {
            "grid" => Some(ThumbSize::Grid),
            "preview" => Some(ThumbSize::Preview),
            "large" => Some(ThumbSize::Large),
            "full" => Some(ThumbSize::Full),
            _ => None,
        }
    }
}

const JPEG_QUALITY: u8 = 82;
/// The viewer looks closely: fewer artefacts, still a few hundred KB.
const LARGE_JPEG_QUALITY: u8 = 92;
/// A whole EXR read over a slow share; past this something is wrong.
const FFMPEG_TIMEOUT: Duration = Duration::from_secs(60);
/// Bump when `Meta`'s shape changes: older cached rows are then misses, and
/// a thumbd of another version is not asked for metadata.
pub const META_VERSION: i64 = 2;
/// Metadata rows kept by default: plenty for one person's browsing.
const META_ROWS_KEPT: i64 = 200_000;
/// Writes between eviction passes.
const EVICT_EVERY: u64 = 200;
/// Grey under transparent pixels: the image well's colour (--color-image-well).
const MATTE: [f32; 3] = [43.0, 43.0, 43.0];
/// Points along each edge of a view's `.cube` for ffmpeg: the usual size
/// for footage LUTs, and quick for ffmpeg to load on every thumbnail.
const CUBE_N: usize = 33;
/// A waveform's colour: a light grey on the well's.
const WAVE_COLOUR: &str = "0xb4b4b4";

/// How a file becomes pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// image crate, in process.
    Image,
    /// ffmpeg → linear float → sRGB here.
    Linear,
    /// ffmpeg → 8-bit, as stored.
    Ffmpeg,
    /// ffmpeg, one frame 10% in.
    Video,
    /// ffmpeg, the whole file drawn as a waveform.
    Audio,
}

pub fn route(ext: &str) -> Option<Route> {
    let ext = ext.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tga" | "tif" | "tiff" => Route::Image,
        "exr" | "hdr" => Route::Linear,
        "dpx" | "cin" | "psd" | "avif" | "jxl" | "sgi" | "rgb" => Route::Ffmpeg,
        // Camera raw and proprietary cinema formats need their own SDKs.
        "r3d" | "braw" | "ari" => return None,
        _ if media_class(&ext) == MediaClass::Video => Route::Video,
        _ if media_class(&ext) == MediaClass::Audio => Route::Audio,
        _ => return None,
    })
}

/// Whether to read the whole file to make a thumbnail. Video seeks, so it
/// doesn't count against the server size cap.
pub fn reads_whole_file(ext: &str) -> bool {
    !matches!(route(ext), Some(Route::Video) | None)
}

pub fn cache_key(src: &Path, size: u64, mtime: i64, px: u32) -> String {
    frame_key(src, size, mtime, px, None, None)
}

/// `cache_key`, for a video frame `at` seconds in (None: the usual 10%),
/// and a scene-linear picture's `look` (`Look::tag`).
pub fn frame_key(src: &Path, size: u64, mtime: i64, px: u32, at: Option<f64>, look: Option<&str>) -> String {
    use xxhash_rust::xxh3::Xxh3;
    let mut h = Xxh3::new();
    h.update(src.as_os_str().as_encoded_bytes());
    h.update(&size.to_le_bytes());
    h.update(&mtime.to_le_bytes());
    h.update(&px.to_le_bytes());
    if let Some(t) = at {
        // Milliseconds: finer than any frame rate, and stable as text.
        h.update(&((t * 1000.0).round() as i64).to_le_bytes());
    }
    if let Some(l) = look {
        h.update(b"look:");
        h.update(l.as_bytes());
    }
    format!("{:016x}", h.digest())
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

pub struct Cache {
    dir: PathBuf,
    db: Mutex<Connection>,
    max_bytes: u64,
    meta_rows: i64,
    writes: AtomicU64,
    /// File extension of what's stored: jpg, or png for full frames.
    ext: &'static str,
}

impl Cache {
    pub fn open(dir: &Path, max_bytes: u64) -> Result<Cache, String> {
        Cache::open_with(dir, max_bytes, META_ROWS_KEPT as u64)
    }

    /// With room for `meta_rows` metadata entries (thumbd indexes a whole
    /// library, not one person's browsing).
    pub fn open_with(dir: &Path, max_bytes: u64, meta_rows: u64) -> Result<Cache, String> {
        std::fs::create_dir_all(dir.join("thumbs")).map_err(|e| format!("{}: {e}", dir.display()))?;
        let db = Connection::open(dir.join("index.sqlite")).map_err(|e| e.to_string())?;
        // WAL needs shared memory, which network file systems don't give
        // (studio home folders are often NFS).
        let journal = if storage::classify(dir).is_remote() { "DELETE" } else { "WAL" };
        db.execute_batch(&format!(
            "PRAGMA journal_mode = {journal};
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 2000;
             CREATE TABLE IF NOT EXISTS thumbs (
                 key TEXT PRIMARY KEY, src BLOB NOT NULL, bytes INTEGER NOT NULL, last_used INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS thumbs_lru ON thumbs (last_used);
             CREATE TABLE IF NOT EXISTS entries (
                 path BLOB PRIMARY KEY, size INTEGER NOT NULL, mtime INTEGER NOT NULL, ver INTEGER NOT NULL,
                 meta TEXT NOT NULL, last_used INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS entries_lru ON entries (last_used);
             CREATE TABLE IF NOT EXISTS colour (item TEXT PRIMARY KEY, space TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS grouping (item TEXT PRIMARY KEY, together INTEGER NOT NULL);"
        ))
        .map_err(|e| e.to_string())?;
        Ok(Cache {
            dir: dir.to_path_buf(),
            db: Mutex::new(db),
            max_bytes,
            meta_rows: meta_rows.min(i64::MAX as u64) as i64,
            writes: AtomicU64::new(0),
            ext: "jpg",
        })
    }

    /// Stores PNGs (full frames) instead of JPEGs.
    pub fn png(mut self) -> Cache {
        self.ext = "png";
        self
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file(&self, key: &str) -> PathBuf {
        self.dir.join("thumbs").join(&key[..2]).join(format!("{key}.{}", self.ext))
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        // A panic mid-statement leaves nothing half-done in SQLite; carry on.
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The cached thumbnail, if any; marks it used.
    pub fn lookup(&self, key: &str, src: &Path) -> Option<PathBuf> {
        let file = self.file(key);
        let bytes = std::fs::metadata(&file).ok()?.len();
        // Re-inserts the row if index.sqlite was deleted but the files weren't.
        let _ = self.db().execute(
            "INSERT INTO thumbs (key, src, bytes, last_used) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (key) DO UPDATE SET last_used = excluded.last_used",
            params![key, src.as_os_str().as_encoded_bytes(), bytes as i64, now()],
        );
        Some(file)
    }

    pub fn store(&self, key: &str, src: &Path, jpeg: &[u8]) -> Result<PathBuf, String> {
        let file = self.file(key);
        let dir = file.parent().expect("thumb has a parent");
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        // Write then rename: a reader never sees half a JPEG, and two
        // workers making the same thumbnail just replace each other.
        let tmp = dir.join(format!(".{key}.{}.tmp", std::process::id()));
        std::fs::write(&tmp, jpeg).and_then(|_| std::fs::rename(&tmp, &file)).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })?;
        let _ = self.db().execute(
            "INSERT OR REPLACE INTO thumbs (key, src, bytes, last_used) VALUES (?1, ?2, ?3, ?4)",
            params![key, src.as_os_str().as_encoded_bytes(), jpeg.len() as i64, now()],
        );
        if self.writes.fetch_add(1, Ordering::Relaxed) % EVICT_EVERY == EVICT_EVERY - 1 {
            self.evict();
        }
        Ok(file)
    }

    pub fn meta(&self, path: &Path, size: u64, mtime: i64) -> Option<Meta> {
        let db = self.db();
        let key = path.as_os_str().as_encoded_bytes();
        let json: String = db
            .query_row(
                "SELECT meta FROM entries WHERE path = ?1 AND size = ?2 AND mtime = ?3 AND ver = ?4",
                params![key, size as i64, mtime, META_VERSION],
                |r| r.get(0),
            )
            .optional()
            .ok()??;
        let _ = db.execute("UPDATE entries SET last_used = ?2 WHERE path = ?1", params![key, now()]);
        serde_json::from_str(&json).ok()
    }

    pub fn put_meta(&self, path: &Path, size: u64, mtime: i64, meta: &Meta) {
        let Ok(json) = serde_json::to_string(meta) else { return };
        let _ = self.db().execute(
            "INSERT OR REPLACE INTO entries (path, size, mtime, ver, meta, last_used)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![path.as_os_str().as_encoded_bytes(), size as i64, mtime, META_VERSION, json, now()],
        );
    }

    /// Every input colour space set (`Thumbnailer::set_colour`), by name.
    pub fn colours(&self) -> Vec<(PathBuf, String)> {
        let db = self.db();
        let Ok(mut q) = db.prepare("SELECT item, space FROM colour") else { return Vec::new() };
        q.query_map([], |r| Ok((PathBuf::from(r.get::<_, String>(0)?), r.get::<_, String>(1)?)))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    pub fn put_colour(&self, item: &Path, space: Option<&str>) -> Result<(), String> {
        let key = item.to_str().ok_or("a name that isn't valid text can't be kept")?;
        let db = self.db();
        match space {
            Some(s) => {
                db.execute("INSERT OR REPLACE INTO colour (item, space) VALUES (?1, ?2)", params![key, s])
            }
            None => db.execute("DELETE FROM colour WHERE item = ?1", params![key]),
        }
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    /// Every grouping set by hand (`Thumbnailer::set_grouping`).
    pub fn groupings(&self) -> Vec<(PathBuf, bool)> {
        let db = self.db();
        let Ok(mut q) = db.prepare("SELECT item, together FROM grouping") else { return Vec::new() };
        q.query_map([], |r| Ok((PathBuf::from(r.get::<_, String>(0)?), r.get(1)?)))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    pub fn put_grouping(&self, item: &Path, together: Option<bool>) -> Result<(), String> {
        let key = item.to_str().ok_or("a name that isn't valid text can't be kept")?;
        let db = self.db();
        match together {
            Some(t) => db
                .execute("INSERT OR REPLACE INTO grouping (item, together) VALUES (?1, ?2)", params![key, t]),
            None => db.execute("DELETE FROM grouping WHERE item = ?1", params![key]),
        }
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    pub fn total_bytes(&self) -> u64 {
        self.db()
            .query_row("SELECT COALESCE(SUM(bytes), 0) FROM thumbs", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0) as u64
    }

    /// Drop least-recently-used thumbnails until the cache is under 90% of
    /// its cap (so the next few writes don't each trigger a pass). Returns
    /// how many went.
    pub fn evict(&self) -> usize {
        let total = self.total_bytes();
        let db = self.db();
        let _ = db.execute(
            "DELETE FROM entries WHERE rowid IN
             (SELECT rowid FROM entries ORDER BY last_used DESC LIMIT -1 OFFSET ?1)",
            params![self.meta_rows],
        );
        if total <= self.max_bytes {
            return 0;
        }
        let target = self.max_bytes / 10 * 9;
        let victims: Vec<(String, i64)> = {
            let Ok(mut q) = db.prepare("SELECT key, bytes FROM thumbs ORDER BY last_used ASC, rowid ASC")
            else {
                return 0;
            };
            let mut left = total;
            let rows = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)));
            let Ok(rows) = rows else { return 0 };
            rows.flatten()
                .take_while(|(_, b)| {
                    let go = left > target;
                    left = left.saturating_sub(*b as u64);
                    go
                })
                .collect()
        };
        for (key, _) in &victims {
            let _ = std::fs::remove_file(self.file(key));
            let _ = db.execute("DELETE FROM thumbs WHERE key = ?1", params![key]);
        }
        victims.len()
    }
}

/// Makes thumbnails and reads metadata, both through the cache. Shared by
/// the engine's worker threads.
pub struct Thumbnailer {
    pub cache: Cache,
    pub tools: Tools,
    /// thumbd, when configured: asked first for files on its shares. None
    /// in thumbd itself.
    pub service: Option<Service>,
    /// Where full frames go (see `ThumbSize::Full`); None = `cache`.
    pub full: Option<Cache>,
    /// How EXR and HDR are shown (`[color]`); thumbd takes the client's
    /// per request (`frame_in`).
    pub look: Look,
    /// Input colour spaces set by hand: by file, or by a sequence's
    /// pattern (`ops::Target::colour_key`).
    colours: RwLock<HashMap<PathBuf, Space>>,
    /// The `.cube` files written this run.
    cubes: Mutex<HashSet<String>>,
}

impl Thumbnailer {
    pub fn new(cache: Cache, tools: Tools) -> Thumbnailer {
        let colours =
            cache.colours().into_iter().filter_map(|(p, s)| Some((p, Space::from_name(&s)?))).collect();
        for (item, together) in cache.groupings() {
            group::set_by_hand(&item, Some(together));
        }
        Thumbnailer {
            cache,
            tools,
            service: None,
            full: None,
            look: Look::default(),
            colours: RwLock::new(colours),
            cubes: Mutex::default(),
        }
    }

    /// The input colour space set for `src` (a file, or a frame of a
    /// sequence), if one was.
    pub fn colour(&self, src: &Path) -> Option<Space> {
        let set = self.colours.read().unwrap_or_else(|e| e.into_inner());
        if set.is_empty() {
            return None;
        }
        if let Some(s) = set.get(src) {
            return Some(*s);
        }
        let f = seq::parse_frame(src.file_name()?.to_str()?)?;
        set.get(&src.with_file_name(format!("{}{}.{}", f.prefix, "#".repeat(f.padding()), f.ext))).copied()
    }

    /// Say what `item`'s pixels are (None: back to what it says itself),
    /// from now on. `item` as `colour` looks it up.
    pub fn set_colour(&self, item: &Path, space: Option<Space>) -> Result<(), String> {
        self.cache.put_colour(item, space.map(Space::name))?;
        let mut set = self.colours.write().unwrap_or_else(|e| e.into_inner());
        match space {
            Some(s) => set.insert(item.to_path_buf(), s),
            None => set.remove(item),
        };
        Ok(())
    }

    /// Show the numbered files of `targets` as sequences (`together`) or as
    /// files, from now on; the names they then go by. A file stands for all
    /// those numbered like it.
    pub fn set_grouping(&self, targets: &[Target], together: bool) -> Result<Vec<String>, String> {
        let mut items: Vec<(Target, String)> = Vec::new();
        for t in targets {
            let seq = t.numbered_like()?;
            // A hundred files picked are one sequence, read once.
            if !items.iter().any(|(s, _)| *s == seq) {
                items.push((seq, t.display_name()));
            }
        }
        let mut names = Vec::new();
        for (seq, picked) in items {
            let Target::Sequence { prefix, padding, .. } = &seq else { continue };
            let frames = seq.frames()?;
            if together && frames.len() < 2 {
                return Err(format!("Nothing else here is numbered like {picked}"));
            }
            let item = seq.colour_key();
            // What its names say anyway needn't be kept.
            let said = (together != (frames.len() >= group::needed(prefix, *padding))).then_some(together);
            self.cache.put_grouping(&item, said)?;
            group::set_by_hand(&item, said);
            match together {
                true => names.push(seq.display_name()),
                false => names.extend(frames.into_iter().map(|(_, n)| n)),
            }
        }
        Ok(names)
    }

    /// The cache's folder: tasks run ffmpeg here, to name the cubes, the
    /// burn-in font and texts in it by plain relative paths.
    pub fn cache_dir(&self) -> &Path {
        self.cache.dir()
    }

    /// How `src` is shown here: this thumbnailer's look, with the space set
    /// for it.
    pub fn look_for(&self, src: &Path) -> Look {
        self.look.with(self.colour(src))
    }

    /// `space` through `view` as a `.cube` for ffmpeg's `lut3d`, in the
    /// cache folder: written once a run (the tables can change with WTF).
    pub fn cube(&self, view: View, space: Space) -> Result<PathBuf, String> {
        let name = format!("{}+{}.cube", view.name(), space.name());
        let file = self.cache.dir().join("luts").join(&name);
        let mut written = self.cubes.lock().unwrap_or_else(|e| e.into_inner());
        if !written.contains(&name) {
            let dir = file.parent().expect("a cube has a folder");
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
            std::fs::write(&tmp, Transform::new(space, view).cube(CUBE_N)).map_err(|e| e.to_string())?;
            // Another WTF on this cache may have it open (Windows won't
            // replace it then): its copy is the same.
            if let Err(e) = std::fs::rename(&tmp, &file) {
                let _ = std::fs::remove_file(&tmp);
                if !file.exists() {
                    return Err(format!("{}: {e}", file.display()));
                }
            }
            written.insert(name);
        }
        Ok(file)
    }

    fn cache_for(&self, size: ThumbSize) -> Result<&Cache, String> {
        match (size, &self.full) {
            (ThumbSize::Full, Some(full)) => Ok(full),
            // PNGs of several MB each would push every thumbnail out.
            (ThumbSize::Full, None) => Err("full frames need their own cache".into()),
            _ => Ok(&self.cache),
        }
    }

    /// Whether thumbd would make `path`'s thumbnail right now.
    pub fn served(&self, path: &Path) -> bool {
        self.service.as_ref().is_some_and(|s| s.serves(path))
    }

    /// Metadata, from the cache when the file hasn't changed, else from
    /// thumbd or the file's header.
    pub fn meta(&self, path: &Path) -> Meta {
        let Ok((size, mtime)) = meta::stat(path) else { return meta::read(path, &self.tools) };
        if let Some(m) = self.cache.meta(path, size, mtime) {
            return m;
        }
        // Headers are cheap to read over the share too, so anything but an
        // answer from thumbd reads here.
        let m = match self.service.as_ref().map(|s| s.meta(path)) {
            Some(Fetch::Got(m)) => m,
            _ => meta::read(path, &self.tools),
        };
        // A failed read isn't cached: the next attempt may have ffprobe, or
        // the share may answer.
        if m.error.is_none() {
            self.cache.put_meta(path, size, mtime, &m);
        }
        m
    }

    /// How `src` is drawn, its cache key at `size` (and `at`, for a video
    /// frame; other routes have one picture), and the look's tag when it
    /// applies: to scene-linear pictures, and anything with a space set.
    fn key(
        &self,
        src: &Path,
        size: ThumbSize,
        at: Option<f64>,
        look: Look,
    ) -> Result<(Route, String, Option<String>), String> {
        let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("");
        let route = route(ext).ok_or("no preview for this type")?;
        let (bytes, mtime) = meta::stat(src).map_err(|e| e.to_string())?;
        let at = if route == Route::Video { at } else { None };
        let tag = (route == Route::Linear || look.forced.is_some()).then(|| look.tag());
        Ok((route, frame_key(src, bytes, mtime, size.px(), at, tag.as_deref()), tag))
    }

    /// The cached picture, else thumbd's. None when it would have to be
    /// decoded here.
    fn lookup_or_fetch(
        &self,
        src: &Path,
        size: ThumbSize,
        at: Option<f64>,
        (route, key, look): (Route, &str, Option<&str>),
    ) -> Option<Result<PathBuf, String>> {
        let cache = match self.cache_for(size) {
            Ok(c) => c,
            Err(e) => return Some(Err(e)),
        };
        if let Some(hit) = cache.lookup(key, src) {
            return Some(Ok(hit));
        }
        match self.service.as_ref().filter(|_| route != Route::Audio)?.frame(src, size, at, look) {
            Fetch::Got(bytes) => Some(cache.store(key, src, &bytes)),
            // thumbd read the file next to the disk with the same decoders:
            // trying again here would only cost the network.
            Fetch::Failed(why) => Some(Err(why)),
            Fetch::Here => None,
        }
    }

    /// The thumbnail if it costs no decoding here (cached, or made by
    /// thumbd); None otherwise. For files too big to read over a share.
    pub fn without_decoding(&self, src: &Path, size: ThumbSize) -> Option<Result<PathBuf, String>> {
        match self.key(src, size, None, self.look_for(src)) {
            Ok((route, key, tag)) => self.lookup_or_fetch(src, size, None, (route, &key, tag.as_deref())),
            Err(e) => Some(Err(e)),
        }
    }

    /// The thumbnail's JPEG file, from the cache or thumbd, or made now.
    pub fn thumbnail(&self, src: &Path, size: ThumbSize) -> Result<PathBuf, String> {
        self.frame(src, size, None)
    }

    /// `thumbnail`, for a video `at` seconds in (None: 10% in, as the
    /// grid shows it). Full frames are PNG, the rest JPEG.
    pub fn frame(&self, src: &Path, size: ThumbSize, at: Option<f64>) -> Result<PathBuf, String> {
        self.frame_in(src, size, at, self.look_for(src))
    }

    /// `frame`, through `look` rather than this thumbnailer's own: thumbd
    /// shows each client's.
    pub fn frame_in(
        &self,
        src: &Path,
        size: ThumbSize,
        at: Option<f64>,
        look: Look,
    ) -> Result<PathBuf, String> {
        let (route, key, tag) = self.key(src, size, at, look)?;
        if let Some(r) = self.lookup_or_fetch(src, size, at, (route, &key, tag.as_deref())) {
            return r;
        }
        let bytes = self.render(route, src, size, at, look)?;
        self.cache_for(size)?.store(&key, src, &bytes)
    }

    /// `frame`'s file if it's in the disk cache already: no decode, no
    /// thumbd, so it can answer before a queue does.
    pub fn cached(&self, src: &Path, size: ThumbSize, at: Option<f64>) -> Option<PathBuf> {
        let (_, key, _) = self.key(src, size, at, self.look_for(src)).ok()?;
        self.cache_for(size).ok()?.lookup(&key, src)
    }

    /// A drag's picture under the cursor: `src`'s grid thumbnail, if it's
    /// been made, at most `px` across, as PNG. None rather than a decode:
    /// a drag can't wait.
    pub fn drag_icon(&self, src: &Path, px: u32) -> Option<Vec<u8>> {
        let file = self.cached(src, ThumbSize::Grid, None)?;
        let img = image::open(file).ok()?.thumbnail(px, px).to_rgb8();
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(&img, img.width(), img.height(), image::ExtendedColorType::Rgb8)
            .ok()?;
        Some(out)
    }

    /// `frame`'s encoded picture, kept nowhere: for the playback cache,
    /// which holds its own in RAM and would only churn the disk's. A copy
    /// already on disk, or thumbd's, still saves the decode.
    pub fn frame_bytes(&self, src: &Path, size: ThumbSize, at: Option<f64>) -> Result<Vec<u8>, String> {
        self.frame_bytes_in(src, size, at, self.look_for(src))
    }

    /// `frame_bytes` through `look` (playback's, fixed when it opened).
    pub fn frame_bytes_in(
        &self,
        src: &Path,
        size: ThumbSize,
        at: Option<f64>,
        look: Look,
    ) -> Result<Vec<u8>, String> {
        let (route, key, tag) = self.key(src, size, at, look)?;
        if let Some(hit) = self.cache_for(size)?.lookup(&key, src) {
            return std::fs::read(hit).map_err(|e| e.to_string());
        }
        match self
            .service
            .as_ref()
            .filter(|_| route != Route::Audio)
            .map(|s| s.frame(src, size, at, tag.as_deref()))
        {
            Some(Fetch::Got(bytes)) => return Ok(bytes),
            // Its ffmpeg couldn't; the one here may know a newer codec (APV).
            Some(Fetch::Failed(_)) => {}
            _ => {}
        }
        self.render(route, src, size, at, look)
    }

    /// Decode `src` and encode it at `size`.
    fn render(
        &self,
        route: Route,
        src: &Path,
        size: ThumbSize,
        at: Option<f64>,
        look: Look,
    ) -> Result<Vec<u8>, String> {
        let px = size.px();
        // A space set by hand puts display-referred files through the view.
        let forced = look.forced.filter(|_| !matches!(route, Route::Linear | Route::Audio));
        let cube = forced.map(|s| self.cube(look.view, s)).transpose()?;
        let cube = cube.as_deref();
        let rgb = match route {
            Route::Image => match forced {
                Some(s) => decode_image_through(src, px, &Transform::new(s, look.view)),
                None => decode_image(src, px),
            }
            .or_else(|e| {
                // TIFF in particular has variants the image crate doesn't
                // read (float, odd compressions); ffmpeg reads most.
                self.ffmpeg_rgb(src, px, None, &[], cube).map_err(|_| e)
            }),
            Route::Linear => self.ffmpeg_linear(src, px, look),
            Route::Ffmpeg => self.ffmpeg_rgb(src, px, None, &[], cube),
            Route::Video => self.video_frame(src, px, at, cube),
            Route::Audio => self.waveform(src, px.min(ThumbSize::Large.px())),
        }?;
        encode(&rgb, size)
    }

    /// `src`'s first audio stream as a waveform `px` wide (16:9, as the
    /// image wells are), loudest peaks reaching the edges, over the well's
    /// grey. The square-root scale keeps quiet passages visible.
    fn waveform(&self, src: &Path, px: u32) -> Result<RgbImage, String> {
        let (w, h) = (px, (px * 9 / 16) & !1);
        let mut cmd = self.tools.ffmpeg()?;
        cmd.arg("-i").arg(src).args(["-filter_complex"]).arg(format!(
            "[0:a:0]aformat=channel_layouts=mono,\
             showwavespic=s={w}x{h}:colors={WAVE_COLOUR}:scale=sqrt:draw=full:filter=peak"
        ));
        cmd.args(["-frames:v", "1", "-f", "image2pipe", "-c:v", "png", "-"]);
        let png = tools::run(cmd, FFMPEG_TIMEOUT)?;
        let img = image::load_from_memory(&png).map_err(|e| format!("ffmpeg: {e}"))?;
        Ok(over_matte(&img))
    }

    fn video_frame(
        &self,
        src: &Path,
        px: u32,
        at: Option<f64>,
        cube: Option<&Path>,
    ) -> Result<RgbImage, String> {
        let at = at.unwrap_or_else(|| match self.meta(src).format {
            Format::Video(v) => v.duration.unwrap_or(0.0) * 0.1,
            _ => 0.0,
        });
        // 10% in skips slates and fades; a clip too short to seek into
        // gets its first frame.
        match self.ffmpeg_rgb(src, px, Some(at), &[], cube) {
            Err(_) if at > 0.0 => self.ffmpeg_rgb(src, px, None, &[], cube),
            r => r,
        }
    }

    fn ffmpeg_args(
        &self,
        src: &Path,
        px: u32,
        seek: Option<f64>,
        input: &[String],
        float: bool,
        cube: Option<&Path>,
    ) -> Result<std::process::Command, String> {
        // Linear float (PFM), or 8-bit RGB (PPM).
        let (pix, codec) = if float { ("gbrpf32le", "pfm") } else { ("rgb24", "ppm") };
        let mut cmd = self.tools.ffmpeg()?;
        if let Some(t) = seek {
            // Before -i: a fast keyframe seek, not decoding up to it.
            cmd.arg("-ss").arg(format!("{t:.3}"));
        }
        cmd.args(input).arg("-i").arg(src);
        // Fit in px × px, never upscale; area averaging (in linear light
        // for the float route, which is the point of asking for floats).
        // Floats go through zscale where there is one: ffmpeg 9's scaler
        // clamps them to 0..1, and the view needs the highlights.
        let mut vf = if float && self.tools.has_zscale() {
            format!(
                "zscale=w='if(gte(iw,ih),min({px},iw),-1)':h='if(gte(iw,ih),-1,min({px},ih))':filter=bilinear"
            )
        } else {
            // Into 16 bits for a cube, exactly: swscale's quick path there
            // is a level or two out, which a log curve makes several.
            let exact = if cube.is_some() { "+accurate_rnd" } else { "" };
            format!(
                "scale=w='min({px},iw)':h='min({px},ih)':force_original_aspect_ratio=decrease:flags=area{exact}"
            )
        };
        if let Some(c) = cube {
            vf += &lut3d(&mut cmd, c)?;
        }
        vf += &format!(",format={pix}");
        cmd.args(["-frames:v", "1", "-an", "-sn", "-vf", &vf, "-f", "image2pipe", "-c:v", codec, "-"]);
        Ok(cmd)
    }

    fn ffmpeg_rgb(
        &self,
        src: &Path,
        px: u32,
        seek: Option<f64>,
        input: &[String],
        cube: Option<&Path>,
    ) -> Result<RgbImage, String> {
        let cmd = self.ffmpeg_args(src, px, seek, input, false, cube)?;
        let out = tools::run(cmd, FFMPEG_TIMEOUT)?;
        let pnm = Pnm::parse(&out)?;
        if pnm.magic != *b"P6" {
            return Err("ffmpeg: unexpected output".into());
        }
        let len = (pnm.w * pnm.h * 3) as usize;
        let data = out.get(pnm.offset..pnm.offset + len).ok_or("ffmpeg: short output")?;
        RgbImage::from_raw(pnm.w, pnm.h, data.to_vec()).ok_or_else(|| "ffmpeg: bad image".into())
    }

    /// The colour space `src`'s pixels are in: the one set for it, else
    /// what its header says, else `look`'s untagged default.
    pub fn input_space(&self, src: &Path, look: Look) -> Space {
        if let Some(s) = look.forced {
            return s;
        }
        match self.meta(src).format {
            Format::Exr(info) => info.parts.first().and_then(color::detect),
            _ => None,
        }
        .unwrap_or(look.untagged)
    }

    fn ffmpeg_linear(&self, src: &Path, px: u32, look: Look) -> Result<RgbImage, String> {
        let input = self.exr_layer(src).map(|l| vec!["-layer".to_owned(), l]).unwrap_or_default();
        let cmd = self.ffmpeg_args(src, px, None, &input, true, None)?;
        let out = tools::run(cmd, FFMPEG_TIMEOUT)?;
        let pnm = Pnm::parse(&out)?;
        if pnm.magic != *b"PF" {
            return Err("ffmpeg: unexpected output".into());
        }
        let (w, h) = (pnm.w as usize, pnm.h as usize);
        let data = out.get(pnm.offset..pnm.offset + w * h * 12).ok_or("ffmpeg: short output")?;
        let little = pnm.scale < 0.0;
        let f = |a: [u8; 4]| if little { f32::from_le_bytes(a) } else { f32::from_be_bytes(a) };
        let transform = Transform::new(self.input_space(src, look), look.view);
        let out = par_rows(w, h, |y, row| {
            // PFM rows run bottom to top.
            let pixels = &data[(h - 1 - y) * w * 12..(h - y) * w * 12];
            for (o, px) in row.as_chunks_mut::<3>().0.iter_mut().zip(pixels.as_chunks::<12>().0) {
                let (c, _) = px.as_chunks::<4>();
                *o = transform.apply([f(c[0]), f(c[1]), f(c[2])]);
            }
        });
        RgbImage::from_raw(pnm.w, pnm.h, out).ok_or_else(|| "ffmpeg: bad image".into())
    }

    /// ffmpeg's EXR decoder reads the unprefixed R/G/B (or Y) channels. A
    /// file holding only layers (`beauty.R`...) needs one named.
    pub(crate) fn exr_layer(&self, src: &Path) -> Option<String> {
        let Format::Exr(info) = self.meta(src).format else { return None };
        let names: Vec<&str> = info.parts.first()?.channels.iter().map(|c| c.name.as_str()).collect();
        if names.iter().any(|n| matches!(*n, "R" | "G" | "B" | "Y")) {
            return None;
        }
        let layer_of = |n: &str| n.rsplit_once('.').map(|(l, c)| (l.to_owned(), c.to_owned()));
        let mut layers: Vec<String> = names.iter().filter_map(|n| layer_of(n)).map(|(l, _)| l).collect();
        layers.dedup();
        let has = |l: &str, c: &str| names.contains(&format!("{l}.{c}").as_str());
        // A beauty-ish layer first, else the first one with all of R, G, B.
        let rgb = |l: &&String| has(l, "R") && has(l, "G") && has(l, "B");
        layers
            .iter()
            .filter(rgb)
            .find(|l| {
                matches!(l.to_ascii_lowercase().as_str(), "beauty" | "rgba" | "rgb" | "main" | "combined")
            })
            .or_else(|| layers.iter().find(rgb))
            .cloned()
    }
}

/// JPEG for anything scaled down; PNG (lossless, fast compression) for the
/// full frame, where the point is seeing the real pixels.
fn encode(rgb: &RgbImage, size: ThumbSize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    match size {
        ThumbSize::Full => {
            use image::codecs::png::{CompressionType, FilterType, PngEncoder};
            PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive)
                .write_image(rgb, rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
                .map_err(|e| e.to_string())?;
        }
        _ => {
            let q = if size == ThumbSize::Large { LARGE_JPEG_QUALITY } else { JPEG_QUALITY };
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q)
                .encode_image(rgb)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(out)
}

/// `lut3d` through `cube`, for a `-vf` chain (after scaling: fewer pixels
/// to look up), in 16 bits so a log picture's steps don't show. Named from
/// its folder, which `cmd` runs in: a path in a filter graph needs escaping
/// (Windows' drive colons), a bare name doesn't.
pub fn lut3d(cmd: &mut std::process::Command, cube: &Path) -> Result<String, String> {
    let name = cube.file_name().and_then(|n| n.to_str()).ok_or("a cube needs a plain name")?;
    cmd.current_dir(cube.parent().ok_or("a cube needs a folder")?);
    Ok(format!(",format=rgb48le,lut3d=file={name}:interp=tetrahedral"))
}

/// `w` × `h` 8-bit RGB, a band of rows per core (a full frame is millions
/// of pixels): `row(y, out)` fills row `y`.
fn par_rows(w: usize, h: usize, row: impl Fn(usize, &mut [u8]) + Sync) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 3];
    if out.is_empty() {
        return out;
    }
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()).min(16);
    let band = h.div_ceil(cores).max(1);
    std::thread::scope(|scope| {
        for (b, rows) in out.chunks_mut(band * w * 3).enumerate() {
            let row = &row;
            scope.spawn(move || {
                for (r, o) in rows.chunks_mut(w * 3).enumerate() {
                    row(b * band + r, o);
                }
            });
        }
    });
    out
}

fn decode_image(src: &Path, px: u32) -> Result<RgbImage, String> {
    let img = open_image(src, px)?;
    Ok(if img.color().has_alpha() { over_matte(&img) } else { img.to_rgb8() })
}

/// `decode_image`, with the pixels as `transform`'s input: read as floats,
/// so a 16-bit log scan keeps its precision through it.
fn decode_image_through(src: &Path, px: u32, transform: &Transform) -> Result<RgbImage, String> {
    let img = open_image(src, px)?.to_rgba32f();
    let (w, h) = (img.width() as usize, img.height() as usize);
    let out = par_rows(w, h, |y, row| {
        for (x, o) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let [r, g, b, a] = img.get_pixel(x as u32, y as u32).0;
            let c = transform.apply([r, g, b]);
            *o = std::array::from_fn(|i| (f32::from(c[i]) * a + MATTE[i] * (1.0 - a) + 0.5) as u8);
        }
    });
    RgbImage::from_raw(w as u32, h as u32, out).ok_or_else(|| "bad image".into())
}

/// `src` the right way up, fitted in `px`.
fn open_image(src: &Path, px: u32) -> Result<DynamicImage, String> {
    let reader = image::ImageReader::open(src).map_err(|e| e.to_string())?;
    let reader = reader.with_guessed_format().map_err(|e| e.to_string())?;
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    // Phone and camera JPEGs are often stored sideways with an EXIF flag.
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    img.apply_orientation(orientation);
    Ok(if img.width() > px || img.height() > px { img.thumbnail(px, px) } else { img })
}

/// Composite over the well grey, so a matte's transparent areas look like
/// background rather than whatever colour the RGB holds there.
fn over_matte(img: &DynamicImage) -> RgbImage {
    let rgba = img.to_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let p = rgba.get_pixel(x, y).0;
        let a = f32::from(p[3]) / 255.0;
        image::Rgb(std::array::from_fn(|c| (f32::from(p[c]) * a + MATTE[c] * (1.0 - a) + 0.5) as u8))
    })
}

/// The header of a binary PPM (`P6`) or PFM (`PF`) as ffmpeg writes it.
struct Pnm {
    magic: [u8; 2],
    w: u32,
    h: u32,
    /// PFM: negative means little-endian. PPM: maxval.
    scale: f32,
    offset: usize,
}

impl Pnm {
    fn parse(b: &[u8]) -> Result<Pnm, String> {
        if b.len() < 2 {
            return Err("ffmpeg: no output".into());
        }
        let magic = [b[0], b[1]];
        // Three whitespace-separated fields after the magic, then exactly
        // one whitespace byte, then pixels.
        let mut fields = Vec::with_capacity(3);
        let mut i = 2;
        while fields.len() < 3 {
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            let start = i;
            while i < b.len() && !b[i].is_ascii_whitespace() {
                i += 1;
            }
            if start == i {
                return Err("ffmpeg: truncated image header".into());
            }
            fields.push(std::str::from_utf8(&b[start..i]).unwrap_or("").to_owned());
        }
        let bad = || "ffmpeg: bad image header".to_owned();
        Ok(Pnm {
            magic,
            w: fields[0].parse().map_err(|_| bad())?,
            h: fields[1].parse().map_err(|_| bad())?,
            scale: fields[2].parse().map_err(|_| bad())?,
            offset: i + 1,
        })
    }
}

/// Linear → sRGB-encoded 8-bit, clamped (the sRGB curve, IEC 61966-2-1).
pub fn srgb_encode(v: f32) -> u8 {
    let v = if v > 0.0 { v.min(1.0) } else { 0.0 };
    let e = if v <= 0.003_130_8 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    (e * 255.0 + 0.5) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouping_by_hand_is_kept() {
        let dir = std::env::temp_dir().join(format!("wtf-grouping-{}", std::process::id()));
        let media = dir.join("media");
        std::fs::create_dir_all(&media).unwrap();
        for i in 1..=9 {
            std::fs::write(media.join(format!("faces{i:04}.png")), b"x").unwrap();
        }
        std::fs::write(media.join("lone_1.png"), b"x").unwrap();
        let open = || Thumbnailer::new(Cache::open(&dir.join("cache"), 1 << 20).unwrap(), Tools::find());
        let shown = || {
            let mut g = group::Grouper::new(&media);
            for e in std::fs::read_dir(&media).unwrap().flatten() {
                g.push_file(e.file_name().into_string().unwrap(), e.path(), Default::default());
            }
            g.items().len()
        };
        let t = open();
        assert_eq!(shown(), 2);
        let seq =
            Target::Sequence { dir: media.clone(), prefix: "faces".into(), padding: 4, ext: "png".into() };
        let files = t.set_grouping(std::slice::from_ref(&seq), false).unwrap();
        assert_eq!((files.len(), files[0].as_str(), shown()), (9, "faces0001.png", 10));
        // Kept for the next run.
        drop(t);
        group::set_by_hand(&seq.colour_key(), None);
        let t = open();
        assert_eq!(shown(), 10);
        // All of them picked: one sequence again, and nothing left to keep.
        let picked: Vec<Target> = files.iter().map(|n| Target::Path(media.join(n))).collect();
        assert_eq!(t.set_grouping(&picked, true).unwrap(), ["faces####.png"]);
        assert_eq!((shown(), t.cache.groupings().len()), (2, 0));
        for (name, why) in [("lone_1.png", "Nothing else"), ("clip_1.mov", "isn't numbered")] {
            let e = t.set_grouping(&[Target::Path(media.join(name))], true).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    pub fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wtf-thumbs-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_frame_the_server_cant_make_is_made_here() {
        use std::io::{Read, Write};
        let dir = temp("server-cant");
        let src = dir.join("a.png");
        RgbImage::from_pixel(8, 8, image::Rgb([200, 10, 10])).save(&src).unwrap();
        // A thumbd whose ffmpeg doesn't know the codec.
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.local_addr().unwrap());
        let asked = std::thread::spawn(move || {
            let (mut c, _) = server.accept().unwrap();
            let _ = c.read(&mut [0; 4096]);
            c.write_all(b"HTTP/1.1 422 X\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnope").unwrap();
        });
        let mut t = Thumbnailer::new(Cache::open(&dir.join("cache"), 1 << 20).unwrap(), Tools::find());
        t.service = Service::new(&crate::config::ServerConfig {
            thumb_service: base,
            thumb_map: [(dir.to_string_lossy().into_owned(), "/srv".to_owned())].into(),
            ..Default::default()
        });
        let jpeg = t.frame_bytes(&src, ThumbSize::Preview, None).unwrap();
        assert!(jpeg.starts_with(&[0xff, 0xd8]));
        asked.join().unwrap();
        // Its cache is open in there, and Windows won't delete that.
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn srgb_curve() {
        assert_eq!(srgb_encode(0.0), 0);
        assert_eq!(srgb_encode(1.0), 255);
        assert_eq!(srgb_encode(4.0), 255);
        assert_eq!(srgb_encode(-1.0), 0);
        assert_eq!(srgb_encode(f32::NAN), 0);
        // 18% grey sits just under the middle of the code range.
        assert_eq!(srgb_encode(0.18), 118);
    }

    #[test]
    fn keys_are_stable_and_distinct() {
        let k = cache_key(Path::new("/shows/a/sh010.1001.exr"), 100, 5, 352);
        assert_eq!(k, cache_key(Path::new("/shows/a/sh010.1001.exr"), 100, 5, 352));
        assert_eq!(k.len(), 16);
        assert_ne!(k, cache_key(Path::new("/shows/a/sh010.1001.exr"), 100, 6, 352));
        assert_ne!(k, cache_key(Path::new("/shows/a/sh010.1001.exr"), 100, 5, 768));
        assert_ne!(k, cache_key(Path::new("/shows/a/sh010.1002.exr"), 100, 5, 352));
    }

    #[test]
    fn routes() {
        assert_eq!(route("EXR"), Some(Route::Linear));
        assert_eq!(route("png"), Some(Route::Image));
        assert_eq!(route("dpx"), Some(Route::Ffmpeg));
        assert_eq!(route("mov"), Some(Route::Video));
        assert_eq!(
            (route("WAV"), route("flac"), route("mp3")),
            (Some(Route::Audio), Some(Route::Audio), Some(Route::Audio))
        );
        assert_eq!((route("cr2"), route("r3d"), route("nk")), (None, None, None));
        assert!(reads_whole_file("exr") && !reads_whole_file("mov"));
    }

    #[test]
    fn pnm_headers() {
        let p = Pnm::parse(b"PF\n352 198\n-1.000000\n\x00\x00").unwrap();
        assert_eq!((p.magic, p.w, p.h, p.scale, p.offset), (*b"PF", 352, 198, -1.0, 21));
        let p = Pnm::parse(b"P6\n4 2\n255\nxxxxxxxxxxxxxxxxxxxxxxxx").unwrap();
        assert_eq!((p.w, p.h, p.offset), (4, 2, 11));
        assert!(Pnm::parse(b"P6\n4").is_err());
    }

    #[test]
    fn lru_eviction() {
        let dir = temp("lru");
        // Cap 1 KiB; ten 300-byte thumbnails, used in order.
        let cache = Cache::open(&dir, 1024).unwrap();
        for i in 0..10 {
            let key = format!("{i:02}aaaaaaaaaaaaaa");
            cache.store(&key, Path::new("/x"), &[0u8; 300]).unwrap();
            cache.db().execute("UPDATE thumbs SET last_used = ?1 WHERE key = ?2", params![i, key]).unwrap();
        }
        // Touch #1, so #0 and #2.. go first.
        cache.db().execute("UPDATE thumbs SET last_used = 100 WHERE key = '01aaaaaaaaaaaaaa'", []).unwrap();
        assert_eq!(cache.total_bytes(), 3000);
        let gone = cache.evict();
        assert!(cache.total_bytes() <= 1024 / 10 * 9);
        // 0, 2..=7 go (7 × 300 bytes); 1, 8, 9 stay at 900 bytes.
        assert_eq!(gone, 7);
        assert!(cache.file("01aaaaaaaaaaaaaa").exists());
        assert!(cache.file("09aaaaaaaaaaaaaa").exists());
        assert!(!cache.file("00aaaaaaaaaaaaaa").exists());
        // Under the cap: nothing more goes.
        assert_eq!(cache.evict(), 0);
        drop(cache); // closes index.sqlite: Windows won't delete an open file
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn meta_cache_keys_on_size_and_mtime() {
        let dir = temp("meta");
        let cache = Cache::open(&dir, 1 << 20).unwrap();
        let m = Meta { size: 3, modified_ms: Some(1), ..Meta::default() };
        let p = Path::new("/shows/a.exr");
        cache.put_meta(p, 3, 7, &m);
        assert_eq!(cache.meta(p, 3, 7), Some(m));
        assert_eq!(cache.meta(p, 3, 8), None);
        assert_eq!(cache.meta(p, 4, 7), None);
        drop(cache);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn thumbnailer(dir: &Path) -> Thumbnailer {
        Thumbnailer::new(Cache::open(&dir.join("cache"), 64 << 20).unwrap(), Tools::find())
    }

    fn jpeg_size(p: &Path) -> (u32, u32) {
        image::image_dimensions(p).unwrap()
    }

    #[test]
    fn png_thumbnail_and_cache_hit() {
        let dir = temp("png");
        let src = dir.join("matte.png");
        image::RgbaImage::from_fn(1000, 500, |x, _| {
            image::Rgba([255, 255, 255, if x < 500 { 0 } else { 255 }])
        })
        .save(&src)
        .unwrap();
        let t = thumbnailer(&dir);
        let a = t.thumbnail(&src, ThumbSize::Grid).unwrap();
        assert_eq!(jpeg_size(&a), (352, 176));
        // Transparent half shows the matte grey, not white.
        let img = image::open(&a).unwrap().to_rgb8();
        assert!(img.get_pixel(10, 88).0[0].abs_diff(43) < 8);
        assert!(img.get_pixel(340, 88).0[0] > 240);
        let mtime = std::fs::metadata(&a).unwrap().modified().unwrap();
        let b = t.thumbnail(&src, ThumbSize::Grid).unwrap();
        assert_eq!((a.clone(), mtime), (b, std::fs::metadata(&a).unwrap().modified().unwrap()));
        // A small image isn't blown up.
        let small = dir.join("small.jpg");
        image::RgbImage::new(64, 32).save(&small).unwrap();
        assert_eq!(jpeg_size(&t.thumbnail(&small, ThumbSize::Preview).unwrap()), (64, 32));
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Generate a test file with ffmpeg; false (skip) when there's none.
    fn ffmpeg_make(t: &Thumbnailer, args: &[&str], out: &Path) -> bool {
        let Ok(mut cmd) = t.tools.ffmpeg() else {
            eprintln!("skipping: no ffmpeg");
            return false;
        };
        cmd.arg("-y").args(args).arg(out);
        tools::run(cmd, Duration::from_secs(30)).unwrap();
        true
    }

    #[test]
    fn exr_highlights_reach_the_view() {
        let dir = temp("hot");
        let t = thumbnailer(&dir);
        if !t.tools.has_zscale() {
            eprintln!("skipping: no zscale");
            return;
        }
        // A 64x32 picture of 4.0 everywhere, as PFM (little-endian), made
        // into an EXR without a format change (nothing clamps it there).
        let pfm = dir.join("hot.pfm");
        let mut bytes = b"PF\n64 32\n-1.0\n".to_vec();
        for _ in 0..64 * 32 * 3 {
            bytes.extend(4.0f32.to_le_bytes());
        }
        std::fs::write(&pfm, bytes).unwrap();
        let exr = dir.join("hot.exr");
        if !ffmpeg_make(&t, &["-i", pfm.to_str().unwrap(), "-frames:v", "1"], &exr) {
            return;
        }
        let thumb = t.thumbnail(&exr, ThumbSize::Grid).unwrap();
        let v = image::open(&thumb).unwrap().to_rgb8().get_pixel(10, 10).0[0];
        let at = |x: f32| Transform::new(Space::LinRec709, t.look.view).apply([x; 3])[0];
        assert!(v.abs_diff(at(4.0)) <= 2, "{v}: 4.0 shows as {}, 1.0 as {}", at(4.0), at(1.0));
        assert!(at(4.0) > at(1.0) + 10, "the view rolls highlights off, not flat");
    }

    #[test]
    fn ffmpeg_routes() {
        let dir = temp("ff");
        let t = thumbnailer(&dir);
        let exr = dir.join("plate.1001.exr");
        if !ffmpeg_make(
            &t,
            &["-f", "lavfi", "-i", "color=c=0x808080:s=1024x512", "-frames:v", "1", "-pix_fmt", "gbrpf32le"],
            &exr,
        ) {
            return;
        }
        let dpx = dir.join("scan.0001.dpx");
        ffmpeg_make(
            &t,
            &["-f", "lavfi", "-i", "testsrc2=s=800x600", "-frames:v", "1", "-pix_fmt", "gbrp10le"],
            &dpx,
        );
        let mp4 = dir.join("ref.mp4");
        ffmpeg_make(&t, &["-f", "lavfi", "-i", "testsrc2=s=640x360:d=2:r=24", "-pix_fmt", "yuv420p"], &mp4);

        // Whatever float ffmpeg stored for the grey, the thumbnail must hold
        // it through the look: ACES 1.0 SDR by default, and the plain sRGB
        // curve through Un-tone-mapped (a picture of its own in the cache).
        let thumb = t.thumbnail(&exr, ThumbSize::Grid).unwrap();
        assert_eq!(jpeg_size(&thumb), (352, 176));
        let v = image::open(&thumb).unwrap().to_rgb8().get_pixel(100, 100).0[0];
        let stored = {
            let out =
                tools::run(t.ffmpeg_args(&exr, 4, None, &[], true, None).unwrap(), Duration::from_secs(30))
                    .unwrap();
            let p = Pnm::parse(&out).unwrap();
            f32::from_le_bytes(out[p.offset..p.offset + 4].try_into().unwrap())
        };
        let want = Transform::new(t.input_space(&exr, t.look), t.look.view).apply([stored; 3])[0];
        assert!(v.abs_diff(want) <= 2, "{v} vs {want} ({stored})");
        let plain = Look { view: color::View::Untonemapped, ..t.look };
        let flat = t.frame_in(&exr, ThumbSize::Grid, None, plain).unwrap();
        assert_ne!(flat, thumb, "each look its own cache entry");
        let v = image::open(&flat).unwrap().to_rgb8().get_pixel(100, 100).0[0];
        assert!(v.abs_diff(srgb_encode(stored)) <= 2, "{v} vs {stored}");

        assert_eq!(jpeg_size(&t.thumbnail(&dpx, ThumbSize::Grid).unwrap()), (352, 264));
        assert_eq!(jpeg_size(&t.thumbnail(&mp4, ThumbSize::Preview).unwrap()), (640, 360));

        let Format::Exr(info) = t.meta(&exr).format else { panic!("exr meta") };
        assert_eq!(meta::box_size(info.parts[0].data_window), (1024, 512));
        let Format::Dpx(d) = t.meta(&dpx).format else { panic!("dpx meta") };
        assert_eq!((d.width, d.height, d.elements[0].bits), (800, 600, 10));
        let Format::Video(v) = t.meta(&mp4).format else { panic!("video meta") };
        assert!((v.duration.unwrap() - 2.0).abs() < 0.1);
        assert_eq!(v.video.unwrap().codec, "h264");
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_colour_space_set_by_hand() {
        let dir = temp("forced");
        let grey = |p: &Path| image::RgbImage::from_pixel(64, 32, image::Rgb([128; 3])).save(p).unwrap();
        let (png, f1, f2) = (dir.join("chart.png"), dir.join("plate.1001.png"), dir.join("plate.1002.png"));
        for p in [&png, &f1, &f2] {
            grey(p);
        }
        let t = thumbnailer(&dir);
        let at = |p: &Path| image::open(p).unwrap().to_rgb8().get_pixel(10, 10).0[0];
        let shown = |p: &Path| t.thumbnail(p, ThumbSize::Grid).unwrap();
        let before = shown(&png);
        assert_eq!(at(&before), 128, "as stored");

        t.set_colour(&png, Some(Space::LogC3)).unwrap();
        assert_eq!(t.colour(&png), Some(Space::LogC3));
        let after = shown(&png);
        assert_ne!(after, before, "a picture of its own");
        let want = Transform::new(Space::LogC3, t.look.view).apply([128.0 / 255.0; 3])[0];
        assert!(at(&after).abs_diff(want) <= 1, "{} vs {want}", at(&after));
        assert!(want.abs_diff(128) > 10, "the test means something");

        // A sequence's pattern covers every frame, and nothing else.
        t.set_colour(&dir.join("plate.####.png"), Some(Space::AcesCct)).unwrap();
        assert_eq!(t.colour(&f2), Some(Space::AcesCct));
        assert_eq!(t.colour(&dir.join("plate.001.png")), None, "another padding, another sequence");
        assert_eq!(t.colour(&dir.join("other.png")), None);

        // Through ffmpeg (video, DPX...), by lut3d: the same numbers.
        let mp4 = dir.join("grey.mp4");
        if ffmpeg_make(
            &t,
            &["-f", "lavfi", "-i", "color=c=0x808080:s=128x64:d=1:r=24", "-pix_fmt", "yuv444p"],
            &mp4,
        ) {
            let stored = at(&shown(&mp4));
            t.set_colour(&mp4, Some(Space::LogC3)).unwrap();
            let want = Transform::new(Space::LogC3, t.look.view).apply([f32::from(stored) / 255.0; 3])[0];
            let got = at(&shown(&mp4));
            assert!(got.abs_diff(want) <= 3, "{got} vs {want} (stored {stored})");
            assert!(dir.join("cache/luts").join(format!("{}+arri-logc3.cube", t.look.view.name())).exists());
        }

        // Kept, and taken back.
        drop(t);
        let t = thumbnailer(&dir);
        assert_eq!(t.colour(&png), Some(Space::LogC3));
        assert_eq!(t.colour(&f1), Some(Space::AcesCct));
        t.set_colour(&png, None).unwrap();
        assert_eq!(t.thumbnail(&png, ThumbSize::Grid).unwrap(), before);
        drop(t);
        assert_eq!(thumbnailer(&dir).colour(&png), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn audio_is_drawn_as_a_waveform() {
        let dir = temp("wave");
        let t = thumbnailer(&dir);
        let wav = dir.join("tone.wav");
        // Silent for a second, then loud: the picture's left is flat.
        if !ffmpeg_make(
            &t,
            &["-f", "lavfi", "-i", "sine=f=220:d=4,volume='if(lt(t,1),0,8)':eval=frame", "-ac", "2"],
            &wav,
        ) {
            return;
        }
        let file = t.thumbnail(&wav, ThumbSize::Grid).unwrap();
        let img = image::open(&file).unwrap().to_rgb8();
        assert_eq!(img.dimensions(), (352, 198));
        let column = |x: u32| (0..198).filter(|&y| img.get_pixel(x, y).0[0] > 120).count();
        assert!(column(20) < 6, "silence is a line at most: {}", column(20));
        assert!(column(250) > 60, "the loud part fills the height: {}", column(250));
        assert!(img.get_pixel(250, 2).0[0].abs_diff(43) < 12, "the well's grey behind it");
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn layered_exr_picks_a_layer() {
        let dir = temp("layers");
        let t = thumbnailer(&dir);
        // A header-only stand-in is enough: exr_layer only reads metadata.
        let src = dir.join("multi.exr");
        let mut b = vec![0x76, 0x2f, 0x31, 0x01, 2, 0, 0, 0];
        let mut chl = Vec::new();
        for n in ["beauty.B", "beauty.G", "beauty.R", "depth.Z", "diffuse.B", "diffuse.G", "diffuse.R"] {
            chl.extend(n.as_bytes());
            chl.push(0);
            chl.extend(1i32.to_le_bytes());
            chl.extend([0u8; 4]);
            chl.extend(1i32.to_le_bytes());
            chl.extend(1i32.to_le_bytes());
        }
        chl.push(0);
        b.extend(b"channels\0chlist\0");
        b.extend((chl.len() as i32).to_le_bytes());
        b.extend(chl);
        b.push(0);
        std::fs::write(&src, b).unwrap();
        assert_eq!(t.exr_layer(&src).as_deref(), Some("beauty"));
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
