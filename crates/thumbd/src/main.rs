//! `thumbd serve` (the systemd service) and `thumbd scan` (the nightly
//! timer). See lib.rs and deploy/thumbd/INSTALL.md.

use std::path::PathBuf;
use std::process::ExitCode;

use thumbd::{Config, Server};

const DEFAULT_CONFIG: &str = "/etc/thumbd.toml";

const USAGE: &str = "\
usage: thumbd serve [--config FILE]
       thumbd scan [--config FILE] [FOLDER...]
       thumbd version

serve  answer WTF's requests (GET /thumb, /meta, /health; POST /enqueue)
scan   make grid thumbnails and metadata for everything under the roots
       (or the given folders inside them), skipping what's cached
--config defaults to /etc/thumbd.toml";

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(cmd) = args.next() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let mut config_path = PathBuf::from(DEFAULT_CONFIG);
    let mut rest = Vec::new();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" => match args.next() {
                Some(p) => config_path = p.into(),
                None => {
                    eprintln!("--config needs a file\n\n{USAGE}");
                    return ExitCode::from(2);
                }
            },
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            _ => rest.push(PathBuf::from(a)),
        }
    }
    let result = match cmd.as_str() {
        "version" | "--version" => {
            println!("thumbd {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        "serve" => Config::load(&config_path).and_then(|c| serve(&c)),
        "scan" => Config::load(&config_path).and_then(|c| {
            let started = std::time::Instant::now();
            let s = thumbd::scan::scan(&c, &rest)?;
            eprintln!(
                "thumbd scan: done: {} folders, {} items, {} failed, in {} s",
                s.dirs,
                s.items,
                s.failed,
                started.elapsed().as_secs()
            );
            Ok(())
        }),
        other => Err(format!("unknown command {other}\n\n{USAGE}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("thumbd: {e}");
            ExitCode::FAILURE
        }
    }
}

fn serve(config: &Config) -> Result<(), String> {
    let server = Server::start(config)?;
    let roots: Vec<String> = server.roots().iter().map(|r| r.display().to_string()).collect();
    eprintln!(
        "thumbd {} on http://{} serving {}",
        env!("CARGO_PKG_VERSION"),
        server.addr(),
        roots.join(", ")
    );
    server.wait();
    Ok(())
}
