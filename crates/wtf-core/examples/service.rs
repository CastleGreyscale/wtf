//! Ask thumbd about files the way WTF does, and time it:
//! `cargo run --release -p wtf-core --example service -- <url> <file>... [--map LOCAL=SERVER]`.
//! Prints where each file is on the server, then fetches its grid
//! thumbnail, preview and metadata. Without `--map`, paths are mapped from
//! the NFS mounts, as in the app. Nothing is cached.

use std::path::PathBuf;
use std::time::Instant;

use wtf_core::Format;
use wtf_core::config::ServerConfig;
use wtf_core::service::{Fetch, Service};
use wtf_core::thumbs::ThumbSize;

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(url) = args.next() else {
        eprintln!("usage: service <url> <file>... [--map LOCAL=SERVER]");
        std::process::exit(2);
    };
    let mut config = ServerConfig { thumb_service: url, ..ServerConfig::default() };
    let mut files = Vec::new();
    while let Some(a) = args.next() {
        if a == "--map" {
            let m = args.next().expect("--map LOCAL=SERVER");
            let (l, s) = m.split_once('=').expect("--map LOCAL=SERVER");
            config.thumb_map.insert(l.to_owned(), s.to_owned());
        } else {
            files.push(PathBuf::from(a));
        }
    }
    let service = Service::new(&config).expect("a thumb service address");
    for f in files {
        let f = std::path::absolute(&f).unwrap();
        println!("{}", f.display());
        let Some(server) = service.server_path(&f) else {
            println!("  not on thumbd's host (no NFS mount from it, no --map): made locally");
            continue;
        };
        println!("  on the server: {server}");
        for size in [ThumbSize::Grid, ThumbSize::Preview] {
            let t = Instant::now();
            let text = match service.thumb(&f, size) {
                Fetch::Got(jpeg) => format!("{} KB", jpeg.len().div_ceil(1024)),
                Fetch::Failed(why) => format!("failed: {why}"),
                Fetch::Here => "not answered: would be made locally".into(),
            };
            println!("  {:<8}{text} in {} ms", size.name(), t.elapsed().as_millis());
        }
        let t = Instant::now();
        let text = match service.meta(&f) {
            Fetch::Got(m) => format!("{} bytes, {}", m.size, kind(&m.format)),
            Fetch::Failed(why) => format!("failed: {why}"),
            Fetch::Here => "not answered: would be read locally".into(),
        };
        println!("  meta    {text} in {} ms", t.elapsed().as_millis());
    }
}

fn kind(f: &Format) -> &'static str {
    match f {
        Format::Exr(_) => "EXR",
        Format::Dpx(_) => "DPX",
        Format::Image(_) => "image",
        Format::Video(_) => "video",
        Format::Unknown => "unknown",
    }
}
