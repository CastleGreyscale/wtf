# Third-party licences

WTF is MIT OR Apache-2.0 (see `LICENSE-MIT`, `LICENSE-APACHE`). It bundles or links:

| Component | Licence | Where |
|---|---|---|
| [Tauri](https://tauri.app) and its plugins | MIT OR Apache-2.0 | the app shell (`crates/wtf-app`) |
| [Inter](https://rsms.me/inter/) via `@fontsource-variable/inter` | SIL Open Font License 1.1 | the UI font, embedded in the app |
| [Lucide](https://lucide.dev) via `lucide-react` | ISC | UI icons |
| [TanStack Virtual](https://tanstack.com/virtual) | MIT | virtualised grid and list |
| [React](https://react.dev) | MIT | the UI |

Rust crate dependencies are listed in `Cargo.lock`; `cargo about` or
`cargo license` prints their licences.
