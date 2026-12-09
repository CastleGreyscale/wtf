mod app;
mod cells;
mod places;

use std::path::PathBuf;

use relm4::gtk::glib;

fn main() {
    // GTK_THEME replaces libadwaita's stylesheet wholesale (e.g. Sweet-Dark
    // turns toggles purple). WTF ships its own look on top of Adwaita, so
    // drop it for this process only. Set WTF_KEEP_GTK_THEME=1 to keep it.
    if std::env::var_os("WTF_KEEP_GTK_THEME").is_none() {
        // SAFETY: first thing in main, before GTK or any other thread starts.
        unsafe { std::env::remove_var("GTK_THEME") };
    }

    // Our own argument: the folder to open. GApplication gets no args, so it
    // doesn't reject paths it wasn't told to handle.
    let start = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .and_then(|p| std::path::absolute(p).ok())
        .filter(|p| p.is_dir())
        .unwrap_or_else(glib::home_dir);

    relm4::RelmApp::new("com.castlegreyscale.wtf").with_args(Vec::new()).run::<app::App>(start);
}
