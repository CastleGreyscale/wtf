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
| [gtk-rs](https://gtk-rs.org) | MIT | the clipboard on Linux (and under Tauri) |
| [clipboard-win](https://github.com/DoumanAsh/clipboard-win) | BSL-1.0 | the clipboard on Windows |
| [ureq](https://github.com/algesten/ureq) (no TLS) | MIT OR Apache-2.0 | asking thumbd for thumbnails and metadata |
| [tiny_http](https://github.com/tiny-http/tiny-http) | MIT OR Apache-2.0 | thumbd's HTTP server (`crates/thumbd`) |

The AI backend (`ai/`, optional) is Python, installed by uv from `ai/uv.lock`:
[FastAPI](https://fastapi.tiangolo.com) (MIT), [uvicorn](https://www.uvicorn.org)
(BSD-3-Clause), [PyTorch](https://pytorch.org) (BSD-3-Clause),
[NumPy](https://numpy.org) (BSD-3-Clause),
[Transformers](https://github.com/huggingface/transformers) (Apache-2.0),
[Pillow](https://python-pillow.github.io) (MIT-CMU),
[pyannote.audio](https://github.com/pyannote/pyannote-audio) and its pyannote
packages (MIT), [torchaudio](https://github.com/pytorch/audio) (BSD-2-Clause),
[torchcodec](https://github.com/pytorch/torchcodec) (BSD-3-Clause, no FFmpeg
of its own), [Lightning](https://github.com/Lightning-AI/pytorch-lightning)
and [TorchMetrics](https://github.com/Lightning-AI/torchmetrics) (Apache-2.0),
[OpenTelemetry](https://opentelemetry.io) (Apache-2.0; pyannote's metrics,
turned off), [Matplotlib](https://matplotlib.org) (PSF-based),
[scikit-learn](https://scikit-learn.org) and [SciPy](https://scipy.org)
(BSD-3-Clause),
[huggingface_hub](https://github.com/huggingface/huggingface_hub) (Apache-2.0),
[psutil](https://github.com/giampaolo/psutil) (BSD-3-Clause),
[platformdirs](https://github.com/tox-dev/platformdirs) (MIT) and
[cuss](https://github.com/CastleGreyscale/cuss) (MIT OR Apache-2.0). It
downloads these models on request (`wtf-ai models get`); none ships with WTF:

| Model | Licence | Used for |
|---|---|---|
| [google/siglip2-so400m-patch16-384](https://huggingface.co/google/siglip2-so400m-patch16-384) | Apache-2.0 | image search |
| [openai/whisper-large-v3-turbo](https://huggingface.co/openai/whisper-large-v3-turbo) | MIT | transcription |
| [BAAI/bge-m3](https://huggingface.co/BAAI/bge-m3) | MIT | searching what's said |
| [pyannote/speaker-diarization-community-1](https://huggingface.co/pyannote/speaker-diarization-community-1) | CC-BY-4.0 (pipeline by Hervé Bredin and pyannoteAI; speaker embedding from WeSpeaker; PLDA from BUT Speech@FIT) | speaker labels |

ffmpeg and ffprobe aren't bundled or linked: WTF and thumbd run whichever
copies they find (see the README), as separate programs.

Rust crate dependencies are listed in `Cargo.lock`; `cargo about` or
`cargo license` prints their licences.
