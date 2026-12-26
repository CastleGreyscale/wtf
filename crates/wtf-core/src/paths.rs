//! Where WTF keeps things, and how it finds ffmpeg: the same rules as the
//! cuss package's `paths.py` (FUK, DAMMIT), so the three apps share one
//! layout and one downloaded ffmpeg.
//!
//! ```text
//!             Linux                            Windows
//! config      ~/.config/cuss/wtf               %APPDATA%\cuss\wtf
//! cache       ~/.local/share/cuss/wtf/cache    %LOCALAPPDATA%\cuss\wtf\cache
//! cuss.toml   ~/.config/cuss/cuss.toml         %APPDATA%\cuss\cuss.toml
//! tools       ~/.local/share/cuss/bin          %LOCALAPPDATA%\cuss\bin
//! ```
//!
//! Each app folder: `WTF_<KIND>_DIR` env → cuss.toml `[apps.wtf] <kind>_dir`
//! → the default above.

use std::path::{Path, PathBuf};

use crate::places::{expand_tilde, home_dir};

const APP: &str = "wtf";
const EXE: &str = if cfg!(windows) { ".exe" } else { "" };

fn env_path(name: &str) -> Option<PathBuf> {
    let v = std::env::var_os(name)?;
    let s = v.to_string_lossy();
    let s = s.trim();
    (!s.is_empty()).then(|| expand_tilde(s))
}

/// ~/.config/cuss · %APPDATA%\cuss (roaming: settings follow the user).
pub fn shared_config_dir() -> PathBuf {
    env_path("CUSS_CONFIG_DIR").unwrap_or_else(|| platform_config_dir().join("cuss"))
}

/// ~/.local/share/cuss · %LOCALAPPDATA%\cuss (local: caches are big).
pub fn shared_data_dir() -> PathBuf {
    env_path("CUSS_DATA_DIR").unwrap_or_else(|| platform_data_dir().join("cuss"))
}

/// Where cuss `setup` downloads ffmpeg and friends.
pub fn bin_dir() -> PathBuf {
    shared_data_dir().join("bin")
}

pub fn config_dir() -> PathBuf {
    app_dir("config", &load_cuss_toml(), env_path)
}

pub fn cache_dir() -> PathBuf {
    app_dir("cache", &load_cuss_toml(), env_path)
}

/// `env` is passed in so tests don't depend on the caller's `WTF_*_DIR`.
fn app_dir(kind: &str, cuss: &toml::Table, env: impl Fn(&str) -> Option<PathBuf>) -> PathBuf {
    if let Some(p) = env(&format!("{}_{}_DIR", APP.to_uppercase(), kind.to_uppercase())) {
        return p;
    }
    if let Some(p) = lookup(cuss, &["apps", APP, &format!("{kind}_dir")]) {
        return expand_tilde(&p);
    }
    if kind == "config" { shared_config_dir().join(APP) } else { shared_data_dir().join(APP).join(kind) }
}

/// The shared cuss.toml; empty when missing or unreadable (every value has a
/// default, and a broken file shouldn't stop the browser).
pub fn load_cuss_toml() -> toml::Table {
    std::fs::read_to_string(shared_config_dir().join("cuss.toml"))
        .ok()
        .and_then(|s| s.parse::<toml::Table>().ok())
        .unwrap_or_default()
}

/// The port another CUSS app serves on: cuss.toml `[apps.<app>] port`
/// (as its own setup writes it), else `default`.
pub fn app_port(app: &str, default: u16) -> u16 {
    app_port_in(&load_cuss_toml(), app).unwrap_or(default)
}

fn app_port_in(cuss: &toml::Table, app: &str) -> Option<u16> {
    let v = cuss.get("apps")?.as_table()?.get(app)?.as_table()?.get("port")?;
    match v {
        toml::Value::Integer(n) => u16::try_from(*n).ok().filter(|n| *n > 0),
        toml::Value::String(s) => s.trim().parse().ok().filter(|n| *n > 0),
        _ => None,
    }
}

fn lookup(table: &toml::Table, keys: &[&str]) -> Option<String> {
    let (last, parents) = keys.split_last()?;
    let mut t = table;
    for k in parents {
        t = t.get(*k)?.as_table()?;
    }
    t.get(*last)?.as_str().map(str::to_owned).filter(|s| !s.trim().is_empty())
}

/// An external binary (`ffmpeg`, `ffprobe`): `CUSS_<NAME>` env → cuss.toml
/// `[tools] <name>` → the cuss bin folder → PATH. None if nowhere.
pub fn find_tool(name: &str) -> Option<PathBuf> {
    find_tool_in(name, &load_cuss_toml(), &bin_dir(), std::env::var_os("PATH"))
}

fn find_tool_in(
    name: &str,
    cuss: &toml::Table,
    bin: &Path,
    path_var: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    if let Some(p) = env_path(&format!("CUSS_{}", name.to_uppercase())) {
        return Some(p);
    }
    if let Some(p) = lookup(cuss, &["tools", name]).map(|p| expand_tilde(&p)).filter(|p| p.is_file()) {
        return Some(p);
    }
    let exe = format!("{name}{EXE}");
    let local = bin.join(&exe);
    if local.is_file() {
        return Some(local);
    }
    std::env::split_paths(&path_var?).map(|d| d.join(&exe)).find(|p| p.is_file())
}

#[cfg(windows)]
fn platform_config_dir() -> PathBuf {
    env_path("APPDATA").unwrap_or_else(|| home_dir().join("AppData").join("Roaming"))
}

#[cfg(windows)]
fn platform_data_dir() -> PathBuf {
    env_path("LOCALAPPDATA").unwrap_or_else(|| home_dir().join("AppData").join("Local"))
}

#[cfg(target_os = "macos")]
fn platform_config_dir() -> PathBuf {
    home_dir().join("Library").join("Application Support")
}

#[cfg(target_os = "macos")]
fn platform_data_dir() -> PathBuf {
    platform_config_dir()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn platform_config_dir() -> PathBuf {
    env_path("XDG_CONFIG_HOME").filter(|p| p.is_absolute()).unwrap_or_else(|| home_dir().join(".config"))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn platform_data_dir() -> PathBuf {
    env_path("XDG_DATA_HOME")
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home_dir().join(".local").join("share"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_ports_come_from_cuss_toml() {
        let t: toml::Table =
            "[apps.fuk]\nport = 8010\n[apps.dammit]\nport = \"8011\"\n[apps.x]\nport = 0\n".parse().unwrap();
        assert_eq!(app_port_in(&t, "fuk"), Some(8010));
        assert_eq!(app_port_in(&t, "dammit"), Some(8011));
        assert_eq!(app_port_in(&t, "x"), None);
        assert_eq!(app_port_in(&t, "wtf"), None);
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wtf-paths-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn touch(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"").unwrap();
    }

    // The env step (CUSS_FFMPEG) isn't exercised: tests share the process
    // environment and run in parallel.
    #[test]
    fn tool_lookup_order() {
        let root = temp("tools");
        let exe = format!("ffprobe{EXE}");
        let (configured, bin, on_path) = (root.join("conf").join(&exe), root.join("bin"), root.join("path"));
        touch(&configured);
        touch(&bin.join(&exe));
        touch(&on_path.join(&exe));
        let path_var = Some(std::env::join_paths([&on_path]).unwrap());
        let cuss: toml::Table =
            format!("[tools]\nffprobe = {:?}\n", configured.to_string_lossy()).parse().unwrap();

        let found = |cuss: &toml::Table| find_tool_in("ffprobe", cuss, &bin, path_var.clone());
        assert_eq!(found(&cuss), Some(configured.clone()));
        // A configured path that doesn't exist falls through.
        let stale: toml::Table = "[tools]\nffprobe = \"/nope/ffprobe\"\n".parse().unwrap();
        assert_eq!(found(&stale), Some(bin.join(&exe)));
        std::fs::remove_file(bin.join(&exe)).unwrap();
        assert_eq!(found(&toml::Table::new()), Some(on_path.join(&exe)));
        assert_eq!(find_tool_in("ffprobe", &toml::Table::new(), &bin, None), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn app_dirs_follow_cuss_toml() {
        let cuss: toml::Table = "[apps.wtf]\ncache_dir = \"/srv/wtf-cache\"\n".parse().unwrap();
        let no_env = |_: &str| None;
        assert_eq!(app_dir("cache", &cuss, no_env), PathBuf::from("/srv/wtf-cache"));
        assert!(app_dir("config", &cuss, no_env).ends_with("cuss/wtf"));
        assert!(app_dir("cache", &toml::Table::new(), no_env).ends_with("cuss/wtf/cache"));
        // The env var beats cuss.toml.
        let env = |k: &str| (k == "WTF_CACHE_DIR").then(|| PathBuf::from("/env/cache"));
        assert_eq!(app_dir("cache", &cuss, env), PathBuf::from("/env/cache"));
    }
}
