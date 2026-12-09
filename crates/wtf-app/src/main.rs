// No console window behind the app on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! The Tauri shell: the UI calls commands, and a listing streams back over
//! the Channel it passed in. All state and work live in wtf-core.

mod dto;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tauri::State;
use tauri::ipc::Channel;
use wtf_core::{Core, RequestId, places};

use dto::{Opened, PlaceDto, UiEvent, path_str};

/// The listing the UI is looking at. Events for any other request are from a
/// folder it has left, and are dropped here rather than sent.
type Sink = Arc<Mutex<Option<(RequestId, Channel<UiEvent>)>>>;

struct App {
    core: Core,
    sink: Sink,
    start_dir: PathBuf,
}

#[tauri::command]
fn start_dir(app: State<'_, App>) -> String {
    path_str(&app.start_dir)
}

#[tauri::command]
fn places() -> Vec<PlaceDto> {
    places::places().into_iter().map(PlaceDto::from).collect()
}

/// List `path`, superseding whatever was being listed.
#[tauri::command]
fn open_dir(path: String, on_event: Channel<UiEvent>, app: State<'_, App>) -> Result<Opened, String> {
    let dir = std::path::absolute(&path).map_err(|e| format!("{path}: {e}"))?;
    if !dir.is_dir() {
        return Err(format!("Not a folder: {}", dir.display()));
    }
    let mut sink = app.sink.lock().expect("sink lock");
    let req = app.core.open_dir(&dir);
    *sink = Some((req, on_event));
    Ok(Opened {
        req,
        name: dir.file_name().map_or_else(|| path_str(&dir), |n| n.to_string_lossy().into_owned()),
        parent: dir.parent().map(path_str),
        dir: path_str(&dir),
    })
}

/// The folder a typed path means: itself, or a file's parent folder.
#[tauri::command]
fn resolve_path(text: String) -> Result<String, String> {
    let typed = places::expand_tilde(text.trim());
    let path = std::path::absolute(&typed).unwrap_or(typed);
    if path.is_dir() {
        Ok(path_str(&path))
    } else if let Some(parent) = path.parent().filter(|_| path.exists()) {
        Ok(path_str(parent))
    } else {
        Err(format!("No such folder: {}", path.display()))
    }
}

/// Open a file with the desktop's default app.
#[tauri::command]
fn open_default(path: String) -> Result<(), String> {
    tauri_plugin_opener::open_path(&path, None::<&str>).map_err(|e| format!("Can't open {path}: {e}"))
}

/// Our own argument: the folder to open, else the home folder.
fn start_dir_from_args() -> PathBuf {
    std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .and_then(|p| std::path::absolute(p).ok())
        .filter(|p| Path::is_dir(p))
        .unwrap_or_else(places::home_dir)
}

fn main() {
    let (core, mut events) = Core::start();
    let sink: Sink = Arc::default();

    let forward = sink.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(ev) = events.recv().await {
            let req = ev.req();
            let guard = forward.lock().expect("sink lock");
            let Some((current, channel)) = guard.as_ref() else { continue };
            if *current != req {
                continue; // a folder we've already left
            }
            if let Some(ui) = UiEvent::from_core(ev) {
                // Fails only if the window is gone; the next open_dir replaces it.
                let _ = channel.send(ui);
            }
        }
    });

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(App { core, sink, start_dir: start_dir_from_args() })
        .invoke_handler(tauri::generate_handler![start_dir, places, open_dir, resolve_path, open_default])
        .run(tauri::generate_context!())
        .expect("error while running WTF");
}
