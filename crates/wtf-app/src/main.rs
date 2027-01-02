// No console window behind the app on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! The Tauri shell: the UI calls commands, and a listing streams back over
//! the Channel it passed in, followed by the metadata and thumbnails the UI
//! asks for while it's open. All state and work live in wtf-core.

mod audio;
mod clip;
mod dragout;
mod dto;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tauri::ipc::Channel;
use tauri::{Emitter, Manager, State};
use wtf_core::color;
use wtf_core::launch::{self, Opening};
use wtf_core::project::{self, Project};
use wtf_core::pull::{Puller, Request};
use wtf_core::tasks::{self, Tasker};
use wtf_core::{Config, Core, Ops, RequestId, Target, ThumbSize, paths, places};

use dto::{
    AiStatusDto, ChoiceDto, JobDto, NukeDto, NukeItemDto, Opened, OutcomeDto, PasteDto, PlaceDto, PlayDto,
    PresetDto, ProjectDto, PullJobDto, ResultsDto, ScrubDto, SearchDto, SpecDto, TargetDto, TaskJobDto,
    TaskPreviewDto, UiEvent, path_str,
};

/// The listing the UI is looking at. Events for any other request are from a
/// folder it has left, and are dropped here rather than sent.
type Sink = Arc<Mutex<Option<(RequestId, Channel<UiEvent>)>>>;

struct App {
    core: Core,
    /// File operations and their undo stack.
    ops: Arc<Ops>,
    sink: Sink,
    start_dir: PathBuf,
    /// The large view's sound.
    audio: Arc<audio::Audio>,
}

#[tauri::command]
fn start_dir(app: State<'_, App>) -> String {
    path_str(&app.start_dir)
}

#[tauri::command]
fn places() -> Vec<PlaceDto> {
    places::places().into_iter().map(PlaceDto::from).collect()
}

/// List `path`, superseding whatever was being listed. Async so the stat
/// (and the storage check, which can wake an automount) stays off the UI
/// thread.
#[tauri::command]
async fn open_dir(path: String, on_event: Channel<UiEvent>, app: State<'_, App>) -> Result<Opened, String> {
    let dir = std::path::absolute(&path).map_err(|e| format!("{path}: {e}"))?;
    if !dir.is_dir() {
        return Err(format!("Not a folder: {}", dir.display()));
    }
    // Held across open_dir so the forwarder can't see the new request's
    // first events before the sink points at its channel.
    let mut sink = app.sink.lock().expect("sink lock");
    let opened = app.core.open_dir(&dir);
    *sink = Some((opened.req, on_event));
    Ok(Opened {
        req: opened.req,
        name: dir.file_name().map_or_else(|| path_str(&dir), |n| n.to_string_lossy().into_owned()),
        parent: dir.parent().map(path_str),
        dir: path_str(&dir),
        storage: (&opened.storage).into(),
    })
}

/// Grid thumbnails for what's on screen and just off it, replacing the
/// last request's. Results arrive on the listing's Channel.
#[tauri::command]
fn want_thumbs(req: RequestId, visible: Vec<JobDto>, prefetch: Vec<JobDto>, app: State<'_, App>) {
    app.core.want(
        req,
        visible.into_iter().map(Into::into).collect(),
        prefetch.into_iter().map(Into::into).collect(),
    );
}

/// Metadata for the selection (`path`: a sequence's first frame) and its
/// large preview, ahead of the grid's thumbnails.
#[tauri::command]
fn inspect(req: RequestId, slot: usize, path: String, preview: Option<JobDto>, app: State<'_, App>) {
    app.core.inspect(req, slot, PathBuf::from(path), preview.map(Into::into));
}

/// The viewer's picture of `target` (a sequence's `frame`; a video `at`
/// seconds in) at `size`, "large" or "full": its file in the cache. Only
/// the newest request that isn't `ahead` is made; the ones it replaced
/// reject with "superseded", which the UI ignores.
#[tauri::command]
async fn view_frame(
    target: TargetDto,
    frame: Option<u64>,
    size: String,
    at: Option<f64>,
    ahead: bool,
    app: State<'_, App>,
) -> Result<String, String> {
    let size = match ThumbSize::from_name(&size) {
        Some(s @ (ThumbSize::Large | ThumbSize::Full)) => s,
        _ => return Err(format!("no viewer size {size:?}")),
    };
    let at = at.filter(|t| t.is_finite() && *t >= 0.0);
    // The existence check can wake an automount: off the IPC thread.
    let src = blocking(move || target.view_source(frame)).await?;
    let answer = app.core.view(src, size, at, ahead);
    blocking(move || answer.recv().map_err(|_| "stopped".to_owned())?.map(|f| path_str(&f))).await
}

/// Hover-scrub: sample `sample` of `samples` across `target` (a sequence
/// over `first..=last`, a video by its metadata) at `size`, "grid" or
/// "preview". One already in the disk cache answers at once; the rest
/// queue as the large view's do, except that the waiting `ahead` samples
/// of the same item survive the cursor moving on.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn scrub_frame(
    target: TargetDto,
    first: Option<u64>,
    last: Option<u64>,
    sample: u64,
    samples: u64,
    size: String,
    ahead: bool,
    app: State<'_, App>,
) -> Result<ScrubDto, String> {
    let size = match ThumbSize::from_name(&size) {
        Some(s @ (ThumbSize::Grid | ThumbSize::Preview)) => s,
        _ => return Err(format!("no scrub size {size:?}")),
    };
    let clip = target.key();
    let thumbs = app.core.thumbnailer();
    let (src, at, frame, hit) = blocking(move || {
        let range = (first.unwrap_or(0), last.unwrap_or(0));
        let (src, at, frame) = target.scrub_source(range, (sample, samples), |p| thumbs.meta(p))?;
        let hit = thumbs.cached(&src, size, at);
        Ok((src, at, frame, hit))
    })
    .await?;
    if let Some(file) = hit {
        return Ok(ScrubDto { file: path_str(&file), frame });
    }
    let answer = app.core.scrub(clip, src, size, at, ahead);
    let file = blocking(move || answer.recv().map_err(|_| "stopped".to_owned())?).await?;
    Ok(ScrubDto { file: path_str(&file), frame })
}

/// Open `target` for playback in the large view: a sequence over
/// `first..=last`, or a video (its length from its metadata). Its frames
/// start filling RAM from `head` at once; they're fetched from
/// `wtfframe://localhost/<session>/<frame>` (see `dto::frame_response`).
#[tauri::command]
async fn play_open(
    target: TargetDto,
    first: Option<u64>,
    last: Option<u64>,
    head: Option<u64>,
    app: State<'_, App>,
) -> Result<PlayDto, String> {
    let meta_path = target.view_source(first)?;
    let thumbs = app.core.thumbnailer();
    let ((clip, fps), shared) = blocking(move || {
        let meta = thumbs.meta(&meta_path);
        let clip = target.clip(first.unwrap_or(0), last.unwrap_or(0), &meta)?;
        // Fewer frames made at once on a share thumbd isn't making them for.
        let dir = meta_path.parent().unwrap_or(Path::new("."));
        let shared = wtf_core::storage::classify(dir).is_remote() && !thumbs.served(&meta_path);
        Ok((clip, shared))
    })
    .await?;
    let (a, b) = clip.range();
    // A video starts 10% in, as its thumbnail does; a sequence where asked.
    let head = head.unwrap_or(a + (b - a) / 10);
    let limit = if shared { config_now().remote_jobs() } else { usize::MAX };
    let o = app.core.player().open(clip, head, limit);
    Ok(PlayDto { session: o.session, first: o.first, last: o.last, fps })
}

/// The direction of play (1 or -1) and, optionally, where the head is.
#[tauri::command]
fn play_steer(session: u64, dir: i64, head: Option<u64>, app: State<'_, App>) {
    app.core.player().steer(session, dir, head);
}

/// The open clip's frames held in RAM, as inclusive ranges.
#[tauri::command]
fn play_cached(session: u64, app: State<'_, App>) -> Vec<[u64; 2]> {
    app.core.player().cached(session).into_iter().map(|(a, b)| [a, b]).collect()
}

/// Why a frame the webview couldn't load has no picture (it can't read
/// the protocol's error responses): None while it's still being made.
#[tauri::command]
fn play_why(session: u64, frame: u64, app: State<'_, App>) -> Option<String> {
    app.core.player().reason(session, frame)
}

/// Stop making frames; `forget` (the large view closed) lets them all go.
#[tauri::command]
fn play_close(forget: bool, app: State<'_, App>) {
    app.core.player().close(forget);
}

/// The folder a typed path means: itself, or a file's parent folder.
#[tauri::command]
fn resolve_path(text: String) -> Result<String, String> {
    let typed = places::expand_tilde(text.trim());
    let path = std::path::absolute(&typed).unwrap_or(typed);
    if path.is_dir() {
        Ok(path_str(&path))
    } else if let Some(parent) = path.parent().filter(|_| path.exists()) {
        Ok(path_str(parent))
    } else {
        Err(format!("No such folder: {}", path.display()))
    }
}

/// Run a file operation off the async workers: a sequence is thousands of
/// renames, and a move across disks copies. The open folder's watch
/// notices the result and the UI refreshes.
async fn run_op(
    app: &State<'_, App>,
    op: impl FnOnce(&Ops) -> Result<wtf_core::Outcome, String> + Send + 'static,
) -> Result<OutcomeDto, String> {
    let ops = app.ops.clone();
    tauri::async_runtime::spawn_blocking(move || op(&ops))
        .await
        .map_err(|e| format!("The operation stopped: {e}"))?
        .map(OutcomeDto::from)
}

/// Rename an item; for a sequence, `new_name` keeps the `####`.
#[tauri::command]
async fn rename(target: TargetDto, new_name: String, app: State<'_, App>) -> Result<OutcomeDto, String> {
    let target = Target::from(target);
    run_op(&app, move |ops| ops.rename(&target, &new_name)).await
}

/// Make a folder in `dir`; the UI then has it named.
#[tauri::command]
async fn new_folder(dir: String, app: State<'_, App>) -> Result<OutcomeDto, String> {
    run_op(&app, move |ops| ops.new_folder(Path::new(&dir))).await
}

/// Put items on the system's clipboard as files, to copy or (`cut`) move.
#[tauri::command]
async fn clip_set(
    targets: Vec<TargetDto>,
    cut: bool,
    window: tauri::WebviewWindow,
    clip: State<'_, Arc<clip::Clip>>,
) -> Result<(), String> {
    let targets: Vec<Target> = targets.into_iter().map(Target::from).collect();
    let clip = clip.inner().clone();
    blocking(move || clip.set(&window, targets, cut)).await
}

/// What a paste would bring, from here or another app; None for nothing.
#[tauri::command]
async fn clip_peek(
    window: tauri::WebviewWindow,
    clip: State<'_, Arc<clip::Clip>>,
) -> Result<Option<PasteDto>, String> {
    let clip = clip.inner().clone();
    blocking(move || Ok(clip.get(&window)?.map(PasteDto::from))).await
}

/// Paste the clipboard's files into the folder `dest`: what was cut moves,
/// what was copied goes to the transfer queue.
#[tauri::command]
async fn paste(
    dest: String,
    window: tauri::WebviewWindow,
    clip: State<'_, Arc<clip::Clip>>,
    app: State<'_, App>,
) -> Result<OutcomeDto, String> {
    let clip = clip.inner().clone();
    run_op(&app, move |ops| {
        let held = clip.get(&window)?.ok_or("There are no files on the clipboard")?;
        if !held.cut {
            return ops.copy_to(&held.targets, Path::new(&dest), config_now().pull.verify);
        }
        let mut out = ops.move_to(&held.targets, Path::new(&dest))?;
        out.message += " · Ctrl+Z to undo";
        // They aren't where the clipboard says any more.
        clip.clear(&window);
        Ok(out)
    })
    .await
}

/// Move items into the folder `dest` (a drop on a folder).
#[tauri::command]
async fn move_items(
    targets: Vec<TargetDto>,
    dest: String,
    app: State<'_, App>,
) -> Result<OutcomeDto, String> {
    let targets: Vec<Target> = targets.into_iter().map(Target::from).collect();
    run_op(&app, move |ops| ops.move_to(&targets, Path::new(&dest))).await
}

#[tauri::command]
async fn trash_items(targets: Vec<TargetDto>, app: State<'_, App>) -> Result<OutcomeDto, String> {
    let targets: Vec<Target> = targets.into_iter().map(Target::from).collect();
    run_op(&app, move |ops| ops.trash(&targets)).await
}

#[tauri::command]
async fn undo(app: State<'_, App>) -> Result<OutcomeDto, String> {
    run_op(&app, |ops| ops.undo()).await
}

/// "Undo rename", for the menu; None when there's nothing to undo.
#[tauri::command]
fn undo_label(app: State<'_, App>) -> Option<String> {
    app.ops.undo_label()
}

/// config.toml as it is now: read per call, so a new `[[open_with]]` entry
/// shows up without a restart.
fn config_now() -> Config {
    Config::load(&paths::config_dir().join("config.toml"))
}

/// Blocking work (it reads the disk, the desktop's app list, or starts a
/// process) off the async workers.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| format!("Stopped: {e}"))?
}

/// Drag `targets` out of the window as a system drag of their files (see
/// `dragout`); `thumb` is the first one's thumbnail source, for the
/// picture under the cursor.
#[tauri::command]
async fn drag_out(
    targets: Vec<TargetDto>,
    thumb: Option<String>,
    window: tauri::WebviewWindow,
    app: State<'_, App>,
) -> Result<(), String> {
    let thumbs = app.core.thumbnailer();
    let (paths, icon) = blocking(move || {
        let targets: Vec<Target> = targets.into_iter().map(Target::from).collect();
        let paths = dragout::paths(&targets)?;
        Ok((paths, dragout::icon(&thumbs, thumb.as_deref().map(Path::new))))
    })
    .await?;
    dragout::start(window, paths, icon).await
}

/// "Copy for Nuke": `items` as Nuke Read nodes, script text to paste into
/// its Node Graph (Nuke takes no drops from a Wayland app). What a Read
/// doesn't take is left out and counted.
#[tauri::command]
async fn nuke_reads(items: Vec<NukeItemDto>, app: State<'_, App>) -> Result<NukeDto, String> {
    let thumbs = app.core.thumbnailer();
    blocking(move || {
        let mut reads = Vec::new();
        for item in &items {
            reads.extend(item.read(|p| thumbs.meta(p))?);
        }
        let skipped = items.len() - reads.len();
        Ok(NukeDto { text: wtf_core::nuke::script(&reads), count: reads.len(), skipped })
    })
    .await
}

/// Play `target`'s sound (a video's first audio stream, or an audio file)
/// from `at` seconds, instead of any other; the large view times its
/// pictures by `audio_clock`.
#[tauri::command]
async fn audio_play(target: TargetDto, at: f64, app: State<'_, App>) -> Result<(), String> {
    let Target::Path(path) = Target::from(target) else { return Err("a sequence has no sound".into()) };
    let at = if at.is_finite() { at } else { 0.0 };
    // Starting waits on the device and ffmpeg: off the IPC thread.
    let audio = app.audio.clone();
    blocking(move || audio.play(path, at)).await
}

#[tauri::command]
fn audio_stop(app: State<'_, App>) {
    app.audio.stop();
}

/// Seconds into the file the sound has reached; null when none plays.
#[tauri::command]
fn audio_clock(app: State<'_, App>) -> Option<f64> {
    app.audio.clock()
}

/// Volume 0..1, and mute.
#[tauri::command]
fn audio_volume(volume: f32, muted: bool, app: State<'_, App>) {
    app.audio.set_volume(volume, muted);
}

/// The input colour spaces the viewer's picker offers.
#[tauri::command]
fn colour_spaces() -> Vec<dto::SpaceDto> {
    dto::spaces()
}

/// Say what `target`'s pixels are (`Space::name`; None: what it says
/// itself). Its pictures are made again through it from then on; the UI
/// lists the folder again to pick them up.
#[tauri::command]
async fn colour_set(target: TargetDto, space: Option<String>, app: State<'_, App>) -> Result<(), String> {
    let space = match space {
        Some(n) => Some(color::Space::from_name(&n).ok_or_else(|| format!("no colour space called {n}"))?),
        None => None,
    };
    let thumbs = app.core.thumbnailer();
    blocking(move || thumbs.set_colour(&Target::from(target).colour_key(), space)).await
}

/// Show `targets`' numbered files as a sequence (`together`) or as files,
/// from now on; the names to select once the folder is listed again. WTF
/// keeps this for itself: nothing on disk changes, so a share is fine.
#[tauri::command]
async fn group_set(
    targets: Vec<TargetDto>,
    together: bool,
    app: State<'_, App>,
) -> Result<Vec<String>, String> {
    let thumbs = app.core.thumbnailer();
    let targets: Vec<Target> = targets.into_iter().map(Target::from).collect();
    blocking(move || thumbs.set_grouping(&targets, together)).await
}

/// The apps an item can be opened in: configured ones, then the desktop's.
#[tauri::command]
async fn open_with_list(target: TargetDto) -> Result<Vec<ChoiceDto>, String> {
    let target = Target::from(target);
    blocking(move || {
        let o = Opening::from_target(&target)?;
        Ok(launch::choices(&o, &config_now()).into_iter().map(ChoiceDto::from).collect())
    })
    .await
}

/// Open an item in the app `id` from `open_with_list`. Returns the toast line.
#[tauri::command]
async fn open_with(target: TargetDto, id: String) -> Result<String, String> {
    let target = Target::from(target);
    blocking(move || launch::launch(&Opening::from_target(&target)?, &config_now(), &id)).await
}

/// Double-click: a configured default for the type, else the desktop's
/// default app for a file. A sequence has no desktop default, so without
/// a configured app it uses the first one that opens its frames.
#[tauri::command]
async fn open_item(target: TargetDto) -> Result<Option<String>, String> {
    let target = Target::from(target);
    blocking(move || {
        let o = Opening::from_target(&target)?;
        let config = config_now();
        if let Some(c) = launch::choices(&o, &config).into_iter().find(|c| c.default) {
            return launch::launch(&o, &config, &c.id).map(Some);
        }
        match &target {
            Target::Path(p) => tauri_plugin_opener::open_path(p, None::<&str>)
                .map(|()| None)
                .map_err(|e| format!("Can't open {}: {e}", p.display())),
            Target::Sequence { .. } => {
                Err("No app opens this sequence: add one under [[open_with]] in config.toml".into())
            }
        }
    })
    .await
}

// ── Pull to project ─────────────────────────────────────────────────────

/// The transfer queue. Its jobs report through the `pull` app event, not a
/// listing's channel: they outlive the folder they were started from.
struct Pulls(Arc<Puller>);

/// The project `dir` is in, if any (a local folder with the template, or
/// with a `.wtf` folder).
#[tauri::command]
async fn project_for(dir: String) -> Result<Option<ProjectDto>, String> {
    blocking(move || Ok(project::find(Path::new(&dir), &config_now()).map(ProjectDto::from))).await
}

/// Make `root` the project by hand ("Set as project"): any local folder.
#[tauri::command]
async fn project_at(root: String) -> Result<ProjectDto, String> {
    blocking(move || {
        let root = PathBuf::from(root);
        if !root.is_dir() {
            return Err(format!("Not a folder: {}", root.display()));
        }
        if wtf_core::storage::classify(&root).is_remote() {
            return Err(format!("{} is on a server share: pulls can't go there", root.display()));
        }
        Ok(Project::at(&root).into())
    })
    .await
}

/// Where each item would go in `project`: the folder it's routed to
/// (`base`, what the dialog offers to change) and where its files land
/// (`dest`: a sequence's own folder, a folder's copy).
#[tauri::command]
async fn pull_preview(targets: Vec<TargetDto>, project: String) -> Result<Vec<[String; 2]>, String> {
    blocking(move || {
        let config = config_now();
        let project = Project::at(Path::new(&project));
        Ok(targets
            .into_iter()
            .map(|t| {
                let t = Target::from(t);
                let base = project::default_base(&t, &project, &config.pull);
                [path_str(&base), path_str(&project::landing(&t, &base, &config.pull))]
            })
            .collect())
    })
    .await
}

/// Queue pulls into `project`: each to its default place, or all into the
/// folder `into` (still with a sequence's own folder).
/// Async: routing stats each source (is it a folder?), over the network.
#[tauri::command]
async fn pull(
    targets: Vec<TargetDto>,
    project: String,
    into: Option<String>,
    pulls: State<'_, Pulls>,
) -> Result<Vec<u64>, String> {
    let config = config_now();
    let project = Project::at(Path::new(&project));
    let mut ids = Vec::new();
    for t in targets {
        let target = Target::from(t);
        let base = match &into {
            Some(dir) => PathBuf::from(dir),
            None => project::default_base(&target, &project, &config.pull),
        };
        let dest = project::landing(&target, &base, &config.pull);
        ids.push(pulls.0.add(Request {
            target,
            dest,
            project: Some(project.clone()),
            verify: config.pull.verify,
        })?);
    }
    Ok(ids)
}

#[tauri::command]
fn pull_jobs(pulls: State<'_, Pulls>) -> Vec<PullJobDto> {
    pulls.0.jobs().iter().map(PullJobDto::from).collect()
}

/// "pause" | "resume" | "cancel" a job, or "clear" the finished ones.
#[tauri::command]
fn pull_control(action: String, id: Option<u64>, pulls: State<'_, Pulls>) -> Result<(), String> {
    match (action.as_str(), id) {
        ("pause", Some(id)) => pulls.0.pause(id),
        ("resume", Some(id)) => pulls.0.resume(id),
        ("cancel", Some(id)) => pulls.0.cancel(id),
        ("clear", _) => pulls.0.clear_finished(),
        _ => return Err(format!("Unknown pull action {action}")),
    }
    Ok(())
}

// ── AI backend ──────────────────────────────────────────────────────────

/// The AI backend (search and transcripts): started on demand, stopped on
/// the way out (see `wtf_core::ai`).
struct AiState(Arc<wtf_core::ai::Ai>);

/// The AI backend now, without starting it.
#[tauri::command]
async fn ai_status(ai: State<'_, AiState>) -> Result<AiStatusDto, String> {
    let ai = ai.0.clone();
    blocking(move || {
        let config = config_now().ai;
        Ok(AiStatusDto::of(ai.status(&config), &config))
    })
    .await
}

/// Start the AI backend if it's ours to start; resolves once it answers
/// (torch takes a few seconds), or with why it can't.
#[tauri::command]
async fn ai_start(ai: State<'_, AiState>) -> Result<AiStatusDto, String> {
    let ai = ai.0.clone();
    blocking(move || {
        let config = config_now().ai;
        let health = ai.ensure(&config)?;
        Ok(AiStatusDto::of(wtf_core::ai::Status::Ready(health), &config))
    })
    .await
}

/// Take the AI models off the GPU (the footer's chip); how it is then.
#[tauri::command]
async fn ai_unload(ai: State<'_, AiState>) -> Result<AiStatusDto, String> {
    let ai = ai.0.clone();
    blocking(move || {
        let config = config_now().ai;
        ai.unload(&config)?;
        Ok(AiStatusDto::of(ai.status(&config), &config))
    })
    .await
}

/// How many results a search shows, at most; it says when there were more.
const SEARCH_LIMIT: usize = 2000;

/// What the AI jobs work with.
fn indexer(app: &App, ai: &AiState, fuk: &FukState) -> Arc<wtf_core::ai::search::Indexer> {
    Arc::new(wtf_core::ai::search::Indexer {
        ai: ai.0.clone(),
        thumbs: app.core.thumbnailer(),
        scratch: paths::cache_dir().join("ai-sound"),
        fuk: fuk.0.clone(),
    })
}

/// Queue Index for search on `targets` (folders are walked when it runs).
#[tauri::command]
fn ai_index(
    targets: Vec<TargetDto>,
    app: State<'_, App>,
    ai: State<'_, AiState>,
    fuk: State<'_, FukState>,
    queue: State<'_, Tasks>,
) -> Result<(), String> {
    let targets = targets.into_iter().map(Target::from).collect();
    queue.0.add(wtf_core::ai::search::index_job(targets, indexer(&app, &ai, &fuk), config_now()))?;
    Ok(())
}

/// Queue Transcribe on `targets`: the language worked out, speakers told
/// apart when pyannote is there.
#[tauri::command]
fn ai_transcribe(
    targets: Vec<TargetDto>,
    app: State<'_, App>,
    ai: State<'_, AiState>,
    fuk: State<'_, FukState>,
    queue: State<'_, Tasks>,
) -> Result<(), String> {
    use wtf_core::ai::transcribe::{Opts, transcribe_job};
    let targets = targets.into_iter().map(Target::from).collect();
    queue.0.add(transcribe_job(targets, indexer(&app, &ai, &fuk), config_now(), Opts::default()))?;
    Ok(())
}

/// `target`'s transcript for the large view; null when it has none. Starts
/// the backend if need be (cheap: no model is loaded to read one).
#[tauri::command]
async fn ai_transcript(
    target: TargetDto,
    ai: State<'_, AiState>,
) -> Result<Option<wtf_core::ai::transcribe::Transcript>, String> {
    let ai = ai.0.clone();
    blocking(move || wtf_core::ai::transcribe::transcript(&ai, &config_now(), &Target::from(target))).await
}

/// Call one of `target`'s speakers `name` (empty: "Speaker N" again).
#[tauri::command]
async fn ai_speaker(
    target: TargetDto,
    label: String,
    name: String,
    ai: State<'_, AiState>,
) -> Result<(), String> {
    let ai = ai.0.clone();
    blocking(move || {
        wtf_core::ai::transcribe::name_speaker(&ai, &config_now(), &Target::from(target), &label, &name)
    })
    .await
}

/// Each path's size and modification time (ms), null for one that can't be
/// read: a listing has neither (it never stats), so the UI asks when it
/// filters or sorts by them.
#[tauri::command]
async fn file_stats(paths: Vec<PathBuf>) -> Result<Vec<Option<(u64, i64)>>, String> {
    blocking(move || {
        Ok(paths.iter().map(|p| wtf_core::meta::stat(p).ok().map(|(n, t)| (n, t / 1_000_000))).collect())
    })
    .await
}

/// Search the index (`q`, or items like `like`), and show what it found
/// as a listing of its own, superseding the folder's: the items stream
/// over `on_event` as a folder's do.
#[tauri::command]
async fn ai_search(
    search: SearchDto,
    on_event: Channel<UiEvent>,
    app: State<'_, App>,
    ai: State<'_, AiState>,
    fuk: State<'_, FukState>,
) -> Result<ResultsDto, String> {
    use wtf_core::ai::search;
    let ix = indexer(&app, &ai, &fuk);
    let (ai, fuk) = (ai.0.clone(), fuk.0.clone());
    let SearchDto { q, like, within: dir, look, closest, excluded, unindexed } = search;
    let within: Vec<PathBuf> = dir.iter().map(PathBuf::from).collect();
    let (name, found, items, of) = blocking(move || {
        let config = config_now();
        if let (true, Some(dir)) = (unindexed, within.first()) {
            let (paths, of) = search::unindexed(&ix, &config, dir)?;
            let items = wtf_core::group::find_items(&paths);
            let hits = paths.into_iter().map(|p| (p, search::Hit::default())).collect();
            let found = search::Found { hits, ..Default::default() };
            let name = dir.file_name().unwrap_or(dir.as_os_str()).to_string_lossy().into_owned();
            return Ok((format!("Not indexed in {name}"), found, items, Some(of)));
        }
        let reach = search::Reach { closest, excluded, limit: SEARCH_LIMIT };
        let (name, found) = match (q.as_deref().map(str::trim), like) {
            (Some(q), _) if !q.is_empty() => {
                let look = look.as_deref().unwrap_or("all");
                // A phrase has its own quotes.
                let quoted =
                    if q.contains(['"', '“', '”']) { q.to_owned() } else { format!("“{q}”") };
                let name = match look {
                    "seen" => format!("{quoted} in pictures"),
                    "said" => format!("{quoted} in what's said"),
                    _ => quoted,
                };
                (name, search::search(&ai, &config, q, look, &within, reach)?)
            }
            (_, Some(like)) => {
                let like = Target::from(like);
                (
                    format!("Like {}", like.display_name()),
                    search::similar(&ai, &config, &like, &within, reach)?,
                )
            }
            _ => return Err("Search for what?".into()),
        };
        let mut found = found;
        let items = search::items(&mut found.hits);
        // A search is quick and asked for, so it doesn't wait for FUK; but
        // it doesn't leave its models on the GPU under FUK's job either.
        std::thread::spawn(move || {
            if ai.shares_gpu(&config.ai) && fuk.busy() {
                let _ = ai.unload(&config.ai);
            }
        });
        Ok((name, found, items, None))
    })
    .await?;
    let search::Found { hits, counts } = found;
    let (mut found, mut scores, mut missing) = (Vec::new(), Vec::new(), 0);
    for ((_, hit), item) in hits.into_iter().zip(items) {
        match item {
            Some(item) => {
                scores.push(dto::HitDto {
                    slot: found.len(),
                    score: hit.score,
                    t: hit.t,
                    line: hit.line,
                    stack: hit.stack,
                });
                found.push(item);
            }
            None => missing += 1,
        }
    }
    let near = found
        .iter()
        .find_map(|i| i.path.parent().filter(|d| wtf_core::storage::classify(d).is_remote()))
        .or_else(|| found.first().and_then(|i| i.path.parent()))
        .map(Path::to_path_buf)
        .unwrap_or_else(|| app.start_dir.clone());
    let mut sink = app.sink.lock().expect("sink lock");
    let opened = app.core.open_list(found, &near);
    *sink = Some((opened.req, on_event));
    Ok(ResultsDto {
        req: opened.req,
        name,
        within: dir,
        storage: (&opened.storage).into(),
        hits: scores,
        missing,
        counts,
        of,
    })
}

// ── Tasks ───────────────────────────────────────────────────────────────

/// The task queue (transcodes and the like). Its jobs report through the
/// `task` app event, as pulls do.
struct Tasks(Tasker);

/// FUK, for its tasks (SDR → HDR, Upres): asked, never started.
struct FukState(Arc<wtf_core::fuk::Fuk>);

/// The built-in tasks, in the menu's order, then FUK's (each saying why it
/// can't run, when FUK isn't there), then config.toml's `[[task]]`s.
#[tauri::command]
async fn task_presets(fuk: State<'_, FukState>) -> Result<Vec<PresetDto>, String> {
    let fuk = fuk.0.clone();
    // Asking FUK is a request on this machine: off the IPC thread.
    blocking(move || {
        let config = config_now();
        let state = fuk.state();
        Ok(tasks::ffmpeg::PRESETS
            .iter()
            .map(PresetDto::from)
            .chain([PresetDto::subtitles(), PresetDto::fuk_hdr(&state), PresetDto::fuk_upres(&state)])
            .chain(tasks::recipe::listed(&config).into_iter().map(PresetDto::from))
            .collect())
    })
    .await
}

/// What running `spec` on `targets` would make: each one's output, or why
/// it can't run. Names already taken (on disk, by queued jobs, or by an
/// earlier item here) get their ` (2)`.
#[tauri::command]
async fn task_preview(
    targets: Vec<TargetDto>,
    spec: SpecDto,
    app: State<'_, App>,
    queue: State<'_, Tasks>,
    ai: State<'_, AiState>,
    fuk: State<'_, FukState>,
) -> Result<Vec<TaskPreviewDto>, String> {
    if spec.is_fuk() {
        let (fuk, taken) = (fuk.0.clone(), queue.0.reserved());
        return blocking(move || fuk_jobs(targets, spec, fuk, taken).map(|(rows, _)| rows)).await;
    }
    if spec.is_subtitles() {
        let ix = indexer(&app, &ai, &fuk);
        let taken = queue.0.reserved();
        return blocking(move || subtitle_jobs(targets, spec, ix, taken).map(|(rows, _)| rows)).await;
    }
    let spec = spec.spec()?;
    let thumbs = app.core.thumbnailer();
    let mut taken = queue.0.reserved();
    blocking(move || {
        let config = config_now();
        let targets = tasks::ffmpeg::targets_for(
            targets.into_iter().map(Target::from).collect(),
            &spec.preset,
            &config,
        )?;
        Ok(targets
            .into_iter()
            .map(|target| {
                let name = target.display_name();
                let row = |output: Option<&Path>, error: Option<String>, skip, replaces| TaskPreviewDto {
                    name: name.clone(),
                    output: output.map(path_str),
                    error,
                    skip,
                    replaces,
                };
                match tasks::ffmpeg::plan(&target, &spec, &thumbs, &config) {
                    // A proxy: its own name or nothing.
                    Ok(job) if job.replace => {
                        if taken.contains(&job.output) {
                            row(None, Some(format!("{}: already queued", job.output.display())), false, false)
                        } else if tasks::ffmpeg::up_to_date(&target, &job) {
                            row(Some(&job.output), None, true, false)
                        } else {
                            taken.push(job.output.clone());
                            row(Some(&job.output), None, false, job.output.exists())
                        }
                    }
                    Ok(job) => {
                        let out = tasks::unique(&job.output, &taken);
                        taken.push(out.clone());
                        row(Some(&out), None, false, false)
                    }
                    Err(e) => row(None, Some(e), false, false),
                }
            })
            .collect())
    })
    .await
}

/// Queue `spec` for each of `targets` (a folder: what's in it, all the way
/// down); resolves to how many were queued, why the rest weren't, and how
/// many were left alone as up to date.
#[tauri::command]
async fn task_run(
    targets: Vec<TargetDto>,
    spec: SpecDto,
    app: State<'_, App>,
    queue: State<'_, Tasks>,
    ai: State<'_, AiState>,
    fuk: State<'_, FukState>,
) -> Result<(usize, Vec<String>, usize), String> {
    if spec.is_subtitles() || spec.is_fuk() {
        let taken = queue.0.reserved();
        let (_, jobs) = if spec.is_fuk() {
            let fuk = fuk.0.clone();
            blocking(move || fuk_jobs(targets, spec, fuk, taken)).await?
        } else {
            let ix = indexer(&app, &ai, &fuk);
            blocking(move || subtitle_jobs(targets, spec, ix, taken)).await?
        };
        let (mut queued, mut errors) = (0, Vec::new());
        for job in jobs {
            match job.and_then(|j| queue.0.add(j)) {
                Ok(_) => queued += 1,
                Err(e) => errors.push(e),
            }
        }
        return Ok((queued, errors, 0));
    }
    let spec = spec.spec()?;
    let thumbs = app.core.thumbnailer();
    // Planning reads headers (over the network): off the IPC thread.
    let planned = blocking(move || {
        let config = config_now();
        let targets = tasks::ffmpeg::targets_for(
            targets.into_iter().map(Target::from).collect(),
            &spec.preset,
            &config,
        )?;
        Ok(targets
            .into_iter()
            .map(|t| {
                let job = tasks::ffmpeg::plan(&t, &spec, &thumbs, &config)?;
                // None: up to date, left alone.
                Ok((!(job.replace && tasks::ffmpeg::up_to_date(&t, &job))).then_some(job))
            })
            .collect::<Vec<Result<Option<_>, String>>>())
    })
    .await?;
    let (mut queued, mut errors, mut skipped) = (0, Vec::new(), 0);
    for job in planned {
        match job.and_then(|j| j.map(|j| queue.0.add(j)).transpose()) {
            Ok(Some(_)) => queued += 1,
            Ok(None) => skipped += 1,
            Err(e) => errors.push(e),
        }
    }
    Ok((queued, errors, skipped))
}

/// A subtitle job per item, and the dialog's row for it.
type Planned = (Vec<TaskPreviewDto>, Vec<Result<tasks::Job, String>>);

/// The subtitle jobs for `targets` (folders: their videos and sound
/// files), with the dialog's rows: each one's file, or why it can't.
fn subtitle_jobs(
    targets: Vec<TargetDto>,
    spec: SpecDto,
    ix: Arc<wtf_core::ai::search::Indexer>,
    mut taken: Vec<PathBuf>,
) -> Result<Planned, String> {
    use wtf_core::ai::transcribe::subtitles_job;
    let config = config_now();
    let opts = spec.transcribe_opts();
    let format = spec.codec().unwrap_or("srt").to_owned();
    let place = spec.spec()?.place;
    let targets: Vec<Target> = targets.into_iter().map(Target::from).collect();
    let targets = tasks::ffmpeg::sound_in(&targets, tasks::ffmpeg::MOST, &config)?.items;
    let (mut rows, mut jobs) = (Vec::new(), Vec::new());
    for t in targets {
        let name = t.display_name();
        let row = |output: Option<String>, error: Option<String>| TaskPreviewDto {
            name: name.clone(),
            output,
            error,
            skip: false,
            replaces: false,
        };
        match subtitles_job(&t, &format, &place, opts.clone(), ix.clone(), config.clone()) {
            Ok(job) => {
                let out = tasks::unique(&job.output, &taken);
                taken.push(out.clone());
                rows.push(row(Some(path_str(&out)), None));
                jobs.push(Ok(job));
            }
            Err(e) => {
                rows.push(row(None, Some(e.clone())));
                jobs.push(Err(e));
            }
        }
    }
    Ok((rows, jobs))
}

/// FUK's jobs (SDR → HDR, Upres) for `targets` (folders: what in them the
/// task takes), with the dialog's rows. None if FUK can't run it now.
fn fuk_jobs(
    targets: Vec<TargetDto>,
    spec: SpecDto,
    fuk: Arc<wtf_core::fuk::Fuk>,
    mut taken: Vec<PathBuf>,
) -> Result<Planned, String> {
    use wtf_core::fuk::{self, State};
    let config = config_now();
    let hdr = spec.is_hdr();
    match fuk.state() {
        State::Off(why) => return Err(why),
        State::Ready(c) if hdr => c.hdr.map(|_| ())?,
        State::Ready(_) => {}
    }
    let (hdr_opts, upres_opts) = (spec.hdr_opts(), spec.upres_opts());
    let place = spec.spec()?.place;
    let keep = |t: &Target| if hdr { fuk::hdr_takes(t).is_ok() } else { fuk::upres_takes(t).is_ok() };
    let targets = tasks::ffmpeg::kept_in(
        targets.into_iter().map(Target::from).collect(),
        tasks::ffmpeg::MOST,
        &config,
        &keep,
    )?;
    let (mut rows, mut jobs) = (Vec::new(), Vec::new());
    for t in targets {
        let job = if hdr {
            fuk::hdr_job(&t, &place, hdr_opts.clone(), fuk.clone(), &config)
        } else {
            fuk::upres_job(&t, &place, upres_opts.clone(), fuk.clone(), &config)
        };
        let (output, error) = match &job {
            Ok(job) => {
                let out = tasks::unique(&job.output, &taken);
                taken.push(out.clone());
                (Some(path_str(&out)), None)
            }
            Err(e) => (None, Some(e.clone())),
        };
        rows.push(TaskPreviewDto { name: t.display_name(), output, error, skip: false, replaces: false });
        jobs.push(job);
    }
    Ok((rows, jobs))
}

#[tauri::command]
fn task_jobs(queue: State<'_, Tasks>) -> Vec<TaskJobDto> {
    queue.0.jobs().iter().map(TaskJobDto::from).collect()
}

/// "cancel" | "retry" a job, or "clear" the finished ones.
#[tauri::command]
fn task_control(action: String, id: Option<u64>, queue: State<'_, Tasks>) -> Result<(), String> {
    match (action.as_str(), id) {
        ("cancel", Some(id)) => queue.0.cancel(id),
        ("retry", Some(id)) => queue.0.retry(id),
        ("clear", _) => queue.0.clear_finished(),
        _ => return Err(format!("Unknown task action {action}")),
    }
    Ok(())
}

/// What `project`'s manifest says was pulled: sources, for the badges.
#[tauri::command]
async fn pulled(project: String) -> Result<Vec<String>, String> {
    blocking(move || {
        Ok(project::pulls(&Project::at(Path::new(&project))).into_iter().map(|p| p.source).collect())
    })
    .await
}

/// Our own argument: the folder to open, else the home folder.
fn start_dir_from_args() -> PathBuf {
    std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .and_then(|p| std::path::absolute(p).ok())
        .filter(|p| Path::is_dir(p))
        .unwrap_or_else(places::home_dir)
}

fn main() {
    let (core, mut events) = Core::start();
    let _ = dto::LOOK.set(core.thumbnailer().look);
    let sink: Sink = Arc::default();

    let forward = sink.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(ev) = events.recv().await {
            let req = ev.req();
            let guard = forward.lock().expect("sink lock");
            let Some((current, channel)) = guard.as_ref() else { continue };
            if *current != req {
                continue; // a folder we've already left
            }
            if let Some(ui) = UiEvent::from_core(ev) {
                // Fails only if the window is gone; the next open_dir replaces it.
                let _ = channel.send(ui);
            }
        }
    });

    let cache_dir = core.cache_dir().to_path_buf();
    let ai = Arc::new(wtf_core::ai::Ai::new(paths::cache_dir().join("ai.log")));
    // A FUK job gets the whole GPU: our own models leave it first.
    let ours = ai.clone();
    let fuk =
        wtf_core::fuk::Fuk::new().with_room(move |cancelled| ours.make_room(&config_now().ai, cancelled));
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        // Playback frames, from RAM (see `dto::frame_response`). Each waits on
        // its own thread: a frame being made can take a while.
        .register_asynchronous_uri_scheme_protocol("wtfframe", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            let uri = request.uri().clone();
            std::thread::spawn(move || {
                let state = app.state::<App>();
                responder.respond(dto::frame_response(&state.core, &uri));
            });
        })
        .setup(move |app| {
            // The webview may load images from the thumbnail cache and
            // nowhere else on disk.
            app.asset_protocol_scope().allow_directory(&cache_dir, true)?;
            let handle = app.handle().clone();
            let queue = Arc::new(Puller::start(move |job| {
                let _ = handle.emit("pull", PullJobDto::from(job));
            }));
            app.state::<App>().ops.copy_through(queue.clone());
            app.manage(Pulls(queue));
            let handle = app.handle().clone();
            let tools = app.state::<App>().core.thumbnailer().tools.clone();
            app.manage(Tasks(Tasker::start(tools, config_now().tasks.jobs, move |job| {
                let _ = handle.emit("task", TaskJobDto::from(job));
            })));
            Ok(())
        })
        .manage(Arc::new(clip::Clip::default()))
        .manage(AiState(ai))
        .manage(FukState(Arc::new(fuk)))
        .manage(App {
            audio: Arc::new(audio::Audio::start(core.thumbnailer().tools.clone())),
            core,
            ops: Arc::default(),
            sink,
            start_dir: start_dir_from_args(),
        })
        .invoke_handler(tauri::generate_handler![
            start_dir,
            places,
            open_dir,
            want_thumbs,
            inspect,
            view_frame,
            scrub_frame,
            drag_out,
            nuke_reads,
            colour_spaces,
            colour_set,
            group_set,
            audio_play,
            audio_stop,
            audio_clock,
            audio_volume,
            play_open,
            play_steer,
            play_cached,
            play_why,
            play_close,
            resolve_path,
            new_folder,
            clip_set,
            clip_peek,
            paste,
            rename,
            move_items,
            trash_items,
            undo,
            undo_label,
            open_with_list,
            open_with,
            open_item,
            project_for,
            project_at,
            pull_preview,
            pull,
            pull_jobs,
            pull_control,
            task_presets,
            task_preview,
            task_run,
            task_jobs,
            task_control,
            pulled,
            ai_status,
            ai_index,
            ai_search,
            file_stats,
            ai_transcribe,
            ai_transcript,
            ai_speaker,
            ai_start,
            ai_unload
        ])
        .build(tauri::generate_context!())
        .expect("error while running WTF")
        .run(|app, event| {
            // The backend started here goes with us (it also watches for
            // that itself, in case WTF dies instead).
            if let tauri::RunEvent::Exit = event {
                app.state::<AiState>().0.stop();
            }
        });
}
