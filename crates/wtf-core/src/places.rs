//! Sidebar places, per platform.
//!
//! Linux: Home, the filesystem root, and the GTK bookmarks file, which Thunar
//! reads and writes too, so both apps share one list of places.
//! Windows: Home and every drive letter that exists.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub label: String,
    pub kind: PlaceKind,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceKind {
    Home,
    Drive,
    Bookmark,
}

impl PlaceKind {
    pub fn name(self) -> &'static str {
        match self {
            PlaceKind::Home => "home",
            PlaceKind::Drive => "drive",
            PlaceKind::Bookmark => "bookmark",
        }
    }
}

pub fn home_dir() -> PathBuf {
    // std's home_dir is right on every platform since Rust 1.86 (it used to
    // trust $HOME on Windows) and no longer deprecated.
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

pub fn places() -> Vec<Place> {
    let mut out = vec![Place { label: "Home".into(), kind: PlaceKind::Home, path: home_dir() }];
    out.extend(platform_places());
    out
}

#[cfg(windows)]
fn platform_places() -> Vec<Place> {
    (b'A'..=b'Z')
        .map(|l| PathBuf::from(format!("{}:\\", l as char)))
        .filter(|p| p.exists())
        .map(|p| Place { label: p.display().to_string(), kind: PlaceKind::Drive, path: p })
        .collect()
}

#[cfg(not(windows))]
fn platform_places() -> Vec<Place> {
    let mut out = vec![Place { label: "Filesystem".into(), kind: PlaceKind::Drive, path: "/".into() }];
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home_dir().join(".config"));
    if let Ok(text) = std::fs::read_to_string(config.join("gtk-3.0").join("bookmarks")) {
        out.extend(parse_gtk_bookmarks(&text));
    }
    out
}

/// Lines of `file:///path/with%20spaces Optional Label`. Non-file URIs
/// (sftp://, smb:// via gvfs) are skipped: WTF only browses mounted paths.
pub fn parse_gtk_bookmarks(text: &str) -> Vec<Place> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let (uri, label) = match line.split_once(' ') {
                Some((u, l)) => (u, Some(l.trim())),
                None => (line, None),
            };
            let path = PathBuf::from(percent_decode(uri.strip_prefix("file://")?)?);
            let label = label.filter(|l| !l.is_empty()).map(str::to_owned).or_else(|| file_label(&path))?;
            Some(Place { label, kind: PlaceKind::Bookmark, path })
        })
        .collect()
}

fn file_label(path: &Path) -> Option<String> {
    path.file_name().map(|n| n.to_string_lossy().into_owned())
}

/// `%20` → space. None for malformed escapes or a result that isn't UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// What the path bar accepts: `~` and `~/x` expand to the home folder.
pub fn expand_tilde(text: &str) -> PathBuf {
    match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\') => {
            home_dir().join(rest.trim_start_matches(['/', '\\']))
        }
        _ => PathBuf::from(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bookmarks_decode_and_label() {
        let text = "file:///mnt/server/Shows%20A Shows\nfile:///home/me/plates\nsftp://host/x Remote\n\n";
        let places = parse_gtk_bookmarks(text);
        assert_eq!(places.len(), 2);
        assert_eq!(places[0].label, "Shows");
        assert_eq!(places[0].path, PathBuf::from("/mnt/server/Shows A"));
        assert_eq!(places[1].label, "plates");
        assert!(places.iter().all(|p| p.kind == PlaceKind::Bookmark));
    }

    #[test]
    fn malformed_escape_is_skipped() {
        assert!(parse_gtk_bookmarks("file:///a%2").is_empty());
        assert!(parse_gtk_bookmarks("file:///a%zz").is_empty());
    }

    #[test]
    fn tilde() {
        assert_eq!(expand_tilde("~"), home_dir());
        assert_eq!(expand_tilde("~/x"), home_dir().join("x"));
        assert_eq!(expand_tilde("~user/x"), PathBuf::from("~user/x"));
        assert_eq!(expand_tilde("/abs"), PathBuf::from("/abs"));
    }
}
