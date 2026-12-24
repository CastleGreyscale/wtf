# Third-party licences

WTF is MIT OR Apache-2.0 (see `LICENSE-MIT`, `LICENSE-APACHE`). It bundles or links:

| Component | Licence | Where |
|---|---|---|
| [Tauri](https://tauri.app) and its plugins | MIT OR Apache-2.0 | the app shell (`crates/wtf-app`) |
| [Inter](https://rsms.me/inter/) via `@fontsource-variable/inter` | SIL Open Font License 1.1 | the UI font, embedded in the app |
| [Lucide](https://lucide.dev) via `lucide-react` | ISC | UI icons |
| [TanStack Virtual](https://tanstack.com/virtual) | MIT | virtualised grid and list |
| [React](https://react.dev) | MIT | the UI |
| [image](https://github.com/image-rs/image) and its codecs (png, zune-jpeg, tiff, image-webp, gif) | MIT OR Apache-2.0 (tiff: MIT; zune-jpeg also Zlib) | in-process thumbnails and image headers |
| [SQLite](https://sqlite.org) via [rusqlite](https://github.com/rusqlite/rusqlite) (bundled) | public domain; rusqlite MIT | the thumbnail and metadata index |
| [xxhash-rust](https://github.com/DoumanAsh/xxhash-rust) | BSL-1.0 | thumbnail cache keys, pull verification |
| [toml](https://github.com/toml-rs/toml), [serde](https://serde.rs), serde_json | MIT OR Apache-2.0 | settings, cached metadata |
| [notify](https://github.com/notify-rs/notify) | CC0-1.0 | watching the open folder for changes |
| [trash](https://github.com/Byron/trash-rs) | MIT | moving files to the trash / Recycle Bin, and back for undo |
| [ureq](https://github.com/algesten/ureq) (no TLS) | MIT OR Apache-2.0 | asking thumbd for thumbnails and metadata |
| [tiny_http](https://github.com/tiny-http/tiny-http) | MIT OR Apache-2.0 | thumbd's HTTP server (`crates/thumbd`) |

ffmpeg and ffprobe aren't bundled or linked: WTF and thumbd run whichever
copies they find (see the README), as separate programs.

Rust crate dependencies are listed in `Cargo.lock`; `cargo about` or
`cargo license` prints their licences.
