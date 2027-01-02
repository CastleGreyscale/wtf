//! The transfer queue (spec: pull to project): copies items from the server
//! (or anywhere) into a project, and what's copied and pasted into a folder.
//!
//! - **One at a time, per kind.** Pulls have a worker and pastes another, so
//!   pasting a small file doesn't wait behind an hour of pulls.
//! - **Scan, then copy.** A job first lists what it will copy and stats
//!   both ends. A destination file of the same size counts as done
//!   (resume); one of a different size stops the job before it copies
//!   anything, as nothing is ever overwritten.
//! - **No half files.** Each file is written to `<name>.wtfpart` and renamed
//!   once complete and verified, so an interrupted copy never looks done
//!   and is redone next time.
//! - **Pause is stop-and-resume.** Pausing stops after the current chunk and
//!   drops that file's part; resuming queues the job again, and its scan
//!   skips what's done. Cancel is the same without the requeue; files
//!   already copied stay, so pulling again picks up where it stopped.
//! - **Verify.** The size always; with `verify = "xxhash"` the copy is
//!   also read back and its hash compared with the source's, hashed as it
//!   was read.
//! - When a pull finishes, it's added to the project's manifest.

use std::collections::{HashSet, VecDeque};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use xxhash_rust::xxh3::Xxh3;

use crate::config::Verify;
use crate::ops::{Target, copy_link};
use crate::project::{self, Project, Pulled};
use crate::storage;

pub type JobId = u64;

/// Read and write in chunks this big: large enough for full speed over NFS,
/// small enough that pause and cancel answer within a fraction of a second.
const CHUNK: usize = 4 << 20;
/// Progress is reported at most this often per job.
const PROGRESS_EVERY: Duration = Duration::from_millis(150);
const PART: &str = ".wtfpart";

/// Tests slow each chunk down by this many ms, so a pause or cancel can
/// land mid-copy however fast the disk is.
#[cfg(test)]
static TEST_CHUNK_DELAY_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Queued,
    /// Listing and statting both ends.
    Scanning,
    Copying,
    Paused,
    Done,
    Failed,
    Cancelled,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Queued => "queued",
            Status::Scanning => "scanning",
            Status::Copying => "copying",
            Status::Paused => "paused",
            Status::Done => "done",
            Status::Failed => "failed",
            Status::Cancelled => "cancelled",
        }
    }

    pub fn finished(self) -> bool {
        matches!(self, Status::Done | Status::Failed | Status::Cancelled)
    }
}

/// What a job is: a pull to a project, or a copy pasted into a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pull,
    Copy,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Pull => "pull",
            Kind::Copy => "copy",
        }
    }
}

/// A job as the UI sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobView {
    pub id: JobId,
    pub kind: Kind,
    /// The item's name (`plate.####.exr`).
    pub name: String,
    /// The file, folder or `####` path pulled.
    pub source: String,
    /// The folder its files land in.
    pub dest: PathBuf,
    pub project: Option<PathBuf>,
    pub status: Status,
    pub files: u64,
    pub files_done: u64,
    /// Files that were already there (resumed).
    pub files_skipped: u64,
    pub bytes: u64,
    pub bytes_done: u64,
    /// Bytes per second over the copy so far.
    pub rate: u64,
    pub error: Option<String>,
}

/// What to pull: an item, the folder its files land in (see
/// `project::landing`), and the project to record it in.
#[derive(Debug, Clone)]
pub struct Request {
    pub target: Target,
    pub dest: PathBuf,
    pub project: Option<Project>,
    pub verify: Verify,
}

/// What to copy for a paste: each file or folder and where it goes, none of
/// them there yet (`Ops::copy_to` works them out).
#[derive(Debug, Clone)]
pub struct CopyRequest {
    /// For the list: `plate.####.exr`, "3 items".
    pub name: String,
    pub source: String,
    /// The folder they land in.
    pub dest: PathBuf,
    pub pairs: Vec<(PathBuf, PathBuf)>,
    pub verify: Verify,
}

#[derive(Debug, Clone)]
enum Work {
    Pull(Request),
    Copy(CopyRequest),
}

struct Job {
    view: JobView,
    work: Work,
    /// A copy that found its destinations free and began: from then on,
    /// what's there is its own, to be skipped on resume.
    begun: bool,
    /// Set by pause/cancel; the worker checks it between chunks.
    stop: Option<Status>,
}

struct State {
    jobs: Vec<Job>,
    queue: VecDeque<JobId>,
    next: JobId,
    shutdown: bool,
}

type Listener = Box<dyn Fn(&JobView) + Send + Sync>;

struct Inner {
    state: Mutex<State>,
    wake: Condvar,
    listener: Listener,
}

/// The queue and its workers. Dropping it stops them after their chunk.
pub struct Puller {
    inner: Arc<Inner>,
}

impl Puller {
    /// Start the workers. `listener` gets every change to a job (from the
    /// worker's thread, throttled while copying).
    pub fn start(listener: impl Fn(&JobView) + Send + Sync + 'static) -> Puller {
        let inner = Arc::new(Inner {
            state: Mutex::new(State { jobs: Vec::new(), queue: VecDeque::new(), next: 1, shutdown: false }),
            wake: Condvar::new(),
            listener: Box::new(listener),
        });
        for kind in [Kind::Pull, Kind::Copy] {
            let worker = inner.clone();
            std::thread::Builder::new()
                .name(format!("wtf-{}", kind.name()))
                .spawn(move || worker.work(kind))
                .expect("spawn transfer worker");
        }
        Puller { inner }
    }

    /// Queue a pull. Refuses a destination on a server share up front.
    pub fn add(&self, req: Request) -> Result<JobId, String> {
        let (name, source) = (req.target.display_name(), source_text(&req.target));
        let (dest, project) = (req.dest.clone(), req.project.as_ref().map(|p| p.root.clone()));
        self.queue(Kind::Pull, name, source, dest, project, Work::Pull(req))
    }

    /// Queue a paste's copy. Refuses a server share as `add` does.
    pub fn copy(&self, req: CopyRequest) -> Result<JobId, String> {
        let (name, source, dest) = (req.name.clone(), req.source.clone(), req.dest.clone());
        self.queue(Kind::Copy, name, source, dest, None, Work::Copy(req))
    }

    /// Where copies still to finish will put things: taken, though nothing
    /// may be there yet.
    pub fn claimed(&self) -> HashSet<PathBuf> {
        let st = self.inner.lock();
        let unfinished = st.jobs.iter().filter(|j| !j.view.status.finished());
        unfinished
            .filter_map(|j| match &j.work {
                Work::Copy(c) => Some(c.pairs.iter().map(|(_, to)| to.clone())),
                Work::Pull(_) => None,
            })
            .flatten()
            .collect()
    }

    /// Is job `id` waiting, copying or paused? Not once it's been cleared.
    pub fn unfinished(&self, id: JobId) -> bool {
        self.inner.lock().jobs.iter().any(|j| j.view.id == id && !j.view.status.finished())
    }

    fn queue(
        &self,
        kind: Kind,
        name: String,
        source: String,
        dest: PathBuf,
        project: Option<PathBuf>,
        work: Work,
    ) -> Result<JobId, String> {
        let probe = dest.ancestors().find(|a| a.exists()).unwrap_or(&dest);
        if storage::classify(probe).is_remote() {
            return Err(format!("{} is on a server share: WTF never writes there", dest.display()));
        }
        let mut st = self.inner.lock();
        let id = st.next;
        st.next += 1;
        let view = JobView {
            id,
            kind,
            name,
            source,
            dest,
            project,
            status: Status::Queued,
            files: 0,
            files_done: 0,
            files_skipped: 0,
            bytes: 0,
            bytes_done: 0,
            rate: 0,
            error: None,
        };
        st.jobs.push(Job { view: view.clone(), work, begun: false, stop: None });
        st.queue.push_back(id);
        drop(st);
        (self.inner.listener)(&view);
        self.inner.wake.notify_all();
        Ok(id)
    }

    /// Every job, oldest first.
    pub fn jobs(&self) -> Vec<JobView> {
        self.inner.lock().jobs.iter().map(|j| j.view.clone()).collect()
    }

    pub fn pause(&self, id: JobId) {
        self.control(id, Status::Paused);
    }

    pub fn cancel(&self, id: JobId) {
        self.control(id, Status::Cancelled);
    }

    /// Queue a paused (or failed) job again; its scan skips what's done.
    pub fn resume(&self, id: JobId) {
        let mut st = self.inner.lock();
        let Some(job) = st.jobs.iter_mut().find(|j| j.view.id == id) else { return };
        if !matches!(job.view.status, Status::Paused | Status::Failed) {
            return;
        }
        job.view.status = Status::Queued;
        job.view.error = None;
        job.stop = None;
        let view = job.view.clone();
        st.queue.push_back(id);
        drop(st);
        (self.inner.listener)(&view);
        self.inner.wake.notify_all();
    }

    /// Forget finished jobs (the list in the UI).
    pub fn clear_finished(&self) {
        self.inner.lock().jobs.retain(|j| !j.view.status.finished());
    }

    fn control(&self, id: JobId, to: Status) {
        let mut st = self.inner.lock();
        let queued = st.queue.contains(&id);
        let Some(job) = st.jobs.iter_mut().find(|j| j.view.id == id) else { return };
        if job.view.status.finished() || job.view.status == to {
            return;
        }
        if queued || job.view.status == Status::Paused {
            // Not running: change it here.
            job.view.status = to;
            let view = job.view.clone();
            st.queue.retain(|q| *q != id);
            drop(st);
            (self.inner.listener)(&view);
        } else {
            // Running: the worker stops at its next chunk and reports.
            job.stop = Some(to);
        }
    }
}

impl Drop for Puller {
    fn drop(&mut self) {
        let mut st = self.inner.lock();
        st.shutdown = true;
        for j in &mut st.jobs {
            j.stop.get_or_insert(Status::Cancelled);
        }
        drop(st);
        self.inner.wake.notify_all();
    }
}

/// How the manifest and the UI name a source.
pub(crate) fn source_text(t: &Target) -> String {
    match t {
        Target::Path(p) => p.to_string_lossy().into_owned(),
        Target::Sequence { dir, .. } => dir.join(t.display_name()).to_string_lossy().into_owned(),
    }
}

/// Why a copy stopped early.
enum Halt {
    Stop(Status),
    Error(String),
}

impl From<String> for Halt {
    fn from(e: String) -> Self {
        Halt::Error(e)
    }
}

#[derive(Default)]
struct Plan {
    /// (source, destination, size)
    files: Vec<(PathBuf, PathBuf, u64)>,
    /// A copy's folders, parents first, so empty ones come too.
    dirs: Vec<PathBuf>,
    /// A copy's links to folders, (source, destination), copied as links.
    links: Vec<(PathBuf, PathBuf)>,
    frames: Option<String>,
    kind: &'static str,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn work(self: Arc<Self>, kind: Kind) {
        loop {
            let (id, work) = {
                let mut st = self.lock();
                loop {
                    if st.shutdown {
                        return;
                    }
                    let State { jobs, queue, .. } = &mut *st;
                    let next = queue
                        .iter()
                        .position(|q| jobs.iter().any(|j| j.view.id == *q && j.view.kind == kind));
                    if let Some(id) = next.and_then(|i| queue.remove(i)) {
                        let job = st.jobs.iter_mut().find(|j| j.view.id == id).expect("queued job exists");
                        job.view.status = Status::Scanning;
                        job.view.files_done = 0;
                        job.view.files_skipped = 0;
                        job.view.bytes_done = 0;
                        job.view.rate = 0;
                        break (id, job.work.clone());
                    }
                    st = self.wake.wait(st).unwrap_or_else(|e| e.into_inner());
                }
            };
            self.emit(id);
            let result = self.run(id, &work);
            let mut st = self.lock();
            if let Some(job) = st.jobs.iter_mut().find(|j| j.view.id == id) {
                job.stop = None;
                match result {
                    Ok(()) => job.view.status = Status::Done,
                    Err(Halt::Stop(s)) => job.view.status = s,
                    Err(Halt::Error(e)) => {
                        job.view.status = Status::Failed;
                        job.view.error = Some(e);
                    }
                }
            }
            drop(st);
            self.emit(id);
        }
    }

    fn view(&self, id: JobId) -> Option<JobView> {
        self.lock().jobs.iter().find(|j| j.view.id == id).map(|j| j.view.clone())
    }

    fn emit(&self, id: JobId) {
        if let Some(v) = self.view(id) {
            (self.listener)(&v);
        }
    }

    /// Update the job's counters; Err if it's been told to stop.
    fn progress(&self, id: JobId, f: impl FnOnce(&mut JobView)) -> Result<(), Halt> {
        let mut st = self.lock();
        let job = st.jobs.iter_mut().find(|j| j.view.id == id).ok_or(Halt::Stop(Status::Cancelled))?;
        f(&mut job.view);
        match job.stop {
            Some(s) => Err(Halt::Stop(s)),
            None => Ok(()),
        }
    }

    /// A copy's destinations were free when it was queued, which may be a
    /// while ago: check again before its first run.
    fn begin_copy(&self, id: JobId, req: &CopyRequest) -> Result<(), Halt> {
        let begun = self.lock().jobs.iter().any(|j| j.view.id == id && j.begun);
        if begun {
            return Ok(());
        }
        if let Some((_, to)) = req.pairs.iter().find(|(_, to)| to.symlink_metadata().is_ok()) {
            return Err(Halt::Error(format!("{} already exists", to.display())));
        }
        if let Some(job) = self.lock().jobs.iter_mut().find(|j| j.view.id == id) {
            job.begun = true;
        }
        Ok(())
    }

    fn run(&self, id: JobId, work: &Work) -> Result<(), Halt> {
        let (plan, verify) = match work {
            Work::Pull(req) => (plan(req)?, req.verify),
            Work::Copy(req) => {
                self.begin_copy(id, req)?;
                (plan_copy(req)?, req.verify)
            }
        };
        let total: u64 = plan.files.iter().map(|f| f.2).sum();
        // Resume: what's already there at the right size counts as done.
        let mut todo = Vec::new();
        let mut skipped = (0u64, 0u64);
        for (src, dst, size) in &plan.files {
            match std::fs::metadata(dst) {
                Ok(m) if m.len() == *size && m.is_file() => {
                    skipped.0 += 1;
                    skipped.1 += size;
                }
                Ok(_) => {
                    return Err(Halt::Error(format!(
                        "{} is already there and differs from {}: move it away first",
                        dst.display(),
                        src.display()
                    )));
                }
                Err(_) => todo.push((src, dst, *size)),
            }
        }
        self.progress(id, |v| {
            v.status = Status::Copying;
            v.files = plan.files.len() as u64;
            v.bytes = total;
            v.files_done = skipped.0;
            v.files_skipped = skipped.0;
            v.bytes_done = skipped.1;
        })?;
        self.emit(id);

        for dir in &plan.dirs {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        for (from, to) in &plan.links {
            if to.symlink_metadata().is_err() {
                copy_link(from, to).map_err(|e| format!("{}: {e}", to.display()))?;
            }
        }

        let started = Instant::now();
        let mut copied = 0u64;
        let mut last = Instant::now();
        for (src, dst, size) in todo {
            copy_file(src, dst, size, verify, &mut |n| {
                copied += n;
                let report = last.elapsed() >= PROGRESS_EVERY;
                let rate = (copied as f64 / started.elapsed().as_secs_f64().max(0.001)) as u64;
                self.progress(id, |v| {
                    v.bytes_done += n;
                    v.rate = rate;
                })?;
                if report {
                    last = Instant::now();
                    self.emit(id);
                }
                Ok(())
            })?;
            if matches!(work, Work::Copy(_)) {
                keep_executable(src, dst);
            }
            self.progress(id, |v| v.files_done += 1)?;
        }

        if let Work::Pull(req @ Request { project: Some(p), .. }) = work {
            let entry = Pulled {
                source: source_text(&req.target),
                dest: req.dest.to_string_lossy().into_owned(),
                kind: plan.kind.into(),
                frames: plan.frames,
                files: plan.files.len() as u64,
                bytes: total,
                at: project::rfc3339(unix_now()),
                verified: match req.verify {
                    Verify::Size => "size".into(),
                    Verify::Xxhash => "xxhash".into(),
                },
            };
            project::record(p, &entry)
                .map_err(|e| format!("Copied, but couldn't record it in the manifest: {e}"))?;
        }
        Ok(())
    }
}

/// What a paste copies. Links to files are followed, as for a pull; links
/// to folders stay links.
fn plan_copy(req: &CopyRequest) -> Result<Plan, String> {
    let mut plan = Plan { kind: "copy", ..Plan::default() };
    for (from, to) in &req.pairs {
        let m = std::fs::metadata(from).map_err(|e| format!("{}: {e}", from.display()))?;
        if m.is_dir() {
            plan.dirs.push(to.clone());
            walk(from, to, &mut plan)?;
        } else {
            plan.files.push((from.clone(), to.clone(), m.len()));
        }
    }
    Ok(plan)
}

/// A script stays runnable. Nothing else of the mode: a share's read-only
/// files would make copies that can't be changed.
#[cfg(unix)]
fn keep_executable(src: &Path, dst: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let (Ok(from), Ok(to)) = (std::fs::metadata(src), std::fs::metadata(dst))
        && from.permissions().mode() & 0o111 != 0
    {
        let mode = to.permissions().mode() | (from.permissions().mode() & 0o111);
        let _ = std::fs::set_permissions(dst, std::fs::Permissions::from_mode(mode));
    }
}

#[cfg(not(unix))]
fn keep_executable(_src: &Path, _dst: &Path) {}

/// The files a request copies, with their sizes.
fn plan(req: &Request) -> Result<Plan, String> {
    let stat = |p: &Path| std::fs::metadata(p).map(|m| m.len()).map_err(|e| format!("{}: {e}", p.display()));
    match &req.target {
        Target::Path(p) if p.is_dir() => {
            let mut all = Plan::default();
            walk(p, &req.dest, &mut all)?;
            // A pull is of files: empty folders and links stay behind.
            Ok(Plan { files: all.files, kind: "folder", ..Plan::default() })
        }
        Target::Path(p) => {
            let name = p.file_name().ok_or_else(|| format!("{}: not a file", p.display()))?;
            let files = vec![(p.clone(), req.dest.join(name), stat(p)?)];
            Ok(Plan { files, kind: "file", ..Plan::default() })
        }
        t @ Target::Sequence { dir, .. } => {
            let frames = t.frames()?;
            let (Some(first), Some(last)) = (frames.first(), frames.last()) else {
                return Err(format!("{}: no frames left", t.display_name()));
            };
            let range = format!("{}-{}", first.0, last.0);
            let files = frames
                .iter()
                .map(|(_, name)| {
                    let src = dir.join(name);
                    Ok((src.clone(), req.dest.join(name), stat(&src)?))
                })
                .collect::<Result<_, String>>()?;
            Ok(Plan { files, frames: Some(range), kind: "sequence", ..Plan::default() })
        }
    }
}

/// Everything under `src`, mapped under `dest`. Symlinks are followed for
/// files (their contents are what's wanted) but not for folders (a link
/// back up would never end), which are listed apart.
fn walk(src: &Path, dest: &Path, out: &mut Plan) -> Result<(), String> {
    let rd = std::fs::read_dir(src).map_err(|e| format!("{}: {e}", src.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("{}: {e}", src.display()))?;
        let path = entry.path();
        let to = dest.join(entry.file_name());
        let ft = entry.file_type().map_err(|e| format!("{}: {e}", path.display()))?;
        if ft.is_dir() {
            out.dirs.push(to.clone());
            walk(&path, &to, out)?;
        } else if let Ok(m) = std::fs::metadata(&path) {
            if m.is_file() {
                out.files.push((path, to, m.len()));
            } else if m.is_dir() {
                out.links.push((path, to));
            }
        }
    }
    Ok(())
}

/// Copy one file through `<dst>.wtfpart`, reporting bytes as they're
/// written. `tick` returns Err to stop (pause, cancel).
fn copy_file(
    src: &Path,
    dst: &Path,
    size: u64,
    verify: Verify,
    tick: &mut dyn FnMut(u64) -> Result<(), Halt>,
) -> Result<(), Halt> {
    let parent = dst.parent().ok_or_else(|| format!("{}: no folder", dst.display()))?;
    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let mut part_name = dst.file_name().unwrap_or_default().to_os_string();
    part_name.push(PART);
    let part = dst.with_file_name(part_name);
    let result = (|| {
        let mut from = File::open(src).map_err(|e| format!("{}: {e}", src.display()))?;
        let mut to = File::create(&part).map_err(|e| format!("{}: {e}", part.display()))?;
        let mut hash = (verify == Verify::Xxhash).then(Xxh3::new);
        let mut buf = vec![0u8; CHUNK];
        let mut written = 0u64;
        loop {
            let n = from.read(&mut buf).map_err(|e| format!("{}: {e}", src.display()))?;
            if n == 0 {
                break;
            }
            to.write_all(&buf[..n]).map_err(|e| format!("{}: {e}", part.display()))?;
            if let Some(h) = &mut hash {
                h.update(&buf[..n]);
            }
            written += n as u64;
            #[cfg(test)]
            std::thread::sleep(Duration::from_millis(
                TEST_CHUNK_DELAY_MS.load(std::sync::atomic::Ordering::Relaxed),
            ));
            tick(n as u64)?;
        }
        to.flush().map_err(|e| format!("{}: {e}", part.display()))?;
        // Keep the source's modified time: it says when the frame was made.
        if let Ok(t) = from.metadata().and_then(|m| m.modified()) {
            let _ = to.set_modified(t);
        }
        drop(to);
        if written != size {
            return Err(Halt::Error(format!(
                "{} changed while copying ({size} bytes when listed, {written} read)",
                src.display()
            )));
        }
        let on_disk = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if on_disk != size {
            return Err(Halt::Error(format!("{}: {on_disk} bytes written of {size}", dst.display())));
        }
        if let Some(h) = hash {
            let want = h.digest();
            let got = hash_file(&part)?;
            if got != want {
                return Err(Halt::Error(format!(
                    "{}: the copy's xxHash doesn't match the source's",
                    dst.display()
                )));
            }
        }
        std::fs::rename(&part, dst).map_err(|e| Halt::Error(format!("{}: {e}", dst.display())))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

fn hash_file(p: &Path) -> Result<u64, String> {
    let mut f = File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut h = Xxh3::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("{}: {e}", p.display()))?;
        if n == 0 {
            return Ok(h.digest());
        }
        h.update(&buf[..n]);
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wtf-pull-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn puller() -> (Puller, mpsc::Receiver<JobView>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        (Puller::start(move |v| drop(tx.lock().unwrap().send(v.clone()))), rx)
    }

    /// Events until job `id` reaches `status`.
    fn until(rx: &mpsc::Receiver<JobView>, id: JobId, status: Status) -> JobView {
        loop {
            let v = rx.recv_timeout(Duration::from_secs(20)).expect("job event");
            if v.id == id && v.status == status {
                return v;
            }
            if v.id == id && v.status.finished() {
                panic!("job ended {:?}: {:?}", v.status, v.error);
            }
        }
    }

    fn seq(dir: &Path) -> Target {
        Target::Sequence { dir: dir.to_path_buf(), prefix: "p.".into(), padding: 4, ext: "exr".into() }
    }

    #[test]
    fn pulls_a_sequence_resumes_and_records_it() {
        let root = temp("seq");
        let lib = root.join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        for f in [1001, 1002, 1004] {
            std::fs::write(lib.join(format!("p.{f}.exr")), vec![f as u8; 1000 + f as usize]).unwrap();
        }
        let project = Project::at(&root.join("proj"));
        let dest = root.join("proj/02_assets/02_images/p");
        // One frame already pulled: it's skipped, not copied again.
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::copy(lib.join("p.1001.exr"), dest.join("p.1001.exr")).unwrap();
        let (pull, rx) = puller();
        let id = pull
            .add(Request {
                target: seq(&lib),
                dest: dest.clone(),
                project: Some(project.clone()),
                verify: Verify::Xxhash,
            })
            .unwrap();
        let done = until(&rx, id, Status::Done);
        assert_eq!((done.files, done.files_done, done.files_skipped), (3, 3, 1));
        assert_eq!(done.bytes, done.bytes_done);
        for f in [1001, 1002, 1004] {
            let name = format!("p.{f}.exr");
            assert_eq!(std::fs::read(dest.join(&name)).unwrap(), std::fs::read(lib.join(&name)).unwrap());
        }
        assert!(
            !std::fs::read_dir(&dest).unwrap().any(|e| e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(PART))
        );
        let m = project::pulls(&project);
        assert_eq!(m.len(), 1);
        assert_eq!(
            (m[0].kind.as_str(), m[0].frames.as_deref(), m[0].files),
            ("sequence", Some("1001-1004"), 3)
        );
        assert!(m[0].source.ends_with("p.####.exr"));
        assert_eq!(m[0].verified, "xxhash");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_different_file_in_the_way_stops_the_pull() {
        let root = temp("clash");
        std::fs::write(root.join("a.mov"), b"new").unwrap();
        let dest = root.join("dest");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("a.mov"), b"older and longer").unwrap();
        let (pull, rx) = puller();
        let id = pull
            .add(Request {
                target: Target::Path(root.join("a.mov")),
                dest: dest.clone(),
                project: None,
                verify: Verify::Size,
            })
            .unwrap();
        let failed = loop {
            let v = rx.recv_timeout(Duration::from_secs(20)).unwrap();
            if v.id == id && v.status == Status::Failed {
                break v;
            }
        };
        assert!(failed.error.unwrap().contains("differs"));
        assert_eq!(std::fs::read(dest.join("a.mov")).unwrap(), b"older and longer");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn folders_copy_whole_and_pause_resume_cancel_work() {
        let root = temp("folder");
        let lib = root.join("Burning_Flesh");
        std::fs::create_dir_all(lib.join("sub")).unwrap();
        // Big enough to span many chunks, so a pause lands mid-copy.
        std::fs::write(lib.join("big.mov"), vec![7u8; 40 * CHUNK]).unwrap();
        std::fs::write(lib.join("sub/readme.txt"), b"hi").unwrap();
        // 40 chunks × 10 ms: time for the pause and cancels below to land.
        TEST_CHUNK_DELAY_MS.store(10, std::sync::atomic::Ordering::Relaxed);
        let dest = root.join("proj/stock/Burning_Flesh");
        let (pull, rx) = puller();
        let id = pull
            .add(Request {
                target: Target::Path(lib.clone()),
                dest: dest.clone(),
                project: None,
                verify: Verify::Size,
            })
            .unwrap();
        until(&rx, id, Status::Copying);
        pull.pause(id);
        let paused = until(&rx, id, Status::Paused);
        // Either nothing or the small file made it; the big one is not
        // left half written under its own name.
        assert!(paused.bytes_done < paused.bytes || paused.files_done == 2);
        if dest.join("big.mov").exists() {
            assert_eq!(std::fs::metadata(dest.join("big.mov")).unwrap().len(), (40 * CHUNK) as u64);
        }
        pull.resume(id);
        let done = until(&rx, id, Status::Done);
        assert_eq!(done.files, 2);
        assert_eq!(std::fs::read(dest.join("sub/readme.txt")).unwrap(), b"hi");
        assert_eq!(std::fs::metadata(dest.join("big.mov")).unwrap().len(), (40 * CHUNK) as u64);

        // Cancel a queued job: it never runs.
        let other = root.join("other.txt");
        std::fs::write(&other, b"x").unwrap();
        let blocker = pull
            .add(Request {
                target: Target::Path(lib.clone()),
                dest: root.join("again"),
                project: None,
                verify: Verify::Xxhash,
            })
            .unwrap();
        let queued = pull
            .add(Request {
                target: Target::Path(other),
                dest: root.join("never"),
                project: None,
                verify: Verify::Size,
            })
            .unwrap();
        pull.cancel(queued);
        until(&rx, queued, Status::Cancelled);
        pull.cancel(blocker);
        let cancelled = loop {
            let v = rx.recv_timeout(Duration::from_secs(20)).unwrap();
            if v.id == blocker && v.status.finished() {
                break v;
            }
        };
        // It may have finished before the cancel landed; either is fine.
        assert!(matches!(cancelled.status, Status::Cancelled | Status::Done));
        assert!(!root.join("never").exists());
        pull.clear_finished();
        assert!(pull.jobs().is_empty());
        drop(pull);
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn copy_of(root: &Path, pairs: &[(&str, &str)]) -> CopyRequest {
        CopyRequest {
            name: "x".into(),
            source: root.to_string_lossy().into_owned(),
            dest: root.to_path_buf(),
            pairs: pairs.iter().map(|(a, b)| (root.join(a), root.join(b))).collect(),
            verify: Verify::Size,
        }
    }

    #[test]
    fn a_copy_brings_empty_folders_and_never_lands_on_anything() {
        let root = temp("copy");
        std::fs::create_dir_all(root.join("a/empty/deeper")).unwrap();
        std::fs::write(root.join("a/f.txt"), b"f").unwrap();
        std::fs::write(root.join("run.sh"), b"#!").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(root.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
            std::os::unix::fs::symlink("empty", root.join("a/link")).unwrap();
        }
        let (pull, rx) = puller();
        let id = pull.copy(copy_of(&root, &[("a", "b"), ("run.sh", "run2.sh")])).unwrap();
        let done = until(&rx, id, Status::Done);
        assert_eq!((done.kind, done.files), (Kind::Copy, 2));
        assert!(!pull.unfinished(id));
        assert!(root.join("b/empty/deeper").is_dir());
        assert_eq!(std::fs::read(root.join("b/f.txt")).unwrap(), b"f");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(root.join("run2.sh")).unwrap().permissions().mode() & 0o111, 0o111);
            assert_eq!(std::fs::read_link(root.join("b/link")).unwrap(), Path::new("empty"));
        }

        // Something took the name since it was queued: even the same size
        // isn't "already copied", and Undo mustn't take it for the copy.
        let id = pull.copy(copy_of(&root, &[("a/f.txt", "b/f.txt")])).unwrap();
        let failed = loop {
            let v = rx.recv_timeout(Duration::from_secs(20)).unwrap();
            if v.id == id && v.status.finished() {
                break v;
            }
        };
        assert!(failed.error.unwrap().contains("already exists"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_paste_does_not_wait_for_a_pull() {
        let root = temp("lanes");
        std::fs::write(root.join("big"), vec![1u8; 200 * CHUNK]).unwrap();
        std::fs::write(root.join("small"), b"s").unwrap();
        TEST_CHUNK_DELAY_MS.store(10, std::sync::atomic::Ordering::Relaxed);
        let (pull, rx) = puller();
        let slow = pull
            .add(Request {
                target: Target::Path(root.join("big")),
                dest: root.join("proj"),
                project: None,
                verify: Verify::Size,
            })
            .unwrap();
        until(&rx, slow, Status::Copying);
        let quick = pull.copy(copy_of(&root, &[("small", "small2")])).unwrap();
        until(&rx, quick, Status::Done);
        assert!(pull.unfinished(slow), "the pull is still going");
        pull.cancel(slow);
        until(&rx, slow, Status::Cancelled);
        drop(pull);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
