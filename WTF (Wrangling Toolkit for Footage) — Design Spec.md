# WTF (Wrangling Toolkit for Files) — Design Spec

Dec 4, 2026 · @Brad Walter

## Overview

WTF (Wrangling Toolkit for Files) is a Rust desktop app for browsing, inspecting and pulling media assets: sequence-aware, fast over the network, and built for a VFX workflow. It runs alongside Thunar rather than replacing it, and owns project and footage folders.

Tagline: *Where's The Footage?* WTF joins FUK and DAMMIT in the Castle Greyscale toolset. It's the first of the three with no AI in v1; semantic search arrives in Stage 2.

The asset server is a read-only library. The app browses it freely, never writes to it, and copies only what a project needs.

**Guiding principles**

- **Sequences are first-class.** `shot_010.####.exr` is one item with a frame range, not 1,200 files.
- **The UI never waits on the network.** Listing, metadata and thumbnails all stream in asynchronously.
- **The server is read-only and costs as little as possible.** Read headers rather than files, and do heavy work next to the data (see the asset server doc).
- **Workflow over completeness.** Skip anything Thunar already does well (mounts, the file chooser, general file work).

## Scope

Version 1 is a daily-driver browser for local projects and the server library. Anything Thunar already handles stays out.

| Area | v1 | Later | Out of scope |
| --- | --- | --- | --- |
| Browsing | Grid and list views, sequence grouping, async listing, tabs | Split view, saved searches | Mount management (all mounts live under `~`) |
| Inspection | Metadata panel, thumbnails | Hover-scrub, colorspace-aware previews (OCIO), semantic search (Stage 2) | Full playback (use RV, DJV or mpv) |
| Local file ops | Rename, move, delete to trash, sequence rename | Renumber or offset frames, batch rename |  |
| Server | Read-only browsing, pull to project | Frame-range pulls, checksum verification | Any write, move or delete on the server |
| Launching | Open with, using config-driven commands | Per-project app overrides |  |
| Desktop integration | Drag and drop out to apps |  | File chooser portal, desktop icons, gvfs |

## Storage model

Every path is classed as local or remote by its filesystem type, not by its location. Server shares are nested inside project folders, so the same tree mixes both.

- **How it's detected:** call `statfs` on the directory and check the filesystem magic (CIFS/SMB2, NFS). Cache the result per mount point, read from `/proc/self/mountinfo` at startup and refreshed when mounts change.
- **Remote means read-only.** Rename, move and delete are disabled in the UI and refused in the core. Pull to project replaces move.
- **Local means full access**, with file watching via inotify.
- **Remote paths are polled, not watched.** inotify can't see changes made by other machines. Refresh on folder entry, on a manual refresh, and on a slow poll (about 30 s) while a folder is open.
- **Defense in depth:** mount the shares read-only too (`ro` in fstab), so no app on the workstation can write to the library.

| Behavior | Local | Remote (server) |
| --- | --- | --- |
| Listing | Direct | Streamed in batches, cached per folder |
| Change detection | inotify | Poll and manual refresh |
| Thumbnails | Generated locally | Fetched from the server's thumbnail service; local generation only as a throttled fallback |
| Rename, move, delete | Yes | No |
| Copy out | Yes | Yes, via pull to project |

## Core features

### Sequence grouping

Files are grouped by filename alone, with no stat or file reads, so grouping works at network speed.

- **Pattern:** a trailing frame number before the extension: `name[._]?(\d+)\.ext`. Group by (prefix, padding, extension).
- **Display:** `shot_010.####.exr  [1001–1240]`, with gaps flagged: `missing: 1107, 1180–1182`.
- **Edge cases:** single-frame "sequences" display as plain files. Mixed padding (`1001` next to `10001`) is grouped by padding width. Versioned names (`v003`) aren't treated as frames, because only the last number before the extension counts.
- **Outputs:** the item carries the first, middle and last frame paths, the count and the gaps, plus pattern strings in each syntax apps expect (`####`, `%04d`, `$F4`).

### Metadata

Read from headers only, never pixel data.

| Type | Source | Fields |
| --- | --- | --- |
| EXR | `exr` crate, header only | Resolution, data window, channels, compression, pixel type, chromaticities |
| DPX, TIFF, PNG, JPG | Header parse (`image` crate or OIIO) | Resolution, bit depth, colorspace hints |
| Video (MOV, MXF, MP4) | `ffprobe` subprocess or `ffmpeg-next` | Codec, resolution, frame rate, duration, timecode |
| Camera RAW | `rawler` or `exiftool` subprocess | Camera, lens, ISO, dimensions |
| Sequences | Grouping + the first frame's header | Frame range, count, gaps, plus that frame's fields |

### Thumbnails

- Visible items first, then idle prefetch of adjacent rows.
- **Remote:** request from the server's thumbnail service first (a few KB over the network). Fall back to local generation with at most 2 concurrent jobs and a size cap; above the cap, show a "generate preview" button.
- **Local:** a rayon pool generates them directly.
- **Sequences** use the middle frame. Video uses a frame at 10% of duration.
- **EXR display:** a simple linear-to-sRGB transform with exposure clamping in v1. OCIO comes later.

### Local file operations

- Rename (inline edit), move (drag or cut/paste), and delete via the `trash` crate.
- **Sequence-aware:** renaming a sequence renames every frame atomically per file, with a rollback log if any rename fails.
- **Undo:** a session-level undo stack for rename and move. Delete undo is handled by restoring from the trash.

### Pull to project

The main remote operation: copy assets from the server into the current project.

- **Destination:** a per-project default (e.g. `<project>/footage/`), overridable per pull.
- **Queue:** one transfer at a time by default, with progress, pause, cancel, and resume (skip frames already copied and size-matched).
- **Manifest:** each pull is recorded in `<project>/.wtf/pulls.toml` with the source, destination, timestamp, frame range and size. Remote items already pulled get an "in project" badge.
- **Verification:** size check by default; optional xxHash checksum.

### Open with

- Apps come from two sources: the system's `.desktop` entries (`freedesktop-desktop-entry` crate) for everything installed, plus a user config for creative apps with sequence-aware argument templates.
- **Template tokens:** `{path}`, `{first}`, `{seq_hash}` (`####`), `{seq_printf}` (`%04d`), `{start}`, `{end}`, `{dir}`.
- A per-type default runs on double-click. Right-click lists every match.

## Architecture

A thin GUI over a Rust core crate. The core owns all state and schedules every disk and network job on background workers, so the UI never blocks.

&#91;embedded content: app architecture · GUI, core, 4 workers, storage\]

The GUI sends commands (open folder, rename, pull) and receives events (batch listed, thumbnail ready, transfer progress). Keeping the core GUI-agnostic lets you swap toolkits, and later share the core with FUK or a CLI.

**Crates**

| Job | Crate |
| --- | --- |
| GUI | `gtk4-rs` (relm4 on top) or `iced` / `libcosmic` |
| Async runtime and jobs | `tokio`, with `rayon` for CPU-bound thumbnailing |
| Directory walking | `tokio::fs`, `jwalk` for big trees |
| Sequence parsing | `regex`, or a hand-rolled parser |
| Images | `exr`, `image`, `fast_image_resize` |
| Video | `ffmpeg-next`, or an `ffprobe`/`ffmpeg` subprocess |
| Watching | `notify` (local only) |
| Trash | `trash` |
| Cache index | `rusqlite` |
| Config and manifest | `serde`, `toml` |
| Desktop entries | `freedesktop-desktop-entry` |
| Hashing | `xxhash-rust` |
| Thumbnail service client | `reqwest` |

**Job priorities.** The scheduler runs separate queues: listing first (what you're looking at), then metadata for visible items, thumbnails for visible items, prefetch, and transfers last. Entering a new folder cancels queued work for the old one.

**Cache.** `~/.cache/wtf/` holds `index.sqlite` (path, mtime, size, metadata JSON, thumbnail key) plus `thumbs/<hash[0..2]>/<hash>.jpg`, keyed by an xxHash of path + mtime + size. Cap it at a configurable size with LRU eviction.

**Config.** `~/.config/wtf/config.toml` holds per-project defaults, open-with entries, the thumbnail service URL, and throttle limits:

```toml
[server]
thumb_service = "http://10.10.10.1:8484"
local_fallback_jobs = 2
local_fallback_max_mb = 200

[[open_with]]
name = "Nuke"
types = ["exr", "dpx", "sequence"]
cmd = "nuke {seq_hash}"

[[open_with]]
name = "Blender"
types = ["blend"]
cmd = "blender {path}"

[[open_with]]
name = "mpv"
types = ["mov", "mp4", "mxf"]
cmd = "mpv {path}"
```

## Milestones

The first usable daily driver is milestone 4, roughly 3–6 weekends of part-time work. Each milestone ends with something you can run.

1. **Skeleton (1 weekend):** a window, async directory listing, a grid and list view, and sequence grouping with gap detection. Test it against the largest server folder you have.
2. **Inspection (1–2 weekends):** the metadata panel, local thumbnail generation, the SQLite cache, and local vs remote detection.
3. **Local ops and open with (1 weekend):** rename, move, trash, sequence rename, the config file, and app launching with templates.
4. **Pull to project (1–2 weekends):** the transfer queue, resume, the manifest, and "in project" badges.
5. **Server thumbnails:** client support for the thumbnail service (built per the asset server doc), with local generation as fallback.
6. **Polish:** hover-scrub, frame-range pulls, OCIO previews, and drag and drop out to Resolve, Blender and Nuke.

## Stage 2: Semantic search

Natural-language and find-similar search across the whole server library, e.g. "night exterior wet street" or "muzzle flash elements". It builds on wtfd's cached previews, so it adds no load on the library itself. This is the point where wtf-ai.io becomes an honest domain.

**How it works**

1. **Embed:** run an image-text model (OpenCLIP or SigLIP) over each item's 512 px preview from wtfd. Sequences use the middle frame; clips use the scrub-strip frames.
2. **Where it runs:** on the workstation GPU, not the server. The Opterons have no GPU, and the previews are only \~50 KB each, so a million items is about 50 GB to pull, roughly one overnight batch.
3. **Store:** vectors go into an index next to the wtfd cache, so every client shares them. At 512 dimensions in float16, a million items is about 1 GB.
4. **Query:** the text query is embedded on the fly and matched by nearest neighbors, then filtered by metadata (type, resolution, frame count).

**Features**

- Search bar: a text query across the library or the current folder.
- "Find similar" on right-click: image-to-image neighbors.
- Zero-shot auto-tags (interior/exterior, day/night, element types), stored as metadata for filtering.

**Candidate crates and tools**

| Job | Option |
| --- | --- |
| Inference | `ort` (ONNX Runtime with CUDA) or `candle` |
| Models | OpenCLIP ViT-L/14 or SigLIP, exported to ONNX |
| Vector index | `usearch`, `sqlite-vec`, or LanceDB |

**Ecosystem tie-in:** DAMMIT's audio library could use the same pattern with audio-text embeddings (CLAP), giving FUK, DAMMIT and WTF one shared search approach.

## Open questions

- [ ] GUI toolkit: gtk4-rs (most mature drag and drop) or iced/libcosmic (pure Rust)? Decide after a one-evening spike with each.
- [ ] Share protocol: SMB or NFS? This affects remote detection and throughput (see the asset server doc).
- [ ] Should the app become part of FUK later, or stay standalone with a shared core crate?
- [ ] Is OCIO needed in v1, or is a basic linear-to-sRGB view enough for thumbnails?
- [ ] Home: wtf.castlegreyscale.com for now, or wtf-ai.io once Stage 2 ships?
