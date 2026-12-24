//! List and group a folder through the real engine, and report timing.
//! M1's acceptance test: point it at the largest server folder you have.
//!
//!   cargo run --release -p wtf-core --example scan -- /path/to/folder [--items]

use std::path::PathBuf;
use std::time::Instant;

use wtf_core::seq::format_gaps;
use wtf_core::{Core, Event, Item, ItemKind, compare_items};

fn main() {
    let mut args = std::env::args_os().skip(1);
    let Some(dir) = args.next().map(PathBuf::from) else {
        eprintln!("usage: scan <dir> [--items]");
        std::process::exit(2);
    };
    let print_items = args.any(|a| a == "--items");

    let (core, mut events) = Core::start();
    let started = Instant::now();
    let req = core.open_dir(&dir).req;
    let mut items: Vec<Option<Item>> = Vec::new();
    let mut batches = 0usize;
    let mut first_batch = None;

    while let Some(ev) = events.blocking_recv() {
        if ev.req() != req {
            continue;
        }
        match ev {
            // Listing, plus the inspection and change events this tool never uses.
            Event::Listing { .. }
            | Event::Meta { .. }
            | Event::Thumb { .. }
            | Event::ThumbFailed { .. }
            | Event::ThumbSkipped { .. }
            | Event::Changed { .. } => {}
            Event::Batch { start, added, updated, .. } => {
                batches += 1;
                first_batch.get_or_insert_with(|| started.elapsed());
                assert_eq!(start, items.len(), "batches append contiguously");
                items.extend(added.into_iter().map(Some));
                for (slot, item) in updated {
                    items[slot] = Some(item);
                }
            }
            Event::ListingFailed { error, .. } => {
                eprintln!("{}: {error}", dir.display());
                std::process::exit(1);
            }
            Event::ListingDone { stats, elapsed, errors, .. } => {
                let mut items: Vec<Item> = items.into_iter().flatten().collect();
                items.sort_by(compare_items);
                for item in &items {
                    match &item.kind {
                        ItemKind::Sequence(s) => {
                            let gaps = if s.gaps.is_empty() {
                                String::new()
                            } else {
                                format!("  missing: {}", format_gaps(&s.gaps, 8))
                            };
                            println!(
                                "{}  [{}]  {} frames{gaps}",
                                item.name,
                                item.range_text().unwrap(),
                                s.count
                            );
                        }
                        ItemKind::Dir if print_items => println!("{}/", item.name),
                        ItemKind::File if print_items => println!("{}", item.name),
                        _ => {}
                    }
                }
                println!(
                    "\n{} entries -> {} items ({} dirs, {} files, {} sequences / {} frames)",
                    stats.entries, stats.items, stats.dirs, stats.files, stats.sequences, stats.frames
                );
                println!(
                    "listed + grouped in {:.3}s, first batch at {:.3}s, {batches} batches, {errors} read errors",
                    elapsed.as_secs_f64(),
                    first_batch.unwrap_or_default().as_secs_f64(),
                );
                break;
            }
        }
    }
}
