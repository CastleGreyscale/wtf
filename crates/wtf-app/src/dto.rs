//! What crosses the IPC boundary. wtf-core stays serde-free; these are the
//! UI's view of its types, with the display strings worked out here (the
//! same helpers the core's tests cover) instead of re-implemented in JS.

use std::path::Path;

use serde::Serialize;
use wtf_core::seq::format_gaps;
use wtf_core::{Event, Item, ItemKind, ListingStats, MediaClass, PatternStyle, Place};

/// Gaps listed before "…": enough for the detail panel, short for a tooltip.
const GAPS_SHOWN: usize = 12;

pub fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemDto {
    name: String,
    path: String,
    /// "dir" | "file" | "seq"
    kind: &'static str,
    hidden: bool,
    ext: Option<String>,
    /// "image" | "video" | "audio" | "scene" | "other"
    media: &'static str,
    seq: Option<SeqDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeqDto {
    range: String,
    count: usize,
    span: u64,
    missing: u64,
    gaps: String,
    padding: usize,
    dir: String,
    patterns: Vec<PatternDto>,
}

#[derive(Serialize)]
pub struct PatternDto {
    label: &'static str,
    name: String,
    full: String,
}

impl From<Item> for ItemDto {
    fn from(item: Item) -> Self {
        let media = match item.media_class() {
            MediaClass::Image => "image",
            MediaClass::Video => "video",
            MediaClass::Audio => "audio",
            MediaClass::Scene => "scene",
            MediaClass::Other => "other",
        };
        let ext = item.ext().map(str::to_owned);
        let range = item.range_text();
        let (kind, seq) = match &item.kind {
            ItemKind::Dir => ("dir", None),
            ItemKind::File => ("file", None),
            ItemKind::Sequence(s) => (
                "seq",
                Some(SeqDto {
                    range: range.unwrap_or_default(),
                    count: s.count,
                    span: s.span(),
                    missing: s.missing(),
                    gaps: format_gaps(&s.gaps, GAPS_SHOWN),
                    padding: s.padding,
                    dir: path_str(&s.dir),
                    patterns: PatternStyle::ALL
                        .iter()
                        .map(|&st| PatternDto {
                            label: st.label(),
                            name: s.pattern(st),
                            full: path_str(&s.path_pattern(st)),
                        })
                        .collect(),
                }),
            ),
        };
        ItemDto { name: item.name, path: path_str(&item.path), kind, hidden: item.hidden, ext, media, seq }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsDto {
    entries: usize,
    items: usize,
    dirs: usize,
    files: usize,
    sequences: usize,
    frames: usize,
}

impl From<ListingStats> for StatsDto {
    fn from(s: ListingStats) -> Self {
        StatsDto {
            entries: s.entries,
            items: s.items,
            dirs: s.dirs,
            files: s.files,
            sequences: s.sequences,
            frames: s.frames,
        }
    }
}

/// One listing's events, sent down the Channel the UI passed to `open_dir`.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum UiEvent {
    /// New items at `start..start+added.len()`; `updated` replaces existing
    /// slots (a sequence that grew). Slots are positions in arrival order.
    Batch {
        req: u64,
        start: usize,
        added: Vec<ItemDto>,
        updated: Vec<(usize, ItemDto)>,
    },
    Done {
        req: u64,
        stats: StatsDto,
        elapsed_ms: f64,
        errors: usize,
    },
    Failed {
        req: u64,
        dir: String,
        error: String,
    },
}

impl UiEvent {
    /// None for events the UI has no use for.
    pub fn from_core(ev: Event) -> Option<UiEvent> {
        Some(match ev {
            Event::Listing { .. } => return None,
            Event::Batch { req, start, added, updated } => UiEvent::Batch {
                req,
                start,
                added: added.into_iter().map(ItemDto::from).collect(),
                updated: updated.into_iter().map(|(i, it)| (i, ItemDto::from(it))).collect(),
            },
            Event::ListingDone { req, stats, elapsed, errors } => {
                UiEvent::Done { req, stats: stats.into(), elapsed_ms: elapsed.as_secs_f64() * 1000.0, errors }
            }
            Event::ListingFailed { req, dir, error } => UiEvent::Failed { req, dir: path_str(&dir), error },
        })
    }
}

#[derive(Serialize)]
pub struct PlaceDto {
    label: String,
    /// "home" | "drive" | "bookmark"
    kind: &'static str,
    path: String,
}

impl From<Place> for PlaceDto {
    fn from(p: Place) -> Self {
        PlaceDto { label: p.label, kind: p.kind.name(), path: path_str(&p.path) }
    }
}

/// Where a navigation landed: the folder plus what the header needs.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    pub req: u64,
    pub dir: String,
    pub name: String,
    pub parent: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use wtf_core::Core;

    /// A real listing through the core, as the UI receives it: the field
    /// names and shapes ui/src relies on.
    #[test]
    fn listing_reaches_the_ui_in_its_shape() {
        let dir = std::env::temp_dir().join(format!("wtf-dto-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("plates")).unwrap();
        for f in [1001, 1002, 1004, 1005] {
            std::fs::write(dir.join(format!("sh010.{f:04}.exr")), b"").unwrap();
        }
        std::fs::write(dir.join("notes.txt"), b"").unwrap();
        std::fs::write(dir.join(".hidden"), b"").unwrap();

        let (core, mut events) = Core::start();
        let req = core.open_dir(&dir);
        let mut items: Vec<Value> = Vec::new();
        let done = loop {
            let ev = events.blocking_recv().expect("core alive");
            assert_eq!(ev.req(), req);
            let Some(ui) = UiEvent::from_core(ev) else { continue };
            let v = serde_json::to_value(&ui).unwrap();
            match v["type"].as_str().unwrap() {
                "batch" => {
                    assert_eq!(v["start"].as_u64().unwrap() as usize, items.len());
                    items.extend(v["added"].as_array().unwrap().iter().cloned());
                    for u in v["updated"].as_array().unwrap() {
                        items[u[0].as_u64().unwrap() as usize] = u[1].clone();
                    }
                }
                "done" => break v,
                other => panic!("unexpected {other}: {v}"),
            }
        };
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(done["stats"]["sequences"], 1);
        assert!(done["elapsedMs"].is_number());
        let by_name = |n: &str| items.iter().find(|i| i["name"] == n).unwrap_or_else(|| panic!("{n}"));
        assert_eq!(by_name("plates")["kind"], "dir");
        assert_eq!(by_name(".hidden")["hidden"], true);
        let notes = by_name("notes.txt");
        assert_eq!(
            (notes["kind"].as_str(), notes["ext"].as_str(), notes["media"].as_str()),
            (Some("file"), Some("txt"), Some("other"))
        );
        let seq = by_name("sh010.####.exr");
        assert_eq!(seq["kind"], "seq");
        assert_eq!(seq["media"], "image");
        let s = &seq["seq"];
        assert_eq!(
            (s["count"].clone(), s["span"].clone(), s["missing"].clone(), s["padding"].clone()),
            (json!(4), json!(5), json!(1), json!(4))
        );
        assert_eq!(s["gaps"], "1003");
        assert_eq!(s["patterns"][1]["name"], "sh010.%04d.exr");
        assert!(s["patterns"][2]["full"].as_str().unwrap().ends_with("sh010.$F4.exr"));
    }
}
