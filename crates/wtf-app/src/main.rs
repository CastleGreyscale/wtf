// No console window behind the app on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! The Tauri shell: the UI calls commands, and a listing streams back over
//! the Channel it passed in, followed by the metadata and thumbnails the UI
//! asks for while it's open. All state and work live in wtf-core.

mod dto;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tauri::ipc::Channel;
use tauri::{Manager, State};
use wtf_core::{Core, Ops, RequestId, Target, places};

use dto::{JobDto, Opened, OutcomeDto, PlaceDto, TargetDto, UiEvent, path_str};

/// The listing the UI is looking at. Events for any other request are from a
/// folder it has left, and are dropped here rather than sent.
type Sink = Arc<Mutex<Option<(RequestId, Channel<UiEvent>)>>>;

struct App {
    core: Core,
    /// File operations and their undo stack.
    ops: Arc<Ops>,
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

/// List `path`, superseding whatever was being listed. Async so the stat
/// (and the storage check, which can wake an automount) stays off the UI
/// thread.
#[tauri::command]
async fn open_dir(path: String, on_event: Channel<UiEvent>, app: State<'_, App>) -> Result<Opened, String> {
    let dir = std::path::absolute(&path).map_err(|e| format!("{path}: {e}"))?;
    if !dir.is_dir() {
        return Err(format!("Not a folder: {}", dir.display()));
    }
    // Held across open_dir so the forwarder can't see the new request's
    // first events before the sink points at its channel.
    let mut sink = app.sink.lock().expect("sink lock");
    let opened = app.core.open_dir(&dir);
    *sink = Some((opened.req, on_event));
    Ok(Opened {
        req: opened.req,
        name: dir.file_name().map_or_else(|| path_str(&dir), |n| n.to_string_lossy().into_owned()),
        parent: dir.parent().map(path_str),
        dir: path_str(&dir),
        storage: (&opened.storage).into(),
    })
}

/// Grid thumbnails for what's on screen and just off it, replacing the
/// last request's. Results arrive on the listing's Channel.
#[tauri::command]
fn want_thumbs(req: RequestId, visible: Vec<JobDto>, prefetch: Vec<JobDto>, app: State<'_, App>) {
    app.core.want(
        req,
        visible.into_iter().map(Into::into).collect(),
        prefetch.into_iter().map(Into::into).collect(),
    );
}

/// Metadata for the selection (`path`: a sequence's first frame) and its
/// large preview, ahead of the grid's thumbnails.
#[tauri::command]
fn inspect(req: RequestId, slot: usize, path: String, preview: Option<JobDto>, app: State<'_, App>) {
    app.core.inspect(req, slot, PathBuf::from(path), preview.map(Into::into));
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

/// Run a file operation off the async workers: a sequence is thousands of
/// renames, and a move across disks copies. The open folder's watch
/// notices the result and the UI refreshes.
async fn run_op(
    app: &State<'_, App>,
    op: impl FnOnce(&Ops) -> Result<wtf_core::Outcome, String> + Send + 'static,
) -> Result<OutcomeDto, String> {
    let ops = app.ops.clone();
    tauri::async_runtime::spawn_blocking(move || op(&ops))
        .await
        .map_err(|e| format!("The operation stopped: {e}"))?
        .map(OutcomeDto::from)
}

/// Rename an item; for a sequence, `new_name` keeps the `####`.
#[tauri::command]
async fn rename(target: TargetDto, new_name: String, app: State<'_, App>) -> Result<OutcomeDto, String> {
    let target = Target::from(target);
    run_op(&app, move |ops| ops.rename(&target, &new_name)).await
}

/// Move items into the folder `dest` (cut and paste, or a drop on a folder).
#[tauri::command]
async fn move_items(
    targets: Vec<TargetDto>,
    dest: String,
    app: State<'_, App>,
) -> Result<OutcomeDto, String> {
    let targets: Vec<Target> = targets.into_iter().map(Target::from).collect();
    run_op(&app, move |ops| ops.move_to(&targets, Path::new(&dest))).await
}

#[tauri::command]
async fn trash_items(targets: Vec<TargetDto>, app: State<'_, App>) -> Result<OutcomeDto, String> {
    let targets: Vec<Target> = targets.into_iter().map(Target::from).collect();
    run_op(&app, move |ops| ops.trash(&targets)).await
}

#[tauri::command]
async fn undo(app: State<'_, App>) -> Result<OutcomeDto, String> {
    run_op(&app, |ops| ops.undo()).await
}

/// "Undo rename", for the menu; None when there's nothing to undo.
#[tauri::command]
fn undo_label(app: State<'_, App>) -> Option<String> {
    app.ops.undo_label()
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

    let cache_dir = core.cache_dir().to_path_buf();
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            // The webview may load images from the thumbnail cache and
            // nowhere else on disk.
            app.asset_protocol_scope().allow_directory(&cache_dir, true)?;
            Ok(())
        })
        .manage(App { core, ops: Arc::default(), sink, start_dir: start_dir_from_args() })
        .invoke_handler(tauri::generate_handler![
            start_dir,
            places,
            open_dir,
            want_thumbs,
            inspect,
            resolve_path,
            open_default,
            rename,
            move_items,
            trash_items,
            undo,
            undo_label
        ])
        .run(tauri::generate_context!())
        .expect("error while running WTF");
}
