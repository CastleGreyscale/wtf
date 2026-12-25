//! The viewer's pictures (M6): one item large, stepped or scrubbed frame
//! by frame. Its own small queue, apart from the grid's, because what it
//! wants changes as fast as a scrub moves: each new frame asked for drops
//! the ones still waiting (their callers get `SUPERSEDED`), so the screen
//! catches up with the hand instead of replaying every frame passed over.
//! Neighbours asked for `ahead` wait behind it and never displace anything.
//!
//! Asking is opening: no share size limit applies here, as a click on
//! "Preview" lifts it in the grid.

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

type Reply = SyncSender<Result<PathBuf, String>>;

struct Job {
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
        let (reply, answer) = sync_channel(1);
        let job = Job { src, size, at, ahead, reply };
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
            // What's on screen now replaces everything still waiting.
            for old in st.queue.drain(..) {
                let _ = old.reply.send(Err(SUPERSEDED.into()));
            }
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
