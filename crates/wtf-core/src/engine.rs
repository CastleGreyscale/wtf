//! The core engine: owns the background workers. The GUI sends commands and
//! receives events; nothing here knows about any toolkit.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::group::{Flush, Grouper, ListingStats};
use crate::item::Item;

/// Identifies one listing; events from a superseded request are stale.
pub type RequestId = u64;

#[derive(Debug)]
pub enum Event {
    Listing {
        req: RequestId,
        dir: PathBuf,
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
}

impl Event {
    pub fn req(&self) -> RequestId {
        match self {
            Event::Listing { req, .. }
            | Event::Batch { req, .. }
            | Event::ListingDone { req, .. }
            | Event::ListingFailed { req, .. } => *req,
        }
    }
}

enum Command {
    OpenDir { req: RequestId, dir: PathBuf },
}

/// Entries per batch, and the longest a batch waits before it's sent anyway.
/// Big enough that a 100k-entry folder is ~50 UI updates, small enough that
/// the first screenful appears immediately.
const BATCH_ENTRIES: usize = 2000;
const BATCH_INTERVAL: Duration = Duration::from_millis(80);

pub struct Core {
    commands: UnboundedSender<Command>,
    next_req: AtomicU64,
}

impl Core {
    /// Start the engine on its own thread and runtime.
    pub fn start() -> (Core, UnboundedReceiver<Event>) {
        let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
        let (ev_tx, ev_rx) = unbounded_channel::<Event>();

        std::thread::Builder::new()
            .name("wtf-core".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .thread_name("wtf-worker")
                    .build()
                    .expect("tokio runtime");
                rt.block_on(async move {
                    let mut current: Option<Arc<AtomicBool>> = None;
                    while let Some(cmd) = cmd_rx.recv().await {
                        match cmd {
                            Command::OpenDir { req, dir } => {
                                // Entering a folder cancels work for the old one.
                                if let Some(old) = current.take() {
                                    old.store(true, Ordering::Relaxed);
                                }
                                let cancel = Arc::new(AtomicBool::new(false));
                                current = Some(cancel.clone());
                                let tx = ev_tx.clone();
                                // readdir is blocking (and slow over SMB/NFS):
                                // keep it off the async workers.
                                tokio::task::spawn_blocking(move || list_dir(req, dir, &cancel, &tx));
                            }
                        }
                    }
                    if let Some(c) = current {
                        c.store(true, Ordering::Relaxed);
                    }
                });
                rt.shutdown_background();
            })
            .expect("spawn core thread");

        (Core { commands: cmd_tx, next_req: AtomicU64::new(1) }, ev_rx)
    }

    /// List and group `dir`, superseding any listing in flight.
    pub fn open_dir(&self, dir: impl Into<PathBuf>) -> RequestId {
        let req = self.next_req.fetch_add(1, Ordering::Relaxed);
        // The engine thread only stops when Core is dropped.
        let _ = self.commands.send(Command::OpenDir { req, dir: dir.into() });
        req
    }
}

fn list_dir(req: RequestId, dir: PathBuf, cancel: &AtomicBool, tx: &UnboundedSender<Event>) {
    let started = Instant::now();
    let rd = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) => {
            let _ = tx.send(Event::ListingFailed { req, dir, error: e.to_string() });
            return;
        }
    };
    let _ = tx.send(Event::Listing { req, dir: dir.clone() });

    let mut g = Grouper::new(&dir);
    let mut pending = 0usize;
    let mut last_send = Instant::now();
    let mut errors = 0usize;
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
        let (name, utf8) = match os_name.to_str() {
            Some(s) => (s.to_owned(), true),
            None => (os_name.to_string_lossy().into_owned(), false),
        };
        // file_type() comes from readdir's d_type: no stat. Only symlinks
        // pay for one, to learn whether they point at a directory.
        let is_dir = match entry.file_type() {
            Ok(ft) if ft.is_dir() => true,
            Ok(ft) if ft.is_symlink() => std::fs::metadata(entry.path()).is_ok_and(|m| m.is_dir()),
            _ => false,
        };
        if is_dir {
            g.push_dir(name, entry.path());
        } else {
            g.push_file(name, entry.path(), utf8);
        }

        pending += 1;
        if pending >= BATCH_ENTRIES || last_send.elapsed() >= BATCH_INTERVAL {
            send(g.flush());
            pending = 0;
            last_send = Instant::now();
        }
    }

    send(g.flush());
    let _ = tx.send(Event::ListingDone { req, stats: g.stats(), elapsed: started.elapsed(), errors });
}
