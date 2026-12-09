# WTF — Wrangling Toolkit for Files

*Where's The Footage?* A sequence-aware media browser for VFX work, built in Rust
with GTK4. It runs alongside Thunar: browse projects and the read-only asset
server, see `shot_010.####.exr [1001–1240]` as one item with its gaps, and
(soon) pull what a project needs.

Part of the Castle Greyscale toolset with FUK and DAMMIT.

## Status

Milestone 1 (skeleton): async streamed listing, grid and list views, sequence
grouping with gap detection, places sidebar (shares Thunar's GTK bookmarks),
and copyable `####` / `%04d` / `$F4` patterns.

## Build and run

Requires Rust 1.93+, GTK 4 and libadwaita 1.6+ development files.

```sh
cargo run --release -p wtf-gtk -- /path/to/folder
cargo run --release -p wtf-core --example scan -- /path/to/folder   # timing
cargo test --workspace
```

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

## Licence

MIT OR Apache-2.0, at your option ([LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE)).
