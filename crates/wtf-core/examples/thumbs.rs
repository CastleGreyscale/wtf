//! Thumbnail a folder through the real engine (and the real cache), and
//! report timing. M2's acceptance tool: run it twice to see the cache.
//!
//!   cargo run --release -p wtf-core --example thumbs -- /path/to/folder [--preview] [--force]

use std::path::PathBuf;
use std::time::Instant;

use wtf_core::thumbs::route;
use wtf_core::{Core, Event, ItemKind, ThumbJob};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(dir) = args.iter().find(|a| !a.starts_with("--")).map(PathBuf::from) else {
        eprintln!("usage: thumbs <dir> [--preview] [--force]");
        std::process::exit(2);
    };
    let preview = args.iter().any(|a| a == "--preview");
    let force = args.iter().any(|a| a == "--force");

    let (core, mut events) = Core::start();
    let opened = core.open_dir(&dir);
    println!("{}: {:?}, cache {}", dir.display(), opened.storage, core.cache_dir().display());

    let mut jobs = Vec::new();
    while let Some(ev) = events.blocking_recv() {
        match ev {
            Event::Batch { added, .. } => {
                // Slots only need to be unique here; this tool ignores updates.
                for item in added {
                    let source = match &item.kind {
                        ItemKind::Sequence(s) => s.middle_path(),
                        ItemKind::File => item.path.clone(),
                        ItemKind::Dir => continue,
                    };
                    if item.ext().and_then(route).is_some() {
                        jobs.push(ThumbJob { slot: jobs.len(), source, force });
                    }
                }
            }
            Event::ListingDone { .. } => break,
            Event::ListingFailed { error, .. } => {
                eprintln!("{error}");
                std::process::exit(1);
            }
            _ => {}
        }
    }
    let n = jobs.len();
    println!("{n} previewable items");
    if n == 0 {
        return;
    }

    let started = Instant::now();
    if preview {
        // One at a time through inspect: the detail panel's path.
        for job in jobs {
            core.inspect(opened.req, job.slot, job.source.clone(), Some(job));
            report(&mut events, 1, started);
        }
    } else {
        core.want(opened.req, jobs, Vec::new());
        report(&mut events, n, started);
    }
    println!("{n} in {:.2} s", started.elapsed().as_secs_f64());
}

fn report(events: &mut wtf_core::Events, n: usize, started: Instant) {
    let mut done = 0;
    while done < n {
        let Some(ev) = events.blocking_recv() else { return };
        let t = started.elapsed().as_secs_f64();
        match ev {
            Event::Thumb { source, file, .. } => {
                let kb = std::fs::metadata(&file).map_or(0, |m| m.len() / 1024);
                println!("{t:7.3}s  ok    {kb:>4} KB  {}", name(&source));
            }
            Event::ThumbFailed { source, reason, .. } => {
                println!("{t:7.3}s  fail  {}: {reason}", name(&source))
            }
            Event::ThumbSkipped { source, reason, .. } => {
                println!("{t:7.3}s  skip  {}: {reason}", name(&source))
            }
            _ => continue,
        }
        done += 1;
    }
}

fn name(p: &std::path::Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}
