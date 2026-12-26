//! What the search index calls an item: its canonical path.
//!
//! An item on a server share is named as the server knows it,
//! `//host/export/path` (an NFS mount's `host:/export`, an SMB one's
//! `//host/share`, or `[server.thumb_map]` to thumbd's host), so every
//! machine that mounts the share names it alike, wherever it's mounted, and
//! an index can be shared later. Anything else keeps its absolute path
//! (`/`-separated on Windows too). Results come back the other way, to
//! where the share is mounted here.
//!
//! Mounts come from /proc/self/mountinfo and, for automounts that aren't up
//! just now, /etc/fstab.

use std::path::{Path, PathBuf};

use crate::config::ServerConfig;
use crate::storage;

/// Local prefix ↔ canonical prefix, longest local first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Names {
    map: Vec<(PathBuf, String)>,
}

impl Names {
    /// This machine's: its mounts, and the thumbd mapping.
    pub fn here(server: &ServerConfig) -> Names {
        let read = |p: &str| if cfg!(target_os = "linux") { std::fs::read_to_string(p).ok() } else { None };
        let host = host_of(&server.thumb_service);
        let map: Vec<(String, String)> =
            server.thumb_map.iter().map(|(a, b)| (a.clone(), b.clone())).collect();
        Names::new(
            read("/proc/self/mountinfo").as_deref(),
            read("/etc/fstab").as_deref(),
            host.as_deref().map(|h| (h, map.as_slice())),
        )
    }

    /// From mountinfo and fstab text, and thumbd's (host, thumb_map).
    pub fn new(
        mountinfo: Option<&str>,
        fstab: Option<&str>,
        thumbd: Option<(&str, &[(String, String)])>,
    ) -> Names {
        let mut map: Vec<(PathBuf, String)> = Vec::new();
        let mut add = |point: PathBuf, name: Option<String>| {
            if let Some(name) = name
                && !map.iter().any(|(p, _)| *p == point)
            {
                map.push((point, name));
            }
        };
        // Mounted first: on top of an automount at the same point.
        for (point, fs, source) in mountinfo.map(mounts).unwrap_or_default().into_iter().rev() {
            add(point, share_name(&fs, &source));
        }
        for line in fstab.unwrap_or("").lines() {
            let mut f = line.split_whitespace();
            let (Some(source), Some(point), Some(fs)) = (f.next(), f.next(), f.next()) else { continue };
            if source.starts_with('#') {
                continue;
            }
            add(
                PathBuf::from(storage::unescape_mount(point)),
                share_name(fs, &storage::unescape_mount(source)),
            );
        }
        if let Some((host, thumb_map)) = thumbd {
            for (local, server) in thumb_map {
                let server = server.trim_end_matches('/');
                add(PathBuf::from(local), Some(format!("//{host}{server}")));
            }
        }
        map.sort_by_key(|(p, _)| std::cmp::Reverse(p.components().count()));
        Names { map }
    }

    /// `local`'s name in the index.
    pub fn canonical(&self, local: &Path) -> String {
        for (prefix, name) in &self.map {
            if let Ok(rest) = local.strip_prefix(prefix)
                && let Some(n) = storage::join_server(name, rest)
            {
                return n;
            }
        }
        slashed(local)
    }

    /// Where the index's `name` is here.
    pub fn local(&self, name: &str) -> PathBuf {
        // Longest name first: a share mounted inside another's export.
        let mut by_name: Vec<&(PathBuf, String)> = self.map.iter().collect();
        by_name.sort_by_key(|(_, n)| std::cmp::Reverse(n.len()));
        for (prefix, n) in by_name {
            let n = n.trim_end_matches('/');
            if let Some(rest) = name.strip_prefix(n)
                && (rest.is_empty() || rest.starts_with('/'))
            {
                let mut p = prefix.clone();
                p.extend(rest.split('/').filter(|c| !c.is_empty()));
                return p;
            }
        }
        if cfg!(windows) { PathBuf::from(name.replace('/', "\\")) } else { PathBuf::from(name) }
    }
}

/// A share's canonical prefix from its mount source: `host:/export` (NFS),
/// `//host/share` (SMB). Other file systems: None.
fn share_name(fs: &str, source: &str) -> Option<String> {
    if fs.starts_with("nfs") {
        let (host, export) = source.split_once(":/")?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        return Some(format!("//{host}/{}", export.trim_end_matches('/')).trim_end_matches('/').to_owned());
    }
    if matches!(fs, "cifs" | "smb3" | "smbfs") {
        let s = source.replace('\\', "/");
        return s.starts_with("//").then(|| s.trim_end_matches('/').to_owned());
    }
    None
}

/// (point, fs, source) for every mount in mountinfo text, as listed.
fn mounts(info: &str) -> Vec<(PathBuf, String, String)> {
    info.lines()
        .filter_map(|line| {
            // 36 35 98:0 /root /mnt/point opts [optional...] - fstype source superopts
            let (left, right) = line.split_once(" - ")?;
            let point = left.split(' ').nth(4)?;
            let mut right = right.split(' ');
            let (fs, source) = (right.next()?, right.next()?);
            Some((
                PathBuf::from(storage::unescape_mount(point)),
                fs.to_owned(),
                storage::unescape_mount(source),
            ))
        })
        .collect()
}

/// A local path as the index writes it: `/`-separated.
fn slashed(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) { s.replace('\\', "/") } else { s.into_owned() }
}

/// `http://host:port/...` → host.
fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split('/').next()?;
    let host = match authority.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => h,
        _ => authority,
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    (!host.is_empty()).then(|| host.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTINFO: &str = "\
36 35 98:0 / / rw - ext4 /dev/nvme0n1p2 rw
90 36 0:44 / /home/me/assets rw - autofs systemd-1 rw,fd=116
91 90 0:52 / /home/me/assets rw - nfs4 192.168.4.24:/mnt/raid/assets rw,vers=4.2
92 36 0:53 / /mnt/studio\\040share rw - cifs //nas/studio rw
";
    const FSTAB: &str = "\
# <file system> <dir> <type>
UUID=1234 / ext4 defaults 0 1
192.168.4.24:/mnt/raid/assets /home/me/assets nfs4 noauto,x-systemd.automount 0 0
192.168.4.24:/mnt/raid/archive /home/me/Projects/archive nfs4 noauto,x-systemd.automount 0 0
";

    fn names() -> Names {
        let map = [("/srv/plates".to_owned(), "/mnt/raid/plates".to_owned())];
        Names::new(Some(MOUNTINFO), Some(FSTAB), Some(("192.168.4.24", &map)))
    }

    #[test]
    fn shares_are_named_as_the_server_knows_them() {
        let n = names();
        assert_eq!(
            n.canonical(Path::new("/home/me/assets/cars/a.exr")),
            "//192.168.4.24/mnt/raid/assets/cars/a.exr"
        );
        // Not mounted now (an automount): fstab still says what it is.
        assert_eq!(
            n.canonical(Path::new("/home/me/Projects/archive/2024/sh010.####.exr")),
            "//192.168.4.24/mnt/raid/archive/2024/sh010.####.exr"
        );
        assert_eq!(n.canonical(Path::new("/mnt/studio share/x.mov")), "//nas/studio/x.mov");
        assert_eq!(n.canonical(Path::new("/srv/plates/b.dpx")), "//192.168.4.24/mnt/raid/plates/b.dpx");
        // Local: as it is.
        assert_eq!(n.canonical(Path::new("/home/me/work/c.mov")), "/home/me/work/c.mov");
    }

    #[test]
    fn names_come_back_to_where_theyre_mounted_here() {
        let n = names();
        for p in [
            "/home/me/assets/cars/a.exr",
            "/home/me/Projects/archive/2024/sh010.####.exr",
            "/mnt/studio share/x.mov",
            "/srv/plates/b.dpx",
            "/home/me/work/c.mov",
            "/home/me/assets",
        ] {
            assert_eq!(n.local(&n.canonical(Path::new(p))), PathBuf::from(p), "{p}");
        }
        // Another export of that server isn't inside this one.
        assert_eq!(
            n.local("//192.168.4.24/mnt/raid/assets2/x"),
            PathBuf::from("//192.168.4.24/mnt/raid/assets2/x")
        );
    }

    #[test]
    fn thumbd_hosts() {
        assert_eq!(host_of("http://192.168.4.24:8484").as_deref(), Some("192.168.4.24"));
        assert_eq!(host_of("http://wopr/").as_deref(), Some("wopr"));
        assert_eq!(host_of("http://[fd00::1]:8484").as_deref(), Some("fd00::1"));
        assert_eq!(host_of(""), None);
    }

    #[test]
    fn this_machine_names_without_panicking() {
        let n = Names::here(&ServerConfig::default());
        let p = std::env::temp_dir().join("x.mov");
        let _ = n.local(&n.canonical(&p));
    }
}
