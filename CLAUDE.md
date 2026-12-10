# WTF — working notes for Claude

Wrangling Toolkit for Files. Desktop browser for media assets: sequence-aware,
fast over the network, read-only toward the asset server. Sibling of FUK
(`/home/brad/ai/fuk`) and DAMMIT (`/home/brad/ai/dammit`); the spec is
`WTF (Wrangling Toolkit for Footage) — Design Spec.md` (the project was renamed
Footage → Files to leave room for wider scope).

## Layout
- `crates/wtf-core/` — GUI-agnostic core. `seq` (filename parsing, gaps,
  `####`/`%04d`/`$F4` patterns), `group` (incremental grouper), `item`
  (`Item`, `Sequence`, browser sort), `places` (sidebar places per platform:
  Home, `/` and GTK/Thunar bookmarks on Linux; drives on Windows), `engine`
  (`Core`: command in, `Event` out, own tokio runtime thread).
  `examples/scan.rs` = M1 acceptance tool.
- `crates/wtf-app/` — the `wtf` binary: Tauri 2 shell. `main.rs` (commands:
  `start_dir`, `places`, `open_dir`, `resolve_path`, `open_default`; forwards
  core events to the current listing's Channel), `dto.rs` (what crosses IPC,
  display strings computed here, with the contract test). `tauri.conf.json`,
  `capabilities/`, `icons/` (generated from `assets/wtf_mark_1024.png` with
  `bun run tauri icon`).
- `ui/` — React 18 + Vite, bun. `api.js` (IPC; `mock.js` stands in outside
  Tauri, dev server only), `useListing.js` (slots, throttled re-sort, hidden
  filter), `components/` (Header, Sidebar, Grid, ListView, Detail, Footer,
  Toasts), `styles/` (`variables.css` tokens, `cuss/base.css`, `app.css`).

## Run / test
- `cd ui && bun install`, then `bun run tauri dev` (the CLI runs from the repo
  root via the script; it starts Vite on 127.0.0.1:1420 itself).
- `bun run tauri build --no-bundle` → `target/release/wtf [folder]`.
- `cargo test --workspace`, `cargo clippy --workspace --all-targets`,
  `cargo fmt --all` (max width 110), `cd ui && bun run build`.
- `bun run dev` alone + a browser = the UI against mock.js (Playwright
  screenshots work this way; there's no headless display for the real app).
- `cargo run --release -p wtf-core --example scan -- <dir> [--items]` — list +
  group through the real engine and print timing. 150k frames ≈ 0.08 s locally.

## Conventions
- Comments explain *why* (measured numbers, toolkit quirks), like FUK/DAMMIT.
- Core never depends on Tauri or serde. The app sends commands and receives
  events; a listing's events go only to the Channel its `open_dir` passed in,
  and the Rust side drops events for a superseded request.
- Grouping is filename-only: no stat, no reads (only symlinks get one stat).
- Look: the CUSS utility look. Token names/values as FUK's and DAMMIT's
  `variables.css`, orange accent (DAMMIT teal, FUK purple); neutral zero-chroma
  grays so chrome doesn't tint images; image wells (`--color-image-well`) dark
  gray, not black. `ui/src/styles/cuss/base.css` is a copy of the cuss repo's
  `cuss/ui/base.css` and must stay identical.

## Invariants (don't break these)
- Grouper slots are append-only and equal positions in `useListing`'s
  `items` array: `Batch.start == items.length`; updated slots replace in place.
- The selection is a slot, not a path: a sequence's name and first-frame path
  can change while it streams in (a lower frame arrives later); its slot can't.
- Sequence key = (prefix, padding width, ext). Only the last digit run before
  the extension is a frame; `v003`-style versions (a `v` not inside a word)
  are not frames. One-frame groups display as plain files.
- Remote paths will be read-only (M2 storage model): never add a write path
  that bypasses the core's local/remote check once it exists.

## Milestones (spec)
M1 skeleton ✔ (window, async listing, grid + list, sequence grouping + gaps).
UI moved from GTK4/relm4 to Tauri + React ✔ (CUSS decision, before M2).
Next: Windows builds + CI, then M2: metadata panel, local thumbnails, SQLite
cache, local vs remote detection.
