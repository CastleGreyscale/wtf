//! Noticing that the open folder changed, so the view can refresh itself
//! (spec: storage model).
//!
//! - Local folders are watched: inotify on Linux, ReadDirectoryChangesW on
//!   Windows, through `notify`. A burst of events (a render writing frames,
//!   a copy landing) becomes one `Changed`.
//! - Server shares are polled. inotify can't see what other machines do,
//!   so every `poll` the folder's names are read again (readdir only, no
//!   stat) and compared with the listing's fingerprint.
//!
//! Dropping the `Watch` stops it; its thread exits on its own.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use notify::{EventKind, RecursiveMode, Watcher};
use tokio::sync::mpsc::UnboundedSender;
use xxhash_rust::xxh3::xxh3_64;

use crate::engine::{Event, RequestId};

/// A burst is over after this long without another event...
const QUIET: Duration = Duration::from_millis(300);
/// ...or this long after it started, so a folder that never goes quiet (a
/// long render) still refreshes about once a second.
const MAX_WAIT: Duration = Duration::from_secs(1);

/// An order-independent hash of a folder's entry names, set by the listing
/// once it has seen them all. 0 = not known yet.
#[derive(Debug, Default)]
pub struct Fingerprint(AtomicU64);

impl Fingerprint {
    pub fn get(&self) -> Option<u64> {
        Some(self.0.load(Ordering::Relaxed)).filter(|&v| v != 0)
    }

    pub fn set(&self, v: u64) {
        self.0.store(v, Ordering::Relaxed);
    }
}

/// Builds a fingerprint from names in any order (readdir order isn't stable).
#[derive(Debug, Default)]
pub struct NameHasher {
    sum: u64,
    count: u64,
}

impl NameHasher {
    pub fn add(&mut self, name: &std::ffi::OsStr) {
        self.sum = self.sum.wrapping_add(xxh3_64(name.as_encoded_bytes()));
        self.count += 1;
    }

    pub fn finish(&self) -> u64 {
        let mut b = [0u8; 16];
        b[..8].copy_from_slice(&self.sum.to_le_bytes());
        b[8..].copy_from_slice(&self.count.to_le_bytes());
        // Never 0, which means "unknown".
        xxh3_64(&b) | 1
    }
}

/// The names in `dir` right now, fingerprinted; None if it can't be read.
pub fn fingerprint_dir(dir: &Path) -> Option<u64> {
    let mut h = NameHasher::default();
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        h.add(&entry.file_name());
    }
    Some(h.finish())
}

/// Watching one folder for one listing.
pub struct Watch {
    // Held for their Drop: the notify watcher (local) or the poller's stop
    // line (remote). Either closing ends the thread.
    _watcher: Option<notify::RecommendedWatcher>,
    _stop: Option<mpsc::Sender<()>>,
}

/// Start watching `dir`. `poll` is the server poll interval; zero turns
/// polling off. A local folder the OS won't watch (inotify's watch limit,
/// say) is polled instead, if polling is on.
pub fn start(
    req: RequestId,
    dir: PathBuf,
    remote: bool,
    poll: Duration,
    listed: Arc<Fingerprint>,
    tx: UnboundedSender<Event>,
) -> Option<Watch> {
    if !remote {
        match watch_local(req, &dir, tx.clone()) {
            Ok(w) => return Some(Watch { _watcher: Some(w), _stop: None }),
            Err(e) => eprintln!("wtf: can't watch {}: {e}; polling instead", dir.display()),
        }
    }
    if poll.is_zero() {
        return None;
    }
    let (stop, stopped) = mpsc::channel::<()>();
    std::thread::Builder::new()
        .name("wtf-poll".into())
        .spawn(move || poll_loop(req, &dir, poll, &listed, &stopped, &tx))
        .ok()?;
    Some(Watch { _watcher: None, _stop: Some(stop) })
}

fn watch_local(
    req: RequestId,
    dir: &Path,
    tx: UnboundedSender<Event>,
) -> notify::Result<notify::RecommendedWatcher> {
    let (hit, hits) = mpsc::channel::<()>();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        // Reads (and inotify's close-after-read) change nothing on screen;
        // the thumbnailer reading files would otherwise refresh the folder.
        let relevant = match res {
            Ok(ev) => !matches!(
                ev.kind,
                EventKind::Access(_) | EventKind::Modify(notify::event::ModifyKind::Metadata(_))
            ),
            // Overflow and the like: something happened, refresh to be sure.
            Err(_) => true,
        };
        if relevant {
            let _ = hit.send(());
        }
    })?;
    watcher.watch(dir, RecursiveMode::NonRecursive)?;
    std::thread::Builder::new()
        .name("wtf-watch".into())
        .spawn(move || coalesce(req, &hits, &tx))
        .map_err(|e| notify::Error::generic(&e.to_string()))?;
    Ok(watcher)
}

/// One `Changed` per burst of events. Exits when the watcher is dropped.
fn coalesce(req: RequestId, hits: &mpsc::Receiver<()>, tx: &UnboundedSender<Event>) {
    while hits.recv().is_ok() {
        let started = Instant::now();
        loop {
            let left = MAX_WAIT.saturating_sub(started.elapsed());
            match hits.recv_timeout(QUIET.min(left)) {
                Ok(()) if !left.is_zero() => {}
                Ok(()) | Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        if tx.send(Event::Changed { req }).is_err() {
            return;
        }
    }
}

fn poll_loop(
    req: RequestId,
    dir: &Path,
    every: Duration,
    listed: &Fingerprint,
    stopped: &mpsc::Receiver<()>,
    tx: &UnboundedSender<Event>,
) {
    let mut known = None;
    while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(every) {
        // Until the listing has finished there's nothing to compare with.
        let Some(baseline) = known.or_else(|| listed.get()) else { continue };
        // Unreadable (the server's away): keep what's on screen and try
        // again next time, rather than refresh into an error.
        let Some(now) = fingerprint_dir(dir) else { continue };
        known = Some(now);
        if now != baseline && tx.send(Event::Changed { req }).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::unbounded_channel;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wtf-watch-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn changed_within(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Event>, secs: u64) -> bool {
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(secs), rx.recv()).await })
            .is_ok_and(|ev| matches!(ev, Some(Event::Changed { req: 7 })))
    }

    #[test]
    fn fingerprint_ignores_order_and_sees_renames() {
        let fp = |names: &[&str]| {
            let mut h = NameHasher::default();
            names.iter().for_each(|n| h.add(n.as_ref()));
            h.finish()
        };
        assert_eq!(fp(&["a.exr", "b.exr"]), fp(&["b.exr", "a.exr"]));
        assert_ne!(fp(&["a.exr", "b.exr"]), fp(&["a.exr", "c.exr"]));
        assert_ne!(fp(&["a.exr"]), fp(&["a.exr", "a.exr"]));
        assert_ne!(fp(&[]), 0);

        let dir = temp("fp");
        std::fs::write(dir.join("one"), b"").unwrap();
        assert_eq!(fingerprint_dir(&dir), Some(fp(&["one"])));
        assert_eq!(fingerprint_dir(&dir.join("missing")), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn local_changes_arrive_as_one_event() {
        let dir = temp("local");
        let (tx, mut rx) = unbounded_channel();
        let w = start(7, dir.clone(), false, Duration::ZERO, Arc::default(), tx).expect("watching");
        for i in 0..20 {
            std::fs::write(dir.join(format!("f.{i:04}.exr")), b"x").unwrap();
        }
        assert!(changed_within(&mut rx, 10), "a burst of writes is noticed");
        // ...and coalesced: at most a second burst event, not twenty.
        std::thread::sleep(Duration::from_millis(1500));
        let mut extra = 0;
        while rx.try_recv().is_ok() {
            extra += 1;
        }
        assert!(extra <= 1, "{extra} extra events");
        // Reading a file isn't a change.
        let _ = std::fs::read(dir.join("f.0000.exr")).unwrap();
        assert!(!changed_within(&mut rx, 1));
        drop(w);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shares_are_polled_against_the_listing() {
        let dir = temp("poll");
        std::fs::write(dir.join("a.exr"), b"").unwrap();
        let listed = Arc::new(Fingerprint::default());
        let (tx, mut rx) = unbounded_channel();
        let w = start(7, dir.clone(), true, Duration::from_millis(50), listed.clone(), tx).expect("polling");
        // No listing finished yet: nothing to compare, nothing sent.
        assert!(!changed_within(&mut rx, 1));
        listed.set(fingerprint_dir(&dir).unwrap());
        assert!(!changed_within(&mut rx, 1), "unchanged folder");
        std::fs::write(dir.join("b.exr"), b"").unwrap();
        assert!(changed_within(&mut rx, 5));
        // Reported once, not on every poll after.
        assert!(!changed_within(&mut rx, 1));
        drop(w);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
