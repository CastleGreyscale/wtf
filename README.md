# WTF — Wrangling Toolkit for Files

[![ci](https://github.com/CastleGreyscale/wtf/actions/workflows/ci.yml/badge.svg)](https://github.com/CastleGreyscale/wtf/actions/workflows/ci.yml)

*Where's The Footage?* A sequence-aware media browser for VFX work: a Rust core
with a Tauri + React UI, the same stack as the rest of CUSS. It runs alongside Thunar: browse projects and the read-only asset
server, see `shot_010.####.exr [1001–1240]` as one item with its gaps, and
pull what a project needs.

Part of the Castle Greyscale toolset with FUK and DAMMIT.

## Status

- **Milestone 1 (skeleton):** async streamed listing, grid and list views,
  sequence grouping with gap detection, places sidebar (shares Thunar's GTK
  bookmarks; drives on Windows), and copyable `####` / `%04d` / `$F4`
  patterns. On Windows, hidden and system files hide like dot files.
  - Numbered files show as a sequence when there are enough of them: 2 with
    a dot and four digits or more (`plate.1001.exr`), 20 with one or two
    digits (`ref_1.png`), otherwise 8. When that's wrong, right-click →
    **Separate into files** or **Group as sequence**. WTF remembers it, on
    this machine, and changes nothing on disk.
- **Milestone 2 (inspection):**
  - Thumbnails, made locally, on-screen items first: EXR (any compression,
    layered files included, shown through an OCIO view: see M6), DPX, PNG, JPEG,
    TIFF and video.
  - A metadata panel read from file headers only: EXR channels and layers,
    compression, data window, primaries, timecode; DPX transfer and
    colorimetry; codec, frame rate and timecode for video.
  - A cache of both that survives restarts.
  - Server shares (NFS, SMB, sshfs; also when mounted inside your home
    folder) are detected and marked read-only. Thumbnails there are made
    more gently, and files over 200 MB wait for a click.
  - Camera RAW previews are still to come.
- **Milestone 3 (local operations):**
  - The open folder refreshes itself when it changes: local folders at once
    (they're watched); server shares are re-read every 30 s, names only,
    and the NFS client's own folder cache (`acdirmax`, 60 s by default) can
    add to that. The selection and scroll position stay put.
  - New folder (the header's button, or right-click on empty space), rename
    (F2, in place), copy and paste, move (cut and paste, or drag onto a
    folder or a sidebar place) and move to the trash (Delete), for several
    items at once (Ctrl/Shift+click). A sequence counts as one item: renaming
    `plate.####.exr` renames every frame, and a failure part way puts back
    the frames already done. Ctrl+Z undoes renames and moves, brings
    trashed files back from the trash, moves a pasted copy to the trash and
    removes a new folder that's still empty.
  - Cut and copied files are on the system's clipboard: paste them in your
    file manager, or its files here. Copies run in the footer's transfers,
    with pause and cancel, beside any pulls. Pasted in the same folder, a
    copy gets a new name (`ref_copy.mov`, `plate_copy.####.exr`); anywhere
    else, nothing already there is replaced.
  - Never on a server share: those stay read-only. Copying from one works.
  - Open with: apps from `config.toml` (below) with sequence-aware
    commands, plus, on Linux, the desktop's installed apps for the type
    (your default first). Double-click uses a configured `default`, else
    the desktop's default app; a sequence opens in its first configured app.
- **Milestone 4 (pull to project):**
  - The project is the folder pulls go into: one holding `01_projects` and
    `02_assets` (or a `.wtf` folder). Browsing inside one makes it current,
    and it stays current while you browse the server; right-click a folder
    and choose "Set as project" to pick another. The header shows it.
  - Right-click → "Pull to *project*" (Ctrl+P) copies the selection in, by
    type: stills and image sequences to `02_assets/02_images`, audio to
    `02_assets/03_audio`, video and everything else to `02_assets/06_stock`.
    A sequence gets a folder of its own (`plate/plate.####.exr`); a folder
    is copied as itself. "Pull to…" picks another folder for one pull.
  - Transfers run one at a time, from the footer button: progress, pause,
    resume and cancel. Pulling again skips files already there at the
    right size, so a stopped pull picks up where it left off; a file
    there with a different size stops the pull rather than being
    overwritten. Each copy is checked by size (or by xxHash, see below)
    before it gets its real name.
  - Each finished pull is recorded in `<project>/.wtf/pulls.toml`
    (source, destination, time, frame range, files, size), and items
    already pulled show a green check.
- **Milestone 5 (server thumbnails):**
  - thumbd, a small service that runs on the file server
    (`crates/thumbd`), makes the thumbnails and reads the metadata there,
    next to the disks, so browsing a share moves a few KB per item instead
    of whole files. It reads only the folders it's configured for, and a
    nightly scan has the grid thumbnails waiting by morning.
  - WTF asks thumbd first for files on its shares (set `thumb_service`,
    below) and keeps everything it gets in its own cache. Anything thumbd
    doesn't serve, or everything while it's down, is made locally as
    before. With thumbd up, big files on a share no longer wait for a click.
  - Installing it: [`deploy/thumbd/INSTALL.md`](deploy/thumbd/INSTALL.md).
- **Milestone 6 (polish), in progress:**
  - Space opens the selection large, over the whole window below the
    header (also "View large" on the right-click menu, or a double-click
    on the preview). It opens fitted, from a picture about 2.5K across;
    zoom past what that holds (1 for 100%, the wheel, or a double-click)
    and the full-resolution frame loads, shown as pixels past 2×. Drag to
    pan, 0 to fit again.
  - A sequence or video steps a frame at a time with Left and Right
    (Shift: 10), Home and End, or the scrub bar under the picture, which
    marks missing frames in red; stepping onto one says so. Up and Down
    move to the previous or next item; Space or Esc closes.
  - Playback, as in a compositor's RAM preview: K plays and pauses, L
    plays forward and J backward (press again for 2×, 4×, 8×), looping.
    A video or sequence's frames fill RAM from the playhead as soon as it
    opens (a green line on the scrub bar shows what's in), so stepping
    and playing are instant once they're in; a frame not in yet is
    dropped to keep time. A video is read front to back by one ffmpeg
    (a 4K H.264 clip fills at 160+ frames a second here, 4K ProRes from
    the share at about 110); a sequence's frames are made in parallel.
    The budget is `ram_mb` (below), a quarter of the RAM by default; a
    clip longer than that plays through as a rolling window. Silent for
    now.
  - Hover-scrub: move the mouse across a video's or sequence's thumbnail,
    in the grid or the detail panel's preview, and it shows the clip at
    that point (a line along the picture's foot shows where). Each clip
    has 20 evenly spaced frames, made only when it's hovered: the one
    under the cursor first, then the rest, nearest first. They're kept in
    the thumbnail cache, so a clip scrubbed once is instant from then on
    (a 4K H.264 clip's take ~0.3–0.6 s each to make; thumbd makes them
    for files it serves). A file too big to preview over the share isn't
    scrubbed until its preview is made.
  - Drag out to other apps: drag items past the edge of the window and
    the drag becomes the system's, so they drop into other apps as files.
    A sequence carries every frame (apps make one clip of a dropped run
    of numbered frames). It always copies, so it works from a server
    share too. Inside the window, dropping on a folder still moves items
    there. Tried so far (Linux): Resolve's media pool works; Blender
    takes a video, and an EXR sequence comes in as one image (set it to
    a sequence and its Offset to the first frame minus 1, or drop it into
    the Video Sequencer); Natron doesn't take it. Nuke takes no drops
    from Wayland apps (a file manager's neither): use Copy for Nuke.
  - Copy for Nuke (right-click): the selection as Nuke Read nodes, to
    paste with Ctrl+V into Nuke's Node Graph. A sequence comes with its
    frame range, a video with 1 to its last frame, a deep EXR as a
    DeepRead; sound, folders and scenes are left out.
  - Tasks (right-click → Tasks, or Ctrl+T): make files from the selection
    with ffmpeg, a couple at a time in the background, shown in the
    footer's Transfers panel with each one's progress, cancel and try
    again. Select files, sequences or whole folders (everything in them
    the task takes, all the way down, except hidden folders and the
    tasks' own `Proxy/`, `_transcodes/`, `_converted/` and your tasks'
    folders). Pick a task,
    then its codec and a size:
    - **Review**: H.264 (mp4, plays anywhere), H.265 10-bit or AV1 10-bit.
    - **Proxies**: half-size ProRes Proxy (or H.264, DNxHR LB) in `Proxy/`
      beside each source, under the name and timecode Resolve matches by:
      `Proxy/clip.mov` for `clip.mp4`, and `Proxy/plate.[1001-1124].mov` for
      frames 1001 to 1124 of `plate.####.exr`, starting at the frames' own
      timecode, or zero without one. Resolve links them as it imports the
      source, so make them first; for clips already in a project, right-click
      them there → **Link Proxy Media**. (Keep Resolve's **Use timecode** on
      *Embedded in the source clip*, its default. A sequence with missing
      frames comes into Resolve as several clips, which one proxy can't
      match.) A
      proxy that's newer than its source is left alone, so running it
      again on a folder only makes what's new or changed; an older one is
      made again in its place.
    - **Editorial**: ProRes 422 HQ, 422, LT or Proxy, DNxHR HQ, SQ or LB,
      with sound as 24-bit PCM.
    - **Master**: ProRes 4444 or 4444 XQ, DNxHR 444 or HQX, alpha kept
      where the source has one and the codec holds it.
    - **Archive**: FFV1 in mkv, lossless.
    - **Realtime playback**: HAP Q, for media servers.
    - **Frames**: a file per frame (EXR half or float, DPX 10-bit, TIFF
      16-bit, PNG 16- or 8-bit, JPEG), from a movie, a sequence or a
      single picture. A sequence keeps its names and frame numbers, gaps
      included; a movie's frames are numbered from 1001
      (`[tasks] start_frame`). They go in a folder of their own.

    **Burn-in** (on any movie): a line of text in each corner and at the
    top and bottom centre, on a dark box, plus an optional watermark across
    the middle at the opacity you set. Texts take tokens, clicked in or
    typed: `{shot}`, `{version}` (found in the name: `sh010_comp_v003` →
    `sh010`, `v003`; see `[tasks]` below), `{name}`, `{file}`, `{frame}`
    and `{timecode}` (counting with each frame), `{range}`, `{fps}`,
    `{res}`, `{colour}` (the view it went through, or "as stored"),
    `{codec}`, `{date}`, `{project}`, `{user}`. The texts are shared by
    every task; whether to burn in is remembered per task. The font is
    JetBrains Mono, under the SIL Open Font License (its licence is in
    `crates/wtf-core/assets/fonts`).

    **Your own tasks**: `[[task]]` entries in config.toml (see below) are
    listed after the built-in ones, in the menu and the dialog. Each is
    ffmpeg's arguments with tokens filled in for every item, and runs in
    the same queue, with the same progress, cancel, part files and
    no-overwrite rule. They can take anything ffmpeg reads, sound
    included, by extension or kind; the dialog shows the command and the
    output name, and where it goes is picked as for the others. A
    sequence with gaps is refused (ffmpeg would stop at the first one),
    and `{cube}` is only for an item whose input colour is set (not EXR).

    **In FUK**: SDR → HDR and Upres run in FUK, when it's running: see
    "Sending work to FUK" below.

    ProRes here is ffmpeg's: Resolve and Nuke read it, but it isn't
    Apple's. Sizes: original, half, quarter, a width, or fitted inside HD
    or UHD (padded black to the full frame); the shape is always kept. A
    movie made from a sequence plays at its frame rate, starts at the
    timecode of its first frame, and holds the last frame over any gap,
    so it stays in sync; one made from a video keeps its sound and
    timecode. "As shown" puts EXR, and anything with its input colour
    set, through the view the large view uses, so the file looks the
    same; "As stored" leaves the pixels alone (EXR out is always as
    stored). Files go beside each source in `_transcodes/` (`_converted/`
    for frames) by default, or into the project where a pull would put
    them, or a folder you name; the dialog lists every name before
    anything runs and remembers each task's choices. Nothing is
    overwritten (a taken name gets ` (2)`), a half-made file never shows
    under its real name, and nothing is written on a server share: from
    there, the project is the default.
  - Colour-managed previews (OCIO): EXR and HDR are shown as Resolve or Nuke
    set up for ACES shows them on an sRGB monitor, everywhere (grid, hover,
    detail panel, large view, playback). The view is "ACES 1.0 SDR" by
    default (`[color] view`, below: also ACES 2.0 SDR or Un-tone-mapped).
    The colour space an EXR is in comes from its header: FUK's
    `fuk/colorSpace`, else its chromaticities (ACEScg, ACES2065-1,
    Rec.709, Rec.2020, P3); one naming nothing is taken as Linear Rec.709
    (`[color] untagged`). The detail panel says which, and "(assumed)" when
    it's the default. The views are OCIO's own (the built-in ACES configs,
    baked into WTF by `tools/color/bake.py`), so no OCIO install is
    needed; they agree with OCIO to within a step of 255 on ordinary
    colours. Highlights over 1.0 now survive into the view: ffmpeg 9's
    scaler clamps floats, so WTF uses its `zscale` filter (zimg) where the
    ffmpeg has it, as most builds do. Videos, DPX and ordinary images are
    shown as stored.
  - Sound: the large view plays a video's sound, and audio files (WAV,
    FLAC, MP3, AIFF...), at 1x forward; faster and reverse are silent.
    While it plays the pictures follow the sound, so they stay in sync.
    Audio files get a waveform as their picture, in the grid and the
    large view, where a playhead line crosses it. The viewer bar has a
    mute button (M) and a volume slider, kept between runs. Nothing else
    makes sound: hovering and selecting stay quiet. Waveforms are always
    drawn by WTF, never asked of thumbd.
  - Input colour space, per item: the large view's Input picker says what
    an item's pixels really are, when its header doesn't or is wrong:
    scene-linear (Linear Rec.709, ACEScg, ACES2065-1, Rec.2020, P3),
    encoded (sRGB, Camera Rec.709, ACEScct) or a camera log (ARRI
    LogC3/LogC4, Sony S-Log3, RED Log3G10, Canon Log 2/3, Panasonic V-Log,
    Blackmagic Film Gen 5, DaVinci Intermediate, Apple Log). Then it goes
    through the view everywhere, videos and JPEGs too, so log footage
    shows graded instead of flat. A sequence's choice covers all its
    frames. It's kept (in the cache's index) until set back to Auto, and
    the detail panel shows it as "(set by hand)". The camera curves are
    OCIO's too. Video and DPX go through it as a 33-point `.cube` in
    ffmpeg, a level or two off OCIO on ordinary colours; images the
    `image` crate reads, and EXR, are exact.
  - Full frames are kept in a cache of their own (`full_mb`, below), so
    they never push out thumbnails. thumbd makes these too when it serves
    the file; an older thumbd leaves them to WTF.

## Build and run

Requires Rust 1.93+ and [bun](https://bun.sh). On Linux, also WebKitGTK 4.1 and
libsoup 3 development files (Arch: `webkit2gtk-4.1`; Debian/Ubuntu:
`libwebkit2gtk-4.1-dev`), and ALSA's for sound (Arch: `alsa-lib`;
Debian/Ubuntu: `libasound2-dev`; PipeWire and PulseAudio play through it). On Windows, also the Visual Studio Build Tools
(the "Desktop development with C++" workload); the app runs on the WebView2
runtime Windows already has. CI builds a Windows installer for every pull
request and push to main: it's in the run's artifacts as `wtf-windows-nsis`.

EXR, DPX and video previews and video metadata need ffmpeg and ffprobe.
WTF looks for them the way FUK and DAMMIT do:
1. the `CUSS_FFMPEG` / `CUSS_FFPROBE` environment variables;
2. `[tools]` in the shared `cuss.toml`;
3. the cuss `bin` folder, where a FUK or DAMMIT install downloads them;
4. `PATH`.

Without them, PNG, JPEG and TIFF previews still work.

```sh
cd ui && bun install
bun run tauri dev                  # the app, with a live-reloading UI
bun run tauri build --no-bundle    # release binary: target/release/wtf [folder]
bun run tauri build                # plus installers (.deb, AppImage on Linux; NSIS on Windows)

cargo test --workspace
cargo run --release -p wtf-core --example scan -- /path/to/folder     # listing timing
cargo run --release -p wtf-core --example thumbs -- /path/to/folder   # thumbnail timing
cargo run --release -p wtf-core --example pull -- <source> <project> [--seq] [--xxhash]   # one pull, with its rate
cargo run --release -p wtf-core --example service -- <thumbd url> <file>...   # what thumbd answers, timed
deploy/thumbd/build.sh                                                # thumbd as one static Linux binary (Docker)
```

`bun run dev` alone serves the UI in a browser with a fake backend, for UI work
and screenshots without the app.

### The AI backend (search and transcripts; optional)

Semantic search and transcription run in `wtf-ai`, a Python backend in `ai/`
that uses the NVIDIA GPU. WTF works without it; its AI features are then
greyed out, and the footer's **AI** chip says why. It needs
[uv](https://docs.astral.sh/uv/) and an NVIDIA driver (580+ for CUDA 13; use
`cu126` with older drivers):

```sh
cd ai
uv sync --extra cu132              # the environment (torch shared with FUK and DAMMIT via uv's cache)
uv run wtf-ai doctor               # GPU, torch, models, Hugging Face login, index folder
uv run wtf-ai models get           # the model weights, into cuss.toml's models_dir
```

WTF starts it when an AI feature is first used (or the chip is clicked), on
`127.0.0.1:8485`, and stops it on the way out; it stops by itself if WTF goes
first. Once used, its models stay on the GPU (up to several GB) so the next
search is quick; the chip then reads **AI · on GPU**, and clicking it frees
them. The backend itself keeps running (about 0.5 GB once it has used the GPU,
until WTF closes), and models load again when next needed. Its output is in `ai.log` in WTF's cache folder. `uv run wtf-ai serve`
runs it by hand.

The models, all checked for commercial use (notices in
`THIRD_PARTY_LICENSES.md`):

| For | Model | Licence |
|---|---|---|
| Image search | google/siglip2-so400m-patch16-384 | Apache-2.0 |
| Transcription | openai/whisper-large-v3-turbo | MIT |
| Searching what's said | BAAI/bge-m3 | MIT |
| Speaker labels | pyannote/speaker-diarization-community-1 | CC-BY-4.0 |

Speaker labels need a free Hugging Face account: accept the conditions on
[the model's page](https://huggingface.co/pyannote/speaker-diarization-community-1),
then log in once with `uv run hf auth login`. Without that, transcripts have no
speaker labels.

#### Searching pictures

Right-click pictures, videos, sequences or folders → **Tasks → Index for
search**, or an empty spot in a folder → **Index this folder for search**. The job runs in the footer's task list, walks the folders (up to
50,000 items) and looks at each item's frames. A still gets one frame. A video
gets one frame every 4 seconds, up to 12; past 2 minutes, one every 10 seconds,
up to 60. A sequence gets one every 96 frames, up to 12. The frames are the ones the grid shows, from thumbd for a share
it serves. Running it again only looks at what's new or changed, so indexing a
share overnight is one click, and stopping part way loses nothing. If some items
fail, the task lists them by reason: click one to go to it, **Copy list** for
all of them, and the retry button tries only those again. A folder that can't be
read is listed too, and the rest still goes in.

To see what's missing, right-click an empty spot → **Show what isn't indexed
here**: it lists the pictures, videos and sequences below that folder that were
never indexed, or changed since, with **Index them**.

**Leaving things out.** `[ai] exclude` in `config.toml` lists what indexing,
transcribing a folder and searching skip. Without it, that's FUK's generations
and their previews:

```toml
[ai]
exclude = ["cache/", "preview.png", "*.thumb.jpg"]
```

| Pattern | Leaves out |
| --- | --- |
| `preview.png`, `*_wip.*` | Files or folders of that name, anywhere |
| `cache/` | Folders of that name, and everything in them |
| `renders/old/` | An `old` folder in a `renders` folder |
| `~/Projects/attic/`, `/mnt/server/stock/` | That one place |

`*` is anything within a name, `?` one character, `**` anything at all, and
capitals don't matter. Your list replaces the default one, so keep the entries
you still want; `[]` leaves nothing out. A change counts from the next search,
for what's already indexed too. It holds below the folder you pick, never for
that folder itself: to search your generations, open a `cache` folder and search
in it, or press **Include them** in the results.

Then type in the search field (Ctrl+F), say "night exterior wet street". The
results come in a grid of their own, best first. Each cell names its folder and,
for a video or sequence, where it matched. Double-click a cell to open it large
at that point. **All** searches everything indexed; click it to search **In**
the open folder and below. Right-click a picture → **Find similar** finds what
looks like it. In results, **Show in folder** goes to an item's folder to work
on it; nothing can be renamed, moved or deleted in the results themselves.

Near-copies, such as a movie and its web version, show as one picture with
**+6 alike** on it; another pose or angle stays a picture of its own. Click it
to see the others, or **Unfold** above the results for all of them. That line
also says how many matches there are (the best 2,000 are shown) and how many
`[ai] exclude` left out.

Only real matches are shown, for words and for **Find similar**. When something indexed comes near but isn't good
enough, WTF says weaker matches were left out, and **Show them** adds them
after the others. When nothing matches, it says so, with **Show closest
anyway**. That's worth a click for a long description, which can score low even
when it's right.

The index lives in WTF's data folder (`index/`, or `[ai] index_dir`). An item
on a share is filed under its name on the server (`//host/export/path`, from
the mount or `[server.thumb_map]`), so another machine that mounts the share
elsewhere finds the same items. That keeps the index ready to be shared from a
bigger server later.

#### Transcripts and subtitles

Right-click videos, sound files or folders → **Tasks → Transcribe**, or an
empty spot in a folder → **Transcribe this folder**. Whisper
writes down what's said, with each word's time, finding the language itself,
and pyannote works out who's speaking (when you're logged in to Hugging Face,
as above). Like indexing, it runs in the footer's task list, and running it
again skips what's done. The sound goes to the backend as a WAV made by
ffmpeg in WTF's cache, deleted once it's sent.

In the large view (Space) a transcribed clip shows its transcript beside the
picture: who said what, and when. The line being said follows playback, and
clicking a line goes there. Click a speaker's name to rename them ("Speaker 1"
to "Dana"); the name is kept for that clip. **T**, or **Transcript** in the
bar, hides and shows the panel. While the backend isn't running, the bar
offers **Transcript** instead, which starts it to look.

**Tasks → Subtitles** writes the transcript as a file: SRT, WebVTT, or text
with the speakers' names, paragraph by paragraph. By default it goes beside the
clip under the same name (`interview.srt`), where mpv and Resolve find it. It's
transcribed first if need be, in the language you pick (or found by itself),
with speaker labels or without. As with every task, nothing is overwritten, and
nothing is written on a server share.

pyannote.audio normally sends anonymous usage metrics to pyannoteAI; the
backend turns that off (`PYANNOTE_METRICS_ENABLED=false`).

#### Searching what's said

The same search field finds what's said in transcribed clips, two ways: by its
exact words ("compositing", a name), and by its meaning ("money problems"
finds "we ran out of budget", in any of bge-m3's 100+ languages). These are
ranked alongside what's in pictures, so a clip found by its words and their
meaning comes before one found by either alone. A result found in speech
shows the line it matched; selecting it shows the whole line and who said it.
Double-clicking opens the clip at that line, with the transcript on it: the line
it found stays marked, and the words you searched for are lit throughout. (A line
found by its meaning is marked, but may hold none of your words.)

A line has to have all the words you typed, or be close enough in meaning. Lines
with only some of them count as weaker matches, behind **Show them**; so do
longer words that start like a short one ("catch" for "cat").

Put words in quotes when they're one thing: `"fire truck"` finds only lines that
say "fire truck" (or "fire trucks"), not ones with a fire and a truck, or that
mean something like it. Other words beside the phrase help the ranking but don't
have to be said. The picture search always reads the whole query together, so
there quotes change nothing.

The pill in the field picks what to look in: **Seen+said** (both), **Seen**
(pictures only) or **Said** (transcripts only). Pick one when a search for a
picture brings in speech you didn't want, or the other way round. It stays as
you left it, also after a restart; when it finds nothing, the page says what
wasn't searched, with a button to search both.

Transcripts made before this get their meaning worked out on the first
search, once.

The backend's own tests: `cd ai && uv run --extra dev pytest` (and
`uv run --extra dev ruff check wtf_ai tests`).

### Sending work to FUK (SDR → HDR, Upres; optional)

The AI models that change pictures live in [FUK](https://github.com/CastleGreyscale/FUK),
WTF's sister app; WTF doesn't carry copies of them. When FUK is running on this
machine, **Tasks** offers two more entries, which send FUK the job and bring
back what it made:

- **SDR → HDR (FUK)**: an 8-bit movie or still made HDR with LTX's SDR-to-HDR
  model. A movie makes a folder of EXR frames, `clip_hdr/clip_hdr.1001.exr`
  on (`[tasks] start_frame`), and the HLG master beside it,
  `clip_hdr_hlg.mp4`; a still makes `clip_hdr.exr`. Pick the EXR's colour
  space (ACEScg, Linear Rec.709 or ACEScct), and **High quality** for steadier
  results at about twice the time.
- **Upres (FUK)**: a movie made ×2 or ×4 the size, as `clip_x2.mp4` or a
  folder of PNG frames. Real-ESRGAN works frame by frame and is quick;
  SeedVR2, when FUK has its weights, restores the whole clip at once, steadier
  and slower, its longest side capped at 1920.

They run in the footer's task list like any task: progress, cancel (which
stops FUK too) and try again. Outputs go where you pick, as for any task,
never over a file that's there and never on a server share. They're hard
links to FUK's files when both are on one disk, else copies; FUK keeps its
own copy in its history. WTF sends FUK one job at a time, since they share
the GPU.

WTF's own AI models leave the GPU before a FUK job starts, and indexing and
transcribing wait until FUK is done ("waiting for FUK to finish with the GPU"
in the task list). The same goes for anything started in FUK itself, with a FUK
that says when it's busy (after 0.1.8). A search still runs meanwhile, and
frees the GPU straight after.

WTF finds FUK on this machine at the port in cuss.toml (`[apps.fuk] port`,
8000 unless `fuk setup` chose another), and never starts it. While FUK isn't
running, the entries are greyed out and say so; while FUK is busy
with another job or a LoRA training, a job fails and says which. FUK's own errors come through as FUK says them.
The contract between the apps is in cuss's `docs/postprocess-api.md`.

## Files and settings

| What | Linux | Windows |
| --- | --- | --- |
| Settings, `config.toml` | `~/.config/cuss/wtf` | `%APPDATA%\cuss\wtf` |
| Thumbnail and metadata cache | `~/.local/share/cuss/wtf/cache` | `%LOCALAPPDATA%\cuss\wtf\cache` |

`WTF_CONFIG_DIR` / `WTF_CACHE_DIR`, or `[apps.wtf] config_dir` / `cache_dir` in
`cuss.toml`, move them. Every `config.toml` key is optional:

```toml
[cache]
max_mb = 2048                # least recently used thumbnails go past this
full_mb = 4096               # full-resolution frames from the large view, kept apart
ram_mb = 0                   # RAM for playback frames; 0 = a quarter of the machine's
[thumbs]
local_jobs = 0               # thumbnails made at once on local disks; 0 = half the cores, up to 6
[server]
local_fallback_jobs = 2      # ... and on a server share
local_fallback_max_mb = 200  # bigger images on a share wait for "Preview"
poll_secs = 30               # re-read an open share folder this often; 0 = only on F5
thumb_service = ""           # thumbd on the file server, e.g. "http://192.168.4.24:8484"
[server.thumb_map]           # only where a mount doesn't say its server path (SMB,
# "Z:\\assets" = "/mnt/raid/assets"   # Windows drives); NFS mounts need nothing here

[color]                      # EXR and HDR previews, on an sRGB monitor (read at start)
view = "aces-1.0-sdr"        # or "aces-2.0-sdr", "untonemapped"
untagged = "lin-rec709"      # an EXR naming no colour space: or "acescg", "aces2065-1",
                             # "lin-rec2020", "lin-p3d65", "srgb" (encoded)

[project]
markers = ["01_projects", "02_assets"]  # a folder holding all of these is a project

[pull]                       # where "Pull to project" puts things, inside the project
images = "02_assets/02_images"   # stills and image sequences
video = "02_assets/06_stock"
audio = "02_assets/03_audio"
other = "02_assets/06_stock"     # everything else, folders included
sequence_folders = true      # a sequence lands in a folder of its own
verify = "size"              # or "xxhash": read each copy back and compare

[tasks]
jobs = 2                     # tasks run at once (each ffmpeg uses several cores)
start_frame = 1001           # the first frame number when a movie becomes frames
shot_pattern = '^[A-Za-z]*\d+'               # burn-ins' {shot}: the first group, else the match
version_pattern = '(?:^|[._\- ])([vV]\d+)'   # and {version}

# Apps for the right-click menu, as many as you like. `types` are extensions
# (files and sequences of that type), or sequence, folder or *. Tokens:
# {path} (a file, or a sequence's first frame), {first}, {seq_hash}
# (shot.####.exr), {seq_printf} (shot.%04d.exr), {start}, {end}, {dir}.

# The AI backend (search and transcripts): see "The AI backend" above.
[ai]
service = "http://127.0.0.1:8485"  # "" = no AI features; another machine's = a shared backend
start = true                 # start it here when an AI feature is first used
command = []                 # how ([] = WTF's ai/.venv python -m wtf_ai serve);
                             # WTF adds --port, --parent-pid and --index-dir
index_dir = ""               # where the index lives; "" = WTF's data folder
exclude = ["cache/", "preview.png", "*.thumb.jpg"]  # left out of indexing and searches

[[open_with]]
name = "Nuke"
types = ["exr", "dpx", "sequence"]
cmd = "nuke {seq_hash}"
default = true               # double-click opens these with it

[[open_with]]
name = "mpv"
types = ["mov", "mp4", "mxf"]
cmd = "mpv {path}"

# Your own tasks, as many as you like: ffmpeg's arguments (no need to write
# "ffmpeg"), run on each item. `types` are extensions, or video, image,
# audio, sequence or * (default: video and sequence). Tokens:
#   {input}  the input options, a word of its own: -i clip.mov, or for a
#            sequence -framerate 24 -start_number 1001 -f image2 -i plate.%04d.exr
#   {out}    where it writes, a word of its own (needed)
#   {path} {first} {seq_printf} {seq_hash} {start} {end} {dir}, as above
#   {fps} (24, 24000/1001)  {frames}  {timecode} (else 00:00:00:00)
#   {name} (plate, for plate.####.exr)  {out_dir} (the output's folder)
#   {cube}   the colour view as a .cube, for lut3d=file={cube}, for an item
#            with its input colour set
# ffmpeg runs in the output's folder (the cache's, with {cube}).
[[task]]
name = "GIF for chat"
types = ["video", "sequence"]
args = "{input} -vf fps=12,scale=480:-2 {out}"
output = "{name}_chat.gif"   # frames go in a folder: "{name}_png/{name}.####.png"
folder = "_gifs"             # the subfolder beside the source; default _transcodes
note = "Small, loops"        # a line in the dialog

[[task]]
name = "Mono WAV"
types = ["audio"]
args = "{input} -ac 1 -c:a pcm_s24le {out}"
output = "{name}_mono.wav"
```

Changes to `[[open_with]]`, `[[task]]` and `[pull]` apply on the next right-click, without a restart.

## Tabs

Middle-click a folder or a place in the sidebar to open it in a tab behind this
one, or right-click a folder → **Open in new tab**. Ctrl+N opens another on the
same folder. The tabs show above the files once there are two.

Each keeps its own history, selection, scroll position, filter and search. Cut
in one and paste in another, or drag files onto a tab to move them to its folder.
Only the tab you're on is listed and watched; going back to one shows it as you
left it and refreshes it behind that (a search runs again). Tabs aren't kept when
WTF closes.

## Filtering and sorting

The filter button, or Ctrl+Shift+F, opens a bar above the files: part of a name,
types (folders, sequences, images...), extension, sequences with missing frames,
date modified and size. They combine, and say how many of the folder's items are
left. Esc, or the bar's X, clears it. A filter is the open folder's: going to
another clears it. What's filtered out is never selected, so nothing you can't
see is moved or deleted.

Sort by name, type, date or size in the bar, from the right-click menu's **Sort
by**, or by clicking the list's headings; folders come first either way. The
order is kept, except in search results, which start best match first.

A listing holds no dates or sizes, to be quick on a share. They're read when a
filter or the sort needs them, and the list then shows both. A sequence goes by
its last frame: its date, and its size times the number of frames.

## Keys

| Key | Action |
| --- | --- |
| Alt+Left / Alt+Right | Back / forward |
| Alt+Up, Backspace | Parent folder |
| Ctrl+N / Ctrl+W | New tab / close tab |
| Ctrl+Tab, Ctrl+Shift+Tab | Next / previous tab (also Ctrl+Page Down / Up) |
| Middle-click | Open a folder in a tab behind this one; on a tab, close it |
| Ctrl+L | Edit path |
| Ctrl+Shift+F | Filter and sort |
| Ctrl+H | Show hidden files |
| Ctrl+1 / Ctrl+2 | Grid / list |
| F5, Ctrl+R | Refresh |
| Esc | Clear selection |
| Space | View the selection large (see below) |
| Arrows, Home/End, Page Up/Down | Move the selection (Shift extends it) |
| Ctrl+click, Shift+click, Ctrl+A | Add to the selection, select a range, select all |
| Enter, double-click | Open a folder or file |
| Ctrl+Shift+N | New folder |
| F2 | Rename |
| Ctrl+C, then Ctrl+V | Copy (in the same folder too, under a new name) |
| Ctrl+X, then Ctrl+V | Move (cut, then paste in another folder) |
| Delete | Move to the trash |
| Ctrl+Z | Undo the last new folder, rename, move, copy or trash |
| Ctrl+Shift+C | Copy the selection's paths (a sequence's as `####`) |
| Ctrl+P | Pull the selection to the project |
| Ctrl+T | Run a task on the selection (the last one used) |
| Right-click | All of the above, plus "Paste into folder", "Pull to…" and "Set as project" |

In the large view:

| Key | Action |
| --- | --- |
| Space, Esc | Close |
| Left / Right | Previous / next frame of a sequence or video (Shift: 10); on a still, the previous / next item |
| Home / End | First / last frame |
| K | Play / pause |
| L / J | Play forward / backward; again: faster (up to 8×) |
| Up / Down | Previous / next item |
| 1, double-click | 100% (double-click again: fit) |
| 0, F | Fit |
| + / −, wheel | Zoom in / out |
| Drag | Pan, when zoomed in |
| T | Show / hide the transcript (with the backend off: look for one) |

## Licence

MIT OR Apache-2.0, at your option ([LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE)).
The burn-in font, JetBrains Mono, is under the SIL Open Font License 1.1
([its licence](crates/wtf-core/assets/fonts/JetBrainsMono-OFL.txt)).
