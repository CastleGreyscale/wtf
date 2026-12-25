//! The HTTP API (plain HTTP/1.1 on the LAN; no login, which is why it
//! reads only the configured roots):
//!
//! | Request | Answer |
//! | --- | --- |
//! | `GET /health` | JSON: version, metadata version, roots |
//! | `GET /thumb?path=&size=grid\|preview\|large\|full&at=&look=` | JPEG (`full`: PNG, never scaled); `at` = seconds into a video; `look` = how EXR and HDR are shown (`<view>+<space>`, echoed in `X-WTF-Look`), with `+<space>` again when the client set the file's input space by hand; 422 with the reason when it can't be made |
//! | `GET /meta?path=&v=` | metadata JSON (`v` must match `META_VERSION`, else 409) |
//! | `POST /enqueue` | `[{"path", "size"}]` to make in the background (not `full`); 202 |
//!
//! Paths are the server's own, absolute. 400 bad request, 403 outside the
//! roots, 404 no such file. A request makes what it asks for on its own
//! thread (`workers` of them), so a thumbnail nobody has asked for before
//! costs its decode time, about a second for a 4K EXR, and nothing after.

use std::collections::{HashSet, VecDeque};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use tiny_http::{Header, Method, Request, Response, StatusCode};
use wtf_core::color::Look;
use wtf_core::service::LOOK_HEADER;
use wtf_core::thumbs::{Cache, META_VERSION, ThumbSize, Thumbnailer};
use wtf_core::tools::Tools;

use crate::config::{Config, Refused, allowed};

/// Waiting background work past this is dropped: it was only ever a guess
/// at what someone would look at next.
const QUEUE_MAX: usize = 20_000;
const ENQUEUE_BODY_MAX: u64 = 4 << 20;
/// How often the counters are logged, when anything happened.
const REPORT_EVERY: Duration = Duration::from_secs(600);

pub struct Server {
    http: Arc<tiny_http::Server>,
    shared: Arc<Shared>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

struct Shared {
    roots: Vec<PathBuf>,
    thumbs: Thumbnailer,
    background: Mutex<Background>,
    wake: Condvar,
    stop: AtomicBool,
    counts: Counts,
}

#[derive(Default)]
struct Background {
    queue: VecDeque<(PathBuf, ThumbSize)>,
    queued: HashSet<(PathBuf, ThumbSize)>,
}

#[derive(Default)]
struct Counts {
    thumbs: AtomicU64,
    metas: AtomicU64,
    failed: AtomicU64,
    refused: AtomicU64,
    background: AtomicU64,
}

impl Server {
    /// Open the cache, bind, and start answering.
    pub fn start(config: &Config) -> Result<Server, String> {
        let roots = config.real_roots()?;
        let cache = Cache::open_with(&config.cache_dir, config.cache_bytes(), config.meta_rows)?;
        let mut thumbs = Thumbnailer::new(cache, Tools::find());
        thumbs.full = Some(Cache::open(&config.cache_dir.join("full"), config.full_cache_bytes())?.png());
        let http = tiny_http::Server::http(&config.bind).map_err(|e| format!("bind {}: {e}", config.bind))?;
        let shared = Arc::new(Shared {
            roots,
            thumbs,
            background: Mutex::default(),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
            counts: Counts::default(),
        });
        let http = Arc::new(http);
        let mut threads = Vec::new();
        for i in 0..config.workers.max(1) {
            let (http, shared) = (http.clone(), shared.clone());
            threads.push(spawn(format!("thumbd-http-{i}"), move || {
                // recv fails once `unblock` is called: that's the stop.
                while let Ok(rq) = http.recv() {
                    shared.answer(rq);
                }
            }));
        }
        for i in 0..config.background_jobs.max(1) {
            let shared = shared.clone();
            threads.push(spawn(format!("thumbd-bg-{i}"), move || shared.background_work()));
        }
        let s = shared.clone();
        threads.push(spawn("thumbd-report".into(), move || s.report()));
        let s = shared.clone();
        // Trim the cache once at startup, off the request threads.
        threads.push(spawn("thumbd-evict".into(), move || {
            s.thumbs.cache.evict();
            if let Some(full) = &s.thumbs.full {
                full.evict();
            }
        }));
        Ok(Server { http, shared, threads })
    }

    /// Where it listens (the port, when `bind` asked for port 0).
    pub fn addr(&self) -> String {
        self.http.server_addr().to_string()
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.shared.roots
    }

    /// Answer until stopped (never, for the service).
    pub fn wait(self) {
        for t in self.threads {
            let _ = t.join();
        }
    }

    pub fn stop(self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.wake.notify_all();
        self.http.unblock();
        // Each recv loop takes one unblock.
        for _ in 1..self.threads.len() {
            self.http.unblock();
        }
        for t in self.threads {
            let _ = t.join();
        }
    }
}

fn spawn(name: String, f: impl FnOnce() + Send + 'static) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new().name(name).spawn(f).expect("spawn a thumbd thread")
}

fn text(status: u16, body: impl Into<String>) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_string(body.into())
        .with_status_code(StatusCode(status))
        .with_header(header("Content-Type", "text/plain; charset=utf-8"))
}

fn header(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("a valid header")
}

impl Shared {
    fn answer(&self, mut rq: Request) {
        let url = rq.url().to_owned();
        let (route, query) = url.split_once('?').unwrap_or((&url, ""));
        let q = |key: &str| query_value(query, key);
        let response = match (rq.method(), route) {
            (Method::Get, "/health") => self.health(),
            (Method::Get, "/thumb") => self.thumb(q("path"), q("size"), q("at"), q("look")),
            (Method::Get, "/meta") => self.meta(q("path"), q("v")),
            (Method::Post, "/enqueue") => {
                let mut body = String::new();
                match rq.as_reader().take(ENQUEUE_BODY_MAX).read_to_string(&mut body) {
                    Ok(_) => self.enqueue(&body),
                    Err(e) => text(400, e.to_string()),
                }
            }
            _ => text(404, "no such endpoint"),
        };
        let _ = rq.respond(response);
    }

    fn refused(&self, r: Refused) -> Response<std::io::Cursor<Vec<u8>>> {
        self.counts.refused.fetch_add(1, Ordering::Relaxed);
        text(r.0, r.1)
    }

    fn health(&self) -> Response<std::io::Cursor<Vec<u8>>> {
        let body = serde_json::json!({
            "service": "thumbd",
            "version": env!("CARGO_PKG_VERSION"),
            "meta_version": META_VERSION,
            "roots": self.roots,
            "ffmpeg": self.thumbs.tools.ffmpeg().is_ok(),
        });
        text(200, body.to_string()).with_header(header("Content-Type", "application/json"))
    }

    fn thumb(
        &self,
        path: Option<String>,
        size: Option<String>,
        at: Option<String>,
        look: Option<String>,
    ) -> Response<std::io::Cursor<Vec<u8>>> {
        let Some(size) = size.as_deref().map_or(Some(ThumbSize::Grid), ThumbSize::from_name) else {
            return text(400, "size is grid, preview, large or full");
        };
        let at = match at.as_deref().map(str::parse::<f64>) {
            None => None,
            Some(Ok(t)) if t.is_finite() && t >= 0.0 => Some(t),
            Some(_) => return text(400, "at is seconds into the video"),
        };
        // How the client shows EXR and HDR (`Look::tag`); this thumbd's own
        // default for an older client that doesn't say.
        let look = match look.as_deref().map(Look::from_tag) {
            None => self.thumbs.look,
            Some(Some(l)) => l,
            Some(None) => {
                return text(
                    400,
                    "look is <view>+<space>[+<space set by hand>], e.g. aces-1.0-sdr+lin-rec709",
                );
            }
        };
        let real = match allowed(&self.roots, path.as_deref().unwrap_or("")) {
            Ok(p) => p,
            Err(r) => return self.refused(r),
        };
        let made = self.thumbs.frame_in(&real, size, at, look);
        match made.and_then(|f| std::fs::read(&f).map(|b| (f, b)).map_err(|e| e.to_string())) {
            Ok((file, bytes)) => {
                self.counts.thumbs.fetch_add(1, Ordering::Relaxed);
                let png = file.extension().is_some_and(|e| e == "png");
                let kind = if png { "image/png" } else { "image/jpeg" };
                Response::from_data(bytes)
                    .with_header(header("Content-Type", kind))
                    .with_header(header(LOOK_HEADER, &look.tag()))
            }
            Err(why) => {
                self.counts.failed.fetch_add(1, Ordering::Relaxed);
                eprintln!("thumbd: {}: {why}", real.display());
                text(422, why)
            }
        }
    }

    fn meta(&self, path: Option<String>, v: Option<String>) -> Response<std::io::Cursor<Vec<u8>>> {
        if v.as_deref() != Some(&META_VERSION.to_string()) {
            return text(409, format!("this thumbd serves metadata version {META_VERSION}"));
        }
        let real = match allowed(&self.roots, path.as_deref().unwrap_or("")) {
            Ok(p) => p,
            Err(r) => return self.refused(r),
        };
        let m = self.thumbs.meta(&real);
        self.counts.metas.fetch_add(1, Ordering::Relaxed);
        match serde_json::to_string(&m) {
            Ok(json) => text(200, json).with_header(header("Content-Type", "application/json")),
            Err(e) => text(500, e.to_string()),
        }
    }

    fn enqueue(&self, body: &str) -> Response<std::io::Cursor<Vec<u8>>> {
        #[derive(serde::Deserialize)]
        struct Want {
            path: String,
            size: Option<String>,
        }
        let Ok(wants) = serde_json::from_str::<Vec<Want>>(body) else {
            return text(400, "expected [{\"path\": ..., \"size\": \"grid\"}]");
        };
        let mut taken = 0;
        {
            let mut bg = self.background.lock().unwrap_or_else(|e| e.into_inner());
            for w in wants {
                let size = w.size.as_deref().map_or(Some(ThumbSize::Grid), ThumbSize::from_name);
                // Full frames are made when looked at, never on a guess:
                // several MB each.
                let size = size.filter(|s| *s != ThumbSize::Full);
                let (Some(size), Ok(real)) = (size, allowed(&self.roots, &w.path)) else { continue };
                if bg.queue.len() >= QUEUE_MAX || !bg.queued.insert((real.clone(), size)) {
                    continue;
                }
                bg.queue.push_back((real, size));
                taken += 1;
            }
        }
        self.wake.notify_all();
        text(202, format!("{taken} queued"))
    }

    fn background_work(&self) {
        loop {
            let job = {
                let mut bg = self.background.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if self.stop.load(Ordering::Acquire) {
                        return;
                    }
                    if let Some(j) = bg.queue.pop_front() {
                        break j;
                    }
                    bg = self.wake.wait(bg).unwrap_or_else(|e| e.into_inner());
                }
            };
            // A cache hit (asked for directly in the meantime) is cheap.
            if self.thumbs.thumbnail(&job.0, job.1).is_ok() {
                self.counts.background.fetch_add(1, Ordering::Relaxed);
            }
            self.background.lock().unwrap_or_else(|e| e.into_inner()).queued.remove(&job);
        }
    }

    fn report(&self) {
        let mut last = [0u64; 5];
        loop {
            // Sleep in short steps so `stop` doesn't wait ten minutes.
            let mut slept = Duration::ZERO;
            while slept < REPORT_EVERY {
                if self.stop.load(Ordering::Acquire) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
                slept += Duration::from_millis(250);
            }
            let c = &self.counts;
            let now = [&c.thumbs, &c.metas, &c.failed, &c.refused, &c.background]
                .map(|a| a.load(Ordering::Relaxed));
            if now != last {
                let d: Vec<u64> = now.iter().zip(last).map(|(n, l)| n - l).collect();
                eprintln!(
                    "thumbd: last {} min: {} thumbnails, {} metadata, {} failed, {} refused, {} made ahead",
                    REPORT_EVERY.as_secs() / 60,
                    d[0],
                    d[1],
                    d[2],
                    d[3],
                    d[4]
                );
                last = now;
            }
        }
    }
}

/// `key`'s value in a query string, percent-decoded. `+` is a space, as in
/// a form (and as the client encodes it); a real plus arrives as `%2B`.
pub fn query_value(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (decode(k)? == key).then(|| decode(v)).flatten()
    })
}

fn decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_strings() {
        let q = "path=%2Fmnt%2Fraid%2Fa%20b%2Bc.exr&size=grid&x";
        assert_eq!(query_value(q, "path").as_deref(), Some("/mnt/raid/a b+c.exr"));
        assert_eq!(query_value(q, "size").as_deref(), Some("grid"));
        assert_eq!(query_value(q, "x").as_deref(), Some(""));
        assert_eq!(query_value(q, "nope"), None);
        assert_eq!(query_value("path=a+b", "path").as_deref(), Some("a b"));
        // Broken escapes are refused, not guessed at.
        assert_eq!(query_value("path=%zz", "path"), None);
        assert_eq!(query_value("path=%2", "path"), None);
    }
}
