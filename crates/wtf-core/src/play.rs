//! Playback (M6): the large view's frames for stepping and playing a video
//! or an image sequence, held in RAM the way a compositor's RAM preview is.
//!
//! One clip is open at a time (the item in the large view). Its frames
//! fill outward from the playhead in the direction of play, wrapping at
//! the end (playback loops), until the RAM budget is used; then frames
//! farthest ahead of the playhead make room for nearer ones, so a clip
//! longer than the budget plays through as a rolling window.
//!
//! - A video has one ffmpeg reading it front to back, writing JPEGs at the
//!   large size: no seek or process per frame, which is what made stepping
//!   cost half a second. A jump far from where it's reading restarts it
//!   there (one seek). Playing backwards reads in chunks behind the head.
//! - A sequence's frames are independent files: workers make them in
//!   parallel, through the `Thumbnailer` (thumbd when it serves them).
//!
//! Frames of other clips stay until the budget needs their room, so going
//! back to the previous item is instant; `close(true)` lets them all go.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::color::Look;
use crate::thumbs::{ThumbSize, Thumbnailer};

/// Frames each picture fits in (the large view's fitted size).
const PX: u32 = 2560;
/// How far ahead of the playhead to look for frames to make.
const SCAN_MAX: u64 = 50_000;
/// A video read this close behind a wanted frame reads on to it rather
/// than seeking: decoding is several times faster than real time.
const REUSE_SECS: f64 = 2.0;
/// Playing backwards, a video is read in chunks this long behind the head.
const BACK_CHUNK_SECS: f64 = 2.0;
/// A guess at a frame's size until some are made.
const FRAME_GUESS: u64 = 600 << 10;

/// What plays.
#[derive(Debug, Clone, PartialEq)]
pub enum Clip {
    /// Frames counted from 0 at `fps`.
    Video {
        path: PathBuf,
        fps: f64,
        frames: u64,
    },
    Sequence {
        dir: PathBuf,
        prefix: String,
        padding: usize,
        ext: String,
        first: u64,
        last: u64,
    },
}

impl Clip {
    pub fn range(&self) -> (u64, u64) {
        match self {
            Clip::Video { frames, .. } => (0, frames.saturating_sub(1)),
            Clip::Sequence { first, last, .. } => (*first, (*last).max(*first)),
        }
    }

    fn len(&self) -> u64 {
        let (a, b) = self.range();
        b - a + 1
    }

    /// How it's shown now: with the colour space set for it, if any.
    fn look(&self, thumbs: &Thumbnailer) -> Look {
        match self {
            Clip::Video { path, .. } => thumbs.look_for(path),
            Clip::Sequence { first, .. } => thumbs.look_for(&self.frame_path(*first).unwrap_or_default()),
        }
    }

    /// Identifies the clip's pictures: a video rewritten on disk, or shown
    /// through another look, is a new clip.
    fn key(&self, look: Look) -> String {
        match self {
            Clip::Video { path, .. } => {
                let stamp = crate::meta::stat(path).map(|(s, m)| format!("{s}:{m}")).unwrap_or_default();
                format!("v|{}|{stamp}|{}", path.display(), look.tag())
            }
            Clip::Sequence { dir, prefix, padding, ext, .. } => {
                format!("s|{}|{prefix}|{padding}|{ext}|{}", dir.display(), look.tag())
            }
        }
    }

    pub fn frame_path(&self, frame: u64) -> Option<PathBuf> {
        match self {
            Clip::Sequence { dir, prefix, padding, ext, .. } => {
                Some(dir.join(format!("{prefix}{frame:0padding$}.{ext}")))
            }
            Clip::Video { .. } => None,
        }
    }
}

#[derive(Clone)]
enum Slot {
    Ready(Arc<Vec<u8>>),
    /// Not there, or couldn't be made: the reason.
    Missing(Arc<str>),
}

impl Slot {
    fn bytes(&self) -> u64 {
        match self {
            Slot::Ready(b) => b.len() as u64,
            Slot::Missing(_) => 64,
        }
    }
}

#[derive(Default)]
struct Frames {
    frames: BTreeMap<u64, Slot>,
    bytes: u64,
    /// When this clip was last open, for choosing which to drop first.
    used: u64,
}

struct Open {
    session: u64,
    clip: Arc<Clip>,
    key: String,
    /// What its frames are made through, fixed when it opened: a colour
    /// space set meanwhile is for the next open, not frames filed here.
    look: Look,
    head: u64,
    /// 1 forward, -1 backward.
    dir: i64,
    /// Asked for and waited on: made before anything else.
    urgent: Option<u64>,
    /// Sequence frames being made.
    claimed: HashSet<u64>,
    /// Sequence workers allowed at once (fewer on a share).
    limit: usize,
}

impl Open {
    /// How far ahead of the head `f` is, in the direction of play, with
    /// the clip wrapping.
    fn dist(&self, f: u64) -> u64 {
        let (first, _) = self.clip.range();
        let len = self.clip.len();
        let (a, h) = (f.saturating_sub(first) % len, self.head.saturating_sub(first) % len);
        if self.dir >= 0 { (a + len - h) % len } else { (h + len - a) % len }
    }

    /// The frame `i` steps ahead of the head.
    fn ahead(&self, i: u64) -> u64 {
        let (first, _) = self.clip.range();
        let len = self.clip.len();
        let h = self.head.saturating_sub(first) % len;
        let a = if self.dir >= 0 { (h + i) % len } else { (h + len - i % len) % len };
        first + a
    }
}

struct State {
    next_session: u64,
    open: Option<Open>,
    clips: HashMap<String, Frames>,
    bytes: u64,
    tick: u64,
    running: usize,
    stop: bool,
}

impl State {
    fn current(&self) -> Option<&Frames> {
        self.open.as_ref().and_then(|o| self.clips.get(&o.key))
    }

    /// The frame to make next, if any: the urgent one, else the nearest
    /// one ahead not made yet, while there's room for it (free, or held by
    /// a frame farther ahead or another clip's).
    fn wanted(&self, cap: u64, skip: impl Fn(u64) -> bool) -> Option<u64> {
        let open = self.open.as_ref()?;
        let have = self.current();
        let cached = |f: u64| have.is_some_and(|c| c.frames.contains_key(&f));
        if let Some(u) = open.urgent
            && !cached(u)
            && !skip(u)
        {
            return Some(u);
        }
        let avg = have
            .filter(|c| !c.frames.is_empty())
            .map_or(FRAME_GUESS, |c| c.bytes / c.frames.len() as u64)
            .max(1);
        let others = self.bytes - have.map_or(0, |c| c.bytes);
        let farthest = have.and_then(|c| c.frames.keys().map(|&f| open.dist(f)).max());
        for i in 0..open.clip.len().min(SCAN_MAX) {
            let f = open.ahead(i);
            if cached(f) || skip(f) {
                continue;
            }
            let room = self.bytes + avg <= cap || others > 0 || farthest.is_some_and(|d| d > i);
            // The head itself always gets made: something must be shown.
            return (room || i == 0).then_some(f);
        }
        None
    }

    /// Keep `slot` as frame `f` of clip `key`, if that's still the open
    /// clip and the frame earns its room; then trim to `cap`.
    fn store(&mut self, cap: u64, key: &str, f: u64, slot: Slot) -> bool {
        let Some(open) = self.open.as_mut() else { return false };
        if open.key != key {
            return false;
        }
        if open.urgent == Some(f) {
            open.urgent = None;
        }
        let d = open.dist(f);
        let size = slot.bytes();
        let tick = self.tick;
        let frames = self.clips.entry(key.to_owned()).or_default();
        if frames.frames.contains_key(&f) {
            return false;
        }
        // Full of frames all nearer the head than this one: not worth it.
        let others = self.bytes - frames.bytes;
        if self.bytes + size > cap
            && others == 0
            && d > 0
            && frames.frames.keys().all(|&g| self.open.as_ref().is_some_and(|o| o.dist(g) < d))
        {
            return false;
        }
        let frames = self.clips.get_mut(key).expect("just made");
        frames.frames.insert(f, slot);
        frames.bytes += size;
        frames.used = tick;
        self.bytes += size;
        self.trim(cap, f);
        true
    }

    /// Down to `cap`: other clips first, least recently open first, then
    /// the open clip's frames farthest ahead of the head (never `keep`).
    fn trim(&mut self, cap: u64, keep: u64) {
        let key = self.open.as_ref().map(|o| o.key.clone()).unwrap_or_default();
        while self.bytes > cap {
            let oldest = self.clips.iter().filter(|(k, _)| **k != key).min_by_key(|(_, c)| c.used);
            if let Some((k, _)) = oldest {
                let k = k.clone();
                let gone = self.clips.remove(&k).map_or(0, |c| c.bytes);
                self.bytes -= gone;
                continue;
            }
            let Some(open) = self.open.as_ref() else { break };
            let Some(frames) = self.clips.get_mut(&key) else { break };
            let Some(far) =
                frames.frames.keys().copied().filter(|&f| f != keep).max_by_key(|&f| open.dist(f))
            else {
                break;
            };
            let size = frames.frames.remove(&far).map_or(0, |s| s.bytes());
            frames.bytes -= size;
            self.bytes -= size;
        }
    }
}

struct Inner {
    thumbs: Arc<Thumbnailer>,
    cap: u64,
    state: Mutex<State>,
    /// A frame stored, a clip opened or steered, or stop.
    changed: Condvar,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait<'a>(&self, st: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.changed.wait(st).unwrap_or_else(|e| e.into_inner())
    }
}

/// What `Player::open` answers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Opened {
    pub session: u64,
    pub first: u64,
    pub last: u64,
}

pub struct Player {
    inner: Arc<Inner>,
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl Player {
    /// `cap` bytes of RAM at most; `workers` sequence frames made at once.
    pub fn start(thumbs: Arc<Thumbnailer>, cap: u64, workers: usize) -> Player {
        let inner = Arc::new(Inner {
            thumbs,
            cap: cap.max(64 << 20),
            state: Mutex::new(State {
                next_session: 1,
                open: None,
                clips: HashMap::new(),
                bytes: 0,
                tick: 0,
                running: 0,
                stop: false,
            }),
            changed: Condvar::new(),
        });
        let mut threads = Vec::new();
        let i = inner.clone();
        threads.push(spawn("wtf-play-video".into(), move || video_worker(&i)));
        for n in 0..workers.max(1) {
            let i = inner.clone();
            threads.push(spawn(format!("wtf-play-seq-{n}"), move || sequence_worker(&i)));
        }
        Player { inner, threads: Mutex::new(threads) }
    }

    /// Make `clip` the open one, its playhead at `head`. `limit` caps the
    /// sequence frames made at once (a share's is lower). Its frames start
    /// filling at once.
    pub fn open(&self, clip: Clip, head: u64, limit: usize) -> Opened {
        let (first, last) = clip.range();
        let look = clip.look(&self.inner.thumbs);
        let key = clip.key(look);
        let mut st = self.inner.lock();
        let session = st.next_session;
        st.next_session += 1;
        st.tick += 1;
        let tick = st.tick;
        st.clips.entry(key.clone()).or_default().used = tick;
        st.open = Some(Open {
            session,
            clip: Arc::new(clip),
            key,
            look,
            head: head.clamp(first, last),
            dir: 1,
            urgent: None,
            claimed: HashSet::new(),
            limit: limit.max(1),
        });
        drop(st);
        self.inner.changed.notify_all();
        Opened { session, first, last }
    }

    /// The direction of play (1 or -1), and where the head is if given.
    pub fn steer(&self, session: u64, dir: i64, head: Option<u64>) {
        let mut st = self.inner.lock();
        let Some(open) = st.open.as_mut().filter(|o| o.session == session) else { return };
        open.dir = if dir < 0 { -1 } else { 1 };
        if let Some(h) = head {
            let (a, b) = open.clip.range();
            open.head = h.clamp(a, b);
        }
        drop(st);
        self.inner.changed.notify_all();
    }

    /// Frame `f`'s JPEG, waiting up to `timeout` for it to be made. A
    /// frame not asked `ahead` becomes the playhead, made before anything
    /// else. Errors: the frame's reason (missing, undecodable), "closed"
    /// when another clip was opened meanwhile, or "not yet".
    pub fn frame(
        &self,
        session: u64,
        f: u64,
        ahead: bool,
        timeout: Duration,
    ) -> Result<Arc<Vec<u8>>, String> {
        let deadline = Instant::now() + timeout;
        let mut st = self.inner.lock();
        {
            let Some(open) = st.open.as_mut().filter(|o| o.session == session) else {
                return Err("closed".into());
            };
            let (a, b) = open.clip.range();
            if f < a || f > b {
                return Err(format!("no frame {f}"));
            }
            if !ahead {
                open.head = f;
                open.urgent = Some(f);
            }
        }
        self.inner.changed.notify_all();
        loop {
            let open = st.open.as_ref().filter(|o| o.session == session).ok_or("closed")?;
            if let Some(slot) = st.clips.get(&open.key).and_then(|c| c.frames.get(&f)) {
                return match slot {
                    Slot::Ready(b) => Ok(b.clone()),
                    Slot::Missing(why) => Err(why.to_string()),
                };
            }
            let now = Instant::now();
            if now >= deadline {
                return Err("not yet".into());
            }
            st = self.inner.changed.wait_timeout(st, deadline - now).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Why frame `f` has no picture: its reason, "closed" when the session
    /// isn't open, None when it has one or isn't made yet. For a webview
    /// whose image load failed and can't read the response.
    pub fn reason(&self, session: u64, f: u64) -> Option<String> {
        let st = self.inner.lock();
        let Some(open) = st.open.as_ref().filter(|o| o.session == session) else {
            return Some("closed".into());
        };
        let (a, b) = open.clip.range();
        if f < a || f > b {
            return Some(format!("no frame {f}"));
        }
        match st.current().and_then(|c| c.frames.get(&f)) {
            Some(Slot::Missing(why)) => Some(why.to_string()),
            _ => None,
        }
    }

    /// The open clip's frames held, as inclusive ranges.
    pub fn cached(&self, session: u64) -> Vec<(u64, u64)> {
        let st = self.inner.lock();
        let Some(frames) = st.open.as_ref().filter(|o| o.session == session).and_then(|_| st.current())
        else {
            return Vec::new();
        };
        let mut out: Vec<(u64, u64)> = Vec::new();
        for (&f, slot) in &frames.frames {
            if !matches!(slot, Slot::Ready(_)) {
                continue;
            }
            match out.last_mut() {
                Some((_, b)) if *b + 1 == f => *b = f,
                _ => out.push((f, f)),
            }
        }
        out
    }

    /// RAM held, and the budget.
    pub fn usage(&self) -> (u64, u64) {
        (self.inner.lock().bytes, self.inner.cap)
    }

    /// Nothing open: making frames stops. `forget` lets every held frame
    /// go too (the large view closed).
    pub fn close(&self, forget: bool) {
        let mut st = self.inner.lock();
        st.open = None;
        if forget {
            st.clips.clear();
            st.bytes = 0;
        }
        drop(st);
        self.inner.changed.notify_all();
    }

    /// Stop the workers and wait for them (Core::close).
    pub fn stop(&self) {
        self.inner.lock().stop = true;
        self.inner.changed.notify_all();
        for t in std::mem::take(&mut *self.threads.lock().unwrap_or_else(|e| e.into_inner())) {
            let _ = t.join();
        }
    }
}

fn spawn(name: String, f: impl FnOnce() + Send + 'static) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new().name(name).spawn(f).expect("spawn a playback thread")
}

fn sequence_worker(inner: &Inner) {
    loop {
        let (clip, key, look, f) = {
            let mut st = inner.lock();
            loop {
                if st.stop {
                    return;
                }
                let job = match st.open.as_ref() {
                    Some(o) if matches!(*o.clip, Clip::Sequence { .. }) && st.running < o.limit => st
                        .wanted(inner.cap, |f| o.claimed.contains(&f))
                        .map(|f| (o.clip.clone(), o.key.clone(), o.look, f)),
                    _ => None,
                };
                if let Some(job) = job {
                    st.open.as_mut().expect("open").claimed.insert(job.3);
                    st.running += 1;
                    break job;
                }
                st = inner.wait(st);
            }
        };
        let path = clip.frame_path(f).expect("a sequence");
        let slot = match path.try_exists() {
            Ok(true) => match inner.thumbs.frame_bytes_in(&path, ThumbSize::Large, None, look) {
                Ok(b) => Slot::Ready(Arc::new(b)),
                Err(e) => Slot::Missing(e.into()),
            },
            Ok(false) => Slot::Missing(format!("Frame {f} is missing").into()),
            Err(e) => Slot::Missing(e.to_string().into()),
        };
        let mut st = inner.lock();
        st.running -= 1;
        if let Some(o) = st.open.as_mut().filter(|o| o.key == key) {
            o.claimed.remove(&f);
        }
        st.store(inner.cap, &key, f, slot);
        drop(st);
        inner.changed.notify_all();
    }
}

/// An ffmpeg reading a video front to back from `next`, a JPEG per frame.
struct Decoder {
    child: Child,
    out: BufReader<ChildStdout>,
    err: Option<std::thread::JoinHandle<String>>,
    key: String,
    started: u64,
    next: u64,
}

impl Decoder {
    fn start(
        thumbs: &Thumbnailer,
        path: &PathBuf,
        fps: f64,
        key: &str,
        look: Look,
        from: u64,
    ) -> Result<Decoder, String> {
        let mut cmd = thumbs.tools.ffmpeg()?;
        if from > 0 {
            cmd.arg("-ss").arg(format!("{:.4}", seek_time(from, fps)));
        }
        // JPEG decoders assume BT.601 full range: convert to it here, or
        // HD video's colours shift.
        let scale = format!(
            "scale=w='min({PX},iw)':h='min({PX},ih)':force_original_aspect_ratio=decrease:flags=area"
        );
        let to_jpeg = "out_color_matrix=bt601:out_range=full,format=yuvj444p";
        let vf = match look.forced {
            // A colour space set for it: through the view on the way (into
            // 16 bits exactly, as `thumbs` does).
            Some(s) => {
                let cube = thumbs.cube(look.view, s)?;
                format!("{scale}+accurate_rnd{},scale={to_jpeg}", crate::thumbs::lut3d(&mut cmd, &cube)?)
            }
            None => format!("{scale}:{to_jpeg}"),
        };
        cmd.arg("-i").arg(path);
        cmd.args(["-an", "-sn", "-dn", "-fps_mode", "passthrough", "-vf", &vf]);
        cmd.args(["-c:v", "mjpeg", "-q:v", "2", "-f", "image2pipe", "-"]);
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("can't run ffmpeg: {e}"))?;
        let out = BufReader::with_capacity(1 << 20, child.stdout.take().ok_or("no ffmpeg output")?);
        let err = child.stderr.take().map(|mut e| {
            std::thread::spawn(move || {
                let mut s = String::new();
                let _ = (&mut e).take(16 << 10).read_to_string(&mut s);
                s
            })
        });
        Ok(Decoder { child, out, err, key: key.to_owned(), started: from, next: from })
    }

    /// The next frame's JPEG; None at the end.
    fn read(&mut self) -> Result<Option<Vec<u8>>, String> {
        match read_jpeg(&mut self.out) {
            Ok(j) => Ok(j),
            Err(e) => Err(e.to_string()),
        }
    }

    /// What ffmpeg said, once it has ended.
    fn complaint(&mut self) -> String {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let said = self.err.take().and_then(|t| t.join().ok()).unwrap_or_default();
        said.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("ffmpeg gave no frame").trim().to_owned()
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Where to seek for frame `n`: ffmpeg keeps the first frame starting at
/// or after the seek point, so a quarter of a frame before frame `n`'s
/// start lands on `n` whatever the rounding of the timestamps.
pub fn seek_time(n: u64, fps: f64) -> f64 {
    ((n as f64 - 0.25) / fps).max(0.0)
}

/// One JPEG off a stream of them (ffmpeg's image2pipe): SOI, segments by
/// their lengths up to SOS, then entropy-coded data to EOI (a 0xFF there
/// is followed by 0x00 or a restart marker, so 0xFFD9 is the end). None
/// at a clean end of stream.
fn read_jpeg(r: &mut impl Read) -> std::io::Result<Option<Vec<u8>>> {
    let bad = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, m.to_owned());
    let mut soi = [0u8; 2];
    match r.read_exact(&mut soi) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    if soi != [0xFF, 0xD8] {
        return Err(bad("not a JPEG stream"));
    }
    let mut out = Vec::with_capacity(512 << 10);
    out.extend_from_slice(&soi);
    let mut byte = [0u8; 1];
    // Header segments.
    loop {
        let mut m = [0u8; 2];
        r.read_exact(&mut m)?;
        if m[0] != 0xFF {
            return Err(bad("JPEG marker expected"));
        }
        out.extend_from_slice(&m);
        if m[1] == 0xD9 {
            return Ok(Some(out));
        }
        let mut len = [0u8; 2];
        r.read_exact(&mut len)?;
        out.extend_from_slice(&len);
        let n = usize::from(u16::from_be_bytes(len)).checked_sub(2).ok_or_else(|| bad("bad segment"))?;
        let at = out.len();
        out.resize(at + n, 0);
        r.read_exact(&mut out[at..])?;
        if m[1] == 0xDA {
            break; // SOS: scan data follows
        }
    }
    // Scan data to EOI.
    let mut prev = 0u8;
    loop {
        r.read_exact(&mut byte)?;
        out.push(byte[0]);
        if prev == 0xFF && byte[0] == 0xD9 {
            return Ok(Some(out));
        }
        prev = if prev == 0xFF && byte[0] != 0xFF { 0 } else { byte[0] };
    }
}

fn video_worker(inner: &Inner) {
    let mut dec: Option<Decoder> = None;
    loop {
        let plan = {
            let mut st = inner.lock();
            loop {
                if st.stop {
                    return;
                }
                let plan = match st.open.as_ref() {
                    Some(o) => match &*o.clip {
                        Clip::Video { path, fps, .. } => st
                            .wanted(inner.cap, |_| false)
                            .map(|w| (path.clone(), *fps, o.key.clone(), o.look, o.dir, o.clip.range(), w)),
                        Clip::Sequence { .. } => None,
                    },
                    None => None,
                };
                if let Some(p) = plan {
                    break p;
                }
                // Nothing to make. Another clip (or none) open: let its
                // ffmpeg go. The same one: keep it, paused on its pipe,
                // to carry on from where it was when the head moves on.
                if st.open.as_ref().is_none_or(|o| dec.as_ref().is_some_and(|d| d.key != o.key)) {
                    dec = None;
                }
                st = inner.wait(st);
            }
        };
        let (path, fps, key, look, dir, (first, _), w) = plan;
        let reuse = (REUSE_SECS * fps).max(24.0) as u64;
        let near = dec.as_ref().is_some_and(|d| d.key == key && d.next <= w && w - d.next <= reuse);
        if !near {
            // Backwards, start a chunk behind and read up to it.
            let from = if dir < 0 { w.saturating_sub((BACK_CHUNK_SECS * fps) as u64).max(first) } else { w };
            dec = None;
            match Decoder::start(&inner.thumbs, &path, fps, &key, look, from) {
                Ok(d) => dec = Some(d),
                Err(e) => {
                    let mut st = inner.lock();
                    st.store(inner.cap, &key, w, Slot::Missing(e.into()));
                    drop(st);
                    inner.changed.notify_all();
                    continue;
                }
            }
        }
        let d = dec.as_mut().expect("a decoder");
        match d.read() {
            Ok(Some(jpeg)) => {
                let f = d.next;
                d.next += 1;
                let mut st = inner.lock();
                st.store(inner.cap, &key, f, Slot::Ready(Arc::new(jpeg)));
                drop(st);
                inner.changed.notify_all();
            }
            end => {
                // The end of the file, or ffmpeg failed: everything from
                // here to the wanted frame has no picture.
                let (from, produced) = (d.next, d.next > d.started);
                let why: Arc<str> = match end {
                    Err(e) => format!("ffmpeg: {e}").into(),
                    _ if produced => "past the end of the video".into(),
                    _ => d.complaint().into(),
                };
                dec = None;
                let mut st = inner.lock();
                for f in from.min(w)..=w.max(from) {
                    st.store(inner.cap, &key, f, Slot::Missing(why.clone()));
                }
                // Frames the header promised past the real end.
                if produced && let Some(o) = st.open.as_ref().filter(|o| o.key == key) {
                    let (_, last) = o.clip.range();
                    for f in from..=last {
                        st.store(inner.cap, &key, f, Slot::Missing(why.clone()));
                    }
                }
                drop(st);
                inner.changed.notify_all();
            }
        }
    }
}

/// The machine's RAM, for the default budget.
pub fn total_memory() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb: u64 =
            text.lines().find(|l| l.starts_with("MemTotal:"))?.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: `m` is a MEMORYSTATUSEX with its length set, as the call requires.
        (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then_some(m.ullTotalPhys)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thumbs::Cache;
    use crate::tools::Tools;

    fn rig(name: &str) -> (PathBuf, Arc<Thumbnailer>) {
        let dir = std::env::temp_dir().join(format!("wtf-play-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let t = Thumbnailer::new(Cache::open(&dir.join("cache"), 64 << 20).unwrap(), Tools::find());
        (dir, Arc::new(t))
    }

    #[test]
    fn jpeg_stream_splits_on_real_markers() {
        let mut one = Vec::new();
        let img = image::RgbImage::from_fn(64, 32, |x, y| image::Rgb([(x * 4) as u8, (y * 8) as u8, 0xFF]));
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut one, 90).encode_image(&img).unwrap();
        let stream = [one.clone(), one.clone()].concat();
        let mut r = std::io::Cursor::new(stream);
        assert_eq!(read_jpeg(&mut r).unwrap().as_deref(), Some(&one[..]));
        assert_eq!(read_jpeg(&mut r).unwrap().as_deref(), Some(&one[..]));
        assert!(read_jpeg(&mut r).unwrap().is_none());
        assert!(read_jpeg(&mut std::io::Cursor::new(b"nope".to_vec())).is_err());
    }

    #[test]
    fn distances_wrap_both_ways() {
        let clip = Arc::new(Clip::Sequence {
            dir: "/x".into(),
            prefix: "a.".into(),
            padding: 4,
            ext: "png".into(),
            first: 10,
            last: 19,
        });
        let mut o = Open {
            session: 1,
            clip,
            key: String::new(),
            look: Look::default(),
            head: 18,
            dir: 1,
            urgent: None,
            claimed: HashSet::new(),
            limit: 1,
        };
        assert_eq!((o.dist(18), o.dist(19), o.dist(10), o.dist(17)), (0, 1, 2, 9));
        assert_eq!((o.ahead(0), o.ahead(1), o.ahead(2)), (18, 19, 10));
        o.dir = -1;
        assert_eq!((o.dist(17), o.dist(19)), (1, 9));
        assert_eq!((o.ahead(1), o.ahead(9)), (17, 19));
    }

    #[test]
    fn a_sequence_fills_from_the_head_and_reports_gaps() {
        let (dir, t) = rig("seq");
        for f in [1, 2, 3, 5, 6] {
            image::RgbImage::from_pixel(3000, 1500, image::Rgb([f as u8 * 40, 0, 0]))
                .save(dir.join(format!("p.{f:04}.png")))
                .unwrap();
        }
        let clip = Clip::Sequence {
            dir: dir.clone(),
            prefix: "p.".into(),
            padding: 4,
            ext: "png".into(),
            first: 1,
            last: 6,
        };
        let p = Player::start(t, 1 << 30, 2);
        let o = p.open(clip, 3, 2);
        let wait = Duration::from_secs(30);
        let jpeg = p.frame(o.session, 3, false, wait).unwrap();
        assert_eq!(image::load_from_memory(&jpeg).unwrap().width(), 2560);
        assert_eq!(p.frame(o.session, 4, false, wait).unwrap_err(), "Frame 4 is missing");
        // The rest fills on its own.
        let t0 = Instant::now();
        while p.cached(o.session) != [(1, 3), (5, 6)] {
            assert!(t0.elapsed() < wait, "{:?}", p.cached(o.session));
            std::thread::sleep(Duration::from_millis(20));
        }
        // Another clip: the old session answers "closed".
        let other = Clip::Sequence {
            dir: dir.clone(),
            prefix: "q.".into(),
            padding: 4,
            ext: "png".into(),
            first: 1,
            last: 1,
        };
        let o2 = p.open(other, 1, 2);
        assert_eq!(p.frame(o.session, 3, false, wait).unwrap_err(), "closed");
        assert!(p.frame(o2.session, 1, false, wait).unwrap_err().contains("missing"));
        p.stop();
        drop(p);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A clip whose frame `n` has luma 3n, so a picture says which frame
    /// it is.
    fn counting_video(dir: &std::path::Path, tools: &Tools) -> Option<PathBuf> {
        let mut cmd = tools.ffmpeg().ok()?;
        let out = dir.join("count.mp4");
        cmd.args(["-f", "lavfi", "-i", "nullsrc=s=96x64:r=24:d=3,geq=lum='N*3':cb=128:cr=128"]);
        cmd.args(["-c:v", "libx264", "-g", "48", "-pix_fmt", "yuv420p", "-y"]).arg(&out);
        crate::tools::run(cmd, Duration::from_secs(60)).ok()?;
        Some(out)
    }

    fn luma(jpeg: &[u8]) -> u8 {
        let img = image::load_from_memory(jpeg).unwrap().to_luma8();
        img.get_pixel(img.width() / 2, img.height() / 2).0[0]
    }

    #[test]
    fn a_video_plays_from_one_reader_at_exact_frames() {
        let (dir, t) = rig("video");
        let Some(path) = counting_video(&dir, &t.tools) else {
            eprintln!("no ffmpeg with libx264: skipped");
            return;
        };
        // The header says 80 frames; the file has 72.
        let (t2, path2) = (t.clone(), path.clone());
        let clip = Clip::Video { path, fps: 24.0, frames: 80 };
        let p = Player::start(t, 1 << 30, 1);
        let o = p.open(clip, 30, 1);
        let wait = Duration::from_secs(30);
        // Luma 3n in video range, as a JPEG shows it (full range).
        let near = |f: u64, got: u8| (f64::from(got) - (f as f64 * 3.0 - 16.0) * 255.0 / 219.0).abs() <= 2.5;
        for f in [30, 31, 47, 48, 8, 71] {
            let l = luma(&p.frame(o.session, f, false, wait).unwrap());
            assert!(near(f, l), "frame {f} has luma {l}");
            // The still frame path (the large view paused at 100%) agrees.
            let g = luma(&t2.frame_bytes(&path2, ThumbSize::Large, Some(seek_time(f, 24.0))).unwrap());
            assert!(near(f, g), "grab of frame {f} has luma {g}");
        }
        assert!(p.frame(o.session, 75, false, wait).unwrap_err().contains("past the end"));
        let t0 = Instant::now();
        while p.cached(o.session) != [(0, 71)] {
            assert!(t0.elapsed() < wait, "{:?}", p.cached(o.session));
            std::thread::sleep(Duration::from_millis(20));
        }
        // Backwards from the start wraps to the end.
        p.steer(o.session, -1, Some(0));
        let l = luma(&p.frame(o.session, 70, true, wait).unwrap());
        assert!(near(70, l), "{l}");
        p.stop();
        drop(p);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_video_with_a_colour_space_set_plays_through_the_view() {
        let (dir, t) = rig("video-look");
        let Some(path) = counting_video(&dir, &t.tools) else {
            eprintln!("no ffmpeg with libx264: skipped");
            return;
        };
        let clip = Clip::Video { path: path.clone(), fps: 24.0, frames: 72 };
        let p = Player::start(t.clone(), 1 << 30, 1);
        let wait = Duration::from_secs(30);
        let o = p.open(clip.clone(), 40, 1);
        let plain = luma(&p.frame(o.session, 40, false, wait).unwrap());
        t.set_colour(&path, Some(crate::color::Space::LogC3)).unwrap();
        // Opened again: a new clip, not the frames already in RAM.
        let o = p.open(clip, 40, 1);
        let got = luma(&p.frame(o.session, 40, false, wait).unwrap());
        let want = crate::color::Transform::new(crate::color::Space::LogC3, t.look.view)
            .apply([f32::from(plain) / 255.0; 3])[0];
        assert!(got.abs_diff(want) <= 4, "{got} vs {want} (as stored {plain})");
        // The still path agrees.
        let still = luma(&t.frame_bytes(&path, ThumbSize::Large, Some(seek_time(40, 24.0))).unwrap());
        assert!(still.abs_diff(got) <= 3, "{still} vs {got}");
        p.stop();
        drop(p);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_budget_keeps_the_frames_nearest_the_head() {
        let (dir, t) = rig("budget");
        for f in 0..20 {
            image::RgbImage::from_fn(512, 256, |x, y| image::Rgb([(x ^ y) as u8, f * 10, (x + y) as u8]))
                .save(dir.join(format!("b.{f:02}.png")))
                .unwrap();
        }
        let clip = Clip::Sequence {
            dir: dir.clone(),
            prefix: "b.".into(),
            padding: 2,
            ext: "png".into(),
            first: 0,
            last: 19,
        };
        let one = t.frame_bytes(&dir.join("b.00.png"), ThumbSize::Large, None).unwrap().len() as u64;
        // The fill rules with room for five frames (Player's own floor is
        // 64 MB, so they're driven directly; no workers run: nothing's open).
        let p = Player::start(t, 1 << 30, 1);
        let cap = one * 5 + one / 2;
        let mut st = p.inner.lock();
        st.open = Some(Open {
            session: 99,
            clip: Arc::new(clip),
            key: "k".into(),
            look: Look::default(),
            head: 8,
            dir: 1,
            urgent: None,
            claimed: HashSet::new(),
            limit: 1,
        });
        let slot = || Slot::Ready(Arc::new(vec![0u8; one as usize]));
        let mut made = Vec::new();
        while let Some(f) = st.wanted(cap, |_| false) {
            assert!(st.store(cap, "k", f, slot()));
            made.push(f);
            assert!(made.len() < 50, "{made:?}");
        }
        assert_eq!(made, [8, 9, 10, 11, 12], "nearest first, then full");
        // The head moves on: the frame left behind makes room.
        st.open.as_mut().unwrap().head = 9;
        assert_eq!(st.wanted(cap, |_| false), Some(13));
        assert!(st.store(cap, "k", 13, slot()));
        let held: Vec<u64> = st.current().unwrap().frames.keys().copied().collect();
        assert_eq!(held, [9, 10, 11, 12, 13]);
        st.open = None;
        drop(st);
        p.stop();
        drop(p); // Windows won't delete the cache while it's open
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
