//! Sidebar places: Home, filesystem root, and the GTK bookmarks file, which
//! Thunar reads and writes too, so both apps share one list of places.

use std::path::PathBuf;

use relm4::gtk::glib;

pub struct Place {
    pub label: String,
    pub icon: &'static str,
    pub path: PathBuf,
}

pub fn places() -> Vec<Place> {
    let home = glib::home_dir();
    let mut out = vec![
        Place { label: "Home".into(), icon: "user-home-symbolic", path: home },
        Place { label: "Filesystem".into(), icon: "drive-harddisk-symbolic", path: "/".into() },
    ];
    out.extend(gtk_bookmarks());
    out
}

fn gtk_bookmarks() -> Vec<Place> {
    let file = glib::user_config_dir().join("gtk-3.0").join("bookmarks");
    let Ok(text) = std::fs::read_to_string(file) else { return Vec::new() };
    text.lines()
        .filter_map(|line| {
            // `file:///path/with%20spaces Optional Label`
            let (uri, label) = match line.split_once(' ') {
                Some((u, l)) => (u, Some(l.trim())),
                None => (line.trim(), None),
            };
            let (path, _) = glib::filename_from_uri(uri).ok()?;
            let label = label
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()))?;
            Some(Place { label, icon: "folder-symbolic", path })
        })
        .collect()
}
