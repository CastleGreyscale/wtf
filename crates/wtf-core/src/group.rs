//! Incremental grouping of directory entries into items.
//!
//! Entries arrive in readdir order, in batches. Each item owns a stable slot
//! (append-only), so the UI can mirror the list by position: new slots are
//! appended, and a sequence that gains frames is re-sent as an update to its
//! existing slot. A frame file starts life as a plain-file item and becomes a
//! sequence when its second frame shows up.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::item::{Item, ItemKind, Sequence};
use crate::seq::{self, parse_frame};

#[derive(Hash, PartialEq, Eq)]
struct SeqKey {
    prefix: String,
    padding: usize,
    ext: String,
}

struct SeqSlot {
    prefix: String,
    ext: String,
    padding: usize,
    frames: Vec<u64>,
    /// Every frame so far is OS-hidden. All, not any, so one stray
    /// attribute can't hide a whole sequence, whatever the readdir order.
    os_hidden: bool,
    /// Frames were added since this slot was last sent to the UI.
    dirty: bool,
}

enum Slot {
    Plain(Item),
    Seq(SeqSlot),
}

/// What the directory listing says about an entry besides its name.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EntryFlags {
    /// `name` is a lossy rendering of a name that isn't UTF-8: shown, but it
    /// never groups, and `path` still points at the real file.
    pub lossy: bool,
    /// The OS marks it hidden (Windows: hidden or system attribute). Dot
    /// names are hidden regardless.
    pub os_hidden: bool,
}

/// Counts for a finished listing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ListingStats {
    pub entries: usize,
    pub items: usize,
    pub dirs: usize,
    pub files: usize,
    pub sequences: usize,
    /// Frame files folded into sequences.
    pub frames: usize,
}

/// Changes since the last flush, ready to send to the UI.
#[derive(Debug, Default)]
pub struct Flush {
    /// Slot index of `added[0]`; added slots are contiguous.
    pub start: usize,
    pub added: Vec<Item>,
    /// Existing slots whose item changed.
    pub updated: Vec<(usize, Item)>,
}

impl Flush {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.updated.is_empty()
    }
}

pub struct Grouper {
    dir: PathBuf,
    slots: Vec<Slot>,
    seqs: HashMap<SeqKey, usize>,
    /// Slots below this index have been sent; the rest are new.
    flushed: usize,
    /// Sent sequence slots that gained frames since.
    touched: Vec<usize>,
    entries: usize,
}

impl Grouper {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            slots: Vec::new(),
            seqs: HashMap::new(),
            flushed: 0,
            touched: Vec::new(),
            entries: 0,
        }
    }

    pub fn push_dir(&mut self, name: String, path: PathBuf, flags: EntryFlags) {
        self.entries += 1;
        let hidden = flags.os_hidden || name.starts_with('.');
        self.slots.push(Slot::Plain(Item { name, path, kind: ItemKind::Dir, hidden }));
    }

    /// Add a file. `path` is passed separately so lossy names still point at
    /// the real file.
    pub fn push_file(&mut self, name: String, path: PathBuf, flags: EntryFlags) {
        self.entries += 1;
        let frame = if flags.lossy { None } else { parse_frame(&name) };
        let Some(f) = frame else {
            let hidden = flags.os_hidden || name.starts_with('.');
            self.slots.push(Slot::Plain(Item { name, path, kind: ItemKind::File, hidden }));
            return;
        };

        let key = SeqKey { prefix: f.prefix.to_owned(), padding: f.padding(), ext: f.ext.to_owned() };
        let frame = f.frame();
        if let Some(&slot) = self.seqs.get(&key) {
            let Slot::Seq(s) = &mut self.slots[slot] else { unreachable!("seq index points at a seq") };
            s.frames.push(frame);
            s.os_hidden &= flags.os_hidden;
            if slot < self.flushed && !s.dirty {
                s.dirty = true;
                self.touched.push(slot);
            }
        } else {
            self.seqs.insert(key, self.slots.len());
            self.slots.push(Slot::Seq(SeqSlot {
                prefix: f.prefix.to_owned(),
                ext: f.ext.to_owned(),
                padding: f.padding(),
                frames: vec![frame],
                os_hidden: flags.os_hidden,
                dirty: false,
            }));
        }
    }

    /// Everything new or changed since the last flush.
    pub fn flush(&mut self) -> Flush {
        let start = self.flushed;
        let mut touched = std::mem::take(&mut self.touched);
        touched.sort_unstable();
        let updated = touched
            .into_iter()
            .map(|slot| {
                if let Slot::Seq(s) = &mut self.slots[slot] {
                    s.dirty = false;
                }
                (slot, self.build(slot))
            })
            .collect();
        let added = (start..self.slots.len()).map(|slot| self.build(slot)).collect();
        self.flushed = self.slots.len();
        Flush { start, added, updated }
    }

    pub fn stats(&self) -> ListingStats {
        let mut st = ListingStats { entries: self.entries, items: self.slots.len(), ..Default::default() };
        for slot in &self.slots {
            match slot {
                Slot::Plain(i) if i.is_dir() => st.dirs += 1,
                Slot::Plain(_) => st.files += 1,
                Slot::Seq(s) if s.frames.len() == 1 => st.files += 1,
                Slot::Seq(s) => {
                    st.sequences += 1;
                    st.frames += s.frames.len();
                }
            }
        }
        st
    }

    /// Current items in slot order (flushes nothing; for tools and tests).
    pub fn items(&mut self) -> Vec<Item> {
        (0..self.slots.len()).map(|slot| self.build(slot)).collect()
    }

    fn build(&mut self, slot: usize) -> Item {
        let dir = &self.dir;
        match &mut self.slots[slot] {
            Slot::Plain(item) => item.clone(),
            Slot::Seq(s) => {
                // readdir order is arbitrary; frames are sorted lazily here,
                // and stay nearly sorted between flushes so this is cheap.
                s.frames.sort_unstable();
                let first = s.frames[0];
                let name_of = |f: u64| format!("{}{:0w$}.{}", s.prefix, f, s.ext, w = s.padding);
                let hidden = s.os_hidden || s.prefix.starts_with('.');
                if s.frames.len() == 1 {
                    // A lone frame is just a file.
                    let name = name_of(first);
                    return Item { path: dir.join(&name), name, kind: ItemKind::File, hidden };
                }
                let sequence = Sequence {
                    dir: dir.clone(),
                    prefix: s.prefix.clone(),
                    ext: s.ext.clone(),
                    padding: s.padding,
                    first,
                    middle: s.frames[s.frames.len() / 2],
                    last: *s.frames.last().expect("non-empty"),
                    count: s.frames.len(),
                    gaps: seq::gaps(&s.frames),
                };
                Item {
                    name: sequence.pattern(seq::PatternStyle::Hash),
                    path: dir.join(name_of(first)),
                    kind: ItemKind::Sequence(sequence),
                    hidden,
                }
            }
        }
    }
}

/// The items named by `paths` (a sequence by its `####` name), each found
/// by listing its folder as the browser does, so a sequence comes with its
/// range; None for one that's no longer there. Each folder is read once.
pub fn find_items(paths: &[PathBuf]) -> Vec<Option<Item>> {
    let mut dirs: HashMap<&Path, HashMap<String, Item>> = HashMap::new();
    for p in paths {
        let Some(dir) = p.parent() else { continue };
        dirs.entry(dir).or_insert_with(|| {
            let mut g = Grouper::new(dir);
            if let Ok(rd) = std::fs::read_dir(dir) {
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let flags = EntryFlags { lossy: false, os_hidden: false };
                    if entry.file_type().is_ok_and(|t| t.is_dir()) {
                        g.push_dir(name, entry.path(), flags);
                    } else {
                        g.push_file(name, entry.path(), flags);
                    }
                }
            }
            g.items().into_iter().map(|i| (i.name.clone(), i)).collect()
        });
    }
    paths
        .iter()
        .map(|p| {
            let name = p.file_name()?.to_string_lossy();
            dirs.get(p.parent()?)?.get(name.as_ref()).cloned()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grouper(names: &[&str]) -> Grouper {
        let mut g = Grouper::new("/show");
        for n in names {
            g.push_file((*n).into(), PathBuf::from("/show").join(n), EntryFlags::default());
        }
        g
    }

    fn seq_of(item: &Item) -> &Sequence {
        item.sequence().unwrap_or_else(|| panic!("{} is not a sequence", item.name))
    }

    #[test]
    fn groups_a_sequence_with_gaps() {
        let names: Vec<String> = (1001..=1240)
            .filter(|f| *f != 1107 && !(1180..=1182).contains(f))
            .map(|f| format!("shot_010.{f}.exr"))
            .collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let items = grouper(&refs).items();
        assert_eq!(items.len(), 1);
        let s = seq_of(&items[0]);
        assert_eq!(items[0].name, "shot_010.####.exr");
        assert_eq!((s.first, s.last, s.count), (1001, 1240, 236));
        assert_eq!(s.gaps, vec![(1107, 1107), (1180, 1182)]);
        assert_eq!(s.missing(), 4);
        assert_eq!(s.pattern(seq::PatternStyle::Printf), "shot_010.%04d.exr");
        assert_eq!(s.first_path(), PathBuf::from("/show/shot_010.1001.exr"));
        assert_eq!(items[0].path, s.first_path());
    }

    #[test]
    fn single_frame_is_a_plain_file() {
        let items = grouper(&["hero.1001.exr", "notes.txt"]).items();
        assert!(items.iter().all(|i| matches!(i.kind, ItemKind::File)));
        assert_eq!(items[0].name, "hero.1001.exr");
    }

    #[test]
    fn mixed_padding_splits_by_width() {
        let items = grouper(&["a.1001.exr", "a.1002.exr", "a.10001.exr", "a.10002.exr"]).items();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "a.####.exr");
        assert_eq!(items[1].name, "a.#####.exr");
    }

    #[test]
    fn extension_and_prefix_separate_groups() {
        let items = grouper(&["a.1.exr", "a.2.exr", "a.1.jpg", "a.2.jpg", "b.1.exr", "b.2.exr"]).items();
        assert_eq!(items.len(), 3);
    }

    #[test]
    fn versions_stay_files() {
        let items = grouper(&["comp_v001.nk", "comp_v002.nk", "comp_v003.nk"]).items();
        assert_eq!(items.len(), 3);
        assert!(items.iter().all(|i| matches!(i.kind, ItemKind::File)));
    }

    #[test]
    fn incremental_flushes_append_then_update() {
        let mut g = Grouper::new("/show");
        g.push_file("s.0001.exr".into(), "/show/s.0001.exr".into(), EntryFlags::default());
        g.push_dir("plates".into(), "/show/plates".into(), EntryFlags::default());
        let f1 = g.flush();
        assert_eq!(f1.start, 0);
        assert_eq!(f1.added.len(), 2);
        assert!(matches!(f1.added[0].kind, ItemKind::File), "one frame so far");

        g.push_file("s.0003.exr".into(), "/show/s.0003.exr".into(), EntryFlags::default());
        g.push_file("s.0002.exr".into(), "/show/s.0002.exr".into(), EntryFlags::default());
        g.push_file("other.txt".into(), "/show/other.txt".into(), EntryFlags::default());
        let f2 = g.flush();
        assert_eq!(f2.start, 2);
        assert_eq!(f2.added.len(), 1);
        assert_eq!(f2.updated.len(), 1, "touched once despite two frames");
        let (slot, item) = &f2.updated[0];
        assert_eq!(*slot, 0);
        let s = seq_of(item);
        assert_eq!((s.first, s.last, s.count), (1, 3, 3));
        assert!(s.gaps.is_empty());

        assert!(g.flush().is_empty());
        let st = g.stats();
        assert_eq!((st.entries, st.items, st.dirs, st.files, st.sequences, st.frames), (5, 3, 1, 1, 1, 3));
    }

    #[test]
    fn hidden_flags() {
        let mut g = grouper(&[".DS_Store", ".tmp.0001.exr", ".tmp.0002.exr", "x.txt"]);
        g.push_dir(".git".into(), "/show/.git".into(), EntryFlags::default());
        let items = g.items();
        let hidden: Vec<bool> = items.iter().map(|i| i.hidden).collect();
        assert_eq!(hidden, vec![true, true, false, true]);
    }

    /// Windows hidden/system attributes hide names without a dot
    /// (`$RECYCLE.BIN`, `Thumbs.db`). A sequence hides only when every
    /// frame does, whichever order they arrive in.
    #[test]
    fn os_hidden_flags() {
        let os_hidden = EntryFlags { os_hidden: true, ..Default::default() };
        let plain = EntryFlags::default();
        let mut g = Grouper::new("/d");
        g.push_dir("$RECYCLE.BIN".into(), "/d/$RECYCLE.BIN".into(), os_hidden);
        g.push_file("Thumbs.db".into(), "/d/Thumbs.db".into(), os_hidden);
        g.push_file("a.0001.exr".into(), "/d/a.0001.exr".into(), os_hidden);
        g.push_file("a.0002.exr".into(), "/d/a.0002.exr".into(), os_hidden);
        g.push_file("b.0001.exr".into(), "/d/b.0001.exr".into(), os_hidden);
        g.push_file("b.0002.exr".into(), "/d/b.0002.exr".into(), plain);
        g.push_file("c.0001.exr".into(), "/d/c.0001.exr".into(), plain);
        g.push_file("c.0002.exr".into(), "/d/c.0002.exr".into(), os_hidden);
        let hidden: Vec<(String, bool)> = g.items().into_iter().map(|i| (i.name, i.hidden)).collect();
        assert_eq!(
            hidden,
            vec![
                ("$RECYCLE.BIN".into(), true),
                ("Thumbs.db".into(), true),
                ("a.####.exr".into(), true),
                ("b.####.exr".into(), false),
                ("c.####.exr".into(), false),
            ]
        );
    }

    #[test]
    fn lossy_names_never_group() {
        let lossy = EntryFlags { lossy: true, ..Default::default() };
        let mut g = Grouper::new("/d");
        g.push_file("x.0001.exr".into(), "/d/x.0001.exr".into(), lossy);
        g.push_file("x.0002.exr".into(), "/d/x.0002.exr".into(), lossy);
        assert_eq!(g.stats().sequences, 0);
        assert_eq!(g.items().len(), 2);
    }

    #[test]
    fn find_items_names_files_and_sequences_by_their_folder() {
        let dir = std::env::temp_dir().join(format!("wtf-find-items-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("b")).unwrap();
        for f in [1001, 1002, 1004] {
            std::fs::write(dir.join(format!("sh010.{f}.exr")), b"x").unwrap();
        }
        std::fs::write(dir.join("b/ref.mov"), b"x").unwrap();
        let found = find_items(&[dir.join("b/ref.mov"), dir.join("sh010.####.exr"), dir.join("gone.jpg")]);
        let ref_mov = found[0].as_ref().unwrap();
        assert!(matches!(ref_mov.kind, ItemKind::File) && ref_mov.path == dir.join("b/ref.mov"));
        let seq = found[1].as_ref().unwrap();
        let ItemKind::Sequence(s) = &seq.kind else { panic!("{seq:?}") };
        assert_eq!((seq.name.as_str(), s.first, s.last, s.count), ("sh010.####.exr", 1001, 1004, 3));
        assert!(found[2].is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
