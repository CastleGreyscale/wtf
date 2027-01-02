//! Local file operations (spec: local file ops): new folder, rename, move,
//! copy, move to the trash, and a session undo stack for them all.
//!
//! - Server shares are read-only to WTF: every operation classifies the
//!   folders it would write to and refuses a share before touching
//!   anything (the UI disables these too; this is the backstop).
//! - Sequence-aware: a sequence is all of its frames. They're listed from
//!   the folder when the operation runs, not taken from the UI's listing,
//!   which can be out of date.
//! - Renames and moves of several files check every destination first, and
//!   undo the ones already done if a later one fails, so a sequence is
//!   never left half renamed.
//! - Copies run in the transfer queue (`pull`), for its progress, pause and
//!   cancel; what's worked out here is where they land. A copy pasted beside
//!   its original gets a name of its own (`plate_copy.####.exr`).
//! - Undo reverses the last operation: renames and moves move back,
//!   trashed files are restored from the trash, copies go to the trash, and
//!   a new folder goes if it's still empty.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::config::Verify;
use crate::pull::{self, CopyRequest, JobId, Puller};
use crate::seq::parse_frame;
use crate::storage;

/// Undo entries kept; older ones fall off.
const HISTORY: usize = 100;

/// What an operation acts on, as the UI's item names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A file or folder.
    Path(PathBuf),
    /// Every frame named `prefix + digits(padding) + "." + ext` in `dir`.
    Sequence { dir: PathBuf, prefix: String, padding: usize, ext: String },
}

impl Target {
    fn dir(&self) -> Option<&Path> {
        match self {
            Target::Path(p) => p.parent(),
            Target::Sequence { dir, .. } => Some(dir),
        }
    }

    /// The name the browser shows: `shot.####.exr` for a sequence.
    pub fn display_name(&self) -> String {
        match self {
            Target::Path(p) => p.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
            Target::Sequence { prefix, padding, ext, .. } => seq_name(prefix, *padding, ext),
        }
    }

    /// The sequence this file would be a frame of, going by its name; a
    /// sequence is itself.
    pub fn numbered_like(&self) -> Result<Target, String> {
        let Target::Path(p) = self else { return Ok(self.clone()) };
        let name = self.display_name();
        let (Some(f), Some(dir)) = (parse_frame(&name), p.parent()) else {
            return Err(format!("{name} isn't numbered like a frame"));
        };
        Ok(Target::Sequence {
            dir: dir.to_path_buf(),
            prefix: f.prefix.to_owned(),
            padding: f.padding(),
            ext: f.ext.to_owned(),
        })
    }

    /// Where a colour space set for this is kept
    /// (`Thumbnailer::set_colour`): the file, or the sequence's
    /// `dir/prefix####.ext`, which every frame finds.
    pub fn colour_key(&self) -> PathBuf {
        match self {
            Target::Path(p) => p.clone(),
            Target::Sequence { dir, prefix, padding, ext } => dir.join(seq_name(prefix, *padding, ext)),
        }
    }

    /// The files this is right now: the path, or the sequence's frames,
    /// lowest first.
    pub fn files(&self) -> Result<Vec<PathBuf>, String> {
        match self {
            Target::Path(p) => {
                // symlink_metadata: a dangling link can still be renamed.
                std::fs::symlink_metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
                Ok(vec![p.clone()])
            }
            Target::Sequence { dir, .. } => {
                let frames = self.frames()?;
                if frames.is_empty() {
                    return Err(format!("{}: no frames left", self.display_name()));
                }
                Ok(frames.into_iter().map(|(_, name)| dir.join(name)).collect())
            }
        }
    }

    /// A sequence's frames on disk now, (number, file name), lowest first.
    pub(crate) fn frames(&self) -> Result<Vec<(u64, String)>, String> {
        let Target::Sequence { dir, prefix, padding, ext } = self else { return Ok(Vec::new()) };
        let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut frames = Vec::new();
        for entry in rd {
            let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if let Some(f) = parse_frame(name)
                && f.prefix == prefix
                && f.padding() == *padding
                && f.ext == ext
            {
                frames.push((f.frame(), name.to_owned()));
            }
        }
        frames.sort_unstable();
        Ok(frames)
    }
}

fn seq_name(prefix: &str, padding: usize, ext: &str) -> String {
    format!("{prefix}{}.{ext}", "#".repeat(padding))
}

/// What a finished operation tells the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// One line for a toast: "Renamed a.exr to b.exr".
    pub message: String,
    /// Where the affected items are now, and their display names there, so
    /// the UI can select them once it has listed that folder.
    pub dir: Option<PathBuf>,
    pub select: Vec<String>,
}

#[derive(Debug)]
enum Done {
    /// Files moved or renamed, `(from, to)` in the order they were done.
    Moved { what: String, pairs: Vec<(PathBuf, PathBuf)>, back_dir: Option<PathBuf>, back: Vec<String> },
    /// Files put in the trash: their absolute paths, as the trash records
    /// them, and when (Unix seconds, a second early to be safe).
    Trashed { what: String, paths: Vec<PathBuf>, since: i64, dir: Option<PathBuf>, names: Vec<String> },
    /// A copy given to the queue, and what it makes: files and folders.
    Copied { job: JobId, made: Vec<PathBuf>, dir: PathBuf },
    /// A new folder.
    Made(PathBuf),
}

/// The session's undo stack. One per app.
#[derive(Default)]
pub struct Ops {
    history: Mutex<Vec<Done>>,
    /// Held while an operation runs: two at once could each pass the other's
    /// clash checks.
    running: Mutex<()>,
    /// The transfer queue, which does the copying.
    copies: OnceLock<Arc<Puller>>,
}

impl Ops {
    /// Copy through `queue` from now on (once, at startup).
    pub fn copy_through(&self, queue: Arc<Puller>) {
        let _ = self.copies.set(queue);
    }

    fn unfinished(&self, job: JobId) -> bool {
        self.copies.get().is_some_and(|q| q.unfinished(job))
    }

    fn one_at_a_time(&self) -> std::sync::MutexGuard<'_, ()> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn push(&self, done: Done) {
        let mut h = self.history.lock().unwrap_or_else(|e| e.into_inner());
        h.push(done);
        if h.len() > HISTORY {
            h.remove(0);
        }
    }

    /// What Undo would undo, for the menu: "Undo rename".
    pub fn undo_label(&self) -> Option<String> {
        let mut h = self.history.lock().unwrap_or_else(|e| e.into_inner());
        self.drop_empty_copies(&mut h);
        h.last().map(|d| match d {
            Done::Moved { what, .. } | Done::Trashed { what, .. } => format!("Undo {what}"),
            Done::Copied { .. } => "Undo copy".into(),
            Done::Made(_) => "Undo new folder".into(),
        })
    }

    /// Copies that left nothing (cancelled before the first file, or
    /// deleted since) aren't worth an undo.
    fn drop_empty_copies(&self, h: &mut Vec<Done>) {
        while let Some(Done::Copied { job, made, .. }) = h.last()
            && !self.unfinished(*job)
            && !made.iter().any(|p| p.symlink_metadata().is_ok())
        {
            h.pop();
        }
    }

    /// Make a folder in `dir`, named "New folder" or the first "New folder 2",
    /// "New folder 3"... that's free; the UI then asks for its name.
    pub fn new_folder(&self, dir: &Path) -> Result<Outcome, String> {
        let _running = self.one_at_a_time();
        writable(dir)?;
        for n in 1.. {
            let name = if n == 1 { "New folder".to_owned() } else { format!("New folder {n}") };
            let path = dir.join(&name);
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    self.push(Done::Made(path));
                    return Ok(Outcome {
                        message: String::new(),
                        dir: Some(dir.to_path_buf()),
                        select: vec![name],
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("Couldn't make a folder in {}: {e}", dir.display())),
            }
        }
        unreachable!("some name is free")
    }

    /// Queue a copy of items into the folder `dest`; they can be anywhere,
    /// a server share too. In their own folder they get new names
    /// (`free_name`); elsewhere a clash stops it, as for a move.
    pub fn copy_to(&self, targets: &[Target], dest: &Path, verify: Verify) -> Result<Outcome, String> {
        let _running = self.one_at_a_time();
        let queue = self.copies.get().ok_or("Nothing here can copy")?;
        if targets.is_empty() {
            return Err("Nothing to copy".into());
        }
        if !dest.is_dir() {
            return Err(format!("Not a folder: {}", dest.display()));
        }
        writable(dest)?;
        let dest_real = std::fs::canonicalize(dest).unwrap_or_else(|_| dest.to_path_buf());
        // What this and copies still running will make counts as there.
        let mut taken = queue.claimed();
        let mut pairs = Vec::new();
        let mut names = Vec::new();
        for t in targets {
            let dir = t.dir().ok_or("Can't copy a drive or root folder")?;
            let files = t.files()?;
            if let Target::Path(p) = t
                && p.is_dir()
                && std::fs::canonicalize(p).is_ok_and(|real| dest_real.starts_with(real))
            {
                return Err(format!("Can't copy {} into itself", p.display()));
            }
            let (name, landing) = if same_dir(dir, dest) {
                free_name(t, &files, dest, &taken)?
            } else {
                let to = files.iter().filter_map(|f| Some(dest.join(f.file_name()?))).collect();
                (t.display_name(), to)
            };
            for (from, to) in files.into_iter().zip(landing) {
                if to.symlink_metadata().is_ok() || !taken.insert(to.clone()) {
                    return Err(format!("{} already exists", to.display()));
                }
                pairs.push((from, to));
            }
            names.push(name);
        }
        let originals: Vec<String> = targets.iter().map(Target::display_name).collect();
        let source = match targets {
            [one] => pull::source_text(one),
            many => many[0].dir().map_or_else(String::new, |d| d.to_string_lossy().into_owned()),
        };
        let made = pairs.iter().map(|(_, to)| to.clone()).collect();
        let name = count_text(&originals);
        let message = format!("Copying {name} to {}", folder_name(dest));
        let job = queue.copy(CopyRequest { name, source, dest: dest.to_path_buf(), pairs, verify })?;
        self.push(Done::Copied { job, made, dir: dest.to_path_buf() });
        Ok(Outcome { message, dir: Some(dest.to_path_buf()), select: names })
    }

    /// Rename one item. For a sequence, `new_name` is a pattern with the
    /// same number of `#` (`plate_v2.####.exr`): every frame keeps its number.
    pub fn rename(&self, target: &Target, new_name: &str) -> Result<Outcome, String> {
        let _running = self.one_at_a_time();
        let new_name = new_name.trim();
        let dir = target.dir().ok_or("Can't rename a drive or root folder")?.to_path_buf();
        writable(&dir)?;
        let old_name = target.display_name();
        if new_name == old_name {
            return Ok(Outcome { message: String::new(), dir: Some(dir), select: vec![old_name] });
        }
        let pairs: Vec<(PathBuf, PathBuf)> = match target {
            Target::Path(p) => {
                check_name(new_name)?;
                vec![(p.clone(), dir.join(new_name))]
            }
            Target::Sequence { padding, .. } => {
                let (prefix, ext) = split_pattern(new_name, *padding)?;
                check_name(&format!("{prefix}{}.{ext}", "0".repeat(*padding)))?;
                target
                    .frames()?
                    .into_iter()
                    .map(|(frame, name)| {
                        let to = format!("{prefix}{frame:0padding$}.{ext}", padding = *padding);
                        (dir.join(name), dir.join(to))
                    })
                    .collect()
            }
        };
        if pairs.is_empty() {
            return Err(format!("{old_name}: no frames left"));
        }
        move_all(&pairs)?;
        let message = format!("Renamed {old_name} to {new_name}");
        self.push(Done::Moved {
            what: "rename".into(),
            pairs,
            back_dir: Some(dir.clone()),
            back: vec![old_name],
        });
        Ok(Outcome { message, dir: Some(dir), select: vec![new_name.to_owned()] })
    }

    /// Move items into the folder `dest`. Nothing already there is
    /// replaced: a clash stops the move before anything moves.
    pub fn move_to(&self, targets: &[Target], dest: &Path) -> Result<Outcome, String> {
        let _running = self.one_at_a_time();
        if targets.is_empty() {
            return Err("Nothing to move".into());
        }
        if !dest.is_dir() {
            return Err(format!("Not a folder: {}", dest.display()));
        }
        writable(dest)?;
        let dest_real = std::fs::canonicalize(dest).unwrap_or_else(|_| dest.to_path_buf());
        let mut pairs = Vec::new();
        let mut from_dirs = HashSet::new();
        for t in targets {
            let dir = t.dir().ok_or("Can't move a drive or root folder")?;
            if from_dirs.insert(dir.to_path_buf()) {
                writable(dir)?;
            }
            if same_dir(dir, dest) {
                return Err(format!("{} is already in {}", t.display_name(), dest.display()));
            }
            for from in t.files()? {
                // A folder into itself or one of its own subfolders.
                let from_real = std::fs::canonicalize(&from).unwrap_or_else(|_| from.clone());
                if dest_real.starts_with(&from_real) {
                    return Err(format!("Can't move {} into itself", from.display()));
                }
                let name = from.file_name().ok_or("Can't move a root folder")?.to_owned();
                pairs.push((from, dest.join(name)));
            }
        }
        move_all(&pairs)?;
        let names: Vec<String> = targets.iter().map(Target::display_name).collect();
        let message = format!("Moved {} to {}", count_text(&names), folder_name(dest));
        let back_dir = targets[0].dir().map(Path::to_path_buf);
        self.push(Done::Moved { what: "move".into(), pairs, back_dir, back: names.clone() });
        Ok(Outcome { message, dir: Some(dest.to_path_buf()), select: names })
    }

    /// Move items to the desktop's trash (the Recycle Bin on Windows).
    pub fn trash(&self, targets: &[Target]) -> Result<Outcome, String> {
        let _running = self.one_at_a_time();
        if targets.is_empty() {
            return Err("Nothing to move to the trash".into());
        }
        let mut paths = Vec::new();
        let mut dirs = HashSet::new();
        for t in targets {
            let dir = t.dir().ok_or("Can't trash a drive or root folder")?;
            if dirs.insert(dir.to_path_buf()) {
                writable(dir)?;
            }
            paths.extend(t.files()?);
        }
        // The trash records the real path; undo looks it up by that.
        let real: Vec<PathBuf> = paths.iter().map(|p| real_path(p)).collect();
        let since = unix_now() - 1;
        let names: Vec<String> = targets.iter().map(Target::display_name).collect();
        let dir = targets[0].dir().map(Path::to_path_buf);
        let result = trash::delete_all(&paths);
        // A failure part way may still have trashed some: keep those undoable.
        if result.is_ok() || paths.iter().any(|p| p.symlink_metadata().is_err()) {
            self.push(Done::Trashed {
                what: "move to trash".into(),
                paths: real,
                since,
                dir,
                names: names.clone(),
            });
        }
        result.map_err(|e| format!("Couldn't move to the trash: {e}"))?;
        Ok(Outcome {
            message: format!("Moved {} to the trash", count_text(&names)),
            dir: None,
            select: vec![],
        })
    }

    /// Undo the last operation.
    pub fn undo(&self) -> Result<Outcome, String> {
        let _running = self.one_at_a_time();
        let done = {
            let mut h = self.history.lock().unwrap_or_else(|e| e.into_inner());
            self.drop_empty_copies(&mut h);
            if let Some(Done::Copied { job, .. }) = h.last()
                && self.unfinished(*job)
            {
                return Err("That copy hasn't finished: cancel it in the footer's transfers first".into());
            }
            h.pop().ok_or("Nothing to undo")?
        };
        match done {
            Done::Copied { made, dir, .. } => {
                writable(&dir)?;
                let there: Vec<PathBuf> = made.into_iter().filter(|p| p.symlink_metadata().is_ok()).collect();
                trash::delete_all(&there).map_err(|e| format!("Couldn't move the copy to the trash: {e}"))?;
                Ok(Outcome { message: "Undid copy: it's in the trash".into(), dir: None, select: vec![] })
            }
            Done::Made(path) => {
                if let Some(dir) = path.parent() {
                    writable(dir)?;
                }
                // Only ever an empty folder: remove_dir refuses any other.
                std::fs::remove_dir(&path).map_err(|e| match e.kind() {
                    io::ErrorKind::DirectoryNotEmpty => {
                        format!("{} isn't empty any more", folder_name(&path))
                    }
                    _ => format!("Couldn't remove {}: {e}", path.display()),
                })?;
                Ok(Outcome { message: "Undid new folder".into(), dir: None, select: vec![] })
            }
            Done::Moved { what, pairs, back_dir, back } => {
                let reverse: Vec<(PathBuf, PathBuf)> =
                    pairs.into_iter().rev().map(|(from, to)| (to, from)).collect();
                let mut dirs = HashSet::new();
                for (from, to) in &reverse {
                    for d in [from.parent(), to.parent()].into_iter().flatten() {
                        if dirs.insert(d.to_path_buf()) {
                            writable(d)?;
                        }
                    }
                }
                move_all(&reverse)?;
                Ok(Outcome { message: format!("Undid {what}"), dir: back_dir, select: back })
            }
            Done::Trashed { what, paths, since, dir, names } => {
                restore(&paths, since)?;
                Ok(Outcome { message: format!("Undid {what}"), dir, select: names })
            }
        }
    }
}

#[cfg(any(target_os = "windows", all(unix, not(target_os = "macos"), not(target_os = "ios"))))]
fn restore(paths: &[PathBuf], since: i64) -> Result<(), String> {
    use std::collections::HashMap;
    use trash::os_limited;
    let wanted: HashSet<String> = paths.iter().map(|p| path_key(p)).collect();
    // The newest trashed copy of each path, if it's from this operation.
    let mut found: HashMap<String, trash::TrashItem> = HashMap::new();
    for item in os_limited::list().map_err(|e| format!("Can't read the trash: {e}"))? {
        let key = path_key(&item.original_path());
        if item.time_deleted < since || !wanted.contains(&key) {
            continue;
        }
        if found.get(&key).is_none_or(|f| f.time_deleted < item.time_deleted) {
            found.insert(key, item);
        }
    }
    if found.is_empty() {
        return Err("Those files aren't in the trash any more".into());
    }
    if let Some(p) = paths.iter().find(|p| !found.contains_key(&path_key(p)) && p.exists()) {
        return Err(format!("{} is back already", p.display()));
    }
    os_limited::restore_all(found.into_values()).map_err(|e| match e {
        trash::Error::RestoreCollision { path, .. } => format!("Can't restore: {} exists", path.display()),
        e => format!("Couldn't restore from the trash: {e}"),
    })
}

#[cfg(not(any(target_os = "windows", all(unix, not(target_os = "macos"), not(target_os = "ios")))))]
fn restore(_paths: &[PathBuf], _since: i64) -> Result<(), String> {
    Err("Restore it from the trash by hand: this system has no way to do it from here".into())
}

/// A name for a copy of `t` beside it in `dir`, and where its `files` go:
/// `ref_copy.mov`, then `ref_copy2.mov`; a copy's copy counts on from it. For
/// a sequence it goes before the frame number: `plate_copy.####.exr`.
fn free_name(
    t: &Target,
    files: &[PathBuf],
    dir: &Path,
    taken: &HashSet<PathBuf>,
) -> Result<(String, Vec<PathBuf>), String> {
    let free = |p: &Path| p.symlink_metadata().is_err() && !taken.contains(p);
    for n in 1..10_000 {
        let suffix = if n == 1 { "_copy".to_owned() } else { format!("_copy{n}") };
        let (name, landing): (String, Vec<PathBuf>) = match t {
            Target::Path(p) => {
                let name = t.display_name();
                let (stem, ext) = match name.rfind('.') {
                    Some(dot) if dot > 0 && !p.is_dir() => name.split_at(dot),
                    _ => (name.as_str(), ""),
                };
                let name = format!("{}{suffix}{ext}", original_stem(stem));
                let to = dir.join(&name);
                (name, vec![to])
            }
            Target::Sequence { prefix, padding, ext, .. } => {
                let stem = prefix.trim_end_matches(['.', '_', '-', ' ']);
                // Never straight onto the digits: `_copy2` would join them.
                let sep = if stem.len() < prefix.len() { &prefix[stem.len()..] } else { "_" };
                let new = format!("{}{suffix}{sep}", original_stem(stem));
                let landing = files
                    .iter()
                    .filter_map(|f| {
                        Some(dir.join(format!("{new}{}", f.file_name()?.to_str()?.strip_prefix(prefix)?)))
                    })
                    .collect();
                (seq_name(&new, *padding, ext), landing)
            }
        };
        if landing.len() == files.len() && landing.iter().all(|p| free(p)) {
            return Ok((name, landing));
        }
    }
    Err(format!("No free name for a copy of {}", t.display_name()))
}

/// `ref_copy2` → `ref`: what a copy was copied from.
fn original_stem(stem: &str) -> &str {
    match stem.trim_end_matches(|c: char| c.is_ascii_digit()).strip_suffix("_copy") {
        Some(s) if !s.is_empty() => s,
        _ => stem,
    }
}

/// Refuse to write in a server share's folder.
fn writable(dir: &Path) -> Result<(), String> {
    match storage::classify(dir) {
        storage::Storage::Remote { .. } => {
            Err(format!("{} is on a server share: WTF never changes files there", dir.display()))
        }
        storage::Storage::Local => Ok(()),
    }
}

/// A name a file can have on any of our platforms, so a project folder
/// stays valid when it moves between Linux and Windows.
fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("A name can't be empty".into());
    }
    if name == "." || name == ".." {
        return Err(format!("“{name}” isn't a usable name"));
    }
    if let Some(c) = name.chars().find(|c| matches!(c, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Err(format!("A name can't contain “{c}”"));
    }
    if name.chars().any(char::is_control) {
        return Err("A name can't contain control characters".into());
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return Err("A name can't end with a space or a dot (Windows drops them)".into());
    }
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        return Err(format!("“{name}” is a reserved name on Windows"));
    }
    Ok(())
}

/// A sequence's new name: `prefix` + exactly `padding` `#` + `.ext`.
fn split_pattern(name: &str, padding: usize) -> Result<(String, String), String> {
    let hashes = name.matches('#').count();
    let start = name
        .find('#')
        .ok_or_else(|| format!("Keep the frame number as {} in a sequence's name", "#".repeat(padding)))?;
    let run = name[start..].bytes().take_while(|&b| b == b'#').count();
    if run != hashes {
        return Err("A sequence's name has one run of #, for the frame number".into());
    }
    if run != padding {
        return Err(format!(
            "Keep {} # for the frame number: changing the padding renumbers files, which isn't supported yet",
            padding
        ));
    }
    let prefix = &name[..start];
    let rest = &name[start + run..];
    let ext = rest.strip_prefix('.').filter(|e| !e.is_empty()).ok_or("Keep an extension after the #")?;
    // The new frames must group as one sequence again, the same way.
    let probe = format!("{prefix}{}.{ext}", "1".repeat(padding));
    match parse_frame(&probe) {
        Some(f) if f.prefix == prefix && f.ext == ext && f.padding() == padding => {}
        _ => {
            return Err(format!(
                "“{name}” wouldn't read back as a sequence: end the part before the # with a non-digit, and not with v"
            ));
        }
    }
    Ok((prefix.to_owned(), ext.to_owned()))
}

/// Move or rename every `(from, to)`, or none: destinations are checked
/// first, and if one fails part way, the ones done are moved back.
fn move_all(pairs: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    let sources: HashSet<&Path> = pairs.iter().map(|(f, _)| f.as_path()).collect();
    let mut targets = HashSet::new();
    for (from, to) in pairs {
        if !targets.insert(to.as_path()) {
            return Err(format!("Two items would both become {}", to.display()));
        }
        // A destination that is itself being moved away (a rename that
        // shifts names along) would be fine, but needs an order this
        // doesn't work out; refuse it rather than overwrite.
        if to.symlink_metadata().is_ok() && !same_entry(from, to) {
            let why = if sources.contains(to.as_path()) { " (it's being moved too)" } else { "" };
            return Err(format!("{} already exists{why}", to.display()));
        }
    }
    for (i, (from, to)) in pairs.iter().enumerate() {
        if let Err(e) = move_path(from, to) {
            let mut stuck = Vec::new();
            for (f, t) in pairs[..i].iter().rev() {
                if move_path(t, f).is_err() {
                    stuck.push(t.display().to_string());
                }
            }
            let mut msg = format!("Couldn't move {}: {e}", from.display());
            if i > 0 {
                msg += &if stuck.is_empty() {
                    format!("; the {i} already done were put back")
                } else {
                    format!("; and couldn't put back {}", stuck.join(", "))
                };
            }
            return Err(msg);
        }
    }
    Ok(())
}

/// A case-only rename on a case-insensitive disk: the "existing"
/// destination is the source itself.
fn same_entry(a: &Path, b: &Path) -> bool {
    a.as_os_str().to_string_lossy().to_lowercase() == b.as_os_str().to_string_lossy().to_lowercase()
        && match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(x), Ok(y)) => x == y,
            _ => false,
        }
}

/// Rename, or across disks copy and then delete the original.
fn move_path(from: &Path, to: &Path) -> io::Result<()> {
    match std::fs::rename(from, to) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            if let Err(e) = copy_tree(from, to) {
                // Leave no half copy behind.
                let _ = remove_tree(to);
                return Err(e);
            }
            remove_tree(from)
        }
        other => other,
    }
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.is_dir() {
        std::fs::create_dir(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else if meta.is_symlink() {
        copy_link(from, to)
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

#[cfg(unix)]
pub(crate) fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(std::fs::read_link(from)?, to)
}

#[cfg(windows)]
pub(crate) fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    let target = std::fs::read_link(from)?;
    if std::fs::metadata(from).is_ok_and(|m| m.is_dir()) {
        std::os::windows::fs::symlink_dir(target, to)
    } else {
        std::os::windows::fs::symlink_file(target, to)
    }
}

fn remove_tree(p: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(p),
        Ok(_) => std::fs::remove_file(p),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

/// The path with its folder resolved, as the trash records it (the file
/// itself may be a symlink, which is trashed as the link).
fn real_path(p: &Path) -> PathBuf {
    match (p.parent().and_then(|d| std::fs::canonicalize(d).ok()), p.file_name()) {
        (Some(dir), Some(name)) => dir.join(name),
        _ => p.to_path_buf(),
    }
}

/// A path as text to compare with the trash's records: on Windows,
/// canonicalize's `\\?\` form and case don't count; the Recycle Bin
/// records `C:\...`.
fn path_key(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) {
        let s = match s.strip_prefix(r"\\?\UNC\") {
            Some(rest) => format!(r"\\{rest}"),
            None => s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned(),
        };
        s.to_lowercase()
    } else {
        s.into_owned()
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn folder_name(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}

fn count_text(names: &[String]) -> String {
    match names {
        [one] => one.clone(),
        many => format!("{} items", many.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wtf-ops-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(p: &Path) {
        std::fs::write(p, p.file_name().unwrap().as_encoded_bytes()).unwrap();
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> =
            std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }

    fn seq(dir: &Path, prefix: &str) -> Target {
        Target::Sequence { dir: dir.to_path_buf(), prefix: prefix.into(), padding: 4, ext: "exr".into() }
    }

    #[test]
    fn rename_a_file_and_undo() {
        let dir = temp("rename");
        touch(&dir.join("a.exr"));
        let ops = Ops::default();
        let out = ops.rename(&Target::Path(dir.join("a.exr")), " b.exr ").unwrap();
        assert_eq!(out.message, "Renamed a.exr to b.exr");
        assert_eq!(out.select, ["b.exr"]);
        assert_eq!(names(&dir), ["b.exr"]);
        assert_eq!(ops.undo_label().as_deref(), Some("Undo rename"));
        let back = ops.undo().unwrap();
        assert_eq!((back.select, names(&dir)), (vec!["a.exr".to_owned()], vec!["a.exr".to_owned()]));
        assert_eq!(ops.undo().unwrap_err(), "Nothing to undo");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rename_refuses_clashes_and_bad_names() {
        let dir = temp("clash");
        touch(&dir.join("a.exr"));
        touch(&dir.join("b.exr"));
        let ops = Ops::default();
        let a = Target::Path(dir.join("a.exr"));
        assert!(ops.rename(&a, "b.exr").unwrap_err().contains("already exists"));
        assert!(ops.rename(&a, "x/y.exr").unwrap_err().contains("“/”"));
        assert!(ops.rename(&a, "").unwrap_err().contains("empty"));
        assert!(ops.rename(&a, "aux.exr").unwrap_err().contains("reserved"));
        assert!(ops.rename(&a, "trailing.").unwrap_err().contains("dot"));
        // Unchanged is fine and does nothing.
        assert_eq!(ops.rename(&a, "a.exr").unwrap().message, "");
        assert_eq!(names(&dir), ["a.exr", "b.exr"]);
        assert!(ops.undo_label().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rename_a_sequence_keeps_frame_numbers() {
        let dir = temp("seqrename");
        for f in [1001, 1002, 1004] {
            touch(&dir.join(format!("sh010.{f}.exr")));
        }
        // Same prefix, other padding: a different sequence, left alone.
        touch(&dir.join("sh010.01.exr"));
        touch(&dir.join("sh010.03.exr"));
        let ops = Ops::default();
        let out = ops.rename(&seq(&dir, "sh010."), "sh020_bg.####.exr").unwrap();
        assert_eq!(out.select, ["sh020_bg.####.exr"]);
        assert_eq!(
            names(&dir),
            ["sh010.01.exr", "sh010.03.exr", "sh020_bg.1001.exr", "sh020_bg.1002.exr", "sh020_bg.1004.exr"]
        );
        // Contents went with the names.
        assert_eq!(std::fs::read(dir.join("sh020_bg.1004.exr")).unwrap(), b"sh010.1004.exr");
        ops.undo().unwrap();
        assert_eq!(
            names(&dir),
            ["sh010.01.exr", "sh010.03.exr", "sh010.1001.exr", "sh010.1002.exr", "sh010.1004.exr"]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sequence_names_must_keep_their_frame_number() {
        assert_eq!(split_pattern("a.####.exr", 4).unwrap(), ("a.".into(), "exr".into()));
        assert!(split_pattern("a.exr", 4).unwrap_err().contains("####"));
        assert!(split_pattern("a.###.exr", 4).unwrap_err().contains("padding"));
        assert!(split_pattern("a#.##.exr", 2).unwrap_err().contains("one run"));
        assert!(split_pattern("a.####", 4).unwrap_err().contains("extension"));
        // These would group differently: digits run into the frame, or v-frames.
        assert!(split_pattern("take2####.exr", 4).unwrap_err().contains("read back"));
        assert!(split_pattern("shot_v####.exr", 4).unwrap_err().contains("read back"));
    }

    #[test]
    fn a_clash_part_way_renames_nothing() {
        let dir = temp("seqclash");
        for f in [1, 2, 3] {
            touch(&dir.join(format!("a.{f:04}.exr")));
        }
        touch(&dir.join("b.0002.exr"));
        let ops = Ops::default();
        let err = ops.rename(&seq(&dir, "a."), "b.####.exr").unwrap_err();
        assert!(err.contains("b.0002.exr already exists"), "{err}");
        assert_eq!(names(&dir), ["a.0001.exr", "a.0002.exr", "a.0003.exr", "b.0002.exr"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failure_part_way_puts_back_what_was_done() {
        let dir = temp("rollback");
        for n in ["a", "b", "c"] {
            touch(&dir.join(n));
        }
        // The second move fails (its source is gone by the time it runs).
        let pairs = vec![
            (dir.join("a"), dir.join("a2")),
            (dir.join("missing"), dir.join("m2")),
            (dir.join("c"), dir.join("c2")),
        ];
        let err = move_all(&pairs).unwrap_err();
        assert!(err.contains("the 1 already done were put back"), "{err}");
        assert_eq!(names(&dir), ["a", "b", "c"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn move_files_folders_and_sequences_then_undo() {
        let root = temp("move");
        let (src, dest) = (root.join("src"), root.join("dest"));
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        touch(&src.join("sub").join("inner.txt"));
        touch(&src.join("ref.mov"));
        for f in [1, 2] {
            touch(&src.join(format!("p.{f:04}.exr")));
        }
        touch(&src.join("other.0001.exr"));
        let ops = Ops::default();
        let targets = [Target::Path(src.join("sub")), Target::Path(src.join("ref.mov")), seq(&src, "p.")];
        let out = ops.move_to(&targets, &dest).unwrap();
        assert_eq!(out.message, "Moved 3 items to dest");
        assert_eq!(out.select, ["sub", "ref.mov", "p.####.exr"]);
        assert_eq!(out.dir.as_deref(), Some(dest.as_path()));
        assert_eq!(names(&src), ["other.0001.exr"]);
        assert_eq!(names(&dest), ["p.0001.exr", "p.0002.exr", "ref.mov", "sub"]);
        assert!(dest.join("sub/inner.txt").exists());
        let back = ops.undo().unwrap();
        assert_eq!(back.dir.as_deref(), Some(src.as_path()));
        assert_eq!(names(&src), ["other.0001.exr", "p.0001.exr", "p.0002.exr", "ref.mov", "sub"]);
        assert!(names(&dest).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn move_refuses_clashes_itself_and_the_same_folder() {
        let root = temp("moveno");
        let dest = root.join("dest");
        std::fs::create_dir_all(dest.join("deeper")).unwrap();
        touch(&root.join("x.txt"));
        touch(&dest.join("x.txt"));
        let ops = Ops::default();
        let err = ops.move_to(&[Target::Path(root.join("x.txt"))], &dest).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        let err = ops.move_to(&[Target::Path(dest.clone())], &dest.join("deeper")).unwrap_err();
        assert!(err.contains("into itself"), "{err}");
        let err = ops.move_to(&[Target::Path(dest.join("x.txt"))], &dest).unwrap_err();
        assert!(err.contains("already in"), "{err}");
        assert!(root.join("x.txt").exists() && dest.join("x.txt").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_new_folder_takes_a_free_name_and_undoes_while_empty() {
        let dir = temp("newfolder");
        let ops = Ops::default();
        assert_eq!(ops.new_folder(&dir).unwrap().select, ["New folder"]);
        assert_eq!(ops.new_folder(&dir).unwrap().select, ["New folder 2"]);
        assert_eq!(ops.undo_label().as_deref(), Some("Undo new folder"));
        ops.undo().unwrap();
        assert_eq!(names(&dir), ["New folder"]);
        touch(&dir.join("New folder/kept.txt"));
        assert!(ops.undo().unwrap_err().contains("isn't empty"));
        assert!(dir.join("New folder/kept.txt").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn copying() -> (Ops, Arc<Puller>) {
        let (ops, queue) = (Ops::default(), Arc::new(Puller::start(|_| {})));
        ops.copy_through(queue.clone());
        (ops, queue)
    }

    fn finish(queue: &Puller) {
        for _ in 0..1000 {
            if queue.jobs().iter().all(|j| j.status.finished()) {
                assert!(queue.jobs().iter().all(|j| j.error.is_none()), "{:?}", queue.jobs());
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("copies still running");
    }

    #[test]
    fn copies_elsewhere_keep_their_names_and_refuse_clashes() {
        let root = temp("copyto");
        let (src, dest) = (root.join("src"), root.join("dest"));
        std::fs::create_dir_all(src.join("sub/empty")).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        for f in [1, 2] {
            touch(&src.join(format!("p.{f:04}.exr")));
        }
        let (ops, queue) = copying();
        let targets = [Target::Path(src.join("sub")), seq(&src, "p.")];
        let out = ops.copy_to(&targets, &dest, Verify::Size).unwrap();
        assert_eq!(out.message, "Copying 2 items to dest");
        assert_eq!(out.select, ["sub", "p.####.exr"]);
        // Again at once: the first has the names, whether or not it's done.
        assert!(ops.copy_to(&targets, &dest, Verify::Size).unwrap_err().contains("already exists"));
        finish(&queue);
        assert_eq!(names(&dest), ["p.0001.exr", "p.0002.exr", "sub"]);
        assert!(dest.join("sub/empty").is_dir());
        assert_eq!(names(&src), ["p.0001.exr", "p.0002.exr", "sub"]);
        let err = ops.copy_to(&[Target::Path(src.clone())], &src.join("sub"), Verify::Size).unwrap_err();
        assert!(err.contains("into itself"), "{err}");
        assert_eq!(ops.undo_label().as_deref(), Some("Undo copy"));
        // Deleted by hand since: nothing left to undo.
        std::fs::remove_dir_all(&dest).unwrap();
        assert!(ops.undo_label().is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn copies_beside_the_original_get_new_names() {
        let dir = temp("copyhere");
        for n in ["ref.mov", "f1001.exr", "f1002.exr", "p.0001.exr", "p.0002.exr"] {
            touch(&dir.join(n));
        }
        std::fs::create_dir(dir.join("v1.2")).unwrap();
        let (ops, queue) = copying();
        let copy = |t: Target| ops.copy_to(&[t], &dir, Verify::Size).unwrap().select.remove(0);
        assert_eq!(copy(Target::Path(dir.join("ref.mov"))), "ref_copy.mov");
        assert_eq!(copy(Target::Path(dir.join("ref.mov"))), "ref_copy2.mov");
        assert_eq!(copy(Target::Path(dir.join("v1.2"))), "v1.2_copy");
        assert_eq!(copy(seq(&dir, "p.")), "p_copy.####.exr");
        assert_eq!(copy(seq(&dir, "f")), "f_copy_####.exr");
        finish(&queue);
        assert_eq!(copy(Target::Path(dir.join("ref_copy.mov"))), "ref_copy3.mov");
        assert_eq!(copy(seq(&dir, "p_copy.")), "p_copy2.####.exr");
        finish(&queue);
        assert_eq!(std::fs::read(dir.join("p_copy2.0002.exr")).unwrap(), b"p.0002.exr");
        // Each reads back as the sequence it was named as.
        assert_eq!(seq(&dir, "p_copy2.").frames().unwrap().len(), 2);
        assert_eq!(seq(&dir, "f_copy_").frames().unwrap().len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copy_tree_then_remove_is_a_move() {
        // The cross-disk path, exercised on one disk.
        let root = temp("copytree");
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        touch(&root.join("a/b/f.txt"));
        touch(&root.join("a/g.txt"));
        copy_tree(&root.join("a"), &root.join("z")).unwrap();
        remove_tree(&root.join("a")).unwrap();
        assert_eq!(std::fs::read(root.join("z/b/f.txt")).unwrap(), b"f.txt");
        assert!(root.join("z/g.txt").exists() && !root.join("a").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Uses the real trash of whoever runs it (and puts the files back), so
    /// it only runs when asked: `cargo test -p wtf-core -- --ignored trash`.
    #[test]
    #[ignore]
    fn trash_and_restore() {
        // Under the home folder, so it goes to the home trash, not a
        // .Trash-uid folder on /tmp's file system.
        let base = crate::places::home_dir().join(format!(".wtf-trash-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        for f in [1, 2, 3] {
            touch(&base.join(format!("t.{f:04}.exr")));
        }
        touch(&base.join("keep.txt"));
        let ops = Ops::default();
        let out = ops.trash(&[seq(&base, "t.")]).unwrap();
        assert_eq!(out.message, "Moved t.####.exr to the trash");
        assert_eq!(names(&base), ["keep.txt"]);
        let back = ops.undo().unwrap();
        assert_eq!(back.select, ["t.####.exr"]);
        assert_eq!(names(&base), ["keep.txt", "t.0001.exr", "t.0002.exr", "t.0003.exr"]);

        // Undoing a copy trashes the copy, and only that.
        let (ops, queue) = copying();
        ops.copy_to(&[seq(&base, "t.")], &base, Verify::Size).unwrap();
        finish(&queue);
        assert_eq!(names(&base).len(), 7);
        ops.undo().unwrap();
        assert_eq!(names(&base), ["keep.txt", "t.0001.exr", "t.0002.exr", "t.0003.exr"]);
        // Leave nothing of this test in the trash.
        let real = std::fs::canonicalize(&base).unwrap();
        let ours = trash::os_limited::list().unwrap().into_iter().filter(|i| i.original_parent == real);
        trash::os_limited::purge_all(ours).unwrap();
        std::fs::remove_dir_all(&base).unwrap();
    }
}
