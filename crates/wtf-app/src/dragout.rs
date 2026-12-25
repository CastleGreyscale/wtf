//! Drag-out (M6): items dragged past the window's edge become a system
//! drag of their files, for Resolve, Blender, Nuke or a file manager to
//! take. A sequence carries every frame (apps turn a dropped run of
//! numbered frames into one clip); a folder carries itself. Always a copy:
//! nothing dragged out is ever moved.

use std::path::{Path, PathBuf};

use wtf_core::Target;
use wtf_core::thumbs::Thumbnailer;

/// Under the cursor: the first item's thumbnail at most this wide.
const ICON_PX: u32 = 160;

/// The files `targets` stand for, in order: a sequence's frames as they are
/// on disk now (one deleted since the listing is left out).
pub fn paths(targets: &[Target]) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for t in targets {
        out.extend(t.files()?);
    }
    if out.is_empty() {
        return Err("nothing to drag".into());
    }
    Ok(out)
}

/// The drag's picture: `thumb`'s grid thumbnail if it's made, else a plain
/// grey card, so there's always something under the cursor.
pub fn icon(thumbs: &Thumbnailer, thumb: Option<&Path>) -> Vec<u8> {
    if let Some(png) = thumb.and_then(|t| thumbs.drag_icon(t, ICON_PX)) {
        return png;
    }
    let card = image::RgbImage::from_pixel(ICON_PX / 2, ICON_PX * 9 / 32, image::Rgb([0x3a, 0x3a, 0x3a]));
    let mut out = std::io::Cursor::new(Vec::new());
    let _ = card.write_to(&mut out, image::ImageFormat::Png);
    out.into_inner()
}

/// Start the system drag of `paths` from `window`, on the main thread (GTK
/// and OLE both want it there). Resolves once it has started (on Windows,
/// once it's over: OLE's drag loop blocks until the drop).
pub async fn start(window: tauri::WebviewWindow, paths: Vec<PathBuf>, icon: Vec<u8>) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let w = window.clone();
    window
        .run_on_main_thread(move || {
            let item = drag::DragItem::Files(paths);
            let image = drag::Image::Raw(icon);
            let options =
                drag::Options { skip_animatation_on_cancel_or_failure: true, mode: drag::DragMode::Copy };
            #[cfg(target_os = "linux")]
            let r = match w.gtk_window() {
                Ok(gtk) => drag::start_drag(&gtk, item, image, |_, _| {}, options).map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            #[cfg(not(target_os = "linux"))]
            let r = drag::start_drag(&w, item, image, |_, _| {}, options).map_err(|e| e.to_string());
            let _ = tx.send(r);
        })
        .map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || rx.recv().map_err(|_| "the drag didn't start".to_owned())?)
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sequence_drags_every_frame_on_disk() {
        let dir = std::env::temp_dir().join(format!("wtf-dragout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for f in [1001, 1002, 1004] {
            std::fs::write(dir.join(format!("p.{f}.exr")), b"").unwrap();
        }
        std::fs::write(dir.join("notes.txt"), b"").unwrap();
        let seq = Target::Sequence { dir: dir.clone(), prefix: "p.".into(), padding: 4, ext: "exr".into() };
        let file = Target::Path(dir.join("notes.txt"));
        let got = paths(&[file, seq]).unwrap();
        let names: Vec<_> = got.iter().map(|p| p.file_name().unwrap().to_str().unwrap()).collect();
        assert_eq!(names, ["notes.txt", "p.1001.exr", "p.1002.exr", "p.1004.exr"]);
        assert!(got.iter().all(|p| p.starts_with(&dir)), "full paths");

        let gone = Target::Sequence { dir: dir.clone(), prefix: "q.".into(), padding: 4, ext: "exr".into() };
        assert!(paths(&[gone]).is_err());
        assert!(paths(&[]).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
