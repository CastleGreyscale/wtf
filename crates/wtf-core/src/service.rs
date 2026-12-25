//! The client side of thumbd, the thumbnail service on the file server
//! (spec: server thumbnails). thumbd reads files next to the disks and
//! sends back a JPEG of a few KB, so browsing a share no longer pulls whole
//! EXRs over the network.
//!
//! A share path is translated to the server's own path: NFS mounts say it
//! in mountinfo (`host:/export`), anything else needs `[server.thumb_map]`.
//! Only mounts from thumbd's host are sent; the rest is made here as before.
//!
//! Each answer is one of three: the result; `Failed`, when thumbd couldn't
//! make it either (shown as such, not retried here); or `Here`, when the
//! path isn't thumbd's (unmapped, outside its roots, a different version)
//! or thumbd can't be reached. After a connection failure thumbd is left
//! alone for `DOWN_FOR`, so a server that's off costs one timeout, not one
//! per thumbnail.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::config::ServerConfig;
use crate::meta::Meta;
use crate::storage;
use crate::thumbs::{META_VERSION, ThumbSize};

/// thumbd's answer header naming the look a picture was made through.
pub const LOOK_HEADER: &str = "X-WTF-Look";

/// On a LAN a connection either comes at once or not at all.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
/// thumbd's own ffmpeg timeout is 60 s; a little over that.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(75);
const DOWN_FOR: Duration = Duration::from_secs(30);
/// mountinfo is re-read at most this often (each thumbnail asks).
const MOUNTS_FOR: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
pub enum Fetch<T> {
    Got(T),
    /// thumbd tried and couldn't: its reason.
    Failed(String),
    /// Not thumbd's to answer: do it here.
    Here,
}

pub struct Service {
    base: String,
    host: String,
    /// `[server.thumb_map]`, longest local prefix first.
    map: Vec<(PathBuf, String)>,
    agent: ureq::Agent,
    down_until: Mutex<Option<Instant>>,
    mounts: Mutex<Option<(Instant, String)>>,
}

impl Service {
    /// None when no `thumb_service` is set.
    pub fn new(config: &ServerConfig) -> Option<Service> {
        let base = config.thumb_service.trim().trim_end_matches('/').to_owned();
        if base.is_empty() {
            return None;
        }
        let host = host_of(&base)?;
        let mut map: Vec<(PathBuf, String)> =
            config.thumb_map.iter().map(|(local, server)| (PathBuf::from(local), server.clone())).collect();
        map.sort_by_key(|(local, _)| std::cmp::Reverse(local.components().count()));
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_global(Some(REQUEST_TIMEOUT))
            .http_status_as_error(false)
            // A new connection per request. tiny_http writes a response's
            // headers and body separately without TCP_NODELAY, so on a
            // reused connection each answer waited 40 ms for the delayed
            // ACK; a fresh one costs a fraction of a millisecond on a LAN.
            .max_idle_connections_per_host(0)
            .build()
            .into();
        Some(Service { base, host, map, agent, down_until: Mutex::new(None), mounts: Mutex::new(None) })
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// Not known to be down.
    pub fn is_up(&self) -> bool {
        let mut d = self.down_until.lock().unwrap_or_else(|e| e.into_inner());
        match *d {
            Some(t) if Instant::now() < t => false,
            Some(_) => {
                *d = None;
                true
            }
            None => true,
        }
    }

    fn mark_down(&self) {
        *self.down_until.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now() + DOWN_FOR);
    }

    /// Whether thumbd would be asked about `local` right now.
    pub fn serves(&self, local: &Path) -> bool {
        self.is_up() && self.server_path(local).is_some()
    }

    /// `local`'s path on thumbd's machine, if it's on one of its mounts.
    pub fn server_path(&self, local: &Path) -> Option<String> {
        for (prefix, server) in &self.map {
            if let Ok(rest) = local.strip_prefix(prefix) {
                return storage::join_server(server, rest);
            }
        }
        let info = self.mountinfo()?;
        let (host, path) = storage::mount_for(&info, local)?.server_path(local)?;
        host.eq_ignore_ascii_case(&self.host).then_some(path)
    }

    fn mountinfo(&self) -> Option<String> {
        if !cfg!(target_os = "linux") {
            return None;
        }
        let mut m = self.mounts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, text)) = &*m
            && at.elapsed() < MOUNTS_FOR
        {
            return Some(text.clone());
        }
        let text = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
        *m = Some((Instant::now(), text.clone()));
        Some(text)
    }

    /// The thumbnail of `local` as JPEG bytes.
    pub fn thumb(&self, local: &Path, size: ThumbSize) -> Fetch<Vec<u8>> {
        self.frame(local, size, None, None)
    }

    /// `thumb` at any size (a full frame is PNG), for a video `at` seconds
    /// in.
    ///
    /// `look` (`color::Look::tag`) is how a scene-linear picture is to be
    /// shown. A thumbd that knows looks says which it used in `X-WTF-Look`;
    /// one that doesn't (made before them) would send its own sRGB picture,
    /// so that answer is made here instead.
    pub fn frame(
        &self,
        local: &Path,
        size: ThumbSize,
        at: Option<f64>,
        look: Option<&str>,
    ) -> Fetch<Vec<u8>> {
        let at = at.map(|t| format!("{t:.3}"));
        let mut query = vec![("size", size.name())];
        if let Some(t) = &at {
            query.push(("at", t));
        }
        if let Some(l) = look {
            query.push(("look", l));
        }
        self.get(local, "thumb", &query, look, |b| Some(b.to_vec()))
    }

    /// `local`'s header metadata, read on the server.
    pub fn meta(&self, local: &Path) -> Fetch<Meta> {
        let v = META_VERSION.to_string();
        self.get(local, "meta", &[("v", &v)], None, |b| serde_json::from_slice(b).ok())
    }

    fn get<T>(
        &self,
        local: &Path,
        what: &str,
        query: &[(&str, &str)],
        look: Option<&str>,
        parse: impl FnOnce(&[u8]) -> Option<T>,
    ) -> Fetch<T> {
        if !self.is_up() {
            return Fetch::Here;
        }
        let Some(path) = self.server_path(local) else { return Fetch::Here };
        let mut req = self.agent.get(format!("{}/{what}", self.base)).query("path", &path);
        for (k, v) in query {
            req = req.query(*k, *v);
        }
        let mut resp = match req.call() {
            Ok(r) => r,
            Err(_) => {
                self.mark_down();
                return Fetch::Here;
            }
        };
        let status = resp.status().as_u16();
        let echoed = resp.headers().get(LOOK_HEADER).and_then(|v| v.to_str().ok()).map(str::to_owned);
        if status == 200 && look.is_some() && echoed.as_deref() != look {
            return Fetch::Here;
        }
        // A full 8K frame as PNG can pass 100 MB.
        let Ok(body) = resp.body_mut().with_config().limit(512 << 20).read_to_vec() else {
            return Fetch::Here;
        };
        match status {
            200 => parse(&body).map_or(Fetch::Here, Fetch::Got),
            // Unprocessable: the file is thumbd's, and it couldn't read it.
            422 => Fetch::Failed(String::from_utf8_lossy(&body).trim().to_owned()),
            // 403 outside its roots, 404 not there (a stale mapping), 409
            // another version, 5xx a fault there: all made here instead.
            _ => Fetch::Here,
        }
    }

    /// Ask thumbd to make these ahead of being asked (what's just off
    /// screen). Fire and forget; paths it doesn't serve are left out.
    pub fn enqueue(&self, items: &[(PathBuf, ThumbSize)]) {
        if !self.is_up() {
            return;
        }
        let list: Vec<serde_json::Value> = items
            .iter()
            .filter_map(|(p, s)| Some(serde_json::json!({ "path": self.server_path(p)?, "size": s.name() })))
            .collect();
        if list.is_empty() {
            return;
        }
        let body = serde_json::Value::Array(list).to_string();
        let sent = self
            .agent
            .post(format!("{}/enqueue", self.base))
            .header("content-type", "application/json")
            .send(body);
        if sent.is_err() {
            self.mark_down();
        }
    }
}

/// `wopr` from `http://wopr:8484/`, `fd00::1` from `http://[fd00::1]:8484`.
fn host_of(base: &str) -> Option<String> {
    let rest = base.split_once("://").map_or(base, |(_, r)| r);
    let authority = rest.split('/').next()?;
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next()?
    } else {
        authority.rsplit_once(':').map_or(authority, |(h, _)| h)
    };
    (!host.is_empty()).then(|| host.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(map: &[(&str, &str)]) -> Service {
        let config = ServerConfig {
            thumb_service: "http://wopr:8484/".into(),
            thumb_map: map.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect(),
            ..ServerConfig::default()
        };
        Service::new(&config).unwrap()
    }

    #[test]
    fn hosts_from_addresses() {
        assert_eq!(host_of("http://wopr:8484").as_deref(), Some("wopr"));
        assert_eq!(host_of("http://192.168.4.24:8484/").as_deref(), Some("192.168.4.24"));
        assert_eq!(host_of("http://[fd00::1]:8484").as_deref(), Some("fd00::1"));
        assert_eq!(host_of("wopr").as_deref(), Some("wopr"));
        assert!(Service::new(&ServerConfig::default()).is_none());
    }

    #[test]
    fn mapped_paths() {
        let s = service(&[("/mnt/studio", "/srv/studio"), ("/mnt/studio/deep", "/other")]);
        assert_eq!(s.base(), "http://wopr:8484");
        assert_eq!(s.server_path(Path::new("/mnt/studio/a/b.exr")).as_deref(), Some("/srv/studio/a/b.exr"));
        // The longest prefix wins.
        assert_eq!(s.server_path(Path::new("/mnt/studio/deep/x.exr")).as_deref(), Some("/other/x.exr"));
        // A folder that only starts the same isn't inside.
        assert_eq!(s.server_path(Path::new("/mnt/studio2/a.exr")), None);
    }

    #[test]
    fn unreachable_means_here_then_resting() {
        // Port 9 on localhost: nothing listens, so the connection is refused
        // at once.
        let config = ServerConfig {
            thumb_service: "http://127.0.0.1:9".into(),
            thumb_map: [("/".to_owned(), "/".to_owned())].into(),
            ..ServerConfig::default()
        };
        let s = Service::new(&config).unwrap();
        assert!(s.serves(Path::new("/x/a.exr")));
        assert_eq!(s.thumb(Path::new("/x/a.exr"), ThumbSize::Grid), Fetch::Here);
        assert!(!s.is_up() && !s.serves(Path::new("/x/a.exr")));
        assert_eq!(s.meta(Path::new("/x/a.exr")), Fetch::Here);
    }
}
