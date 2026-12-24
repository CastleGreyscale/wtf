//! Pull an item into a project through the real queue and print progress:
//! `cargo run --release -p wtf-core --example pull -- <source> <project> [--seq] [--xxhash]`.
//! `--seq` takes any frame of a sequence; the destination is routed as the
//! app would (config.toml's `[pull]`).

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use wtf_core::config::Verify;
use wtf_core::project::{self, Project};
use wtf_core::pull::{Puller, Request, Status};
use wtf_core::seq::parse_frame;
use wtf_core::{Config, Target, paths};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: pull <source> <project> [--seq] [--xxhash]");
        std::process::exit(2);
    }
    let source = PathBuf::from(&args[0]);
    let project = Project::at(&std::path::absolute(&args[1]).unwrap());
    let target = if args.iter().any(|a| a == "--seq") {
        let name = source.file_name().unwrap().to_str().unwrap().to_owned();
        let f = parse_frame(&name).expect("not a frame file");
        Target::Sequence {
            dir: source.parent().unwrap().to_path_buf(),
            prefix: f.prefix.into(),
            padding: f.padding(),
            ext: f.ext.into(),
        }
    } else {
        Target::Path(source)
    };
    let config = Config::load(&paths::config_dir().join("config.toml"));
    let verify = if args.iter().any(|a| a == "--xxhash") { Verify::Xxhash } else { config.pull.verify };
    let base = project::default_base(&target, &project, &config.pull);
    let dest = project::landing(&target, &base, &config.pull);
    println!("{} → {}", target.display_name(), dest.display());

    let (tx, rx) = mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let puller = Puller::start(move |v| drop(tx.lock().unwrap().send(v.clone())));
    let started = Instant::now();
    puller.add(Request { target, dest, project: Some(project.clone()), verify }).unwrap();
    let mut last = Instant::now();
    loop {
        let v = rx.recv_timeout(Duration::from_secs(600)).expect("progress");
        if v.status.finished() {
            let secs = started.elapsed().as_secs_f64();
            println!(
                "{}: {} files ({} already there), {:.1} MB in {secs:.1} s = {:.0} MB/s{}",
                v.status.name(),
                v.files,
                v.files_skipped,
                v.bytes as f64 / 1e6,
                v.bytes_done as f64 / 1e6 / secs,
                v.error.map(|e| format!("\n{e}")).unwrap_or_default()
            );
            if v.status == Status::Done {
                println!("manifest: {}", project.manifest_path().display());
            }
            break;
        }
        if last.elapsed() > Duration::from_secs(2) {
            last = Instant::now();
            println!(
                "  {} {}/{} files, {:.0} MB/s",
                v.status.name(),
                v.files_done,
                v.files,
                v.rate as f64 / 1e6
            );
        }
    }
}
