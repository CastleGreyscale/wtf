//! The task queue (spec: tasks): media jobs such as transcodes and proxies,
//! run by ffmpeg, a few at once.
//!
//! - **One job, one output.** `ffmpeg::plan` turns an item and a task into
//!   a `Job`: what to run and the file it makes. The queue only runs them.
//! - **Three ways to run.** `Run::Direct` is one ffmpeg, its progress read
//!   from `-progress`. `Run::Piped` is what "as shown" needs for linear
//!   pictures (EXR): one ffmpeg decodes to float, the viewer's own
//!   `Transform` makes display values here, and a second ffmpeg encodes,
//!   so the file looks as the large view does, highlights and all.
//!   `Run::Work` is WTF's own code (indexing for search, subtitles): it
//!   reports progress and checks for cancel, and makes either no file
//!   (`Output::None`) or one, written to `Progress::part`.
//! - **No half files.** ffmpeg writes `.<name>.wtfpart.<ext>` beside the
//!   output (a folder of frames: `.<name>.wtfpart/`), renamed once it's
//!   finished; a failed or cancelled job's part is removed.
//! - **Gaps.** A sequence with missing frames is read a run of frames at a
//!   time (`Segment`s, or one `Step` each); a movie holds the last frame
//!   over a gap, frames out keep the source's numbers.
//! - **Never overwrite.** An output name that's taken, on disk or by a job
//!   still to finish, gets ` (2)`, ` (3)`... (`unique`). Nothing is written
//!   on a server share.

pub mod burn;
pub mod ffmpeg;
pub mod recipe;

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::color::{Space, Transform, View};
use crate::ops::Target;
use crate::storage;
use crate::tools::Tools;

pub type JobId = u64;

/// Progress is reported at most this often per job.
const PROGRESS_EVERY: Duration = Duration::from_millis(200);
/// How much of ffmpeg's error output a failed job keeps.
const LOG_KEEP: usize = 4000;
/// Stands for the output file in a job's ffmpeg arguments: the part file
/// it writes is only named when the job runs.
pub const OUT: &str = "{out}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Queued => "queued",
            Status::Running => "running",
            Status::Done => "done",
            Status::Failed => "failed",
            Status::Cancelled => "cancelled",
        }
    }

    pub fn finished(self) -> bool {
        matches!(self, Status::Done | Status::Failed | Status::Cancelled)
    }
}

/// A job ready to run.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    /// The item's name (`plate.####.exr`).
    pub name: String,
    /// The task, as the UI names it ("Review · H.264").
    pub task: String,
    /// The file or `####` path it reads.
    pub source: String,
    /// The file it makes, or the folder its frames go in.
    pub output: PathBuf,
    pub kind: Output,
    /// Frames it will write, for progress; 0 when unknown.
    pub frames: u64,
    pub run: Run,
    /// The output keeps its name and replaces an older one (a proxy, which
    /// Resolve finds by name) rather than getting ` (2)`.
    pub replace: bool,
}

/// What a job makes.
#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    /// One file (a movie, a still).
    File,
    /// A folder of frames, `prefix` + the number at `pad` digits + `.ext`;
    /// `OUT` stands for that pattern (`%04d`) in the folder. When the
    /// frames were written one after another but came from a gappy
    /// sequence, `renumber` holds each one's real number, in order.
    Frames { prefix: String, pad: usize, ext: String, renumber: Vec<u64> },
    /// No file: the job's work is elsewhere (the search index). Its
    /// `output` is empty, and is neither checked nor kept unique.
    None,
}

impl Output {
    /// The frame pattern for ffmpeg (`plate.%04d.dpx`).
    pub fn pattern(&self) -> Option<String> {
        match self {
            Output::File | Output::None => None,
            Output::Frames { prefix, pad, ext, .. } => Some(format!("{prefix}%0{pad}d.{ext}")),
        }
    }
}

/// One ffmpeg run; `cwd` is where it runs (a `.cube` it names).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Step {
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
}

impl Step {
    pub fn new(args: Vec<String>) -> Step {
        Step { args, cwd: None }
    }
}

/// A decoder of a piped job, then its last frame `hold` more times (a
/// gap in a sequence, in a movie).
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub step: Step,
    pub hold: u64,
}

/// What a piped job's decoders write and what reaches the encoder.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pix {
    /// Planar float (gbrpf32le, gbrapf32le with `alpha`) through `space`
    /// and `view` to 16-bit display RGB (rgb48le, rgba64le), alpha as is.
    Display { space: Space, view: View, alpha: bool },
    /// 16-bit RGB (rgb48le, rgba64le with `alpha`), passed on as it is.
    Rgb16 { alpha: bool },
}

impl Pix {
    pub fn alpha(self) -> bool {
        match self {
            Pix::Display { alpha, .. } | Pix::Rgb16 { alpha } => alpha,
        }
    }

    /// Bytes per pixel in, and out.
    fn sizes(self) -> (usize, usize) {
        let c = if self.alpha() { 4 } else { 3 };
        match self {
            Pix::Display { .. } => (c * 4, c * 2),
            Pix::Rgb16 { .. } => (c * 2, c * 2),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Run {
    /// ffmpeg runs, one after another.
    Direct(Vec<Step>),
    /// The `decode` segments in turn write `w`×`h` frames to stdout, as
    /// `pix` says; they reach `encode`'s stdin one after another.
    Piped { decode: Vec<Segment>, encode: Step, w: u32, h: u32, pix: Pix },
    /// WTF's own code, on the worker.
    Work(Work),
}

/// The body of a `Run::Work` job, given its `Progress`. Cancel is
/// cooperative: it checks `cancelled()` between pieces and returns; an
/// `Err` is the job's failure message.
pub type WorkFn = dyn Fn(&Progress) -> Result<(), String> + Send + Sync;

/// A `Run::Work` job: what it does, and what its count counts ("items").
#[derive(Clone)]
pub struct Work {
    pub unit: &'static str,
    pub run: Arc<WorkFn>,
}

impl Work {
    pub fn new(
        unit: &'static str,
        run: impl Fn(&Progress) -> Result<(), String> + Send + Sync + 'static,
    ) -> Work {
        Work { unit, run: Arc::new(run) }
    }
}

impl std::fmt::Debug for Work {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Work({})", self.unit)
    }
}

impl PartialEq for Work {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.run, &other.run)
    }
}

/// What a `Run::Work` job is told and asks while it runs.
pub struct Progress<'a> {
    inner: &'a Inner,
    id: JobId,
    last: Mutex<Instant>,
    part: Option<&'a Path>,
}

impl Progress<'_> {
    /// Where a job with an output writes it (renamed to the output once
    /// the job is done); None for `Output::None`.
    pub fn part(&self) -> Option<&Path> {
        self.part
    }

    /// `n` of the job's `frames` done (in its unit).
    pub fn done(&self, n: u64) {
        self.inner.advance(self.id, n, &mut lock(&self.last));
    }

    /// The count it's out of, once it knows (a folder, walked).
    pub fn total(&self, n: u64) {
        if let Some(e) = self.inner.lock().jobs.iter_mut().find(|e| e.view.id == self.id) {
            e.view.frames = n;
        }
        self.inner.emit(self.id);
    }

    /// Held up by something (None: going again).
    pub fn waiting(&self, why: Option<&str>) {
        if let Some(e) = self.inner.lock().jobs.iter_mut().find(|e| e.view.id == self.id) {
            e.view.waiting = why.map(str::to_owned);
        }
        self.inner.emit(self.id);
    }

    /// `item` failed, and why; the job goes on. `outcome` says so at the end.
    pub fn failed(&self, item: &Target, why: &str) {
        let path = item.colour_key();
        // It's listed by its name: the path again only hides the reason.
        let why = why.strip_prefix(&format!("{}: ", path.display())).unwrap_or(why);
        if let Some(e) = self.inner.lock().jobs.iter_mut().find(|e| e.view.id == self.id) {
            e.view.failed += 1;
            if e.view.failures.len() < MOST_FAILURES {
                e.view.failures.push(Failure { name: item.display_name(), path, why: plain_error(why) });
            }
        }
    }

    /// How a job over many items went: an error counting those that
    /// `failed`, if any did ("2 of 40 couldn't be indexed").
    pub fn outcome(&self, verb: &str) -> Result<(), String> {
        let st = self.inner.lock();
        match st.jobs.iter().find(|e| e.view.id == self.id).map(|e| (e.view.failed, e.view.frames)) {
            Some((n, of)) if n > 0 => Err(format!("{n} of {of} couldn't be {verb}")),
            _ => Ok(()),
        }
    }

    /// Has the job been cancelled? Stop as soon as it can.
    pub fn cancelled(&self) -> bool {
        self.inner.cancelled(self.id)
    }
}

/// The most failures a job keeps the reasons of.
const MOST_FAILURES: usize = 1000;

/// An item a job over many couldn't do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub name: String,
    /// Where it is (a sequence: its `####` path).
    pub path: PathBuf,
    pub why: String,
}

/// ffmpeg's error without its `[out#0/mjpeg @ 0x5973a2b14a80]` tags: an
/// address that differs every time, so the same error never looks the same.
fn plain_error(e: &str) -> String {
    let mut s = e.trim();
    while let Some((tag, rest)) = s.strip_prefix('[').and_then(|s| s.split_once(']')) {
        if !tag.contains(" @ 0x") {
            break;
        }
        s = rest.trim_start();
    }
    s.to_owned()
}

/// A job as the UI sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobView {
    pub id: JobId,
    pub name: String,
    pub task: String,
    pub source: String,
    pub output: PathBuf,
    pub status: Status,
    pub frames: u64,
    pub frames_done: u64,
    /// What `frames` counts: "frames", or a `Run::Work`'s unit.
    pub unit: &'static str,
    /// Running, but held up, and by what.
    pub waiting: Option<String>,
    pub error: Option<String>,
    /// Over many items: how many failed, and which (`MOST_FAILURES`).
    pub failed: u64,
    pub failures: Vec<Failure>,
}

struct Entry {
    view: JobView,
    job: Job,
    /// Set by cancel; the running job's processes are killed.
    cancel: bool,
    /// The running job's ffmpeg processes.
    children: Vec<Arc<Mutex<Child>>>,
}

struct State {
    jobs: Vec<Entry>,
    queue: VecDeque<JobId>,
    next: JobId,
    shutdown: bool,
}

type Listener = Box<dyn Fn(&JobView) + Send + Sync>;

struct Inner {
    state: Mutex<State>,
    wake: Condvar,
    listener: Listener,
    tools: Tools,
}

/// The queue and its workers. Dropping it kills what's running.
pub struct Tasker {
    inner: Arc<Inner>,
}

impl Tasker {
    /// Start `workers` workers (at least one). `listener` gets every change
    /// to a job, throttled while one runs.
    pub fn start(
        tools: Tools,
        workers: usize,
        listener: impl Fn(&JobView) + Send + Sync + 'static,
    ) -> Tasker {
        let inner = Arc::new(Inner {
            state: Mutex::new(State { jobs: Vec::new(), queue: VecDeque::new(), next: 1, shutdown: false }),
            wake: Condvar::new(),
            listener: Box::new(listener),
            tools,
        });
        for i in 0..workers.max(1) {
            let worker = inner.clone();
            std::thread::Builder::new()
                .name(format!("wtf-task-{i}"))
                .spawn(move || worker.work())
                .expect("spawn task worker");
        }
        Tasker { inner }
    }

    /// Queue `job`. Its output name is made unique here, against the disk
    /// and the jobs still to finish; one on a server share is refused.
    pub fn add(&self, mut job: Job) -> Result<JobId, String> {
        let file = job.kind != Output::None;
        if file {
            writable(&job.output)?;
        }
        let mut st = self.inner.lock();
        if file && !job.replace {
            job.output = unique(&job.output, &taken(&st));
        } else if file && taken(&st).contains(&job.output) {
            return Err(format!("{}: already queued", job.output.display()));
        }
        let id = st.next;
        st.next += 1;
        let view = JobView {
            id,
            name: job.name.clone(),
            task: job.task.clone(),
            source: job.source.clone(),
            output: job.output.clone(),
            status: Status::Queued,
            frames: job.frames,
            frames_done: 0,
            unit: match &job.run {
                Run::Work(w) => w.unit,
                _ => "frames",
            },
            waiting: None,
            error: None,
            failed: 0,
            failures: Vec::new(),
        };
        st.jobs.push(Entry { view: view.clone(), job, cancel: false, children: Vec::new() });
        st.queue.push_back(id);
        drop(st);
        (self.inner.listener)(&view);
        self.inner.wake.notify_one();
        Ok(id)
    }

    /// Outputs of the jobs still to finish: names `unique` steers around.
    pub fn reserved(&self) -> Vec<PathBuf> {
        taken(&self.inner.lock())
    }

    /// Every job, oldest first.
    pub fn jobs(&self) -> Vec<JobView> {
        self.inner.lock().jobs.iter().map(|e| e.view.clone()).collect()
    }

    /// Stop a job: a queued one is dropped from the queue, a running one's
    /// ffmpeg is killed and its part file removed.
    pub fn cancel(&self, id: JobId) {
        let mut st = self.inner.lock();
        let queued = st.queue.contains(&id);
        let Some(e) = st.jobs.iter_mut().find(|e| e.view.id == id) else { return };
        if e.view.status.finished() {
            return;
        }
        if queued {
            e.view.status = Status::Cancelled;
            let view = e.view.clone();
            st.queue.retain(|q| *q != id);
            drop(st);
            (self.inner.listener)(&view);
            return;
        }
        e.cancel = true;
        for c in &e.children {
            let _ = lock(c).kill();
        }
    }

    /// Queue a failed or cancelled job again, under a fresh output name if
    /// its old one has since been taken.
    pub fn retry(&self, id: JobId) {
        let mut st = self.inner.lock();
        let others = taken(&st);
        let Some(e) = st.jobs.iter_mut().find(|e| e.view.id == id) else { return };
        if !matches!(e.view.status, Status::Failed | Status::Cancelled) {
            return;
        }
        let file = e.job.kind != Output::None;
        if file && !e.job.replace {
            e.job.output = unique(&e.job.output, &others);
        } else if file && others.contains(&e.job.output) {
            return;
        }
        e.view.output = e.job.output.clone();
        e.view.status = Status::Queued;
        e.view.error = None;
        e.view.failed = 0;
        e.view.failures.clear();
        e.view.frames_done = 0;
        e.cancel = false;
        let view = e.view.clone();
        st.queue.push_back(id);
        drop(st);
        (self.inner.listener)(&view);
        self.inner.wake.notify_one();
    }

    /// Forget finished jobs (the list in the UI).
    pub fn clear_finished(&self) {
        self.inner.lock().jobs.retain(|e| !e.view.status.finished());
    }
}

impl Drop for Tasker {
    fn drop(&mut self) {
        let mut st = self.inner.lock();
        st.shutdown = true;
        for e in &mut st.jobs {
            e.cancel = true;
            for c in &e.children {
                let _ = lock(c).kill();
            }
        }
        drop(st);
        self.inner.wake.notify_all();
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn taken(st: &State) -> Vec<PathBuf> {
    st.jobs
        .iter()
        .filter(|e| !e.view.status.finished() && e.job.kind != Output::None)
        .map(|e| e.job.output.clone())
        .collect()
}

/// Refuse an output on a server share (or under a folder that is).
pub fn writable(output: &Path) -> Result<(), String> {
    let probe = output.ancestors().find(|a| a.exists()).unwrap_or(output);
    if storage::classify(probe).is_remote() {
        let dir = output.parent().unwrap_or(output);
        return Err(format!("{} is on a server share: WTF never writes there", dir.display()));
    }
    Ok(())
}

/// `path`, or `name (2).ext`, `name (3).ext`... the first that's neither on
/// disk nor in `taken`.
pub fn unique(path: &Path, taken: &[PathBuf]) -> PathBuf {
    let free = |p: &Path| !taken.iter().any(|t| t == p) && std::fs::symlink_metadata(p).is_err();
    if free(path) {
        return path.to_path_buf();
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (2..)
        .map(|n| path.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|p| free(p))
        .expect("some number is free")
}

/// Where a job writes until it's finished: hidden, beside the output, with
/// its extension (ffmpeg picks the format by it); a folder of frames, a
/// hidden folder.
pub fn part_path(output: &Path, kind: &Output) -> PathBuf {
    let name = output.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if let Output::Frames { .. } = kind {
        return output.with_file_name(format!(".{name}.wtfpart"));
    }
    let stem = output.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = output.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    output.with_file_name(format!(".{stem}.wtfpart{ext}"))
}

/// Remove a part file or folder.
fn remove(part: &Path) {
    if part.is_dir() {
        let _ = std::fs::remove_dir_all(part);
    } else {
        let _ = std::fs::remove_file(part);
    }
}

/// Why a job stopped early.
enum Halt {
    Cancelled,
    Error(String),
}

impl From<String> for Halt {
    fn from(e: String) -> Self {
        Halt::Error(e)
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn work(self: Arc<Self>) {
        loop {
            let (id, job) = {
                let mut st = self.lock();
                loop {
                    if st.shutdown {
                        return;
                    }
                    if let Some(id) = st.queue.pop_front() {
                        let e = st.jobs.iter_mut().find(|e| e.view.id == id).expect("queued job exists");
                        e.view.status = Status::Running;
                        break (id, e.job.clone());
                    }
                    st = self.wake.wait(st).unwrap_or_else(|e| e.into_inner());
                }
            };
            self.emit(id);
            let result = if let (Run::Work(w), Output::None) = (&job.run, &job.kind) {
                self.work_fn(id, w, None)
            } else {
                let part = part_path(&job.output, &job.kind);
                let result = self.run(id, &job, &part);
                let result = result
                    .and_then(|()| finish(&part, &job.output, &job.kind, job.replace).map_err(Halt::Error));
                if result.is_err() {
                    remove(&part);
                }
                result
            };
            let mut st = self.lock();
            if let Some(e) = st.jobs.iter_mut().find(|e| e.view.id == id) {
                e.children.clear();
                match result {
                    Ok(()) => {
                        e.view.status = Status::Done;
                        if e.view.frames > 0 {
                            e.view.frames_done = e.view.frames;
                        }
                    }
                    Err(Halt::Cancelled) => e.view.status = Status::Cancelled,
                    Err(Halt::Error(err)) => {
                        e.view.status = Status::Failed;
                        e.view.error = Some(err);
                    }
                }
            }
            drop(st);
            self.emit(id);
        }
    }

    fn emit(&self, id: JobId) {
        let v = self.lock().jobs.iter().find(|e| e.view.id == id).map(|e| e.view.clone());
        if let Some(v) = v {
            (self.listener)(&v);
        }
    }

    /// Start `cmd` as part of job `id` (killed with it); Err(Cancelled) if
    /// it was cancelled meanwhile.
    fn spawn(&self, id: JobId, mut cmd: Command) -> Result<(Arc<Mutex<Child>>, Log), Halt> {
        cmd.stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("Couldn't start ffmpeg: {e}"))?;
        let log = Log::read(child.stderr.take());
        let child = Arc::new(Mutex::new(child));
        let mut st = self.lock();
        let e = st.jobs.iter_mut().find(|e| e.view.id == id).ok_or(Halt::Cancelled)?;
        e.children.push(child.clone());
        if e.cancel {
            let _ = lock(&child).kill();
            return Err(Halt::Cancelled);
        }
        Ok((child, log))
    }

    fn cancelled(&self, id: JobId) -> bool {
        self.lock().jobs.iter().find(|e| e.view.id == id).is_none_or(|e| e.cancel)
    }

    /// Count `n` frames written; reported every so often.
    fn advance(&self, id: JobId, n: u64, last: &mut Instant) {
        let mut st = self.lock();
        if let Some(e) = st.jobs.iter_mut().find(|e| e.view.id == id) {
            e.view.frames_done = n;
        }
        drop(st);
        if last.elapsed() >= PROGRESS_EVERY {
            *last = Instant::now();
            self.emit(id);
        }
    }

    fn work_fn(&self, id: JobId, w: &Work, part: Option<&Path>) -> Result<(), Halt> {
        let progress = Progress { inner: self, id, last: Mutex::new(Instant::now()), part };
        let result = (w.run)(&progress);
        if self.cancelled(id) {
            return Err(Halt::Cancelled);
        }
        result.map_err(Halt::Error)
    }

    fn run(&self, id: JobId, job: &Job, part: &Path) -> Result<(), Halt> {
        if let Some(dir) = job.output.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        // What OUT stands for: the part file, or the frame pattern in the
        // part folder.
        let out = match job.kind.pattern() {
            Some(pattern) => {
                remove(part);
                std::fs::create_dir_all(part).map_err(|e| format!("{}: {e}", part.display()))?;
                part.join(pattern)
            }
            None => part.to_path_buf(),
        };
        match &job.run {
            Run::Direct(steps) => {
                let mut done = 0;
                for step in steps {
                    done = self.direct(id, step, &out, done)?;
                }
                Ok(())
            }
            Run::Piped { decode, encode, w, h, pix } => self.piped(id, decode, encode, (*w, *h), *pix, &out),
            Run::Work(w) => self.work_fn(id, w, Some(&out)),
        }
    }

    /// ffmpeg running `step`, writing to `out`; `progress` puts its report
    /// on stdout (first: options after the output name belong to nothing).
    fn command(&self, step: &Step, out: &Path, progress: bool) -> Result<Command, Halt> {
        let mut cmd = self.tools.ffmpeg()?;
        cmd.arg("-nostdin").arg("-y");
        if progress {
            cmd.args(["-progress", "pipe:1", "-nostats"]);
        }
        for a in &step.args {
            if a == OUT {
                cmd.arg(out)
            } else {
                cmd.arg(a)
            };
        }
        if let Some(d) = &step.cwd {
            cmd.current_dir(d);
        }
        Ok(cmd)
    }

    /// Run one step, its frames counted on from `done`: the count after.
    fn direct(&self, id: JobId, step: &Step, out: &Path, done: u64) -> Result<u64, Halt> {
        let mut cmd = self.command(step, out, true)?;
        cmd.stdin(Stdio::null()).stdout(Stdio::piped());
        let (child, log) = self.spawn(id, cmd)?;
        let stdout = lock(&child).stdout.take();
        let mut last = Instant::now();
        let mut frames = 0;
        if let Some(stdout) = stdout {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some(n) = line.strip_prefix("frame=").and_then(|n| n.trim().parse::<u64>().ok()) {
                    frames = n;
                    self.advance(id, done + n, &mut last);
                }
            }
        }
        self.wait(id, &child, &log)?;
        Ok(done + frames)
    }

    /// Wait for `child` to end: Ok if it ended well, Cancelled if it was
    /// killed for a cancel, else its error output.
    fn wait(&self, id: JobId, child: &Arc<Mutex<Child>>, log: &Log) -> Result<(), Halt> {
        let status = loop {
            match lock(child).try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) => {}
                Err(e) => return Err(Halt::Error(format!("ffmpeg: {e}"))),
            }
            std::thread::sleep(Duration::from_millis(30));
        };
        if self.cancelled(id) {
            return Err(Halt::Cancelled);
        }
        if status.success() {
            return Ok(());
        }
        Err(Halt::Error(log.error(&status.to_string())))
    }

    fn piped(
        &self,
        id: JobId,
        decode: &[Segment],
        encode: &Step,
        (w, h): (u32, u32),
        pix: Pix,
        out: &Path,
    ) -> Result<(), Halt> {
        let mut enc = self.command(encode, out, false)?;
        enc.stdin(Stdio::piped()).stdout(Stdio::null());
        let (encoder, enc_log) = self.spawn(id, enc)?;
        let Some(input) = lock(&encoder).stdin.take() else {
            let _ = lock(&encoder).kill();
            return Err(Halt::Error("ffmpeg: no pipe".into()));
        };
        let fed = self.feed(id, decode, input, (w as usize, h as usize), pix, out);
        // The encoder's stdin is closed (dropped in feed): it finishes.
        if fed.is_err() {
            let _ = lock(&encoder).kill();
        }
        let encoded = self.wait(id, &encoder, &enc_log);
        if self.cancelled(id) {
            return Err(Halt::Cancelled);
        }
        // An encoder that stopped by itself says why; one killed for a
        // decoder's failure doesn't.
        match fed {
            Err(Halt::Error(e)) if e == STOPPED => encoded.and(Err(Halt::Error(e))),
            Err(e) => Err(e),
            Ok(()) => encoded,
        }
    }

    /// Each segment's frames, then its held ones, through `pix` into the
    /// encoder.
    fn feed(
        &self,
        id: JobId,
        decode: &[Segment],
        mut input: std::process::ChildStdin,
        (w, h): (usize, usize),
        pix: Pix,
        out: &Path,
    ) -> Result<(), Halt> {
        let transform = match pix {
            Pix::Display { space, view, .. } => Some(Transform::new(space, view)),
            Pix::Rgb16 { .. } => None,
        };
        let (size_in, size_out) = pix.sizes();
        let mut frame = vec![0u8; w * h * size_in];
        let mut shown = vec![0u8; if transform.is_some() { w * h * size_out } else { 0 }];
        let (mut n, mut last, mut have) = (0u64, Instant::now(), false);
        let mut write = |bytes: &[u8], n: &mut u64, last: &mut Instant| -> Result<(), Halt> {
            input.write_all(bytes).map_err(|_| Halt::Error(STOPPED.into()))?;
            *n += 1;
            self.advance(id, *n, last);
            Ok(())
        };
        for seg in decode {
            let mut dec = self.command(&seg.step, out, false)?;
            dec.stdin(Stdio::null()).stdout(Stdio::piped());
            let (decoder, log) = self.spawn(id, dec)?;
            let stdout = lock(&decoder).stdout.take();
            let read = (|| {
                let mut stdout = stdout.ok_or_else(|| Halt::Error("ffmpeg: no pipe".into()))?;
                while read_frame(&mut stdout, &mut frame).map_err(|e| format!("reading frames: {e}"))? {
                    have = true;
                    let bytes = match &transform {
                        Some(t) => {
                            display_frame(&frame, &mut shown, w, h, t, pix.alpha());
                            &shown
                        }
                        None => &frame,
                    };
                    write(bytes, &mut n, &mut last)?;
                }
                Ok(())
            })();
            if read.is_err() {
                let _ = lock(&decoder).kill();
            }
            // The decoder's own error first: a broken pipe is the
            // encoder's doing.
            self.wait(id, &decoder, &log).and(read)?;
            // A gap: the last frame again, as many times as it's missing.
            if have {
                for _ in 0..seg.hold {
                    write(if transform.is_some() { &shown } else { &frame }, &mut n, &mut last)?;
                }
            }
        }
        Ok(())
    }
}

/// Why feeding the encoder stopped, when it stopped taking frames.
const STOPPED: &str = "the encoder stopped";

/// Fill `buf` with the next frame: false at the end of the stream.
fn read_frame(r: &mut impl Read, buf: &mut [u8]) -> std::io::Result<bool> {
    let mut got = 0;
    while got < buf.len() {
        match r.read(&mut buf[got..]) {
            Ok(0) if got == 0 => return Ok(false),
            Ok(0) => return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "a short frame")),
            Ok(k) => got += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// Planar float G, B, R(, A) (`frame`) to interleaved 16-bit display
/// RGB(A) (`out`), a band of rows per core; alpha is kept as it is.
pub fn display_frame(frame: &[u8], out: &mut [u8], w: usize, h: usize, transform: &Transform, alpha: bool) {
    let n = w * h;
    let c = if alpha { 4 } else { 3 };
    let plane = |p: usize, i: usize| {
        let at = (p * n + i) * 4;
        f32::from_le_bytes([frame[at], frame[at + 1], frame[at + 2], frame[at + 3]])
    };
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(h.max(1));
    let band = h.div_ceil(threads).max(1);
    let q = |v: f32| ((v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16).to_le_bytes();
    std::thread::scope(|s| {
        for (b, rows) in out.chunks_mut(band * w * c * 2).enumerate() {
            s.spawn(move || {
                for (k, px) in rows.chunks_exact_mut(c * 2).enumerate() {
                    let i = b * band * w + k;
                    let rgb = transform.display([plane(2, i), plane(0, i), plane(1, i)]);
                    for (ch, v) in rgb.into_iter().enumerate() {
                        px[ch * 2..ch * 2 + 2].copy_from_slice(&q(v));
                    }
                    if alpha {
                        let a = plane(3, i);
                        px[6..8].copy_from_slice(&q(if a.is_finite() { a } else { 0.0 }));
                    }
                }
            });
        }
    });
}

/// Rename the finished part to the output; if that name has been taken
/// meanwhile (by hand), the next free one. Frames written one after
/// another for a gappy sequence get their real numbers first.
fn finish(part: &Path, output: &Path, kind: &Output, replace: bool) -> Result<(), String> {
    if let Output::Frames { prefix, pad, ext, renumber } = kind
        && let Some(&first) = renumber.first()
    {
        let name = |f: u64| part.join(format!("{prefix}{f:0pad$}.{ext}"));
        // Written as first, first + 1...; each real number is at least its
        // written one, so last to first never lands on one still to move.
        for (i, &to) in renumber.iter().enumerate().rev() {
            let at = first + i as u64;
            if to != at {
                std::fs::rename(name(at), name(to)).map_err(|e| format!("{}: {e}", name(at).display()))?;
            }
        }
    }
    // A file renames over the one it replaces (on Windows too).
    let to = if replace && matches!(kind, Output::File) { output.to_path_buf() } else { unique(output, &[]) };
    std::fs::rename(part, &to).map_err(|e| format!("{}: {e}", to.display()))
}

/// ffmpeg's error output, gathered on a thread as it comes (a full pipe
/// would stall it), the end of it kept.
struct Log(Arc<Mutex<String>>);

impl Log {
    fn read(stderr: Option<std::process::ChildStderr>) -> Log {
        let text = Arc::new(Mutex::new(String::new()));
        if let Some(mut e) = stderr {
            let into = text.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n) = e.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let mut t = lock(&into);
                    t.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if t.len() > LOG_KEEP * 2 {
                        let cut = t.len() - LOG_KEEP;
                        let cut = (cut..t.len()).find(|&i| t.is_char_boundary(i)).unwrap_or(t.len());
                        t.drain(..cut);
                    }
                }
            });
        }
        Log(text)
    }

    /// The last lines of what ffmpeg said, or how it ended.
    fn error(&self, status: &str) -> String {
        // Let the reader thread catch up with a process that just ended.
        std::thread::sleep(Duration::from_millis(50));
        let t = lock(&self.0);
        let lines: Vec<&str> = t.lines().filter(|l| !l.trim().is_empty()).collect();
        let tail = lines[lines.len().saturating_sub(6)..].join("\n");
        if tail.is_empty() { format!("ffmpeg failed ({status})") } else { format!("ffmpeg: {tail}") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wtf-tasks-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn unique_names_step_past_files_and_queued_outputs() {
        let dir = temp("unique");
        let out = dir.join("plate_review.mp4");
        assert_eq!(unique(&out, &[]), out);
        std::fs::write(&out, b"").unwrap();
        assert_eq!(unique(&out, &[]), dir.join("plate_review (2).mp4"));
        assert_eq!(unique(&out, &[dir.join("plate_review (2).mp4")]), dir.join("plate_review (3).mp4"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn part_files_are_hidden_and_keep_the_extension() {
        assert_eq!(
            part_path(Path::new("/a/_transcodes/x_review.mp4"), &Output::File),
            Path::new("/a/_transcodes/.x_review.wtfpart.mp4")
        );
    }

    #[test]
    fn display_frame_matches_the_viewer() {
        let (w, h) = (3, 2);
        let px: [[f32; 3]; 6] =
            [[0.18; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [4.0; 3], [0.0; 3]];
        let mut frame = Vec::new();
        for p in [1, 2, 0] {
            for c in &px {
                frame.extend_from_slice(&c[p].to_le_bytes());
            }
        }
        let t = Transform::new(Space::LinRec709, View::default());
        let mut out = vec![0u8; w * h * 6];
        display_frame(&frame, &mut out, w, h, &t, false);
        for (i, c) in px.iter().enumerate() {
            let want = t.display(*c).map(|v| (v * 65535.0 + 0.5) as u16);
            let got: [u16; 3] =
                std::array::from_fn(|k| u16::from_le_bytes([out[i * 6 + k * 2], out[i * 6 + k * 2 + 1]]));
            assert_eq!(got, want, "pixel {i}");
        }
    }

    fn tasker() -> (Tasker, Arc<Mutex<Vec<JobView>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        (Tasker::start(Tools::find(), 1, move |v| lock(&s).push(v.clone())), seen)
    }

    fn wait_for(t: &Tasker, id: JobId) -> JobView {
        let started = Instant::now();
        loop {
            let v = t.jobs().into_iter().find(|j| j.id == id).unwrap();
            if v.status.finished() {
                return v;
            }
            assert!(started.elapsed() < Duration::from_secs(60), "job {id} never finished");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn lavfi(frames: u64, size: &str) -> Vec<String> {
        ["-f", "lavfi", "-i", &format!("testsrc2=size={size}:rate=24"), "-frames:v", &frames.to_string()]
            .map(String::from)
            .to_vec()
    }

    #[test]
    fn a_direct_job_reports_frames_and_lands_whole() {
        let (t, seen) = tasker();
        if t.inner.tools.ffmpeg.is_none() {
            eprintln!("skipping: no ffmpeg");
            return;
        }
        let dir = temp("direct");
        let mut args = lavfi(48, "320x180");
        args.extend(["-c:v", "mjpeg", OUT].map(String::from));
        let output = dir.join("out.mov");
        let job = Job {
            name: "t".into(),
            task: "test".into(),
            source: "lavfi".into(),
            output: output.clone(),
            frames: 48,
            kind: Output::File,
            run: Run::Direct(vec![Step::new(args)]),
            replace: false,
        };
        let id = t.add(job).unwrap();
        let v = wait_for(&t, id);
        assert_eq!((v.status, v.frames_done, v.error), (Status::Done, 48, None));
        assert!(output.is_file());
        assert!(!part_path(&output, &Output::File).exists());
        assert!(lock(&seen).iter().any(|v| v.status == Status::Running));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failing_job_says_why_and_leaves_nothing() {
        let (t, _) = tasker();
        if t.inner.tools.ffmpeg.is_none() {
            return;
        }
        let dir = temp("fail");
        let args = ["-i", "/no/such/file.mov", "-c:v", "mjpeg", OUT].map(String::from).to_vec();
        let output = dir.join("out.mov");
        let job = Job {
            name: "t".into(),
            task: "test".into(),
            source: "x".into(),
            output: output.clone(),
            frames: 0,
            kind: Output::File,
            run: Run::Direct(vec![Step::new(args)]),
            replace: false,
        };
        let v = wait_for(&t, t.add(job).unwrap());
        assert_eq!(v.status, Status::Failed);
        assert!(v.error.unwrap().contains("No such file"));
        assert!(std::fs::read_dir(&dir).unwrap().next().is_none(), "nothing left behind");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cancel_kills_a_running_job_and_retry_runs_it_again() {
        let (t, _) = tasker();
        if t.inner.tools.ffmpeg.is_none() {
            return;
        }
        let dir = temp("cancel");
        // Slow enough to catch running: real-time input.
        let mut args = vec!["-re".to_owned()];
        args.extend(lavfi(240, "320x180"));
        args.extend(["-c:v", "mjpeg", OUT].map(String::from));
        let output = dir.join("out.mov");
        let job = Job {
            name: "t".into(),
            task: "test".into(),
            source: "x".into(),
            output: output.clone(),
            frames: 240,
            kind: Output::File,
            run: Run::Direct(vec![Step::new(args)]),
            replace: false,
        };
        let id = t.add(job).unwrap();
        let started = Instant::now();
        while t.jobs()[0].frames_done < 2 {
            assert!(started.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(20));
        }
        t.cancel(id);
        let v = wait_for(&t, id);
        assert_eq!(v.status, Status::Cancelled);
        assert!(std::fs::read_dir(&dir).unwrap().next().is_none(), "the part file is gone");
        t.retry(id);
        // A free worker may take it at once.
        assert!(matches!(t.jobs()[0].status, Status::Queued | Status::Running));
        t.cancel(id);
        assert_eq!(wait_for(&t, id).status, Status::Cancelled);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_piped_job_writes_display_values() {
        let (t, _) = tasker();
        if t.inner.tools.ffmpeg.is_none() {
            return;
        }
        let dir = temp("piped");
        // Pure red: the planes come in G, B, R order, and must come out R, G, B.
        let mut decode = ["-f", "lavfi", "-i", "color=c=0xff0000:size=64x32:rate=24", "-frames:v", "5"]
            .map(String::from)
            .to_vec();
        decode.extend(["-vf", "format=gbrpf32le", "-f", "rawvideo", "-"].map(String::from));
        let encode = [
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb48le",
            "-s",
            "64x32",
            "-framerate",
            "24",
            "-i",
            "-",
            "-c:v",
            "png",
            "-f",
            "image2",
            "-update",
            "1",
            OUT,
        ]
        .map(String::from)
        .to_vec();
        let output = dir.join("last.png");
        let job = Job {
            name: "t".into(),
            task: "test".into(),
            source: "x".into(),
            output: output.clone(),
            kind: Output::File,
            frames: 7,
            run: Run::Piped {
                decode: vec![Segment { step: Step::new(decode), hold: 2 }],
                encode: Step::new(encode),
                w: 64,
                h: 32,
                pix: Pix::Display { space: Space::SrgbEncoded, view: View::default(), alpha: false },
            },
            replace: false,
        };
        let v = wait_for(&t, t.add(job).unwrap());
        // Five decoded, two held.
        assert_eq!((v.status, v.frames_done, v.error), (Status::Done, 7, None));
        let img = image::open(&output).unwrap().to_rgb16();
        assert_eq!((img.width(), img.height()), (64, 32));
        let [r, g, b] = img.get_pixel(10, 10).0;
        let want = Transform::new(Space::SrgbEncoded, View::default()).display([1.0, 0.0, 0.0]);
        assert!(r > 40000 && g < 20000 && b < 20000, "{r} {g} {b}");
        // lavfi's red passes through YUV on its way to float: near 1.0, not exactly.
        assert!((f32::from(r) / 65535.0 - want[0]).abs() < 0.01, "{r} vs {want:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn frames_land_in_a_folder_and_get_their_numbers_back() {
        let (t, _) = tasker();
        if t.inner.tools.ffmpeg.is_none() {
            return;
        }
        let dir = temp("frames");
        let mut args = lavfi(3, "32x18");
        args.extend(["-start_number", "7", "-f", "image2", OUT].map(String::from));
        let output = dir.join("shot_png");
        let kind =
            Output::Frames { prefix: "shot.".into(), pad: 4, ext: "png".into(), renumber: vec![7, 9, 12] };
        let job = Job {
            name: "t".into(),
            task: "test".into(),
            source: "x".into(),
            output: output.clone(),
            kind: kind.clone(),
            frames: 3,
            run: Run::Direct(vec![Step::new(args)]),
            replace: false,
        };
        assert_eq!(part_path(&output, &kind), dir.join(".shot_png.wtfpart"));
        let v = wait_for(&t, t.add(job).unwrap());
        assert_eq!((v.status, v.error), (Status::Done, None));
        let mut names: Vec<String> = std::fs::read_dir(&output)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["shot.0007.png", "shot.0009.png", "shot.0012.png"]);
        assert!(!dir.join(".shot_png.wtfpart").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn work_job(work: Work) -> Job {
        Job {
            name: "Index for search".into(),
            task: "Index for search · 3 items".into(),
            source: "/shots".into(),
            output: PathBuf::new(),
            kind: Output::None,
            frames: 3,
            run: Run::Work(work),
            replace: false,
        }
    }

    #[test]
    fn work_jobs_report_progress_in_their_unit_and_make_no_file() {
        let (t, seen) = tasker();
        let id = t
            .add(work_job(Work::new("items", |p| {
                for n in 1..=3 {
                    p.done(n);
                }
                Ok(())
            })))
            .unwrap();
        // Two at once: no output name for them to be kept apart by.
        let id2 = t.add(work_job(Work::new("items", |_| Ok(())))).unwrap();
        let v = wait_for(&t, id);
        assert_eq!((v.status, v.frames_done, v.unit, v.output), (Status::Done, 3, "items", PathBuf::new()));
        assert_eq!(wait_for(&t, id2).status, Status::Done);
        assert!(lock(&seen).iter().any(|v| v.id == id && v.status == Status::Running));
    }

    #[test]
    fn work_jobs_say_which_items_failed_and_why() {
        let (t, _) = tasker();
        let tries = Arc::new(Mutex::new(0));
        let n = tries.clone();
        let id = t
            .add(work_job(Work::new("items", move |p| {
                *lock(&n) += 1;
                p.total(3);
                if *lock(&n) == 1 {
                    p.failed(&Target::Path("/s/a.mp4".into()), "/s/a.mp4: No such file");
                    p.failed(
                        &Target::Path("/s/b.exr".into()),
                        "[out#0/mjpeg @ 0x5973a2b1] Nothing was written",
                    );
                }
                p.outcome("indexed")
            })))
            .unwrap();
        let v = wait_for(&t, id);
        assert_eq!((v.status, v.error.as_deref()), (Status::Failed, Some("2 of 3 couldn't be indexed")));
        let said: Vec<_> = v.failures.iter().map(|f| (f.name.as_str(), f.why.as_str())).collect();
        assert_eq!(said, [("a.mp4", "No such file"), ("b.exr", "Nothing was written")]);
        // Tried again, only what fails this time counts.
        t.retry(id);
        let v = wait_for(&t, id);
        assert_eq!((v.status, v.failed, v.failures.len()), (Status::Done, 0, 0));
    }

    #[test]
    fn work_jobs_fail_with_their_message_and_can_be_tried_again() {
        let (t, _) = tasker();
        let tries = Arc::new(Mutex::new(0));
        let n = tries.clone();
        let id = t
            .add(work_job(Work::new("items", move |_| {
                *lock(&n) += 1;
                if *lock(&n) == 1 { Err("the AI backend isn't running".into()) } else { Ok(()) }
            })))
            .unwrap();
        let v = wait_for(&t, id);
        assert_eq!((v.status, v.error.as_deref()), (Status::Failed, Some("the AI backend isn't running")));
        t.retry(id);
        assert_eq!(wait_for(&t, id).status, Status::Done);
        assert_eq!(*lock(&tries), 2);
    }

    #[test]
    fn work_jobs_stop_when_cancelled() {
        let (t, _) = tasker();
        let started = Arc::new(Mutex::new(false));
        let s = started.clone();
        let id = t
            .add(work_job(Work::new("items", move |p| {
                *lock(&s) = true;
                let begun = Instant::now();
                while !p.cancelled() {
                    assert!(begun.elapsed() < Duration::from_secs(30), "never told");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(())
            })))
            .unwrap();
        while !*lock(&started) {
            std::thread::sleep(Duration::from_millis(5));
        }
        t.cancel(id);
        assert_eq!(wait_for(&t, id).status, Status::Cancelled);
    }

    #[test]
    fn work_jobs_can_make_a_file() {
        let (t, _) = tasker();
        let dir = std::env::temp_dir().join(format!("wtf-work-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let output = dir.join("clip.srt");
        std::fs::write(&output, "taken").unwrap();
        let job = |fail: bool| Job {
            kind: Output::File,
            output: output.clone(),
            run: Run::Work(Work::new("items", move |p| {
                let part = p.part().expect("a part file");
                assert!(part.file_name().unwrap().to_string_lossy().contains(".wtfpart"));
                std::fs::write(part, "1\n00:00:00,000 --> 00:00:01,000\nHi\n").unwrap();
                if fail { Err("no".into()) } else { Ok(()) }
            })),
            ..work_job(Work::new("items", |_| Ok(())))
        };
        let id = t.add(job(false)).unwrap();
        let v = wait_for(&t, id);
        // Never over a file that's there: " (2)".
        assert_eq!((v.status, v.output.clone()), (Status::Done, dir.join("clip (2).srt")));
        assert!(std::fs::read_to_string(&v.output).unwrap().contains("Hi"));
        let id = t.add(job(true)).unwrap();
        let v = wait_for(&t, id);
        assert_eq!(v.status, Status::Failed);
        assert!(!v.output.exists() && !part_path(&v.output, &Output::File).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
