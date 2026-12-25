//! The task queue (spec: tasks): media jobs such as transcodes and proxies,
//! run by ffmpeg, a few at once.
//!
//! - **One job, one output.** `ffmpeg::plan` turns an item and a task into
//!   a `Job`: what to run and the file it makes. The queue only runs them.
//! - **Two ways to run.** `Run::Direct` is one ffmpeg, its progress read
//!   from `-progress`. `Run::Piped` is what "as shown" needs for linear
//!   pictures (EXR): one ffmpeg decodes to float, the viewer's own
//!   `Transform` makes display values here, and a second ffmpeg encodes,
//!   so the file looks as the large view does, highlights and all.
//! - **No half files.** ffmpeg writes `.<name>.wtfpart.<ext>` beside the
//!   output, renamed once it's finished; a failed or cancelled job's part
//!   is removed.
//! - **Never overwrite.** An output name that's taken, on disk or by a job
//!   still to finish, gets ` (2)`, ` (3)`... (`unique`). Nothing is written
//!   on a server share.

pub mod ffmpeg;

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::color::{Space, Transform, View};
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
    /// The file it makes.
    pub output: PathBuf,
    /// Frames it will write, for progress; 0 when unknown.
    pub frames: u64,
    pub run: Run,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Run {
    /// One ffmpeg; `cwd` is where it runs (a `.cube` it names).
    Direct { args: Vec<String>, cwd: Option<PathBuf> },
    /// `decode` writes `w`×`h` planar float RGB (gbrpf32le) to stdout;
    /// each frame goes from `space` through `view` to 16-bit display RGB
    /// (rgb48le) on `encode`'s stdin.
    Piped { decode: Vec<String>, encode: Vec<String>, w: u32, h: u32, space: Space, view: View },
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
    pub error: Option<String>,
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
        writable(&job.output)?;
        let mut st = self.inner.lock();
        job.output = unique(&job.output, &taken(&st));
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
            error: None,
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
        e.job.output = unique(&e.job.output, &others);
        e.view.output = e.job.output.clone();
        e.view.status = Status::Queued;
        e.view.error = None;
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
    st.jobs.iter().filter(|e| !e.view.status.finished()).map(|e| e.job.output.clone()).collect()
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
/// its extension (ffmpeg picks the format by it).
pub fn part_path(output: &Path) -> PathBuf {
    let stem = output.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = output.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    output.with_file_name(format!(".{stem}.wtfpart{ext}"))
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
            let part = part_path(&job.output);
            let result = self.run(id, &job, &part);
            let result = result.and_then(|()| finish(&part, &job.output).map_err(Halt::Error));
            if result.is_err() {
                let _ = std::fs::remove_file(&part);
            }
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

    fn run(&self, id: JobId, job: &Job, part: &Path) -> Result<(), Halt> {
        if let Some(dir) = job.output.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        match &job.run {
            Run::Direct { args, cwd } => self.direct(id, args, cwd.as_deref(), part),
            Run::Piped { decode, encode, w, h, space, view } => {
                self.piped(id, decode, encode, (*w, *h), Transform::new(*space, *view), part)
            }
        }
    }

    /// ffmpeg with `args`, writing to `part`; `progress` puts its report on
    /// stdout (first: options after the output name belong to nothing).
    fn command(&self, args: &[String], part: &Path, progress: bool) -> Result<Command, Halt> {
        let mut cmd = self.tools.ffmpeg()?;
        cmd.arg("-nostdin").arg("-y");
        if progress {
            cmd.args(["-progress", "pipe:1", "-nostats"]);
        }
        for a in args {
            if a == OUT {
                cmd.arg(part)
            } else {
                cmd.arg(a)
            };
        }
        Ok(cmd)
    }

    fn direct(&self, id: JobId, args: &[String], cwd: Option<&Path>, part: &Path) -> Result<(), Halt> {
        let mut cmd = self.command(args, part, true)?;
        if let Some(d) = cwd {
            cmd.current_dir(d);
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::piped());
        let (child, log) = self.spawn(id, cmd)?;
        let out = lock(&child).stdout.take();
        let mut last = Instant::now();
        if let Some(out) = out {
            for line in BufReader::new(out).lines() {
                let Ok(line) = line else { break };
                if let Some(n) = line.strip_prefix("frame=").and_then(|n| n.trim().parse().ok()) {
                    self.advance(id, n, &mut last);
                }
            }
        }
        self.wait(id, &child, &log)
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
        decode: &[String],
        encode: &[String],
        (w, h): (u32, u32),
        transform: Transform,
        part: &Path,
    ) -> Result<(), Halt> {
        let mut dec = self.command(decode, part, false)?;
        dec.stdin(Stdio::null()).stdout(Stdio::piped());
        let mut enc = self.command(encode, part, false)?;
        enc.stdin(Stdio::piped()).stdout(Stdio::null());
        let (encoder, enc_log) = self.spawn(id, enc)?;
        let (decoder, dec_log) = match self.spawn(id, dec) {
            Ok(d) => d,
            Err(e) => {
                let _ = lock(&encoder).kill();
                return Err(e);
            }
        };
        let input = lock(&decoder).stdout.take();
        let output = lock(&encoder).stdin.take();
        let fed = match (input, output) {
            (Some(i), Some(o)) => self.feed(id, i, o, (w as usize, h as usize), &transform),
            _ => Err(Halt::Error("ffmpeg: no pipe".into())),
        };
        // The encoder's stdin is closed (dropped in feed): it finishes.
        let decoded = self.wait(id, &decoder, &dec_log);
        if fed.is_err() || decoded.is_err() {
            let _ = lock(&encoder).kill();
        }
        let encoded = self.wait(id, &encoder, &enc_log);
        if self.cancelled(id) {
            return Err(Halt::Cancelled);
        }
        // The first to fail says why; a broken pipe is the other's doing.
        decoded.and(encoded).and(fed)
    }

    /// Frames from `input` through `transform` to `output`, until the
    /// decoder ends.
    fn feed(
        &self,
        id: JobId,
        mut input: ChildStdout,
        mut output: std::process::ChildStdin,
        (w, h): (usize, usize),
        transform: &Transform,
    ) -> Result<(), Halt> {
        let mut frame = vec![0u8; w * h * 12];
        let mut out = vec![0u8; w * h * 6];
        let mut n = 0u64;
        let mut last = Instant::now();
        loop {
            match read_frame(&mut input, &mut frame) {
                Ok(true) => {}
                Ok(false) => return Ok(()),
                Err(e) => return Err(Halt::Error(format!("reading frames: {e}"))),
            }
            display_frame(&frame, &mut out, w, h, transform);
            if output.write_all(&out).is_err() {
                // The encoder stopped: its own error says why.
                return Err(Halt::Error("the encoder stopped".into()));
            }
            n += 1;
            self.advance(id, n, &mut last);
        }
    }
}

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

/// Planar float G, B, R (`frame`) to interleaved 16-bit display RGB
/// (`out`), a band of rows per core.
pub fn display_frame(frame: &[u8], out: &mut [u8], w: usize, h: usize, transform: &Transform) {
    let n = w * h;
    let plane = |p: usize, i: usize| {
        let at = (p * n + i) * 4;
        f32::from_le_bytes([frame[at], frame[at + 1], frame[at + 2], frame[at + 3]])
    };
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(h.max(1));
    let band = h.div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (b, rows) in out.chunks_mut(band * w * 6).enumerate() {
            s.spawn(move || {
                for (k, px) in rows.as_chunks_mut::<6>().0.iter_mut().enumerate() {
                    let i = b * band * w + k;
                    let [r, g, bl] = transform.display([plane(2, i), plane(0, i), plane(1, i)]);
                    let q = |v: f32| ((v * 65535.0 + 0.5) as u16).to_le_bytes();
                    let (r, g, bl) = (q(r), q(g), q(bl));
                    *px = [r[0], r[1], g[0], g[1], bl[0], bl[1]];
                }
            });
        }
    });
}

/// Rename the finished part to the output; if that name has been taken
/// meanwhile (by hand), the next free one.
fn finish(part: &Path, output: &Path) -> Result<(), String> {
    let to = unique(output, &[]);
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
            part_path(Path::new("/a/_transcodes/x_review.mp4")),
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
        display_frame(&frame, &mut out, w, h, &t);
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
            run: Run::Direct { args, cwd: None },
        };
        let id = t.add(job).unwrap();
        let v = wait_for(&t, id);
        assert_eq!((v.status, v.frames_done, v.error), (Status::Done, 48, None));
        assert!(output.is_file());
        assert!(!part_path(&output).exists());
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
            run: Run::Direct { args, cwd: None },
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
            run: Run::Direct { args, cwd: None },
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
        assert_eq!(t.jobs()[0].status, Status::Queued);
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
            frames: 5,
            run: Run::Piped {
                decode,
                encode,
                w: 64,
                h: 32,
                space: Space::SrgbEncoded,
                view: View::default(),
            },
        };
        let v = wait_for(&t, t.add(job).unwrap());
        assert_eq!((v.status, v.frames_done, v.error), (Status::Done, 5, None));
        let img = image::open(&output).unwrap().to_rgb16();
        assert_eq!((img.width(), img.height()), (64, 32));
        let [r, g, b] = img.get_pixel(10, 10).0;
        let want = Transform::new(Space::SrgbEncoded, View::default()).display([1.0, 0.0, 0.0]);
        assert!(r > 40000 && g < 20000 && b < 20000, "{r} {g} {b}");
        // lavfi's red passes through YUV on its way to float: near 1.0, not exactly.
        assert!((f32::from(r) / 65535.0 - want[0]).abs() < 0.01, "{r} vs {want:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
