//! List the apps a file, folder or sequence can be opened in, as the
//! right-click menu would: `cargo run -p wtf-core --example openwith -- <path>`.
//! A sequence is named by any one of its frames plus `--seq`.

use std::path::PathBuf;

use wtf_core::launch::{Opening, choices};
use wtf_core::seq::parse_frame;
use wtf_core::{Config, Target, paths};

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next().map(PathBuf::from) else {
        eprintln!("usage: openwith <path> [--seq]");
        std::process::exit(2);
    };
    let target = if args.next().as_deref() == Some("--seq") {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
        let f = parse_frame(&name).expect("not a frame file");
        Target::Sequence {
            dir: path.parent().unwrap().to_path_buf(),
            prefix: f.prefix.into(),
            padding: f.padding(),
            ext: f.ext.into(),
        }
    } else {
        Target::Path(path)
    };
    let config = Config::load(&paths::config_dir().join("config.toml"));
    let started = std::time::Instant::now();
    let opening = Opening::from_target(&target).unwrap_or_else(|e| panic!("{e}"));
    let list = choices(&opening, &config);
    println!("{} apps in {:.1} ms", list.len(), started.elapsed().as_secs_f64() * 1000.0);
    for c in list {
        let tag = if c.configured { "config " } else { "desktop" };
        println!("  {tag} {}{}  [{}]", c.name, if c.default { "  (default)" } else { "" }, c.id);
    }
}
