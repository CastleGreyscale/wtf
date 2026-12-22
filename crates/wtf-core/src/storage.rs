//! Local disk or server share? Server shares are read-only to WTF (spec:
//! storage model) and get gentler thumbnailing, so the answer must hold for
//! shares mounted anywhere, including nested inside `$HOME` (systemd
//! automount puts NFS under ~/Projects, for example).

use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Storage {
    Local,
    /// `fs` is the file system as the OS names it (`nfs4`, `cifs`, `smb`...).
    Remote {
        fs: String,
    },
}

impl Storage {
    pub fn is_remote(&self) -> bool {
        matches!(self, Storage::Remote { .. })
    }
}

/// Classify the folder `dir` is on. Unknown cases count as local.
pub fn classify(dir: &Path) -> Storage {
    imp::classify(dir)
}

/// File systems that live on another machine. Linux names them in
/// mountinfo; Windows asks the drive type instead.
#[cfg(any(target_os = "linux", test))]
fn remote_fs(fs: &str) -> bool {
    fs.starts_with("nfs")
        || fs.starts_with("smb")
        || matches!(
            fs,
            "cifs" | "afs" | "9p" | "ceph" | "glusterfs" | "lustre" | "beegfs" | "davfs" | "fuse.sshfs"
                | "fuse.rclone" | "fuse.s3fs" | "fuse.gcsfuse" | "fuse.glusterfs" | "fuse.davfs2"
                // An automount point nothing has triggered yet: in practice
                // that's a network share waiting to be mounted.
                | "autofs"
        )
}

/// The file system holding `dir`, from /proc/self/mountinfo text: the
/// longest mount point that contains it. Several mounts can share one point
/// (autofs with NFS mounted over it); the last listed is the one on top.
pub fn fs_type_for(mountinfo: &str, dir: &Path) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    for line in mountinfo.lines() {
        // 36 35 98:0 /root /mnt/point opts [optional...] - fstype source superopts
        let Some((left, right)) = line.split_once(" - ") else { continue };
        let Some(point) = left.split(' ').nth(4) else { continue };
        let Some(fs) = right.split(' ').next() else { continue };
        let point = unescape_mount(point);
        if dir.starts_with(&point) {
            let depth = Path::new(&point).components().count();
            if best.as_ref().is_none_or(|(d, _)| depth >= *d) {
                best = Some((depth, fs.to_owned()));
            }
        }
    }
    best.map(|(_, fs)| fs)
}

/// mountinfo writes space, tab, newline and backslash as `\040`-style octal.
fn unescape_mount(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            out.push((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;

    pub fn classify(dir: &Path) -> Storage {
        // Resolve symlinks first: a link in $HOME can point onto a share.
        let real = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        // Re-read each time: cheap (~100 µs), and always right after an
        // automount or unmount.
        let Ok(info) = std::fs::read_to_string("/proc/self/mountinfo") else { return Storage::Local };
        match fs_type_for(&info, &real) {
            Some(fs) if remote_fs(&fs) => Storage::Remote { fs },
            _ => Storage::Local,
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Prefix};

    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

    const DRIVE_REMOTE: u32 = 4;

    pub fn classify(dir: &Path) -> Storage {
        let prefix = match dir.components().next() {
            Some(Component::Prefix(p)) => p.kind(),
            _ => return Storage::Local,
        };
        match prefix {
            Prefix::UNC(..) | Prefix::VerbatimUNC(..) => Storage::Remote { fs: "smb".into() },
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                let root: Vec<u16> = std::ffi::OsString::from(format!("{}:\\", letter as char))
                    .encode_wide()
                    .chain([0])
                    .collect();
                // SAFETY: `root` is a NUL-terminated UTF-16 string that
                // outlives the call.
                if unsafe { GetDriveTypeW(root.as_ptr()) } == DRIVE_REMOTE {
                    Storage::Remote { fs: "smb".into() }
                } else {
                    Storage::Local
                }
            }
            _ => Storage::Local,
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod imp {
    use super::*;

    pub fn classify(_dir: &Path) -> Storage {
        Storage::Local
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Trimmed from a real machine: NFS automounted inside $HOME (autofs
    // first, the nfs4 mount on top), sshfs, cifs, and a path with a space.
    const MOUNTINFO: &str = "\
22 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw
42 22 259:3 / /home rw,relatime shared:30 - ext4 /dev/nvme0n1p3 rw
189 42 0:58 / /home/brad/Projects/archive rw,relatime shared:159 - autofs systemd-1 rw,fd=110,direct
193 42 0:59 / /home/brad/Projects/project-cold rw,relatime shared:163 - autofs systemd-1 rw,fd=111,direct
301 189 0:70 / /home/brad/Projects/archive rw,relatime shared:200 - nfs4 wopr:/archive rw,vers=4.2
310 42 0:80 / /home/brad/remote rw,nosuid shared:210 - fuse.sshfs brad@box:/ rw,user_id=1000
320 22 0:90 / /mnt/studio\\040share rw shared:220 - cifs //nas/studio rw
330 22 0:91 / /mnt/scratch rw shared:230 - tmpfs tmpfs rw
";

    fn kind(p: &str) -> Storage {
        match fs_type_for(MOUNTINFO, Path::new(p)) {
            Some(fs) if remote_fs(&fs) => Storage::Remote { fs },
            _ => Storage::Local,
        }
    }

    fn remote(fs: &str) -> Storage {
        Storage::Remote { fs: fs.into() }
    }

    #[test]
    fn mounts_classify() {
        assert_eq!(kind("/home/brad/ai/wtf"), Storage::Local);
        assert_eq!(kind("/home/brad/Projects/archive/2024/shots"), remote("nfs4"));
        // Not mounted yet: still the server.
        assert_eq!(kind("/home/brad/Projects/project-cold"), remote("autofs"));
        // A sibling whose name merely starts the same isn't inside it.
        assert_eq!(kind("/home/brad/Projects/archive2"), Storage::Local);
        assert_eq!(kind("/home/brad/remote/x"), remote("fuse.sshfs"));
        assert_eq!(kind("/mnt/studio share/plates"), remote("cifs"));
        assert_eq!(kind("/mnt/scratch"), Storage::Local);
    }

    #[test]
    fn this_machine_classifies_without_panicking() {
        let _ = classify(&std::env::temp_dir());
    }
}
