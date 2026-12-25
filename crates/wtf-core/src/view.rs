//! The viewer's pictures (M6): one item large, stepped or scrubbed frame
//! by frame. Its own small queue, apart from the grid's, because what it
//! wants changes as fast as a scrub moves: each new frame asked for drops
//! the ones still waiting (their callers get `SUPERSEDED`), so the screen
//! catches up with the hand instead of replaying every frame passed over.
//! Neighbours asked for `ahead` wait behind it and never displace anything.
//!
//! Asking is opening: no share size limit applies here, as a click on
//! "Preview" lifts it in the grid.
//!
//! Hover-scrub has a queue of its own (`Core::scrub`), with one change: a
//! request names its clip, and the frames of that clip asked for `ahead`
//! (the rest of its samples) survive the cursor moving, so a sweep fills
//! the whole strip in; moving to another clip drops them.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex};

use crate::thumbs::{ThumbSize, Thumbnailer};

/// What a request still waiting is answered with when a newer one takes
/// its place.
pub const SUPERSEDED: &str = "superseded";
/// Neighbours fetched ahead, at most; the oldest go first.
const AHEAD_MAX: usize = 24;
const WORKERS: usize = 2;

/// Hover-scrub's sample `k` of `n` over `first..=last`: the frame in the
/// middle of the k-th of n equal shares. Never the very last frame, which
/// a video's length (estimated from its duration) can overshoot.
pub fn sample(first: u64, last: u64, k: u64, n: u64) -> u64 {
    let len = last.saturating_sub(first) + 1;
    let n = n.max(1);
    let k = k.min(n - 1);
    first + ((2 * k + 1) * len / (2 * n)).min(len - 1)
}

type Reply = SyncSender<Result<PathBuf, String>>;

struct Job {
    /// The clip a scrub belongs to; None (the large view) never matches.
    group: Option<String>,
    src: PathBuf,
    size: ThumbSize,
    at: Option<f64>,
    ahead: bool,
    reply: Reply,
}

#[derive(Default)]
struct State {
    queue: VecDeque<Job>,
    stop: bool,
}

struct Inner {
    thumbs: Arc<Thumbnailer>,
    state: Mutex<State>,
    wake: Condvar,
}

pub struct Viewer {
    inner: Arc<Inner>,
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl Viewer {
    pub fn start(thumbs: Arc<Thumbnailer>) -> Viewer {
        let inner = Arc::new(Inner { thumbs, state: Mutex::default(), wake: Condvar::new() });
        let threads = (0..WORKERS)
            .map(|i| {
                let inner = inner.clone();
                std::thread::Builder::new()
                    .name(format!("wtf-view-{i}"))
                    .spawn(move || inner.work())
                    .expect("spawn viewer worker")
            })
            .collect();
        Viewer { inner, threads: Mutex::new(threads) }
    }

    /// `src` at `size` (a video `at` seconds in). The answer arrives on the
    /// returned channel: the picture's file, or why not (`SUPERSEDED` when
    /// a newer request took its turn).
    pub fn request(
        &self,
        src: PathBuf,
        size: ThumbSize,
        at: Option<f64>,
        ahead: bool,
    ) -> Receiver<Result<PathBuf, String>> {
        self.request_in(None, src, size, at, ahead)
    }

    /// `request`, for a frame of clip `group`: a request that isn't
    /// `ahead` keeps the waiting `ahead` frames of the same group.
    pub fn request_in(
        &self,
        group: Option<String>,
        src: PathBuf,
        size: ThumbSize,
        at: Option<f64>,
        ahead: bool,
    ) -> Receiver<Result<PathBuf, String>> {
        let (reply, answer) = sync_channel(1);
        let job = Job { group, src, size, at, ahead, reply };
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if ahead {
            let waiting_ahead = st.queue.iter().filter(|j| j.ahead).count();
            if waiting_ahead >= AHEAD_MAX
                && let Some(i) = st.queue.iter().position(|j| j.ahead)
                && let Some(old) = st.queue.remove(i)
            {
                let _ = old.reply.send(Err(SUPERSEDED.into()));
            }
            st.queue.push_back(job);
        } else {
            // What's on screen now replaces everything still waiting, but
            // its own clip's neighbours.
            let keep = |j: &Job| j.ahead && j.group.is_some() && j.group == job.group;
            let (kept, dropped): (VecDeque<Job>, VecDeque<Job>) = st.queue.drain(..).partition(keep);
            for old in dropped {
                let _ = old.reply.send(Err(SUPERSEDED.into()));
            }
            st.queue = kept;
            st.queue.push_front(job);
        }
        drop(st);
        self.inner.wake.notify_one();
        answer
    }

    /// Stop the workers and wait for them (Core::close).
    pub fn stop(&self) {
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.stop = true;
            for old in st.queue.drain(..) {
                let _ = old.reply.send(Err(SUPERSEDED.into()));
            }
        }
        self.inner.wake.notify_all();
        for t in std::mem::take(&mut *self.threads.lock().unwrap_or_else(|e| e.into_inner())) {
            let _ = t.join();
        }
    }
}

impl Inner {
    fn work(&self) {
        loop {
            let job = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if st.stop {
                        return;
                    }
                    if let Some(j) = st.queue.pop_front() {
                        break j;
                    }
                    st = self.wake.wait(st).unwrap_or_else(|e| e.into_inner());
                }
            };
            let _ = job.reply.send(self.thumbs.frame(&job.src, job.size, job.at));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thumbs::Cache;
    use crate::tools::Tools;

    #[test]
    fn samples_spread_over_the_range() {
        let all: Vec<u64> = (0..20).map(|k| sample(1001, 1100, k, 20)).collect();
        assert_eq!(all[0], 1003);
        assert_eq!(all[19], 1098);
        assert!(all.windows(2).all(|w| w[0] < w[1]));
        // Fewer frames than samples: each frame, in order, some twice.
        let short: Vec<u64> = (0..20).map(|k| sample(1, 5, k, 20)).collect();
        assert_eq!((short[0], short[19]), (1, 5));
        assert!(short.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(sample(7, 7, 3, 20), 7);
        assert_eq!(sample(0, 99, 50, 20), sample(0, 99, 19, 20), "k past the end is the last");
    }

    #[test]
    fn a_scrub_keeps_its_own_clips_neighbours() {
        let dir = std::env::temp_dir().join(format!("wtf-scrub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pngs: Vec<PathBuf> = (0..8)
            .map(|i| {
                let p = dir.join(format!("f{i}.png"));
                image::RgbImage::new(3000, 1500).save(&p).unwrap();
                p
            })
            .collect();
        let t =
            Arc::new(Thumbnailer::new(Cache::open(&dir.join("cache"), 256 << 20).unwrap(), Tools::find()));
        let v = Viewer::start(t.clone());
        let g = || Some("clip-a".to_owned());
        assert_eq!(t.cached(&pngs[0], ThumbSize::Grid, None), None);

        let ahead: Vec<_> =
            pngs[1..6].iter().map(|p| v.request_in(g(), p.clone(), ThumbSize::Grid, None, true)).collect();
        // The cursor moves within the clip: its neighbours stay queued.
        let now = v.request_in(g(), pngs[0].clone(), ThumbSize::Grid, None, false);
        assert!(now.recv().unwrap().is_ok());
        for a in ahead {
            assert!(a.recv().unwrap().is_ok(), "a neighbour of the same clip was dropped");
        }
        // Made once, then straight from the disk cache: no queue.
        let made = t.cached(&pngs[0], ThumbSize::Grid, None).expect("in the cache");
        assert_eq!(image::image_dimensions(made).unwrap(), (352, 176));
        assert_eq!(t.cached(&pngs[0], ThumbSize::Preview, None), None, "each size its own");

        // Another clip drops them; the large view (no group) drops all.
        let other = v.request_in(Some("clip-b".into()), pngs[6].clone(), ThumbSize::Grid, None, false);
        let large = v.request(pngs[7].clone(), ThumbSize::Grid, None, false);
        assert!(large.recv().unwrap().is_ok());
        match other.recv().unwrap() {
            Ok(_) => {}
            Err(e) => assert_eq!(e, SUPERSEDED),
        }
        v.stop();
        drop(v);
        drop(t);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn newest_wins_and_neighbours_wait() {
        let dir = std::env::temp_dir().join(format!("wtf-view-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let png = |n: &str| {
            let p = dir.join(n);
            image::RgbImage::new(3000, 1500).save(&p).unwrap();
            p
        };
        let (a, b, c) = (png("a.png"), png("b.png"), png("c.png"));
        let mut t = Thumbnailer::new(Cache::open(&dir.join("cache"), 256 << 20).unwrap(), Tools::find());
        t.full = Some(Cache::open(&dir.join("full"), 256 << 20).unwrap().png());
        let v = Viewer::start(Arc::new(t));

        // Queue several before any can finish: only the newest current one
        // and the neighbours behind it are made.
        let first = v.request(a.clone(), ThumbSize::Large, None, false);
        let second = v.request(b.clone(), ThumbSize::Large, None, false);
        let near = v.request(c.clone(), ThumbSize::Large, None, true);
        let full = v.request(b.clone(), ThumbSize::Full, None, false);
        let results =
            [first.recv().unwrap(), second.recv().unwrap(), near.recv().unwrap(), full.recv().unwrap()];
        // The first two may have started already (two workers); the rest
        // is fixed: the full frame always comes, as the newest.
        let f = results[3].as_ref().unwrap();
        assert_eq!(f.extension().unwrap(), "png");
        assert!(f.starts_with(dir.join("full")), "full frames in their own cache");
        assert_eq!(image::image_dimensions(f).unwrap(), (3000, 1500), "never scaled");
        for r in &results[..3] {
            match r {
                Ok(p) => assert_eq!(image::image_dimensions(p).unwrap(), (2560, 1280)),
                Err(e) => assert_eq!(e, SUPERSEDED),
            }
        }
        v.stop();
        drop(v);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
