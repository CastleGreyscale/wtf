//! `thumbd scan`: walk the roots and make what browsing will ask for, so
//! it's waiting by morning. Per item, the grid thumbnail and the metadata:
//! a sequence's middle frame and first frame, as WTF asks (same grouper,
//! same choice of frames). Previews (the detail panel, one item at a time)
//! are left to the first request: making them too would double the decode
//! time of a scan for something only the selected item needs.
//!
//! What's already cached costs a stat. Hidden files and folders are
//! skipped, and folder symlinks aren't followed (no loops, no leaving the
//! roots). Run it at low priority (the systemd unit does): the share's own
//! traffic comes first.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use wtf_core::thumbs::{Cache, Route, ThumbSize, Thumbnailer, route};
use wtf_core::tools::Tools;
use wtf_core::{EntryFlags, Grouper, ItemKind};

use crate::config::Config;

const PROGRESS_EVERY: Duration = Duration::from_secs(60);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ScanStats {
    pub dirs: u64,
    /// Files and sequences with a thumbnail route.
    pub items: u64,
    pub failed: u64,
}

struct Job {
    thumb: PathBuf,
    meta: PathBuf,
}

/// Scan `dirs` (each must be inside a root), or every root when empty.
pub fn scan(config: &Config, dirs: &[PathBuf]) -> Result<ScanStats, String> {
    let roots = config.real_roots()?;
    let mut start = Vec::new();
    if dirs.is_empty() {
        start = roots.clone();
    } else {
        for d in dirs {
            let real = std::fs::canonicalize(d).map_err(|e| format!("{}: {e}", d.display()))?;
            if !roots.iter().any(|r| real.starts_with(r)) {
                return Err(format!("{} is outside the configured roots", d.display()));
            }
            start.push(real);
        }
    }
    let cache = Cache::open_with(&config.cache_dir, config.cache_bytes(), config.meta_rows)?;
    let thumbs = Arc::new(Thumbnailer::new(cache, Tools::find()));
    Ok(run(thumbs, &start, config.background_jobs.max(1)))
}

fn run(thumbs: Arc<Thumbnailer>, start: &[PathBuf], jobs: usize) -> ScanStats {
    let items = Arc::new(AtomicU64::new(0));
    let failed = Arc::new(AtomicU64::new(0));
    let (tx, rx) = mpsc::sync_channel::<Job>(256);
    let rx = Arc::new(Mutex::new(rx));
    let workers: Vec<_> = (0..jobs)
        .map(|_| {
            let (thumbs, rx, items, failed) = (thumbs.clone(), rx.clone(), items.clone(), failed.clone());
            std::thread::spawn(move || {
                loop {
                    let job = rx.lock().unwrap_or_else(|e| e.into_inner()).recv();
                    let Ok(job) = job else { return };
                    // Real paths, as a request's are (linked frames are
                    // cached under what they point at).
                    let real = |p: PathBuf| std::fs::canonicalize(&p).unwrap_or(p);
                    let job = Job { thumb: real(job.thumb), meta: real(job.meta) };
                    thumbs.meta(&job.meta);
                    if let Err(why) = thumbs.thumbnail(&job.thumb, ThumbSize::Grid) {
                        failed.fetch_add(1, Ordering::Relaxed);
                        eprintln!("thumbd scan: {}: {why}", job.thumb.display());
                    }
                    items.fetch_add(1, Ordering::Relaxed);
                }
            })
        })
        .collect();

    let started = Instant::now();
    let mut last_report = Instant::now();
    let mut dirs = 0u64;
    let mut stack: Vec<PathBuf> = start.iter().rev().cloned().collect();
    while let Some(dir) = stack.pop() {
        dirs += 1;
        let (subdirs, found) = walk_one(&dir);
        // Depth first, in name order: progress reads like the tree.
        stack.extend(subdirs.into_iter().rev());
        for job in found {
            if tx.send(job).is_err() {
                break;
            }
        }
        if last_report.elapsed() >= PROGRESS_EVERY {
            eprintln!(
                "thumbd scan: {dirs} folders, {} items, {} failed, {} min; now in {}",
                items.load(Ordering::Relaxed),
                failed.load(Ordering::Relaxed),
                started.elapsed().as_secs() / 60,
                dir.display()
            );
            last_report = Instant::now();
        }
    }
    drop(tx);
    for w in workers {
        let _ = w.join();
    }
    ScanStats { dirs, items: items.load(Ordering::Relaxed), failed: failed.load(Ordering::Relaxed) }
}

/// One folder: its visible subfolders, and a job per previewable item.
fn walk_one(dir: &Path) -> (Vec<PathBuf>, Vec<Job>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        eprintln!("thumbd scan: can't read {}", dir.display());
        return (Vec::new(), Vec::new());
    };
    let mut g = Grouper::new(dir);
    for entry in rd.flatten() {
        let os_name = entry.file_name();
        let Some(name) = os_name.to_str().map(str::to_owned) else { continue };
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            g.push_dir(name, entry.path(), EntryFlags::default());
        } else if ft.is_file()
            || (ft.is_symlink() && std::fs::metadata(entry.path()).is_ok_and(|m| m.is_file()))
        {
            // File links are followed (versions are often linked frames);
            // folder links aren't.
            g.push_file(name, entry.path(), EntryFlags::default());
        }
    }
    let mut subdirs = Vec::new();
    let mut jobs = Vec::new();
    for item in g.finish().added {
        match item.kind {
            ItemKind::Dir => subdirs.push(item.path),
            ItemKind::File => {
                let ext = item.path.extension().and_then(|e| e.to_str()).unwrap_or("");
                // Waveforms are always drawn by WTF itself (see `thumbs`).
                if route(ext).is_some_and(|r| r != Route::Audio) {
                    jobs.push(Job { thumb: item.path.clone(), meta: item.path });
                }
            }
            ItemKind::Sequence(s) => {
                if route(&s.ext).is_some() {
                    jobs.push(Job { thumb: s.middle_path(), meta: s.first_path() });
                }
            }
        }
    }
    subdirs.sort();
    (subdirs, jobs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_groups_and_skips() {
        let base = std::env::temp_dir().join(format!("thumbd-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("lib");
        std::fs::create_dir_all(root.join("plates/sh010")).unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        let png = |p: PathBuf| image::RgbImage::new(64, 36).save(p).unwrap();
        for f in 1001..=1005 {
            png(root.join(format!("plates/sh010/plate.{f}.png")));
        }
        png(root.join("still.png"));
        png(root.join(".hidden/secret.png"));
        std::fs::write(root.join("notes.txt"), b"x").unwrap();

        let (subdirs, jobs) = walk_one(&root.join("plates/sh010"));
        assert!(subdirs.is_empty());
        assert_eq!(jobs.len(), 1, "one sequence, one job");
        assert!(jobs[0].thumb.ends_with("plate.1003.png"), "middle frame: {:?}", jobs[0].thumb);
        assert!(jobs[0].meta.ends_with("plate.1001.png"));

        let (subdirs, jobs) = walk_one(&root);
        assert_eq!(subdirs, [root.join("plates")], "hidden folders skipped");
        assert_eq!(jobs.len(), 1, "notes.txt has no thumbnail");

        let config = Config {
            roots: vec![root.clone()],
            cache_dir: base.join("cache"),
            background_jobs: 2,
            ..Config::default()
        };
        let stats = scan(&config, &[]).unwrap();
        assert_eq!(stats, ScanStats { dirs: 3, items: 2, failed: 0 });
        assert!(scan(&config, std::slice::from_ref(&base)).is_err(), "outside the roots");
        std::fs::remove_dir_all(&base).unwrap();
    }
}
