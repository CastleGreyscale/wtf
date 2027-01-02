//! Cut and copy as the system does them: the files themselves go on the
//! clipboard, so they paste into a file manager and a file manager's paste
//! here. A sequence is every frame (as for a drag out), and comes back as
//! one item when pasted in WTF.
//!
//! Whoever copied last wins: what's remembered here only counts while the
//! clipboard still holds it. Nothing else can say that a cut has been
//! overtaken, and pasting one that was would move files nobody meant.

use std::path::PathBuf;
use std::sync::Mutex;

use tauri::WebviewWindow;
use wtf_core::Target;

/// Files to paste.
#[derive(Debug, Clone)]
pub struct Held {
    pub targets: Vec<Target>,
    pub cut: bool,
    /// Put there by this window.
    pub ours: bool,
}

/// What this window last put on the clipboard.
struct Mine {
    targets: Vec<Target>,
    files: Files,
}

#[derive(Debug, Clone, PartialEq)]
struct Files {
    paths: Vec<PathBuf>,
    cut: bool,
}

#[derive(Default)]
pub struct Clip(Mutex<Option<Mine>>);

impl Clip {
    fn mine(&self) -> std::sync::MutexGuard<'_, Option<Mine>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Blocking, as all of these: not for the main thread, which they ask.
    pub fn set(&self, window: &WebviewWindow, targets: Vec<Target>, cut: bool) -> Result<(), String> {
        let files = Files { paths: crate::dragout::paths(&targets)?, cut };
        // As text, for an editor or a path field: a sequence's `####` path.
        let text: Vec<String> = targets.iter().map(|t| crate::dto::path_str(&t.colour_key())).collect();
        system::set(window, &files, text.join("\n"))?;
        *self.mine() = Some(Mine { targets, files });
        Ok(())
    }

    /// The files to paste now; None when the clipboard holds none.
    pub fn get(&self, window: &WebviewWindow) -> Result<Option<Held>, String> {
        let Some(files) = system::get(window)? else { return Ok(None) };
        let held = match &*self.mine() {
            Some(m) if m.files == files => Held { targets: m.targets.clone(), cut: files.cut, ours: true },
            _ => Held {
                targets: files.paths.into_iter().map(Target::Path).collect(),
                cut: files.cut,
                ours: false,
            },
        };
        Ok(Some(held))
    }

    /// After a cut's been pasted: it can't be again.
    pub fn clear(&self, window: &WebviewWindow) {
        *self.mine() = None;
        system::clear(window);
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::sync::mpsc;
    use std::time::Duration;

    use tauri::WebviewWindow;

    use super::Files;

    /// What GTK file managers put there: "copy" or "cut", then a URI a line.
    const GNOME: &str = "x-special/gnome-copied-files";
    /// Everyone's: a URI a line. A copy, unless KDE's says otherwise.
    const URIS: &str = "text/uri-list";
    const KDE_CUT: &str = "application/x-kde-cutselection";
    const TEXT: [&str; 2] = ["text/plain;charset=utf-8", "UTF8_STRING"];
    /// The app that copied has to answer; one that hangs mustn't hang a paste.
    const WAIT: Duration = Duration::from_secs(3);

    /// Run `f` with the clipboard on the main thread, where GTK lives; `f`
    /// answers through the sender, then or later.
    fn ask<T: Send + 'static>(
        window: &WebviewWindow,
        f: impl FnOnce(&gtk::Clipboard, mpsc::Sender<T>) + Send + 'static,
    ) -> Result<T, String> {
        let (tx, rx) = mpsc::channel();
        window
            .run_on_main_thread(move || {
                let display = gtk::gdk::Display::default();
                if let Some(board) = display.and_then(|d| gtk::Clipboard::default(&d)) {
                    f(&board, tx);
                }
            })
            .map_err(|e| e.to_string())?;
        rx.recv_timeout(WAIT).map_err(|_| "The clipboard didn't answer".to_owned())
    }

    fn read(window: &WebviewWindow, kind: &'static str) -> Result<Option<Vec<u8>>, String> {
        ask(window, move |board, tx| {
            board.request_contents(&gtk::gdk::Atom::intern(kind), move |_, data| {
                // Negative: there's nothing of that kind.
                let _ = tx.send((data.length() >= 0).then(|| data.data()));
            });
        })
    }

    pub fn set(window: &WebviewWindow, files: &Files, text: String) -> Result<(), String> {
        let uris = super::uris(&files.paths)?;
        let verb = if files.cut { "cut" } else { "copy" };
        let mut offers = vec![
            (GNOME, format!("{verb}\n{}", uris.join("\n"))),
            (URIS, uris.iter().map(|u| format!("{u}\r\n")).collect()),
            (KDE_CUT, if files.cut { "1" } else { "0" }.to_owned()),
        ];
        offers.extend(TEXT.map(|t| (t, text.clone())));
        let took = ask(window, move |board, tx| {
            let kinds: Vec<gtk::TargetEntry> = offers
                .iter()
                .enumerate()
                .map(|(i, (kind, _))| gtk::TargetEntry::new(kind, gtk::TargetFlags::empty(), i as u32))
                .collect();
            let took = board.set_with_data(&kinds, move |_, data, i| {
                if let Some((_, bytes)) = offers.get(i as usize) {
                    data.set(&data.target(), 8, bytes.as_bytes());
                }
            });
            let _ = tx.send(took);
        })?;
        if took { Ok(()) } else { Err("The clipboard refused the files".into()) }
    }

    pub fn get(window: &WebviewWindow) -> Result<Option<Files>, String> {
        if let Some(files) = read(window, GNOME)?.and_then(|b| super::parse_gnome(&b)) {
            return Ok(Some(files));
        }
        let Some(mut files) = read(window, URIS)?.and_then(|b| super::parse_uris(&b)) else {
            return Ok(None);
        };
        files.cut = read(window, KDE_CUT)?.is_some_and(|b| b.starts_with(b"1"));
        Ok(Some(files))
    }

    pub fn clear(window: &WebviewWindow) {
        let _ = ask(window, |board, tx| {
            // Clearing only works on one's own; an app's that was cut from
            // is replaced by nothing.
            board.set_text("");
            board.clear();
            let _ = tx.send(());
        });
    }
}

#[cfg(windows)]
mod system {
    use clipboard_win::{Clipboard, formats, raw};
    use tauri::WebviewWindow;

    use super::Files;

    /// Another app may have it open for a moment.
    const TRIES: usize = 20;
    /// Explorer's word for a cut: DROPEFFECT_MOVE, else DROPEFFECT_COPY.
    const EFFECT: &str = "Preferred DropEffect";
    const COPY: u32 = 1;
    const MOVE: u32 = 2;

    fn open() -> Result<Clipboard, String> {
        Clipboard::new_attempts(TRIES).map_err(|e| format!("Couldn't open the clipboard: {e}"))
    }

    pub fn set(_window: &WebviewWindow, files: &Files, text: String) -> Result<(), String> {
        let _open = open()?;
        let paths: Vec<String> = files.paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let effect = if files.cut { MOVE } else { COPY };
        raw::empty()
            .and_then(|()| raw::set_file_list(&paths))
            .and_then(|()| match raw::register_format(EFFECT) {
                Some(f) => raw::set_without_clear(f.get(), &effect.to_le_bytes()),
                None => Ok(()),
            })
            .and_then(|()| raw::set_string_with(&text, clipboard_win::options::NoClear))
            .map_err(|e| format!("Couldn't put the files on the clipboard: {e}"))
    }

    pub fn get(_window: &WebviewWindow) -> Result<Option<Files>, String> {
        let _open = open()?;
        if !raw::is_format_avail(formats::CF_HDROP) {
            return Ok(None);
        }
        let mut paths = Vec::new();
        raw::get_file_list_path(&mut paths).map_err(|e| format!("Couldn't read the clipboard: {e}"))?;
        let mut effect = Vec::new();
        if let Some(f) = raw::register_format(EFFECT).filter(|f| raw::is_format_avail(f.get())) {
            let _ = raw::get_vec(f.get(), &mut effect);
        }
        let cut = effect.first().is_some_and(|b| u32::from(*b) & MOVE != 0);
        Ok((!paths.is_empty()).then_some(Files { paths, cut }))
    }

    pub fn clear(_window: &WebviewWindow) {
        if let Ok(_open) = open() {
            let _ = raw::empty();
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn uris(paths: &[PathBuf]) -> Result<Vec<String>, String> {
    let uri = |p: &PathBuf| match tauri::Url::from_file_path(p) {
        Ok(u) => Ok(u.to_string()),
        Err(()) => Err(format!("{}: not a full path", p.display())),
    };
    paths.iter().map(uri).collect()
}

/// The local files among `lines`: another machine's (`smb://`) aren't ours
/// to read.
#[cfg(any(target_os = "linux", test))]
fn local<'a>(lines: impl Iterator<Item = &'a str>, cut: bool) -> Option<Files> {
    let paths: Vec<PathBuf> = lines
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| tauri::Url::parse(l).ok().filter(|u| u.scheme() == "file")?.to_file_path().ok())
        .collect();
    (!paths.is_empty()).then_some(Files { paths, cut })
}

#[cfg(any(target_os = "linux", test))]
fn parse_gnome(bytes: &[u8]) -> Option<Files> {
    let text = std::str::from_utf8(bytes).ok()?.trim_end_matches('\0');
    let (verb, rest) = text.split_once('\n')?;
    match verb.trim() {
        "cut" => local(rest.lines(), true),
        "copy" => local(rest.lines(), false),
        _ => None,
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_uris(bytes: &[u8]) -> Option<Files> {
    local(std::str::from_utf8(bytes).ok()?.trim_end_matches('\0').lines(), false)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn files_survive_the_trip_as_uris() {
        let paths = vec![PathBuf::from("/a/plate #1 50%.1001.exr"), PathBuf::from("/a/été\u{301}.mov")];
        let uris = uris(&paths).unwrap();
        assert!(uris[0].starts_with("file:///a/plate%20%231%2050%25"), "{}", uris[0]);
        let cut = parse_gnome(format!("cut\n{}", uris.join("\n")).as_bytes()).unwrap();
        assert_eq!(cut, Files { paths: paths.clone(), cut: true });
        let copied = parse_uris(format!("# from elsewhere\r\n{}\r\n", uris.join("\r\n")).as_bytes()).unwrap();
        assert_eq!(copied, Files { paths, cut: false });
        assert!(super::uris(&["relative".into()]).is_err());
    }

    #[test]
    fn only_local_files_count() {
        assert_eq!(parse_gnome(b"copy\nsmb://server/share/a.mov"), None);
        assert_eq!(parse_gnome(b"just some text"), None);
        assert_eq!(parse_uris(b"https://example.com/"), None);
        assert_eq!(parse_uris(b""), None);
    }
}
