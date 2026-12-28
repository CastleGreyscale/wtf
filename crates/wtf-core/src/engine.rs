//! The core engine: owns the background workers. The GUI sends commands and
//! receives events; nothing here knows about any toolkit.
//!
//! Two kinds of work:
//! - Listing: one blocking task per folder, on the engine's runtime.
//! - Inspection (metadata, thumbnails): a pool of worker threads fed by a
//!   priority queue. The UI says what's on screen (`want`) and what's
//!   selected (`inspect`); opening another folder drops everything queued.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::color::Space;
use crate::config::Config;
use crate::group::{EntryFlags, Flush, Grouper, ListingStats};
use crate::item::Item;
use crate::meta::Meta;
use crate::paths;
use crate::play::Player;
use crate::service::Service;
use crate::storage::{self, Storage};
use crate::thumbs::{self, Cache, ThumbSize, Thumbnailer};
use crate::tools::Tools;
use crate::view::Viewer;
use crate::watch::{self, Fingerprint, NameHasher, Watch};

/// Identifies one listing; events from a superseded request are stale.
pub type RequestId = u64;

/// Where the engine's events arrive.
pub type Events = UnboundedReceiver<Event>;

#[derive(Debug)]
pub enum Event {
    Listing {
        req: RequestId,
        dir: PathBuf,
        storage: Storage,
    },
    /// New items appended at `start..start+added.len()`, plus changed slots.
    Batch {
        req: RequestId,
        start: usize,
        added: Vec<Item>,
        updated: Vec<(usize, Item)>,
    },
    ListingDone {
        req: RequestId,
        stats: ListingStats,
        elapsed: Duration,
        errors: usize,
    },
    ListingFailed {
        req: RequestId,
        dir: PathBuf,
        error: String,
    },
    /// Header metadata for the file `path` (a sequence's first frame), and
    /// the colour space set for it by hand, if one was.
    Meta {
        req: RequestId,
        slot: usize,
        path: PathBuf,
        meta: Box<Meta>,
        colour: Option<Space>,
    },
    /// A thumbnail of `source`, as a JPEG in the cache.
    Thumb {
        req: RequestId,
        slot: usize,
        size: ThumbSize,
        source: PathBuf,
        file: PathBuf,
    },
    ThumbFailed {
        req: RequestId,
        slot: usize,
        size: ThumbSize,
        source: PathBuf,
        reason: String,
    },
    /// Not made on purpose: a big file on a server share. Ask again with
    /// `force` to make it anyway.
    ThumbSkipped {
        req: RequestId,
        slot: usize,
        size: ThumbSize,
        source: PathBuf,
        reason: String,
    },
    /// The open folder changed on disk: list it again to see what's new.
    Changed {
        req: RequestId,
    },
}

impl Event {
    pub fn req(&self) -> RequestId {
        match self {
            Event::Listing { req, .. }
            | Event::Batch { req, .. }
            | Event::ListingDone { req, .. }
            | Event::ListingFailed { req, .. }
            | Event::Meta { req, .. }
            | Event::Thumb { req, .. }
            | Event::ThumbFailed { req, .. }
            | Event::ThumbSkipped { req, .. }
            | Event::Changed { req } => *req,
        }
    }
}

/// A thumbnail the UI wants for the item in `slot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThumbJob {
    pub slot: usize,
    /// The file to draw: the item, or a sequence's middle frame.
    pub source: PathBuf,
    /// Make it even when it's big and on a server share.
    pub force: bool,
}

/// What `open_dir` started.
#[derive(Debug, Clone)]
pub struct Opened {
    pub req: RequestId,
    pub storage: Storage,
}

/// Where the engine keeps things; `Settings::from_env` is the real layout.
#[derive(Debug, Clone)]
pub struct Settings {
    pub cache_dir: PathBuf,
    pub config: Config,
    pub tools: Tools,
}

impl Settings {
    pub fn from_env() -> Settings {
        Settings {
            cache_dir: paths::cache_dir(),
            config: Config::load(&paths::config_dir().join("config.toml")),
            tools: Tools::find(),
        }
    }
}

enum Command {
    OpenDir {
        req: RequestId,
        dir: PathBuf,
        storage: Storage,
    },
    /// A listing of given items (search results): no folder, no watch.
    OpenList {
        req: RequestId,
        items: Vec<Item>,
    },
    /// From `close`: stop watching and exit.
    Stop,
}

/// Entries per batch, and the longest a batch waits before it's sent anyway.
/// Big enough that a 100k-entry folder is ~50 UI updates, small enough that
/// the first screenful appears immediately.
const BATCH_ENTRIES: usize = 2000;
const BATCH_INTERVAL: Duration = Duration::from_millis(80);

pub struct Core {
    commands: UnboundedSender<Command>,
    next_req: AtomicU64,
    pool: Arc<Pool>,
    viewer: Viewer,
    /// Hover-scrub's frames: a queue apart from the large view's.
    scrubber: Viewer,
    player: Player,
    cache_dir: PathBuf,
}

impl Core {
    /// Start the engine with the user's config, cache and tools.
    pub fn start() -> (Core, Events) {
        Core::start_with(Settings::from_env())
    }

    /// Start the engine on its own thread and runtime, plus the
    /// inspection workers.
    pub fn start_with(settings: Settings) -> (Core, Events) {
        let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
        let (ev_tx, ev_rx) = unbounded_channel::<Event>();

        let (cache, cache_dir) = open_cache(&settings);
        let mut thumbnailer = Thumbnailer::new(cache, settings.tools.clone());
        thumbnailer.service = Service::new(&settings.config.server);
        thumbnailer.look = settings.config.color.look();
        // Full frames (the viewer at 100%) are big: their own cache, so
        // they never push out thumbnails.
        thumbnailer.full = Cache::open(&cache_dir.join("full"), settings.config.full_cache_bytes())
            .map(Cache::png)
            .map_err(|e| eprintln!("wtf: full-frame cache: {e}"))
            .ok();
        let thumbnailer = Arc::new(thumbnailer);
        let viewer = Viewer::start(thumbnailer.clone());
        let scrubber = Viewer::start(thumbnailer.clone());
        let player = Player::start(
            thumbnailer.clone(),
            settings.config.ram_cache_bytes(),
            settings.config.local_jobs(),
        );
        let pool = Pool::start(thumbnailer, &settings.config, ev_tx.clone());
        let poll = settings.config.poll_interval();

        let core_thread = std::thread::Builder::new()
            .name("wtf-core".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .thread_name("wtf-worker")
                    .build()
                    .expect("tokio runtime");
                rt.block_on(async move {
                    let mut current: Option<Arc<AtomicBool>> = None;
                    let mut watching: Option<Watch> = None;
                    while let Some(cmd) = cmd_rx.recv().await {
                        match cmd {
                            Command::OpenDir { req, dir, storage } => {
                                // Entering a folder cancels work for the old one.
                                if let Some(old) = current.take() {
                                    old.store(true, Ordering::Relaxed);
                                }
                                // Stop watching the old folder first.
                                drop(watching.take());
                                let cancel = Arc::new(AtomicBool::new(false));
                                current = Some(cancel.clone());
                                let listed = Arc::new(Fingerprint::default());
                                // Watch before listing: a change while the
                                // listing runs still gets reported after it.
                                watching = watch::start(
                                    req,
                                    dir.clone(),
                                    storage.is_remote(),
                                    poll,
                                    listed.clone(),
                                    ev_tx.clone(),
                                );
                                let tx = ev_tx.clone();
                                // readdir is blocking (and slow over SMB/NFS):
                                // keep it off the async workers.
                                tokio::task::spawn_blocking(move || {
                                    list_dir(req, dir, storage, &cancel, &listed, &tx)
                                });
                            }
                            Command::OpenList { req, items } => {
                                if let Some(old) = current.take() {
                                    old.store(true, Ordering::Relaxed);
                                }
                                drop(watching.take());
                                let started = Instant::now();
                                let mut stats = ListingStats {
                                    entries: items.len(),
                                    items: items.len(),
                                    ..Default::default()
                                };
                                for i in &items {
                                    match &i.kind {
                                        crate::item::ItemKind::Dir => stats.dirs += 1,
                                        crate::item::ItemKind::File => stats.files += 1,
                                        crate::item::ItemKind::Sequence(s) => {
                                            stats.sequences += 1;
                                            stats.frames += s.count;
                                        }
                                    }
                                }
                                let _ = ev_tx.send(Event::Batch {
                                    req,
                                    start: 0,
                                    added: items,
                                    updated: Vec::new(),
                                });
                                let _ = ev_tx.send(Event::ListingDone {
                                    req,
                                    stats,
                                    elapsed: started.elapsed(),
                                    errors: 0,
                                });
                            }
                            Command::Stop => break,
                        }
                    }
                    drop(watching);
                    if let Some(c) = current {
                        c.store(true, Ordering::Relaxed);
                    }
                });
                rt.shutdown_background();
            })
            .expect("spawn core thread");
        pool.threads.lock().unwrap_or_else(|e| e.into_inner()).push(core_thread);

        (
            Core { commands: cmd_tx, next_req: AtomicU64::new(1), pool, viewer, scrubber, player, cache_dir },
            ev_rx,
        )
    }

    /// List and group `dir`, superseding any listing in flight, and drop
    /// the inspection work queued for the old folder. Classifying the
    /// storage stats the folder (and can wake an automount): call this off
    /// the UI thread.
    pub fn open_dir(&self, dir: impl Into<PathBuf>) -> Opened {
        let dir = dir.into();
        let req = self.next_req.fetch_add(1, Ordering::Relaxed);
        let storage = storage::classify(&dir);
        self.pool.reset(req, storage.is_remote(), &dir);
        // The engine thread only stops when Core is dropped.
        let _ = self.commands.send(Command::OpenDir { req, dir, storage: storage.clone() });
        Opened { req, storage }
    }

    /// Show `items` as a listing of their own (search results, in their
    /// order), superseding whatever was listed: thumbnails and inspection
    /// work as for a folder's, but nothing is watched. `near` is a folder
    /// they're in, for the share limits (one on a share, if any is).
    pub fn open_list(&self, items: Vec<Item>, near: &Path) -> Opened {
        let req = self.next_req.fetch_add(1, Ordering::Relaxed);
        let storage = storage::classify(near);
        self.pool.reset(req, storage.is_remote(), near);
        let _ = self.commands.send(Command::OpenList { req, items });
        Opened { req, storage }
    }

    /// Thumbnails for what's on screen (`visible`) and just off it
    /// (`prefetch`), replacing the previous wants. Jobs already running
    /// finish; ones for another folder are ignored.
    pub fn want(&self, req: RequestId, visible: Vec<ThumbJob>, prefetch: Vec<ThumbJob>) {
        self.pool.want(req, visible, prefetch);
    }

    /// Metadata for the selected item's `path` plus its large preview,
    /// ahead of everything else. Replaces the previous selection's.
    pub fn inspect(&self, req: RequestId, slot: usize, path: PathBuf, preview: Option<ThumbJob>) {
        self.pool.inspect(req, slot, path, preview);
    }

    /// The viewer's picture of `src` (see `view`): answered on the
    /// returned channel.
    pub fn view(
        &self,
        src: PathBuf,
        size: ThumbSize,
        at: Option<f64>,
        ahead: bool,
    ) -> std::sync::mpsc::Receiver<Result<PathBuf, String>> {
        self.viewer.request(src, size, at, ahead)
    }

    /// Hover-scrub's picture of `src`, a frame of clip `clip` (see
    /// `view::Viewer::request_in`): answered on the returned channel.
    pub fn scrub(
        &self,
        clip: String,
        src: PathBuf,
        size: ThumbSize,
        at: Option<f64>,
        ahead: bool,
    ) -> std::sync::mpsc::Receiver<Result<PathBuf, String>> {
        self.scrubber.request_in(Some(clip), src, size, at, ahead)
    }

    /// Playback: the large view's frames of a video or sequence, in RAM.
    pub fn player(&self) -> &Player {
        &self.player
    }

    /// The thumbnailer, for metadata off the UI's thread (`play_open`).
    pub fn thumbnailer(&self) -> Arc<Thumbnailer> {
        self.pool.thumbs.clone()
    }

    /// Where thumbnails are written: the only folder the UI may load
    /// images from.
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }
}

impl Core {
    /// Stop, and wait for running jobs to finish and the workers to exit,
    /// so the cache is closed when this returns. Windows can't delete a
    /// folder with the SQLite index still open; tests and tools use this.
    /// Dropping only signals the workers, so quitting the app never waits
    /// on a slow share.
    pub fn close(self) {
        // The engine thread holds the folder watch: on Windows a watched
        // folder can't be deleted either.
        let _ = self.commands.send(Command::Stop);
        self.viewer.stop();
        self.scrubber.stop();
        self.player.stop();
        self.pool.shutdown();
        let threads = std::mem::take(&mut *self.pool.threads.lock().unwrap_or_else(|e| e.into_inner()));
        for t in threads {
            let _ = t.join();
        }
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.pool.shutdown();
    }
}

/// The configured cache, else one in the temp folder: a read-only home
/// shouldn't cost the browser its thumbnails.
fn open_cache(settings: &Settings) -> (Cache, PathBuf) {
    let max = settings.config.cache_bytes();
    let fallback = std::env::temp_dir().join(format!("wtf-cache-{}", whoami()));
    for dir in [&settings.cache_dir, &fallback] {
        match Cache::open(dir, max) {
            Ok(c) => return (c, dir.clone()),
            Err(e) => eprintln!("wtf: thumbnail cache {}: {e}", dir.display()),
        }
    }
    panic!("no usable thumbnail cache folder");
}

fn whoami() -> String {
    std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_else(|_| "user".into())
}

// ── Inspection pool ─────────────────────────────────────────────────────

#[derive(Debug, Clone)]
enum Task {
    Meta { slot: usize, path: PathBuf },
    Thumb { size: ThumbSize, job: ThumbJob },
}

impl Task {
    fn id(&self) -> (usize, Option<ThumbSize>) {
        match self {
            Task::Meta { slot, .. } => (*slot, None),
            Task::Thumb { size, job } => (job.slot, Some(*size)),
        }
    }
}

struct Queue {
    req: RequestId,
    remote: bool,
    /// A share thumbd serves: its thumbnails cost the server's CPU, not
    /// the network, so the share limits don't apply while it answers.
    served: bool,
    running: usize,
    /// Selection first, then the screen, then just off it.
    inspect: VecDeque<Task>,
    visible: VecDeque<Task>,
    prefetch: VecDeque<Task>,
    /// Running for the current request, so a re-sent want doesn't queue
    /// the same thumbnail twice.
    in_flight: HashSet<(usize, Option<ThumbSize>)>,
    shutdown: bool,
}

impl Queue {
    fn pop(&mut self) -> Option<Task> {
        self.inspect.pop_front().or_else(|| self.visible.pop_front()).or_else(|| self.prefetch.pop_front())
    }
}

struct Pool {
    queue: Mutex<Queue>,
    wake: Condvar,
    thumbs: Arc<Thumbnailer>,
    /// Workers and the startup eviction, for `Core::close`.
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
    events: UnboundedSender<Event>,
    local_jobs: usize,
    remote_jobs: usize,
    remote_max_bytes: u64,
    /// A POST /enqueue in flight: at most one.
    enqueuing: Arc<AtomicBool>,
}

impl Pool {
    fn start(thumbs: Arc<Thumbnailer>, config: &Config, events: UnboundedSender<Event>) -> Arc<Pool> {
        let pool = Arc::new(Pool {
            queue: Mutex::new(Queue {
                req: 0,
                remote: false,
                served: false,
                running: 0,
                inspect: VecDeque::new(),
                visible: VecDeque::new(),
                prefetch: VecDeque::new(),
                in_flight: HashSet::new(),
                shutdown: false,
            }),
            wake: Condvar::new(),
            thumbs,
            threads: Mutex::default(),
            events,
            local_jobs: config.local_jobs(),
            remote_jobs: config.remote_jobs(),
            remote_max_bytes: config.remote_max_bytes(),
            enqueuing: Arc::default(),
        });
        let mut threads = Vec::new();
        for i in 0..pool.local_jobs.max(pool.remote_jobs) {
            let p = pool.clone();
            threads.push(
                std::thread::Builder::new()
                    .name(format!("wtf-thumb-{i}"))
                    .spawn(move || p.work())
                    .expect("spawn thumbnail worker"),
            );
        }
        let p = pool.clone();
        // Trim the cache once at startup, off every thread that matters.
        threads.push(std::thread::spawn(move || {
            p.thumbs.cache.evict();
            if let Some(full) = &p.thumbs.full {
                full.evict();
            }
        }));
        *pool.threads.lock().unwrap_or_else(|e| e.into_inner()) = threads;
        pool
    }

    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn reset(&self, req: RequestId, remote: bool, dir: &Path) {
        let served = remote && self.thumbs.served(dir);
        let mut q = self.lock();
        q.req = req;
        q.remote = remote;
        q.served = served;
        q.inspect.clear();
        q.visible.clear();
        q.prefetch.clear();
        q.in_flight.clear();
        drop(q);
        // A local folder after a share may allow more workers at once.
        self.wake.notify_all();
    }

    fn want(&self, req: RequestId, visible: Vec<ThumbJob>, prefetch: Vec<ThumbJob>) {
        let mut q = self.lock();
        if q.req != req {
            return;
        }
        let tasks = |jobs: Vec<ThumbJob>, q: &Queue| -> VecDeque<Task> {
            jobs.into_iter()
                .map(|job| Task::Thumb { size: ThumbSize::Grid, job })
                .filter(|t| !q.in_flight.contains(&t.id()))
                .collect()
        };
        q.visible = tasks(visible, &q);
        q.prefetch = tasks(prefetch, &q);
        let ahead: Vec<(PathBuf, ThumbSize)> = if q.served {
            q.prefetch
                .iter()
                .filter_map(|t| match t {
                    Task::Thumb { size, job } => Some((job.source.clone(), *size)),
                    Task::Meta { .. } => None,
                })
                .collect()
        } else {
            Vec::new()
        };
        drop(q);
        self.wake.notify_all();
        self.enqueue(ahead);
    }

    /// thumbd starts on what's just off screen while the visible ones are
    /// being fetched; its own workers do it, with its cores. Off this
    /// thread: the caller is the UI's.
    fn enqueue(&self, items: Vec<(PathBuf, ThumbSize)>) {
        if items.is_empty() || self.enqueuing.swap(true, Ordering::AcqRel) {
            return;
        }
        let thumbs = self.thumbs.clone();
        let busy = self.enqueuing.clone();
        std::thread::spawn(move || {
            if let Some(s) = &thumbs.service {
                s.enqueue(&items);
            }
            busy.store(false, Ordering::Release);
        });
    }

    fn inspect(&self, req: RequestId, slot: usize, path: PathBuf, preview: Option<ThumbJob>) {
        let mut q = self.lock();
        if q.req != req {
            return;
        }
        q.inspect.clear();
        q.inspect.push_back(Task::Meta { slot, path });
        if let Some(job) = preview {
            q.inspect.push_back(Task::Thumb { size: ThumbSize::Preview, job });
        }
        drop(q);
        self.wake.notify_all();
    }

    fn shutdown(&self) {
        self.lock().shutdown = true;
        self.wake.notify_all();
    }

    fn work(&self) {
        loop {
            let (req, remote, task) = {
                let mut q = self.lock();
                loop {
                    if q.shutdown {
                        return;
                    }
                    // Fewer at once on a share: the server is everyone's.
                    // Unless thumbd makes them, and is answering.
                    let shared =
                        q.remote && !(q.served && self.thumbs.service.as_ref().is_some_and(|s| s.is_up()));
                    let limit = if shared { self.remote_jobs } else { self.local_jobs };
                    if q.running < limit
                        && let Some(t) = q.pop()
                    {
                        q.running += 1;
                        q.in_flight.insert(t.id());
                        break (q.req, q.remote, t);
                    }
                    q = self.wake.wait(q).unwrap_or_else(|e| e.into_inner());
                }
            };
            let id = task.id();
            let ev = self.run(req, remote, task);
            // Sent before the slot is given back: otherwise the next job
            // can start, finish and report first, and results arrive out
            // of priority order.
            let _ = self.events.send(ev);
            {
                let mut q = self.lock();
                q.running -= 1;
                if q.req == req {
                    q.in_flight.remove(&id);
                }
            }
            self.wake.notify_one();
        }
    }

    fn run(&self, req: RequestId, remote: bool, task: Task) -> Event {
        match task {
            Task::Meta { slot, path } => {
                let meta = Box::new(self.thumbs.meta(&path));
                let colour = self.thumbs.colour(&path);
                Event::Meta { req, slot, path, meta, colour }
            }
            Task::Thumb { size, job } => {
                let ThumbJob { slot, source, force } = job;
                if remote
                    && !force
                    && let Some(reason) = self.too_big(&source)
                {
                    // Too big to read over the share unasked: only a cached
                    // one or thumbd's (made next to the disk) will do.
                    return match self.thumbs.without_decoding(&source, size) {
                        Some(Ok(file)) => Event::Thumb { req, slot, size, source, file },
                        Some(Err(reason)) => Event::ThumbFailed { req, slot, size, source, reason },
                        None => Event::ThumbSkipped { req, slot, size, source, reason },
                    };
                }
                match self.thumbs.thumbnail(&source, size) {
                    Ok(file) => Event::Thumb { req, slot, size, source, file },
                    Err(reason) => Event::ThumbFailed { req, slot, size, source, reason },
                }
            }
        }
    }

    /// Spec: on a share, big sources wait for a click rather than pulling
    /// hundreds of MB over the network for a thumbnail.
    fn too_big(&self, source: &Path) -> Option<String> {
        let ext = source.extension().and_then(|e| e.to_str()).unwrap_or("");
        if !thumbs::reads_whole_file(ext) {
            return None;
        }
        let size = std::fs::metadata(source).ok()?.len();
        (size > self.remote_max_bytes).then(|| format!("{} MB on a server share", size >> 20))
    }
}

// ── Listing ─────────────────────────────────────────────────────────────

fn list_dir(
    req: RequestId,
    dir: PathBuf,
    storage: Storage,
    cancel: &AtomicBool,
    listed: &Fingerprint,
    tx: &UnboundedSender<Event>,
) {
    let started = Instant::now();
    let rd = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) => {
            let _ = tx.send(Event::ListingFailed { req, dir, error: e.to_string() });
            return;
        }
    };
    let _ = tx.send(Event::Listing { req, dir: dir.clone(), storage });

    let mut g = Grouper::new(&dir);
    let mut pending = 0usize;
    let mut last_send = Instant::now();
    let mut errors = 0usize;
    let mut names = NameHasher::default();
    let send = |f: Flush| {
        if !f.is_empty() {
            let _ = tx.send(Event::Batch { req, start: f.start, added: f.added, updated: f.updated });
        }
    };

    for entry in rd {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let Ok(entry) = entry else {
            errors += 1;
            continue;
        };
        let os_name = entry.file_name();
        names.add(&os_name);
        let (name, lossy) = match os_name.to_str() {
            Some(s) => (s.to_owned(), false),
            None => (os_name.to_string_lossy().into_owned(), true),
        };
        let flags = EntryFlags { lossy, os_hidden: os_hidden(&entry) };
        // file_type() comes from readdir's d_type: no stat. Only symlinks
        // pay for one, to learn whether they point at a directory.
        let is_dir = match entry.file_type() {
            Ok(ft) if ft.is_dir() => true,
            Ok(ft) if ft.is_symlink() => std::fs::metadata(entry.path()).is_ok_and(|m| m.is_dir()),
            _ => false,
        };
        if is_dir {
            g.push_dir(name, entry.path(), flags);
        } else {
            g.push_file(name, entry.path(), flags);
        }

        pending += 1;
        if pending >= BATCH_ENTRIES || last_send.elapsed() >= BATCH_INTERVAL {
            send(g.flush());
            pending = 0;
            last_send = Instant::now();
        }
    }

    send(g.finish());
    // With unreadable entries the names aren't all known, and a poll would
    // fail on them anyway: such a share is only refreshed by hand.
    if errors == 0 {
        listed.set(names.finish());
    }
    let _ = tx.send(Event::ListingDone { req, stats: g.stats(), elapsed: started.elapsed(), errors });
}

/// Hidden or system attribute: `$RECYCLE.BIN`, `System Volume Information`,
/// `desktop.ini`, `Thumbs.db`. The attributes come with the directory
/// listing itself (FindNextFileW), so this costs no stat.
#[cfg(windows)]
fn os_hidden(entry: &std::fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2; // FILE_ATTRIBUTE_HIDDEN
    const SYSTEM: u32 = 0x4; // FILE_ATTRIBUTE_SYSTEM
    entry.metadata().is_ok_and(|m| m.file_attributes() & (HIDDEN | SYSTEM) != 0)
}

/// Unix has no hidden attribute: dot names are the convention, and the
/// grouper checks those.
#[cfg(not(windows))]
fn os_hidden(_entry: &std::fs::DirEntry) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An engine with its cache in a temp folder and one worker, so job
    /// order is observable.
    pub fn test_core(name: &str, jobs: usize) -> (Core, UnboundedReceiver<Event>, PathBuf) {
        let root = std::env::temp_dir().join(format!("wtf-engine-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("shots")).unwrap();
        let mut config = Config::default();
        config.thumbs.local_jobs = jobs;
        let (core, events) =
            Core::start_with(Settings { cache_dir: root.join("cache"), config, tools: Tools::default() });
        (core, events, root)
    }

    fn png(path: &Path) {
        image::RgbImage::from_pixel(64, 36, image::Rgb([200, 100, 50])).save(path).unwrap();
    }

    fn job(slot: usize, source: PathBuf) -> ThumbJob {
        ThumbJob { slot, source, force: false }
    }

    fn next(events: &mut UnboundedReceiver<Event>) -> Event {
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(20), events.recv()).await })
            .expect("event within 20 s")
            .expect("engine alive")
    }

    /// Thumbnail events only, in arrival order, until `n` have come.
    fn thumbs(events: &mut UnboundedReceiver<Event>, n: usize) -> Vec<(usize, ThumbSize, bool)> {
        let mut out = Vec::new();
        while out.len() < n {
            match next(events) {
                Event::Thumb { slot, size, .. } => out.push((slot, size, true)),
                Event::ThumbFailed { slot, size, .. } => out.push((slot, size, false)),
                _ => {}
            }
        }
        out
    }

    #[test]
    fn visible_before_prefetch_and_selection_first() {
        let (core, mut events, root) = test_core("order", 1);
        let dir = root.join("shots");
        let srcs: Vec<PathBuf> = (0..6).map(|i| dir.join(format!("still_{i}.png"))).collect();
        srcs.iter().for_each(|p| png(p));

        let req = core.open_dir(&dir).req;
        // Prefetch listed first on purpose: priority, not order, decides.
        core.want(req, vec![job(3, srcs[3].clone()), job(4, srcs[4].clone())], vec![job(0, srcs[0].clone())]);
        core.inspect(req, 5, srcs[5].clone(), Some(job(5, srcs[5].clone())));
        let got = thumbs(&mut events, 4);
        // The single worker may already be on the first visible job when
        // the inspect arrives; everything after follows priority.
        let order: Vec<usize> = got.iter().map(|g| g.0).collect();
        assert!(order == [5, 3, 4, 0] || order == [3, 5, 4, 0], "{order:?}");
        assert!(got.iter().all(|g| g.2));
        assert_eq!(got.iter().find(|g| g.0 == 5).unwrap().1, ThumbSize::Preview);
        core.close();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn opening_a_folder_drops_queued_work() {
        let (core, mut events, root) = test_core("cancel", 1);
        let dir = root.join("shots");
        let srcs: Vec<PathBuf> = (0..40).map(|i| dir.join(format!("f_{i}.png"))).collect();
        srcs.iter().for_each(|p| png(p));

        let first = core.open_dir(&dir).req;
        core.want(first, srcs.iter().enumerate().map(|(i, p)| job(i, p.clone())).collect(), vec![]);
        let second = core.open_dir(&dir).req;
        // Checked on the queue, not by counting stale events: a 64×36 PNG
        // takes about a millisecond, so how many of `first`'s ran before the
        // second open_dir is down to thread scheduling.
        let queued = |core: &Core| {
            let q = core.pool.lock();
            (q.req, q.inspect.len() + q.visible.len() + q.prefetch.len())
        };
        assert_eq!(queued(&core), (second, 0), "the old folder's queue is dropped");
        // Work for the old folder is refused outright.
        core.want(first, vec![job(0, srcs[0].clone())], vec![]);
        assert_eq!(queued(&core), (second, 0));
        core.want(second, vec![job(7, srcs[7].clone())], vec![]);
        let mut old = 0;
        loop {
            match next(&mut events) {
                Event::Thumb { req, slot, .. } if req == second => {
                    assert_eq!(slot, 7);
                    break;
                }
                Event::Thumb { req, .. } if req == first => old += 1,
                _ => {}
            }
        }
        assert!(old < srcs.len(), "the old folder ran to completion");
        core.close();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn meta_and_missing_tools() {
        let (core, mut events, root) = test_core("meta", 2);
        let dir = root.join("shots");
        let src = dir.join("a.png");
        png(&src);
        let mov = dir.join("ref.mov");
        std::fs::write(&mov, b"not really").unwrap();
        let req = core.open_dir(&dir).req;
        core.inspect(req, 0, src.clone(), None);
        let meta = loop {
            if let Event::Meta { meta, path, .. } = next(&mut events) {
                assert_eq!(path, src);
                break meta;
            }
        };
        assert_eq!(meta.dimensions(), Some((64, 36)));
        // No ffmpeg configured in this engine: video fails with a reason.
        core.want(req, vec![job(1, mov)], vec![]);
        loop {
            if let Event::ThumbFailed { reason, .. } = next(&mut events) {
                assert_eq!(reason, "ffmpeg not found");
                break;
            }
        }
        core.close();
        std::fs::remove_dir_all(&root).unwrap();
    }
}
