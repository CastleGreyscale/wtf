# WTF — working notes for Claude

Wrangling Toolkit for Files. Rust desktop browser for media assets: sequence-aware,
fast over the network, read-only toward the asset server. Sibling of FUK
(`/home/brad/ai/fuk`) and DAMMIT (`/home/brad/ai/dammit`); the spec is
`WTF (Wrangling Toolkit for Footage) — Design Spec.md` (the project was renamed
Footage → Files to leave room for wider scope).

## Layout
- `crates/wtf-core/` — GUI-agnostic core. `seq` (filename parsing, gaps,
  `####`/`%04d`/`$F4` patterns), `group` (incremental grouper), `item`
  (`Item`, `Sequence`, browser sort), `engine` (`Core`: command in, `Event` out,
  own tokio runtime thread). `examples/scan.rs` = M1 acceptance tool.
- `crates/wtf-gtk/` — the `wtf` binary: gtk4-rs + relm4 + libadwaita.
  `app.rs` (main component), `cells.rs` (grid/list factories), `places.rs`
  (sidebar: Home, /, GTK bookmarks shared with Thunar), `style.css`.

## Run / test
- `cargo run -p wtf-gtk -- [dir]` (binary `wtf`).
- `cargo test --workspace`, `cargo clippy --workspace --all-targets`, `cargo fmt --all`
  (max width 110).
- `cargo run --release -p wtf-core --example scan -- <dir> [--items]` — list +
  group through the real engine and print timing. 150k frames ≈ 0.08 s locally.

## Conventions
- Comments explain *why* (measured numbers, toolkit quirks), like FUK/DAMMIT.
- Core never depends on GTK. The GUI sends commands and receives events; a
  stale `req` id means a folder we've left — drop it.
- Grouping is filename-only: no stat, no reads (only symlinks get one stat).
- Theme: orange accent (DAMMIT teal, FUK purple); neutral zero-chroma grays so
  chrome doesn't tint images; image wells (`--wtf-well`) dark gray, not black.
  CSS loads at USER priority, and `GTK_THEME` is cleared at startup (the user's
  Sweet-Dark otherwise replaces libadwaita's stylesheet; `WTF_KEEP_GTK_THEME=1`
  opts out). Pango markup can't read CSS vars — `cells::WARN` mirrors
  `--wtf-error-400`.

## Invariants (don't break these)
- Grouper slots are append-only and equal `ListStore` positions in the GUI.
  `Batch.start == store.n_items()`; updated slots are existing positions.
- Updated items get a **new** `BoxedAnyObject` via `splice`. GTK views don't
  rebind a cell when the same object is re-announced (`items_changed` on a
  mutated object leaves stale ranges on screen), so in-place mutation is wrong;
  the selection is restored by hand after a splice.
- Sequence key = (prefix, padding width, ext). Only the last digit run before
  the extension is a frame; `v003`-style versions (a `v` not inside a word)
  are not frames. One-frame groups display as plain files.
- Remote paths will be read-only (M2 storage model): never add a write path
  that bypasses the core's local/remote check once it exists.

## Milestones (spec)
M1 skeleton ✔ (window, async listing, grid + list, sequence grouping + gaps).
Next M2: metadata panel, local thumbnails, SQLite cache, local vs remote detection.
