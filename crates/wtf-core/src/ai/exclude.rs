//! What indexing, transcribing and searching leave out: `[ai] exclude`.
//!
//! - `preview.png`, `*.thumb.jpg`: files (or folders) of that name, anywhere.
//! - `cache/`: folders of that name, and all that's in them.
//! - `renders/old/`: a name in a folder of that name.
//! - `~/Projects/attic/`, `/mnt/server/stock/`: one place.
//!
//! `*` is anything within a name, `?` one letter of it, `**` anything at
//! all; capitals don't matter. A sequence goes by its `####` name.
//!
//! They hold below the folder that's picked, never for it: indexing `cache`
//! itself indexes it, and a search in it finds what's there. So a path is
//! always asked about from a `root`.
//!
//! The patterns become two regexes, plain enough to mean the same to
//! Python's `re`: the backend leaves the same things out of a search
//! (`to_json`), so a change to config.toml counts at once, whatever was
//! indexed before it.

use std::path::Path;

use regex::Regex;
use serde_json::json;

use super::names::Names;

#[derive(Debug, Clone, Default)]
pub struct Excludes {
    /// Looked for in the path below the root.
    names: Option<Regex>,
    /// Whole paths, canonical.
    places: Option<Regex>,
}

impl Excludes {
    pub fn new(patterns: &[String], names: &Names) -> Excludes {
        let home = std::env::home_dir();
        let (mut by_name, mut places) = (Vec::new(), Vec::new());
        for p in patterns.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
            let place = match (p.strip_prefix("~/"), &home) {
                (Some(rest), Some(home)) => Some(home.join(rest)),
                _ => Path::new(p).is_absolute().then(|| p.into()),
            };
            let slashed = if cfg!(windows) { p.replace('\\', "/") } else { p.to_owned() };
            // A `/` at the end: a folder, so something is in it.
            let end = if slashed.ends_with('/') { "/" } else { "(?:/|$)" };
            match place {
                Some(place) => {
                    let name = names.canonical(&place);
                    places.push(format!("^{}{end}", glob(name.trim_end_matches('/'))));
                }
                None => by_name.push(format!("(?:^|/){}{end}", glob(slashed.trim_matches('/')))),
            }
        }
        let any = |all: Vec<String>| {
            (!all.is_empty())
                .then(|| Regex::new(&format!("(?i){}", all.join("|"))).expect("made of escaped text"))
        };
        Excludes { names: any(by_name), places: any(places) }
    }

    /// Is `path` left out, looking from `root`? Both canonical; a folder's
    /// `path` ends in `/`.
    pub fn skips(&self, path: &str, root: &str) -> bool {
        let root = root.trim_end_matches('/');
        let below = path.strip_prefix(root).filter(|r| r.starts_with('/')).unwrap_or(path);
        self.names.as_ref().is_some_and(|r| r.is_match(below))
            || self.places.as_ref().is_some_and(|r| r.is_match(path) && !r.is_match(&format!("{root}/")))
    }

    /// As the backend takes them.
    pub fn to_json(&self) -> serde_json::Value {
        let text = |r: &Option<Regex>| r.as_ref().map(|r| r.as_str().to_owned());
        json!({ "names": text(&self.names), "places": text(&self.places) })
    }
}

fn glob(pattern: &str) -> String {
    let mut out = String::new();
    let mut rest = pattern;
    while let Some(c) = rest.chars().next() {
        let (piece, n) = match c {
            '*' if rest.starts_with("**") => (".*".into(), 2),
            '*' => ("[^/]*".into(), 1),
            '?' => ("[^/]".into(), 1),
            c => (regex::escape(c.encode_utf8(&mut [0; 4])), c.len_utf8()),
        };
        out.push_str(&piece);
        rest = &rest[n..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn excludes(patterns: &[&str]) -> Excludes {
        Excludes::new(&patterns.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>(), &Names::default())
    }

    #[test]
    fn names_folders_and_wildcards() {
        let x = excludes(&["cache/", "preview.png", "*.thumb.jpg", "renders/old/", "v?_test.*"]);
        for p in [
            "/p/cache/a.png",
            "/p/x/Cache/b/c.png",
            "/p/cache/",
            "/p/a/preview.png",
            "/p/generated.thumb.jpg",
            "/p/renders/old/a.png",
            "/p/v2_test.exr",
        ] {
            assert!(x.skips(p, ""), "{p}");
        }
        for p in [
            "/p/cached/a.png",
            "/p/cache.png",
            "/p/my_preview.png",
            "/p/preview.png.txt",
            "/p/thumb.jpg",
            "/p/renders/new/old.png",
            "/p/v22_test.exr",
        ] {
            assert!(!x.skips(p, ""), "{p}");
        }
        assert!(!excludes(&["", "  "]).skips("/p/a.png", ""));
        // Letters that mean something to a regex are only letters.
        assert!(excludes(&["a+(b).png"]).skips("/p/a+(b).png", ""));
        assert!(excludes(&["f_####.png"]).skips("/p/f_####.png", ""));
    }

    /// What's picked is looked at, whatever it's called.
    #[test]
    fn they_hold_below_the_root_only() {
        let x = excludes(&["cache/", "preview.png"]);
        assert!(x.skips("/p/cache/shot/a.png", "/p"));
        assert!(!x.skips("/p/cache/shot/a.png", "/p/cache"));
        assert!(!x.skips("/p/cache/shot/a.png", "/p/cache/shot/"));
        assert!(x.skips("/p/cache/shot/preview.png", "/p/cache"));
        assert!(x.skips("/p/cache/shot/cache/a.png", "/p/cache"));
        // Not below it at all: as if from the top.
        assert!(x.skips("/q/cache/a.png", "/p/cache"));
    }

    #[cfg(unix)]
    #[test]
    fn places_go_by_their_canonical_names() {
        let names = Names::new(Some("36 35 0:50 / /mnt/share rw - nfs4 10.0.0.2:/srv/show rw"), None, None);
        let x = Excludes::new(&["/mnt/share/old/*/wip/".into(), "/local/attic".into()], &names);
        assert!(x.skips("//10.0.0.2/srv/show/old/sh1/wip/a.png", ""));
        assert!(!x.skips("//10.0.0.2/srv/show/old/sh1/final/a.png", ""));
        assert!(x.skips("/local/attic/b.png", "/local"));
        assert!(!x.skips("/local/attic/b.png", "/local/attic"));
        assert!(!x.skips("/other/local/attic/b.png", ""));
        let home = std::env::home_dir().unwrap();
        assert!(excludes(&["~/attic/"]).skips(&format!("{}/attic/a.png", home.display()), ""));
    }
}
