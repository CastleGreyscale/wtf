# WTF — Wrangling Toolkit for Files

*Where's The Footage?* A sequence-aware media browser for VFX work: a Rust core
with a Tauri + React UI, the same stack as the rest of CUSS. It runs alongside Thunar: browse projects and the read-only asset
server, see `shot_010.####.exr [1001–1240]` as one item with its gaps, and
(soon) pull what a project needs.

Part of the Castle Greyscale toolset with FUK and DAMMIT.

## Status

Milestone 1 (skeleton): async streamed listing, grid and list views, sequence
grouping with gap detection, places sidebar (shares Thunar's GTK bookmarks;
drives on Windows), and copyable `####` / `%04d` / `$F4` patterns.

## Build and run

Requires Rust 1.93+ and [bun](https://bun.sh). On Linux, also WebKitGTK 4.1 and
libsoup 3 development files (Arch: `webkit2gtk-4.1`; Debian/Ubuntu:
`libwebkit2gtk-4.1-dev`). Windows uses the WebView2 runtime it already has.

```sh
cd ui && bun install
bun run tauri dev                  # the app, with a live-reloading UI
bun run tauri build --no-bundle    # release binary: target/release/wtf [folder]
bun run tauri build                # plus installers (.deb, AppImage; NSIS on Windows)

cargo test --workspace
cargo run --release -p wtf-core --example scan -- /path/to/folder   # listing timing
```

`bun run dev` alone serves the UI in a browser with a fake backend, for UI work
and screenshots without the app.

## Keys

| Key | Action |
| --- | --- |
| Alt+Left / Alt+Right | Back / forward |
| Alt+Up, Backspace | Parent folder |
| Ctrl+L | Edit path |
| Ctrl+H | Show hidden files |
| Ctrl+1 / Ctrl+2 | Grid / list |
| F5, Ctrl+R | Refresh |
| Esc | Clear selection |
| Arrows, Home/End, Page Up/Down | Move the selection |
| Enter, double-click | Open a folder or file |

## Licence

MIT OR Apache-2.0, at your option ([LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE)).
