# WTF — working notes for Claude

Wrangling Toolkit for Files. Desktop browser for media assets: sequence-aware,
fast over the network, read-only toward the asset server. Sibling of FUK
(`/home/brad/ai/fuk`) and DAMMIT (`/home/brad/ai/dammit`); the spec is
`WTF (Wrangling Toolkit for Footage) — Design Spec.md` (the project was renamed
Footage → Files to leave room for wider scope).

## Layout
- `crates/wtf-core/` — GUI-agnostic core.
  - Listing: `seq` (filename parsing, gaps, `####`/`%04d`/`$F4` patterns),
    `group` (incremental grouper; `needed`: how many files make a sequence,
    by prefix and padding; `set_by_hand`: the user's override, kept in the
    cache's `grouping` table by `Thumbnailer::set_grouping`), `item`
    (`Item`, `Sequence`, browser sort),
    `places` (sidebar places per platform: Home, `/` and GTK/Thunar
    bookmarks on Linux; drives on Windows).
  - Inspection (M2):
    - `meta`: header-only metadata. Hand parsers for EXR and DPX, the
      `image` crate for PNG/JPEG/TIFF..., ffprobe for video.
    - `thumbs`: decode routes, the colour view (`color`), `Cache` (JPEGs plus
      `index.sqlite`, LRU), and `Thumbnailer`.
    - `storage`: local vs server, from `/proc/self/mountinfo` on Linux and
      `GetDriveTypeW` / UNC paths on Windows. `Mount::server_path` turns
      an NFS path into its path on the server (`host:/export` + the rest).
    - `paths`: the cuss folder layout and `find_tool`, mirroring
      `cuss/paths.py`.
    - `config`: `config.toml`.
    - `tools`: runs ffmpeg/ffprobe with a timeout.
  - `ops` (M3): new folder, rename, move, copy, trash and the session undo
    stack (`Ops`), owned by the app. `copy_to` only works out where copies
    land (`free_name`: `_copy`, `_copy2` beside the original) and gives the
    job to `pull`; its undo waits for the job, then trashes what it made. A sequence `Target` is (dir, prefix, padding, ext);
    its frames are re-listed from disk when the operation runs. Every
    write checks `storage::classify`. Multi-file renames and moves check
    all destinations first and put back what was done if one fails.
    Cross-disk moves copy then delete. Trash via the `trash` crate; undo
    finds the files in the trash by real path and time, then restores them.
    The real-trash test is `#[ignore]`d: `cargo test -p wtf-core --
    --ignored trash`.
  - `launch` (M3): open with. `[[open_with]]` config entries (word split,
    then tokens) and, on Linux, `.desktop` entries matched by MIME type
    (hand parsers for desktop files, shared-mime-info `globs2` and
    `mimeapps.list`; read once per session). A sequence offers desktop apps
    on its first frame. `examples/openwith.rs` lists what a path gets.
  - `watch` (M3): the open folder's change detection. Local folders are
    watched (`notify`), and a burst becomes one `Event::Changed`. Shares
    are polled (`server.poll_secs`, 30 s): readdir names only, compared
    with the fingerprint the listing left.
  - `project` (M4): what a project is (`[project] markers`, default
    `01_projects` + `02_assets`, or a `.wtf/` folder), `find` (walks up,
    local only, never home or a root), routing by type (`[pull]`), where a
    target lands (`landing`: a sequence in its own folder, a folder as
    itself, a file in the base), and the manifest `.wtf/pulls.toml`
    (`Pulled`, appended as TOML text; `pulls` reads it back).
  - `pull` (M4): `Puller`, one job at a time per `Kind` (pulls, and pastes'
    copies, each with a worker thread); the app owns it and forwards each
    job change as the `pull` app event. A copy refuses anything at its
    destinations on its first run, and brings empty folders and folder links. Scan
    first: a destination file of the same size is skipped (that's resume),
    a different size fails the job (no overwrite). Copies go through
    `<name>.wtfpart` in 4 MiB chunks, keep the mtime, are checked by size
    (or xxh3, `verify = "xxhash"`) and then renamed. Pause = stop + requeue
    on resume. A destination on a share is refused. `examples/pull.rs`
    runs one pull and prints its rate (≈ 70 MB/s from the NFS share: the
    1 GbE link, not the copy loop).
  - `tasks` (transcodes and the like): `Tasker`, `[tasks] jobs` worker
    threads (2), its jobs forwarded as the `task` app event. A `Job` is
    one output (`Output::File`, or `Output::Frames`: a folder of
    `{prefix}%0{pad}d.{ext}`) and how to make it; `tasks::ffmpeg::plan`
    builds it from a target and a `Spec` (preset, codec, `Size`, as shown
    / as stored, `Place`: beside in a subfolder, the project's pull
    folder, or a folder). `CODECS` and `PRESETS` are tables in
    `tasks/ffmpeg.rs`; a preset is a purpose with a list of codecs, the
    first the default. `Run::Direct` is ffmpeg `Step`s run in turn
    (`-progress pipe:1` for frames; one per run of a gappy sequence for
    frames out, each with `-start_number`); `Run::Piped` is decoder
    `Segment`s (one per run, each frame written `hold` more times to fill
    the gap after it in a movie) → raw frames (`Pix::Display`:
    gbrpf32le through `color::Transform::display` here, `display_frame`,
    a band of rows per core; `Pix::Rgb16`: rgb48le/rgba64le as is) →
    one encoder ffmpeg. Piped is used for "as shown" on linear pictures
    (the `.cube` only covers 0..1 code values) and for a movie from a
    gappy sequence. Encoded inputs with a forced space go through the
    cube (`lut3d`, ffmpeg run in the cube's folder). RGB→YUV uses the
    Rec.709 matrix, and the tags are set with `setparams` (ffmpeg 9 takes
    them from the frames, not `-color_trc`): sRGB curve once through the
    view. Movies get `-timecode` (a sequence's first frame at its fps,
    non-drop, or the video's own). Output goes to `.<stem>.wtfpart.<ext>`
    (a folder for frames), renamed when done; frames piped from a gappy
    sequence come out 1..n and get their numbers back (`renumber`, last
    first). Removed on failure or cancel (kills the children). `unique`
    adds ` (2)` against disk and queued outputs; `writable` refuses share
    paths. NTSC rates go to ffmpeg as `24000/1001` (`rate_text`).
    A preset with `keep_name` (Proxies) names outputs `{base}.{ext}`,
    a sequence's `{prefix}[{first}-{last}].{ext}` (Resolve's own name for
    it, always .mov) starting at the frames' own timecode, else 0: what
    Resolve links by, see the notes at the top of `ffmpeg.rs`,
    and sets `Job.replace`: no ` (2)`, the finished file renames over an
    older one, and the commands skip a target whose output is
    `up_to_date` (newer than the file, or every frame). `targets_for`
    swaps folders in a selection for what's in them that the task takes,
    recursively (Grouper per folder, links not followed, hidden folders
    and the presets' and recipes' output folders skipped, at most `MOST`
    items).
    Burn-ins (`tasks::burn`, movies only): drawtext in JetBrains Mono
    (OFL, `include_bytes!` from `assets/fonts`, written to
    `<cache>/fonts/`). No text goes in the filtergraph: each slot's text
    is a file `<cache>/burn/<xxh3>.txt`, and ffmpeg runs in the cache
    folder (cubes are `luts/<name>` from there too), so the graph never
    needs escaping. Only drawtext's expansion applies (`\` and `%`
    escaped); `{frame}` / `{timecode}` are `%{eif:...}` sums on `n`. In a
    piped run they go on the encoder, where `n` counts the movie's frames,
    held ones too. `{shot}` / `{version}` come from `[tasks]
    shot_pattern` / `version_pattern` (regex). Tested by drawing through
    our files and through the literal text (`expansion=none`) and
    comparing pixels.
    Recipes (`tasks::recipe`): `[[task]]` entries (`config::Recipe`,
    every key optional so one bad entry doesn't sink the file; what's
    missing is said in the dialog's preview). Task id `recipe:<name>`;
    `ffmpeg::plan` and `targets_for` hand those to `recipe::plan`, which
    makes one `Run::Direct` step: args split into words like
    `[[open_with]]` (`launch::split_words`), `{input}` (whole word) →
    `Source`'s input options, `{out}` (whole word, required) → `OUT`,
    other tokens filled in, unknown ones kept (ffmpeg's `%{pts}`).
    `output` with `####`/`%0Nd` → `Output::Frames` in its folder. Gappy
    sequences refused; `{cube}` only with a forced, non-linear space
    (`luts/<name>`, cwd the cache), else cwd is the output's folder.
    `task_presets` lists them after the built-ins (`PresetDto.recipe`:
    args, output, types), read from config.toml on each right-click and
    Ctrl+T; App.jsx `takes` mirrors `recipe::takes` for the menu.
    `tools.oiiotool` is found (optional) for the EXR tasks to come.

  - `ai` (Stage 2): the AI backend's client. `wtf-ai` (Python, `ai/`,
    FastAPI, uv, torch pinned like FUK/DAMMIT, cuss pinned by git SHA)
    embeds, transcribes and searches; WTF does all media reading and hands
    it plain inputs. `Ai::ensure` starts it when local and `[ai] start`
    (`[ai] command`, else `backend_python()`: `WTF_AI_DIR`, `ai/` beside or
    above the exe, this checkout's `ai/.venv`), adding `--port`,
    `--parent-pid` (it stops itself when WTF is gone) and `--index-dir`;
    output to `<cache>/ai.log`, a failed start says its tail. A remote
    service is never started or stopped. `/health` carries `api`
    (`ai::API` must match). The app stops its child on `RunEvent::Exit`.
    Footer chip (`AiStatus.jsx`, `useAi`): none / off (click starts) /
    starting / ready / ready with models `loaded` (click frees the GPU).
    `/unload` (`wtf_ai/gate.py`): models go once nothing uses them, so wrap
    any new model work in `gate.use()`. `Ai::make_room` runs before each FUK
    job (`Fuk::with_room`); `Indexer::wait_for_gpu` holds index and
    transcribe items while `Fuk::busy()` (our job, or FUK's `/health`
    `gpu_busy`; a timeout counts as busy). FUK calls `/unload` itself
    (its `gpu_neighbours.py`). `ai::names::Names`: canonical paths for the index,
    `//host/export/path` for a share (mountinfo, then /etc/fstab for an
    automount that's down, then `[server.thumb_map]` to thumbd's host),
    else the local path (`/`-separated); `local()` maps a result back.
    `ai::search`: Index for search is a `Run::Work` job (`Output::None`,
    no part file / unique / writable; progress in "items"): walks with
    `ffmpeg::media_in` (50k cap; an unreadable subfolder is a failure in the
    list, not the job's end; `[ai] exclude` applied, see `ai::exclude`:
    below the picked folder only, as two regexes the backend shares), keys
    items (size:mtime; a sequence's
    count, range and middle frame's), asks `/items/check` in batches of
    256, sends preview-size JPEGs (base64) of the frames to
    `/items/frames`: a still 1, a video 1 per 4 s up to 12 (past 2 min 1
    per 10 s up to 60, `looks`), a sequence 1 per 96 frames up to 12, each
    with `t` = seconds or the sequence's frame
    number. A failed item fails the job with a count, and retry redoes
    only what's left. `/items/settle` then forgets what's gone from the
    folders walked (never excluded or transcribed items). `unindexed` is
    the same walk and check without the work. `search`/`similar` answer
    with `Counts` (total, excluded, looked, heard: nothing is left out
    unsaid) and hits whose `stack` is the hit they're a near-copy of
    (`search.py` `COPIES`; `useView` folds them), and turn hits back into
    local paths;
    the app's `ai_search` finds their items (`group::find_items`, by
    folder and `####` name) and shows them with `Core::open_list` (a
    listing of given items: no watch, same thumbnails/inspect), slots in
    score order. UI: a search object `{ search: { q | like, within } }`
    goes through `useListing.list` like a path (cwd gets `results`,
    `dir: null`, `source`), so history, refresh and thumbnails just work.
    Results are read-only and unsorted (`useView` `ranked`), double-click
    opens the large view at `t` (`Viewer` `at`). The backend
    (`ai/wtf_ai`): `index.py` (SQLite: items + frames with fp16 vector
    blobs, no shard files), `search.py` (exact, chunked fp32 matmul, an
    item scores its best frame), `embed.py` (SigLIP 2 in fp16 on CUDA;
    a query averages the words and "This is a photo of {}."). Run the
    real thing with `cargo test -p wtf-core -- --ignored real_search`.
    `ai::transcribe`: Transcribe is a `Run::Work` job like indexing
    (`ffmpeg::sound_in`: videos and sound, no sequences); per item, ffmpeg
    makes a 16 kHz mono s16 WAV in `<cache>/ai-sound` (`Indexer.scratch`;
    killed on cancel; a video whose meta has no audio is skipped as
    silent), POSTed raw to `/transcribe` (`Ai::post_wav`, 4 h timeout) and
    deleted. Subtitles is a preset (`PresetDto::subtitles`, id
    `subtitles`, codecs srt/vtt/txt, `SpecDto.language`/`speakers`) whose
    jobs are `Run::Work` with `Output::File`: the work transcribes if
    `/transcripts/check` says so, POSTs `/transcript/render` and writes to
    `Progress::part()`, so unique names, `.wtfpart` and never-on-a-share
    hold as for ffmpeg jobs. `task_preview`/`task_run` branch on
    `spec.is_subtitles()`. The app's `ai_transcript` (starts the backend)
    and `ai_speaker`; UI `Transcript.jsx` (`useTranscript(item, mode)`:
    'auto' when the backend is ready, 'ask' when off, so pressing Space
    on a video never starts Python by itself). Backend: `transcribe.py`
    (Whisper large-v3-turbo through the transformers pipeline with word
    times; pyannote community-1 `exclusive_speaker_diarization`; words to
    lines: speaker change, 1 s pause, 84 chars, 7 s, sentence end;
    srt/vtt/txt rendering), tables `transcripts`/`lines`/`speakers`
    (names survive a re-transcribe). pyannote.audio 4 needs numpy 2
    (FUK/DAMMIT stay on 1.x; only the uv cache is shared) and phones home
    unless `PYANNOTE_METRICS_ENABLED=false`, set in `wtf_ai/__init__.py`.
    Real run: `cargo test -p wtf-core -- --ignored real_transcribe`.
    Searching what's said (`said.py`): `/search` fuses three rankings of
    items by RRF (k=60, as DAMMIT): pictures (SigLIP), words (FTS5
    `lines_fts`, external content on `lines` kept by triggers; quoted
    prefix terms, stopwords dropped, plurals trimmed; all words, then any
    word after) and meaning (bge-m3 `sentences.py`, CLS, a vector per line
    embedded with one line either side, in `line_vecs`; a line counts at
    cosine >= 0.45 and within 0.1 of the query's best: bge-m3's cosines
    are bunched). Filters (`under`, `kinds`) apply before each ranking's
    cut. `look` = all | seen | said (the search field's pill). Lines are
    embedded after `/transcribe` and caught up on search. Scores are fused
    ranks, so only order means anything. A hit found in speech carries
    `line` {start, end, text, speaker}; `t` = its start. bge-m3 ships only
    pytorch_model.bin: `model.safetensors` is written beside it on first
    load. Tests get a fake bge-m3 (`tests/conftest.py`).
  - `fuk`: FUK's post-processing from Tasks (contract: cuss
    `docs/postprocess-api.md`). `Fuk` (ureq; base `127.0.0.1` +
    `paths::app_port("fuk", 8000)` from cuss.toml, read each probe; never
    started here): `state()` = `/health` (`app` "fuk", or absent for an
    older FUK) + `/api/postprocess/capabilities`, cached 10 s (the menu
    asks on every right-click). Presets `PresetDto::fuk_hdr`/`fuk_upres`
    (ids `fuk-hdr`/`fuk-upres`; `PresetDto.fuk` = task, `off` reason,
    models, scales; HDR's codecs are the EXR colour spaces, Upres's
    mp4/png); `SpecDto.model`/`scale`/`high_quality`; `task_presets` is
    async now. `hdr_job`/`upres_job` are `Run::Work` (unit "percent"):
    POST `/api/task/start` (`hdr_video`/`upscale_video`), poll
    `/api/status/{id}` every second (FUK's 0–1 → 0–100), POST
    `/api/cancel/{id}` on cancel; a `turn` mutex sends FUK one job at a
    time. Results are hard-linked, else copied, into `Progress::part()`
    (frames renumbered `{name}.####.ext` from `[tasks] start_frame`); the
    HLG master is placed beside, `unique` on its own. 409 = FUK's GPU is
    busy; its `detail` says with what. Folders expand through
    `ffmpeg::kept_in(hdr_takes/upres_takes)`. Needs FUK with
    `GenerationStatus.result` (FUK #21); an older one fails with "update
    FUK".
  - `service` (M5): the thumbd client (ureq, plain HTTP, no connection
    reuse: tiny_http doesn't set TCP_NODELAY, and a reused connection
    waited 40 ms per answer). `Fetch::{Got, Failed, Here}`: `Failed` is
    final (thumbd couldn't decode it either); `Here` means make it locally
    (unmapped, 403/404/409/5xx, or unreachable; unreachable rests the
    service for 30 s). Only mounts from `thumb_service`'s host are sent;
    `[server.thumb_map]` overrides. `Thumbnailer` tries cache → thumbd →
    local; `without_decoding` is cache → thumbd only, for files too big to
    read over a share (the engine's size gate). The engine lifts the
    two-at-a-time share limit while thumbd answers, and POSTs the prefetch
    list to `/enqueue`. `examples/service.rs` asks thumbd about files.
  - `view` (M6): the large view's queue, apart from the grid's. Latest
    wins: a request that isn't `ahead` drops everything still waiting
    (they answer `SUPERSEDED`), so a scrub only makes where it stops;
    `ahead` ones (next frames, neighbour items) queue behind, capped.
    `ThumbSize::Large` (2560 px JPEG) and `Full` (never scaled, PNG, in
    `Thumbnailer.full`, a separate `Cache` at `<cache>/full`, `full_mb`);
    a video frame is keyed by its `at` (ms). `Core::view` returns a
    Receiver; `Core::close` stops it (the sqlite lock on Windows).
  - Hover-scrub (M6) uses `view` too: a second `Viewer` (`Core::scrub`)
    whose requests name their clip (`request_in`), so a request that
    isn't `ahead` keeps the waiting `ahead` frames of the same clip (the
    rest of its strip) and drops everyone else's. `view::sample(first,
    last, k, n)` is the frame in the middle of the k-th of n shares
    (never the last frame: a video's length estimate can overshoot).
    `scrub_frame` answers from `Thumbnailer::cached` before queueing.
  - `play` (M6): playback, the large view's RAM cache. One clip open
    (`Player::open` → session id); frames fill outward from the head in
    the play direction, wrapping, until `[cache] ram_mb` (0 = a quarter of
    RAM); past that, frames farthest ahead make room (a rolling window).
    Other clips' frames stay until their room is needed. A video: one
    ffmpeg streaming MJPEG (`image2pipe`, split by `read_jpeg`, BT.601
    full range, yuvj444p) from `seek_time(n)` = a quarter frame before
    frame n (ffmpeg keeps the first frame at or after the seek: a
    mid-frame seek gave n+1, which the M6 viewer did until this); a jump
    > 2 s ahead restarts it, backwards reads 2 s chunks. A sequence:
    workers through `Thumbnailer::frame_bytes` (disk cache or thumbd,
    nothing stored). `Player::frame` waits for a frame (non-ahead moves
    the head and makes it urgent).
  - `engine`: `Core`. Commands in, `Event` out. It owns the listing
    runtime thread plus the inspection pool (worker threads behind a
    priority queue: inspect > visible > prefetch), and the open folder's
    `watch`, started before its listing.
  - `examples/scan.rs` (M1) and `examples/thumbs.rs` (M2) are the
    acceptance tools.
- `crates/wtf-app/` — the `wtf` binary: Tauri 2 shell.
  - `main.rs`: the commands `start_dir`, `places`, `open_dir`,
    `want_thumbs`, `inspect`, `resolve_path`, the file operations
    `new_folder`, `rename`, `move_items`, `trash_items`, `undo`,
    `undo_label`, the clipboard: `clip_set` (targets, cut), `clip_peek`,
    `paste` (dest), and open with:
    `open_with_list`, `open_with`, `open_item` (double-click), and pulls:
    `project_for`, `project_at`, `pull_preview`, `pull`, `pull_jobs`,
    `pull_control`, `pulled`, `view_frame` (the large view: a
    target, a sequence frame or a video `at`, large|full, `ahead`),
    `scrub_frame` (hover-scrub: sample k of n, grid|preview, `ahead`;
    answers `{ file, frame }`), `drag_out` (targets + a thumb source),
    `nuke_reads` (targets with a sequence's first/last; answers
    `{ text, count, skipped }`), tasks: `task_presets`, `task_preview`
    (targets + spec → `[{ name, output, error, skip, replaces }]`),
    `task_run` (→ `[queued, errors, skipped]`), `task_jobs`,
    `task_control` (cancel / retry / clear),
    `colour_spaces` and `colour_set` (target, space name or null; the UI
    then lists the folder again so every picture is remade), sound:
    `audio_play` (target, at seconds), `audio_stop`, `audio_clock`,
    `audio_volume`, and playback: `play_open`, `play_steer`, `play_cached`, `play_why`,
    `play_close`, with frames served from RAM by the `wtfframe://`
    protocol (`dto::frame_response`; `http://wtfframe.localhost` on
    Windows). The UI loads frames as images, not `fetch`: wry registers
    custom schemes as secure but not CORS-enabled on WebKitGTK; a failed
    load asks `play_why`. The
    blocking ones run with `spawn_blocking`; open with re-reads
    config.toml each call. It forwards
    core events to the current listing's Channel, and scopes the asset
    protocol to the cache folder.
  - `clip.rs`: files on the system clipboard, both ways. Linux offers
    `x-special/gnome-copied-files`, `text/uri-list`, KDE's cut flag and
    text through GTK; Windows `CF_HDROP` + `Preferred DropEffect`. What WTF
    copied comes back as its own targets (sequences) only while the
    clipboard still holds exactly those files. Checked with the real app on
    Xvfb against a GTK process; not yet on Wayland or Windows.
  - `dto.rs`: what crosses IPC. Display strings, including the metadata
    fact rows, are computed here, with the contract test. `tauri.conf.json`,
  `capabilities/`, `icons/` (generated from `assets/wtf_mark_1024.png` with
  `bun run tauri icon`).
- `crates/thumbd/` (M5) — the server: `serve` (tiny_http; `GET /thumb`
  with `size=grid|preview|large|full` and `at=`, `/meta`, `/health`,
  `POST /enqueue` (never `full`); full frames in `cache_dir/full`,
  `full_cache_gb`) and `scan` (nightly: grid thumbnail
  + metadata per item, same grouper so the same middle frame; previews on
  demand). Reuses wtf-core's `Thumbnailer` and `Cache` (`open_with` for a
  bigger metadata table). `config::allowed` canonicalises every path and
  refuses anything outside `roots` (403), so symlinks and `..` can't leave
  them. `deploy/thumbd/`: `build.sh` (static musl binary via Docker
  `rust:1.93-alpine`), example `thumbd.toml`, systemd units, `INSTALL.md`.
- `ui/` — React 18 + Vite, bun. `api.js` (IPC; `mock.js` stands in outside
  Tauri, dev server only; it draws fake thumbnails, and `/mnt/server/...`
  acts as a share; `~/shows/demo` is a project and pulls into it are
  simulated, ~4 s each; `window.mockChange(name)` fakes a file appearing),
  `useListing.js` (slots, throttled re-sort, hidden filter, per-slot
  thumbs/previews/metas, refresh in place, `hold` while renaming),
  `selection.js` (the multi-selection: picked slots, focus, anchor),
  `components/` (Header, Sidebar, `Tabs`, Grid, ListView, Detail, Footer, Toasts,
  `ContextMenu`, `RenameField`, `Transfers` with `usePulls`, `PullDialog`,
  `Viewer`: the large view, keyed by item path, driven by the selection).
  Tabs are the UI's alone: the core still has one open listing. `App.jsx`
  `stash`es the active tab (`useListing`'s `snapshot`, selection, history,
  filter, scroll) and `show`s another through `restore`, which puts the
  snapshot up and relists in place. `going` marks a folder still opening, so
  a tab left before it arrived goes there when next shown.
  The Viewer's keys are a window capture listener that stops what it
  handles, so the grid and App shortcuts don't also see them. Its Input
  picker bumps a `look` counter: the play session reopens at the head
  (only one opened for the current look is `live`), `shown` pictures
  carry their look, and the old picture stays up until the new one lands.
  `styles/` (`variables.css` tokens, `cuss/base.css`, `app.css`). The
  current project lives in `App.jsx`, kept in `localStorage` (`wtf.project`).
- `web/` — the static landing site for wtf-ai.io, built from fuk-ai.io and
  dammit-ai.io (`../fuk/web`, `../dammit/web`); see `web/README.md`.

## Run / test
- `cd ui && bun install`, then `bun run tauri dev` (the CLI runs from the repo
  root via the script; it starts Vite on 127.0.0.1:1420 itself).
- `bun run tauri build --no-bundle` → `target/release/wtf [folder]`.
- `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` (CI runs both),
  `cargo fmt --all` (max width 110), `cd ui && bun run build`.
- `bun run dev` alone + a browser = the UI against mock.js (Playwright
  screenshots work this way; there's no headless display for the real app).
- `cargo run --release -p wtf-core --example scan -- <dir> [--items]` — list +
  group through the real engine and print timing. 150k frames ≈ 0.08 s locally.
- `cargo run --release -p wtf-core --example thumbs -- <dir> [--preview] [--force]`
  — thumbnail a folder through the real engine and cache.
  - Local: 25 ProRes/H.264 files ≈ 2.2 s.
  - NFS: a 63 MB EXR ≈ 1.6 s.
  - A second run is all cache hits (≈ 0 s).
  - Set `WTF_CACHE_DIR` to keep test runs out of the real cache.
- thumbd without the server: a local `thumbd serve --config <scratch>.toml`
  with `bind = "127.0.0.1:18484"` and a root on the NFS mount, then WTF's
  side with `WTF_CONFIG_DIR` pointing at a config.toml that has
  `thumb_service = "http://127.0.0.1:18484"` and an identity
  `[server.thumb_map]` for that root (`examples/thumbs` runs the engine).
- Port 1420 is often taken by Brad's own `tauri dev`. For screenshots, run
  `bunx vite --port 1421` in the worktree instead.

## Conventions
- Comments explain *why* (measured numbers, toolkit quirks), like FUK/DAMMIT.
- Core never depends on Tauri or any GUI. It uses serde only for its own
  files (config, cached metadata); the IPC shapes live in `dto.rs`. The app
  sends commands and receives events. A listing's events, and the
  thumbnails and metadata asked for while it's open, go only to the Channel
  its `open_dir` passed in. The Rust side drops events for a superseded
  request, and the pool drops queued work when a folder is opened.
- Metadata reads headers only, never pixels.
- Thumbnails:
  - The colour view is applied in `thumbs.rs` (`ffmpeg_linear`, through
    `color::Transform`; ffmpeg 9 dropped `-apply_trc`). Floats go through
    `zscale`, not `scale`: ffmpeg 9.1's swscale clamps float pixels to 0..1
    (even scaling gbrapf32 to itself), which flattened every highlight.
    `Tools::has_zscale` asks once; without it, the old clamped path.
  - `color` (M6, OCIO): `Space` (input colour spaces), `View` (ACES 1.0
    SDR default, ACES 2.0 SDR, Un-tone-mapped), `Look` (view + untagged
    default, `[color]`, read at start). Input → ACEScg (matrices from
    OCIO) → ACEScct → a 65^3 table baked from OCIO's built-in configs by
    `tools/color/bake.py` (`color/*.lut`, `color/generated.rs`: matrices
    and reference colours; commit its output, never edit it). `detect`:
    `fuk/colorSpace` (FUK writes what the pixels are: Linear, sRGB,
    ACEScg...), then `colorSpace`/`oiio:ColorSpace`, then chromaticities.
    The look's tag is in the cache key of scene-linear pictures, and of
    anything with a space set; it goes to thumbd as `look=`; thumbd echoes
    it in `X-WTF-Look`, and an answer without the echo (an older thumbd,
    or a 400 from a thumbd that can't read a 3-part tag) is made locally
    instead. `META_VERSION` 2 (ExrPart gained `color_space`).
  - Input spaces set by hand (`Look::forced`, tag
    `<view>+<untagged>+<forced>`): `Thumbnailer::set_colour` keeps them in
    the cache's `index.sqlite` (`colour` table) and memory, keyed by file
    or by a sequence's `dir/prefix####.ext` (`Target::colour_key`);
    `colour(frame)` tries the path, then its pattern. `look_for(src)` is
    the look `frame`, `cached`, `frame_bytes` use. Display-referred routes
    go through the view: `image` crate files in process
    (`decode_image_through`), ffmpeg ones by `lut3d` and a 33^3 `.cube`
    (`Transform::cube`, written once a run to `<cache>/luts/`, named
    relative to ffmpeg's working folder so no path escaping). 33 not 65:
    65 adds ~160 ms of ffmpeg parsing per picture. The scale before a
    cube needs `accurate_rnd`: swscale's quick path into rgb48 is a level
    or two low, which a log curve makes ~5. Playback (`play::Decoder`)
    adds the same lut3d; `Clip::key` includes the look tag, so a change
    is a new clip in the RAM cache. The bake (`tools/color/bake.py`)
    splits each encoded space into a curve (`color/curves.bin`, 4097
    samples over -0.125..1.125, extrapolated) and a matrix to ACEScg, and
    checks the split against OCIO.
  - DPX and video are shown as stored, unless a space is set.
  - Audio files (`Route::Audio`): a waveform (ffmpeg `showwavespic`, peak,
    sqrt scale, 16:9) over the well's grey. Never fetched from thumbd
    (`lookup_or_fetch` skips it) and thumbd's scan skips them: a thumbd
    from before audio would answer 422 and the item would show failed.
- Sound (`wtf-app/src/audio.rs`, not wtf-core: thumbd builds static with
  no ALSA): cpal on the default output, ffmpeg decoding `-ss at` to f32le
  at the device's rate and channels into an rtrb ring; the callback counts
  frames played, which is `audio_clock`. One sound at a time, on its own
  thread (cpal streams aren't Send everywhere). The Viewer plays sound at
  1x forward only and then times pictures by the clock (polled every
  50 ms, re-anchoring when it advances; waits up to 600 ms for it to
  start, and carries on by the wall clock past its end). An audio file's
  timeline is in 1/100 s (`AUDIO_FPS`), arrows step 1 s. Volume and mute
  live in localStorage (`wtf.volume`); the slider is squared to gain.
  ALSA's null device consumes instantly, so it can't test timing.
  - Sequences are drawn from the middle frame on disk; metadata comes from
    the first frame.
- The UI may only load images from the cache folder: that's all the asset
  protocol scope allows.
- Grouping is filename-only: no stat, no reads (only symlinks get one stat).
  Hidden = dot name, or on Windows the hidden/system attribute, which
  comes with the directory listing.
- Look: the CUSS utility look. Token names/values as FUK's and DAMMIT's
  `variables.css`, orange accent (DAMMIT teal, FUK purple); neutral zero-chroma
  grays so chrome doesn't tint images; image wells (`--color-image-well`) dark
  gray, not black. `ui/src/styles/cuss/base.css` is a copy of the cuss repo's
  `cuss/ui/base.css` and must stay identical.

## Invariants (don't break these)
- Grouper slots are append-only and equal positions in `useListing`'s
  `items` array: `Batch.start == items.length`; updated slots replace in place.
- The selection is slots, not paths: a sequence's name and first-frame path
  can change while it streams in (a lower frame arrives later); its slot
  can't. `sel = { picked, focus, anchor }`; `focus` is what the detail
  panel and arrows use.
- After an operation the UI refreshes at once and selects the outcome's
  `select` names in the first listing that has them (`pendingSelect`).
  Drag-to-move uses pointer events and `data-drop` (folder paths), not
  HTML drag and drop.
- A refresh (a `changed` event, F5) is a new listing with new slots. The old
  items stay on screen until it's done, then `useListing` swaps everything
  at once and remaps slot-keyed state by (kind, name). Carried thumbnails
  and metadata are marked `stale`: shown, but asked for again. The new req
  goes live (`setCwd`) only at the swap, so no thumbnail is requested under
  the new req with old slots. One listing at a time; changes during one
  queue one more.
- Sequence key = (prefix, padding width, ext). Only the last digit run before
  the extension is a frame; `v003`-style versions (a `v` not inside a word)
  are not frames. The grouper holds possible frames back until there are
  `needed` of them; `finish()` releases the rest as plain files, so every
  listing must end with it (slots stay append-only either way).
- Server shares are read-only to WTF. `storage::classify` decides it
  (`Opened.storage` / `Event::Listing`), and every write path (M3 file
  operations) must check it. An untriggered autofs mount counts as remote.

## Milestones (spec)
- M1 skeleton ✔: window, async listing, grid + list, sequence grouping +
  gaps.
- UI moved from GTK4/relm4 to Tauri + React ✔ (CUSS decision, before M2).
- M2 ✔: metadata panel, local thumbnails, SQLite cache, local vs remote
  detection.
  - Deferred with Brad: camera RAW previews (later).
- Windows build + CI ✔ (PR #5): `.github/workflows/ci.yml`.
  - Runs clippy `-D warnings` and tests on Linux and Windows at the MSRV,
    plus fmt on Linux. Linux has ffmpeg, so the thumbnail route tests run
    there; on Windows they skip.
  - The Windows job uploads the NSIS installer (`wtf-windows-nsis`).
  - The listing reads Windows hidden/system attributes. They come free with
    FindNextFileW, so the no-stat rule holds.
  - Still unverified on Windows, because there is no display or Windows
    machine. Check by hand when one is available:
    - the window opens, and thumbnails load through the asset protocol
      (`http://asset.localhost`);
    - a mapped drive and a `\\server\share` path show as server and
      read-only;
    - ffmpeg is found in `%LOCALAPPDATA%\cuss\bin` after a FUK or DAMMIT
      install, with no console flashes;
    - a drive root hides `$RECYCLE.BIN` and `System Volume Information`;
    - `start_dir` works from an argument, and drives show in the sidebar.
- M3 ✔ (local ops + open with), merged in parts:
  - Auto-refresh ✔ (branch `m3-watch`): `watch`, `Event::Changed`, the
    `changed` UI event, refresh in place.
  - File operations ✔ (branch `m3-ops`, on top of `m3-watch`): `ops`,
    multi-select, F2 rename, cut/paste, drag to a folder, trash, undo,
    right-click menu.
  - Open with ✔ (branch `m3-open`, on top of `m3-ops`): `launch`,
    `open_with_list` / `open_with` / `open_item`, "Open in …" plus an
    "Open with" submenu (`ContextMenu` panels nest).
  - Windows lists configured apps only (no registry "Open with" yet).
- M4 ✔ (pull to project, PR #10). Decided with Brad:
  - Project = auto + pin: browsing inside one makes it current, it stays
    while browsing the server, "Set as project" pins any local folder.
  - Destination by type (`[pull]`), overridable per pull ("Pull to…").
  - A sequence lands in its own folder: `<dest>/plate/plate.####.exr`.
  - Badges: `pulled` returns the manifest's sources; the UI matches them
    against `sourceOf(item)` (a sequence's `####` path).
  - Not yet: frame-range pulls (M6), parallel transfers.
- M5 (server thumbnails), branch `m5-thumbd`. Decided with Brad:
  - Build thumbd too (it didn't exist), in this repo, reusing wtf-core.
  - Allow-listed roots only: no login on the LAN, so private exports
    (`docs/secure`, `media/work-samples`) stay out.
  - Brad installs it (`deploy/thumbd/INSTALL.md`); never deploy over SSH.
  - API: thumbs, meta, enqueue, nightly scan. Listing stays over NFS (no
    `/dir`).
  - The real server: 192.168.4.24, gigabit, exports under `/mnt/raid`
    mounted under `~` (not the doc's 10.10.10.1 and `/srv/assets`).
  - Merged (PRs #11, #12); Brad installed it on the server.
- M6 (polish), one PR per part, in this order: large view, hover-scrub,
  drag-out to apps, OCIO. Large view decided with Brad:
  - Quick Look–like, inside the window (over `.wtf-body`), Space toggles,
    Esc closes, Up/Down = item, Left/Right = frame (item on a still).
  - Fit from Large (2.5K), Full only when zoomed past what Large holds.
  - Sequences and video: step + scrub bar with gaps marked, no playback.
  - An older thumbd answers 400 to large/full: WTF decodes locally.
- M6 frame-range pulls: dropped (Brad: you want the whole sequence;
  trimming would muddy the waters). Don't add range pulls or handles.
- M6 drag-out (Brad): the in-window pointer drag hands over to a system
  drag once the pointer leaves the window (`dragOut` in App.jsx →
  `drag_out` → `dragout.rs`, the `drag` crate: GTK on Linux, OLE on
  Windows, on the main thread). A sequence carries every frame
  (`Target::files`); always a copy, so it starts on read-only shares
  too (dropping onto folders there stays off). The icon is the first
  item's cached grid thumbnail, never a decode. Tried by Brad on Linux
  (Hyprland): Resolve works; Blender takes an mp4, an EXR sequence lands
  as one image (Offset = first frame − 1, or the VSE); Natron doesn't;
  Artcraft apps take no drags from anywhere. Nuke (17.1, Qt on xcb, so
  XWayland) takes no drops from Wayland apps at all, Thunar's included:
  not ours to fix. Instead "Copy for Nuke" (`nuke_reads`, core `nuke`)
  copies Read nodes as script text for Ctrl+V in the Node Graph: a
  sequence's `####` path with its listed range, a video 1..=frames from
  its metadata (none when unknown: Nuke works it out), a deep EXR a
  DeepRead, paths quoted for Tcl, nodes 110 apart. Checked by pasting
  into Nuke in terminal mode (`nuke.nodePaste`): ranges, formats and
  pixels come through. The `drag` crate's GTK side can't offer
  text/plain, so dragging the text instead would need our own GTK drag
  source.
- Stage 2 (Brad, 2026-12-25): semantic search with transcription folded
  in (speaker labels, search what's said, transcript in the large view,
  subtitle files out). A Python backend like DAMMIT's, index local to the
  workstation but designed to be shared later on bigger setups (canonical
  paths, self-contained index folder, configurable URL). On demand, from
  selections and folders, through the Tasks queue. Models checked for
  commercial use: SigLIP 2 (Apache-2.0), Whisper large-v3-turbo (MIT),
  bge-m3 (MIT), pyannote community-1 (CC-BY-4.0, gated). PRs: backend +
  plumbing; image search + find similar; transcription + transcript panel
  + subtitles; search what's said.
- FUK bridge (Brad, 2026-12-25): AI post-processing (SDR → HDR, upres)
  stays in FUK, not cuss (cuss is plumbing; the apps' torch/numpy stacks
  have split). WTF runs it through FUK's task API; cuss holds the written
  contract. WTF never starts FUK; outputs land as WTF's own tasks do.
- Tasks (Brad, 2026-12-25): first release is transcode presets +
  sequence ↔ movie, proxies (Resolve-style `Proxy/`), burn-ins +
  watermark, baking the view as an option on all, and user `[[task]]`
  ffmpeg templates; one PR each in that order, the core first (with
  Review H.264 and ProRes 422 HQ). Default output is a subfolder beside
  the source, the project or a named folder from a share. oiiotool is
  optional (EXR re-compression, layers, colour conversion: second wave,
  greyed out without it). QC and audio extras are second wave. Say
  "ProRes (ffmpeg)": prores_ks isn't Apple-licensed. Fonts shipped for
  burn-ins must be OFL.
- M6 sound (Brad): waveforms for audio files (grid and large view, with
  a playhead), sound at 1x forward only, mute (M) + slider remembered,
  only in the large view.
- M6 OCIO (Brad): ACES 1.0 SDR by default; an EXR naming no colour
  space is Linear Rec.709; the view applies everywhere; videos stay as
  stored, unless the large view's Input picker sets a space for the item
  (scene-linear, encoded, camera logs; videos included; kept until set
  back to Auto). AgX (Blender's view) isn't in OCIO's ACES
  configs: check its licence before adding it (commercial use).
- M6 hover-scrub (Brad): 20 fixed samples per clip (not every frame),
  at grid size in cells and preview size in the detail panel, made only
  on hover (no background pre-making), on mouse move (no modifier key);
  disk-cached. Not in list view. Only once the cell has a poster, so the
  share size gate still holds. UI: `ui/src/scrub.js` (`useScrub`).
- M6 playback (Brad, after trying the viewer): own RAM cache (not the
  webview's `<video>`: no ProRes/EXR, not frame-accurate), silent first,
  K/J/L (Space still closes), budget a quarter of RAM by default.
