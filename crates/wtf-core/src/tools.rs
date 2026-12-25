//! ffmpeg and ffprobe as child processes, found the cuss way (`paths`).

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::paths::find_tool;

#[derive(Debug, Clone, Default)]
pub struct Tools {
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    /// OpenImageIO's oiiotool: optional, for the EXR tasks ffmpeg can't do
    /// (DWAA compression, layers). Not needed for anything else.
    pub oiiotool: Option<PathBuf>,
    /// Whether this ffmpeg has `zscale` (zimg), asked once.
    zscale: Arc<OnceLock<bool>>,
}

impl Tools {
    pub fn find() -> Tools {
        Tools {
            ffmpeg: find_tool("ffmpeg"),
            ffprobe: find_tool("ffprobe"),
            oiiotool: find_tool("oiiotool"),
            zscale: Arc::default(),
        }
    }

    /// ffmpeg's `zscale` filter is there: it scales and converts float
    /// pictures keeping values outside 0..1, which ffmpeg 9's own scaler
    /// clamps (an EXR's highlights would arrive flattened at 1.0).
    pub fn has_zscale(&self) -> bool {
        *self.zscale.get_or_init(|| {
            let Ok(mut cmd) = self.ffmpeg() else { return false };
            cmd.args(["-hide_banner", "-filters"]);
            let found = run(cmd, Duration::from_secs(10)).is_ok_and(|out| {
                String::from_utf8_lossy(&out).lines().any(|l| l.split_whitespace().nth(1) == Some("zscale"))
            });
            if !found {
                eprintln!(
                    "wtf: this ffmpeg has no zscale (zimg): EXR highlights over 1.0 will clip in previews"
                );
            }
            found
        })
    }

    pub fn ffmpeg(&self) -> Result<Command, String> {
        self.ffmpeg.as_ref().map(command).ok_or_else(|| "ffmpeg not found".to_owned())
    }

    pub fn ffprobe(&self) -> Result<Command, String> {
        self.ffprobe.as_ref().map(command).ok_or_else(|| "ffprobe not found".to_owned())
    }
}

fn command(exe: &PathBuf) -> Command {
    let mut cmd = Command::new(exe);
    // stdin is null (see `run`), so ffmpeg never waits on a keypress.
    cmd.arg("-v").arg("error");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: a GUI app's children otherwise flash a console.
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

/// Run to completion and return stdout. Killed after `timeout`: a share that
/// stops answering would otherwise hold a worker forever.
pub fn run(mut cmd: Command, timeout: Duration) -> Result<Vec<u8>, String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("can't run {:?}: {e}", cmd.get_program()))?;
    // Both pipes drain on their own threads so a chatty child can't block
    // on a full pipe while we wait for it.
    let drain = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = drain(child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let err = drain(child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>));

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("timed out after {} s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
    if status.success() {
        Ok(stdout)
    } else {
        let msg = String::from_utf8_lossy(&stderr);
        let last = msg.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
        Err(if last.is_empty() { format!("exited with {status}") } else { last.to_owned() })
    }
}
