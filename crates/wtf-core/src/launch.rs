//! Open with (spec: open with): the apps an item can be opened in, and
//! launching one.
//!
//! Two sources:
//! - `[[open_with]]` entries in config.toml, for creative apps, with
//!   sequence-aware argument templates. Listed first, in config order.
//! - On Linux, the desktop's installed apps: `.desktop` entries whose
//!   MimeType covers the file's type, the user's default first (from
//!   `mimeapps.list`). A sequence offers them too, opened on its first
//!   frame, which is how DJV, RV and mrViewer pick up a sequence.
//!
//! Template tokens: `{path}` (a file, or a sequence's first frame),
//! `{first}` (the same), `{seq_hash}` (`shot.####.exr`), `{seq_printf}`
//! (`shot.%04d.exr`), `{start}`, `{end}` (frame numbers; empty for a
//! file), `{dir}`. A command is split into words before tokens are filled
//! in, so a path with spaces stays one argument.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::config::{Config, OpenWith};
use crate::ops::Target;
use crate::seq::PatternStyle;

/// What's being opened, worked out from the disk when asked.
#[derive(Debug, Clone)]
pub struct Opening {
    kind: Kind,
    /// The file, the folder, or a sequence's first frame.
    path: PathBuf,
    dir: PathBuf,
    /// Lowercase extension; None for folders.
    ext: Option<String>,
    name: String,
}

#[derive(Debug, Clone)]
enum Kind {
    File,
    Folder,
    Sequence { start: u64, end: u64, hash: PathBuf, printf: PathBuf },
}

impl Opening {
    pub fn from_target(target: &Target) -> Result<Opening, String> {
        let name = target.display_name();
        match target {
            Target::Path(p) => {
                let meta = std::fs::metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
                let dir = p.parent().map_or_else(|| p.clone(), Path::to_path_buf);
                let ext = (!meta.is_dir())
                    .then(|| p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase))
                    .flatten();
                let kind = if meta.is_dir() { Kind::Folder } else { Kind::File };
                Ok(Opening { kind, path: p.clone(), dir, ext, name })
            }
            Target::Sequence { dir, prefix, padding, ext } => {
                let frames = target.frames()?;
                let (Some((start, first)), Some((end, _))) = (frames.first(), frames.last()) else {
                    return Err(format!("{name}: no frames left"));
                };
                let pattern =
                    |style: PatternStyle| dir.join(format!("{prefix}{}.{ext}", style.token(*padding)));
                Ok(Opening {
                    kind: Kind::Sequence {
                        start: *start,
                        end: *end,
                        hash: pattern(PatternStyle::Hash),
                        printf: pattern(PatternStyle::Printf),
                    },
                    path: dir.join(first),
                    dir: dir.clone(),
                    ext: Some(ext.to_ascii_lowercase()),
                    name,
                })
            }
        }
    }

    fn is_sequence(&self) -> bool {
        matches!(self.kind, Kind::Sequence { .. })
    }

    /// The value of a template token, or None if it isn't one.
    fn token(&self, token: &str) -> Option<String> {
        let s = |p: &Path| p.to_string_lossy().into_owned();
        Some(match (token, &self.kind) {
            ("path" | "first", _) => s(&self.path),
            ("dir", _) => s(&self.dir),
            ("seq_hash", Kind::Sequence { hash, .. }) => s(hash),
            ("seq_printf", Kind::Sequence { printf, .. }) => s(printf),
            // A file is a sequence of one: patterns are just its path.
            ("seq_hash" | "seq_printf", _) => s(&self.path),
            ("start", Kind::Sequence { start, .. }) => start.to_string(),
            ("end", Kind::Sequence { end, .. }) => end.to_string(),
            ("start" | "end", _) => String::new(),
            _ => return None,
        })
    }
}

/// One app an item can be opened in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// `config:<n>` or `desktop:<desktop file id>`.
    pub id: String,
    pub name: String,
    /// From config.toml (a creative app) rather than the desktop.
    pub configured: bool,
    /// What a double-click runs.
    pub default: bool,
}

/// Does a config entry's `types` cover this? Extensions match files and
/// sequences of that type; "sequence", "folder" and "*" (any file or
/// sequence) match by kind.
fn config_matches(entry: &OpenWith, o: &Opening) -> bool {
    entry.types.iter().any(|t| {
        let t = t.trim().trim_start_matches('.').to_ascii_lowercase();
        match (t.as_str(), &o.kind) {
            ("folder" | "dir", Kind::Folder) => true,
            (_, Kind::Folder) => false,
            ("*", _) => true,
            ("sequence", k) => matches!(k, Kind::Sequence { .. }),
            (ext, _) => o.ext.as_deref() == Some(ext),
        }
    })
}

/// The apps `o` can be opened in: configured ones first, then the
/// desktop's. The default is marked: a configured `default = true` entry,
/// else for a sequence the first configured one, else for a sequence the
/// desktop's first. Files and folders without a configured default open
/// with the desktop's default (`open_default` in the app), not here.
pub fn choices(o: &Opening, config: &Config) -> Vec<Choice> {
    let mut out: Vec<Choice> = config
        .open_with
        .iter()
        .enumerate()
        .filter(|(_, e)| config_matches(e, o))
        .map(|(i, e)| Choice {
            id: format!("config:{i}"),
            name: e.name.clone(),
            configured: true,
            default: e.default,
        })
        .collect();
    if let Some(ext) = &o.ext {
        let names: HashSet<String> = out.iter().map(|c| c.name.to_lowercase()).collect();
        out.extend(
            desktop::apps_for_ext(ext).into_iter().filter(|a| !names.contains(&a.name.to_lowercase())).map(
                |a| Choice {
                    id: format!("desktop:{}", a.id),
                    name: a.name,
                    configured: false,
                    default: false,
                },
            ),
        );
    }
    if !out.iter().any(|c| c.default) && o.is_sequence() {
        // Sequences have no desktop default to fall back on.
        if let Some(c) = out.first_mut() {
            c.default = true;
        }
    }
    // Only the first `default = true` counts.
    let mut seen = false;
    for c in &mut out {
        if c.default {
            c.default = !seen;
            seen = true;
        }
    }
    out
}

/// Start the app `id` on `o`, without waiting for it. Returns the toast
/// line ("Opened shot.####.exr in Nuke").
pub fn launch(o: &Opening, config: &Config, id: &str) -> Result<String, String> {
    let (name, argv) = if let Some(n) = id.strip_prefix("config:") {
        let entry = n
            .parse::<usize>()
            .ok()
            .and_then(|n| config.open_with.get(n))
            .ok_or("That app isn't in config.toml any more")?;
        (entry.name.clone(), expand_template(&entry.cmd, o)?)
    } else if let Some(desktop_id) = id.strip_prefix("desktop:") {
        let app = desktop::app(desktop_id).ok_or("That app isn't installed any more")?;
        let argv = desktop::expand_exec(&app, &o.path)?;
        (app.name, argv)
    } else {
        return Err(format!("Unknown app {id}"));
    };
    spawn(&argv, &o.dir).map_err(|e| format!("Couldn't start {name} ({}): {e}", argv[0]))?;
    Ok(format!("Opened {} in {name}", o.name))
}

/// A config command as argv: words first (quotes kept together), then
/// tokens. A command with no token gets the path added at the end.
fn expand_template(cmd: &str, o: &Opening) -> Result<Vec<String>, String> {
    let words = split_words(cmd).ok_or_else(|| format!("Unbalanced quotes in “{cmd}”"))?;
    if words.is_empty() {
        return Err("An [[open_with]] entry has an empty cmd".into());
    }
    let mut used = false;
    let mut argv = Vec::with_capacity(words.len() + 1);
    for w in &words {
        let mut out = String::new();
        let mut rest = w.as_str();
        while let Some(open) = rest.find('{') {
            let Some(close) = rest[open..].find('}') else { break };
            let token = &rest[open + 1..open + close];
            match o.token(token) {
                Some(v) => {
                    out.push_str(&rest[..open]);
                    out.push_str(&v);
                    used = true;
                }
                None => out.push_str(&rest[..=open + close]),
            }
            rest = &rest[open + close + 1..];
        }
        out.push_str(rest);
        argv.push(out);
    }
    if !used {
        argv.push(o.path.to_string_lossy().into_owned());
    }
    Ok(argv)
}

/// Shell-style words: whitespace separates, '…' and "…" group, and a
/// backslash outside single quotes escapes the next character (except
/// before an ordinary character, so Windows paths survive unquoted).
/// None if a quote isn't closed.
pub(crate) fn split_words(s: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => cur.push(c),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' if matches!(chars.peek(), Some('"' | '\\' | '$' | '`')) => {
                            cur.push(chars.next()?)
                        }
                        c => cur.push(c),
                    }
                }
            }
            '\\' if matches!(chars.peek(), Some(c) if c.is_whitespace() || "\"'\\".contains(*c)) => {
                in_word = true;
                cur.push(chars.next()?);
            }
            c => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    Some(words)
}

fn spawn(argv: &[String], dir: &Path) -> std::io::Result<()> {
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).current_dir(dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: a console app started from here flashes no window.
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn()?;
    // Reap it when it exits, so it doesn't linger as a zombie on Linux.
    std::thread::Builder::new().name("wtf-launched".into()).spawn(move || {
        let _ = child.wait();
    })?;
    Ok(())
}

/// The desktop's installed apps (Linux): `.desktop` entries and the
/// shared-mime-info type table, read once per session.
mod desktop {
    // Windows lists no desktop apps; the parsers stay compiled (and tested).
    #![cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]

    use super::*;

    #[derive(Debug, Clone)]
    pub struct DesktopApp {
        /// The desktop file id: its path under `applications/`, `/` → `-`.
        pub id: String,
        pub name: String,
        pub exec: String,
        pub mime: Vec<String>,
        pub file: PathBuf,
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    mod imp {
        use super::*;
        use std::sync::OnceLock;

        struct Db {
            apps: Vec<DesktopApp>,
            /// Lowercase extension → MIME types, heaviest glob first.
            globs: HashMap<String, Vec<String>>,
            /// MIME type → desktop ids, the user's default first.
            prefs: HashMap<String, Vec<String>>,
        }

        fn db() -> &'static Db {
            static DB: OnceLock<Db> = OnceLock::new();
            DB.get_or_init(load)
        }

        fn data_dirs() -> Vec<PathBuf> {
            let home = crate::places::home_dir();
            let data_home = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(".local/share"));
            let dirs = std::env::var("XDG_DATA_DIRS")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
            std::iter::once(data_home).chain(dirs.split(':').map(PathBuf::from)).collect()
        }

        fn load() -> Db {
            let dirs = data_dirs();
            let mut apps = Vec::new();
            let mut seen = HashSet::new();
            // Earlier folders win: the user's own entries override the system's.
            for d in &dirs {
                collect(&d.join("applications"), "", &mut seen, &mut apps);
            }
            let mut globs: HashMap<String, Vec<(u32, String)>> = HashMap::new();
            for d in dirs.iter().rev() {
                if let Ok(text) = std::fs::read_to_string(d.join("mime/globs2")) {
                    parse_globs2(&text, &mut globs);
                }
            }
            let globs = globs
                .into_iter()
                .map(|(ext, mut v)| {
                    v.sort_by_key(|(w, _)| std::cmp::Reverse(*w));
                    let mut seen = HashSet::new();
                    (ext, v.into_iter().map(|(_, m)| m).filter(|m| seen.insert(m.clone())).collect())
                })
                .collect();
            let config_home = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| crate::places::home_dir().join(".config"));
            let mut prefs = HashMap::new();
            for f in [config_home.join("mimeapps.list"), dirs[0].join("applications/mimeapps.list")] {
                if let Ok(text) = std::fs::read_to_string(f) {
                    parse_mimeapps(&text, &mut prefs);
                }
            }
            Db { apps, globs, prefs }
        }

        fn collect(dir: &Path, prefix: &str, seen: &mut HashSet<String>, out: &mut Vec<DesktopApp>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for entry in rd.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if path.is_dir() {
                    collect(&path, &format!("{prefix}{name}-"), seen, out);
                } else if let Some(stem) = name.strip_suffix(".desktop") {
                    let id = format!("{prefix}{stem}.desktop");
                    // The first folder to have an id decides it, even if
                    // that entry is hidden: that's how a user hides one.
                    if !seen.insert(id.clone()) {
                        continue;
                    }
                    if let Ok(text) = std::fs::read_to_string(&path)
                        && let Some(app) = parse_desktop(&id, &text, &path)
                    {
                        out.push(app);
                    }
                }
            }
        }

        pub fn apps_for_ext(ext: &str) -> Vec<DesktopApp> {
            let db = db();
            let Some(mimes) = db.globs.get(ext) else { return Vec::new() };
            let mut out: Vec<DesktopApp> = Vec::new();
            let mut ids = HashSet::new();
            let mut push = |app: &DesktopApp, out: &mut Vec<DesktopApp>| {
                if ids.insert(app.id.clone()) && !out.iter().any(|a| a.name == app.name) {
                    out.push(app.clone());
                }
            };
            // The user's choices for these types first, in their order...
            for m in mimes {
                for id in db.prefs.get(m).into_iter().flatten() {
                    if let Some(app) = db.apps.iter().find(|a| &a.id == id && a.mime.iter().any(|x| x == m)) {
                        push(app, &mut out);
                    } else if let Some(app) = db.apps.iter().find(|a| &a.id == id) {
                        // Added in mimeapps.list without the entry listing it.
                        push(app, &mut out);
                    }
                }
            }
            // ...then everything else that says it opens them, by name.
            let mut rest: Vec<&DesktopApp> =
                db.apps.iter().filter(|a| a.mime.iter().any(|x| mimes.contains(x))).collect();
            rest.sort_by_key(|a| a.name.to_lowercase());
            for app in rest {
                push(app, &mut out);
            }
            out
        }

        pub fn app(id: &str) -> Option<DesktopApp> {
            db().apps.iter().find(|a| a.id == id).cloned()
        }
    }

    #[cfg(not(all(unix, not(target_os = "macos"))))]
    mod imp {
        use super::*;

        // Windows: configured apps and the default app only, for now.
        pub fn apps_for_ext(_ext: &str) -> Vec<DesktopApp> {
            Vec::new()
        }

        pub fn app(_id: &str) -> Option<DesktopApp> {
            None
        }
    }

    pub use imp::{app, apps_for_ext};

    /// The `[Desktop Entry]` group of a desktop file, if it's an app that
    /// can be shown and launched with a file.
    pub fn parse_desktop(id: &str, text: &str, file: &Path) -> Option<DesktopApp> {
        let mut in_entry = false;
        let mut kv: HashMap<&str, &str> = HashMap::new();
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                in_entry = line == "[Desktop Entry]";
                continue;
            }
            if !in_entry || line.starts_with('#') {
                continue;
            }
            // Localised keys (`Name[de]`) are skipped: the plain one is enough.
            if let Some((k, v)) = line.split_once('=') {
                kv.entry(k.trim()).or_insert(v.trim());
            }
        }
        let yes = |k: &str| kv.get(k).is_some_and(|v| *v == "true");
        if kv.get("Type") != Some(&"Application") || yes("NoDisplay") || yes("Hidden") || yes("Terminal") {
            return None;
        }
        let exec = kv.get("Exec")?;
        // Only apps that take a file: a launcher without %f/%u would open
        // empty.
        if !["%f", "%F", "%u", "%U"].iter().any(|c| exec.contains(c)) {
            return None;
        }
        if let Some(try_exec) = kv.get("TryExec")
            && !on_path(try_exec)
        {
            return None;
        }
        let mime = kv.get("MimeType")?.split(';').filter(|m| !m.is_empty()).map(str::to_owned).collect();
        Some(DesktopApp {
            id: id.to_owned(),
            name: unescape(kv.get("Name")?),
            exec: (*exec).to_owned(),
            mime,
            file: file.to_path_buf(),
        })
    }

    fn on_path(exe: &str) -> bool {
        let p = Path::new(exe);
        if p.is_absolute() {
            return p.exists();
        }
        std::env::var_os("PATH")
            .is_some_and(|path| std::env::split_paths(&path).any(|d| d.join(exe).is_file()))
    }

    /// Desktop-file string escapes: `\s \n \t \r \\`.
    fn unescape(v: &str) -> String {
        let mut out = String::with_capacity(v.len());
        let mut chars = v.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('s') => out.push(' '),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            }
        }
        out
    }

    /// `weight:type:glob` lines; only `*.ext` globs matter here.
    pub fn parse_globs2(text: &str, out: &mut HashMap<String, Vec<(u32, String)>>) {
        for line in text.lines() {
            if line.starts_with('#') {
                continue;
            }
            let mut parts = line.splitn(4, ':');
            let (Some(w), Some(mime), Some(glob)) = (parts.next(), parts.next(), parts.next()) else {
                continue;
            };
            let Some(ext) = glob.strip_prefix("*.") else { continue };
            if ext.contains(['*', '?', '[']) {
                continue;
            }
            out.entry(ext.to_ascii_lowercase()).or_default().push((w.parse().unwrap_or(50), mime.to_owned()));
        }
    }

    /// `[Default Applications]` then `[Added Associations]`: type → ids.
    pub fn parse_mimeapps(text: &str, out: &mut HashMap<String, Vec<String>>) {
        let mut section = "";
        let mut defaults: Vec<(String, String)> = Vec::new();
        let mut added: Vec<(String, String)> = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                section = line;
                continue;
            }
            let Some((mime, ids)) = line.split_once('=') else { continue };
            let list = match section {
                "[Default Applications]" => &mut defaults,
                "[Added Associations]" => &mut added,
                _ => continue,
            };
            for id in ids.split(';').filter(|s| !s.is_empty()) {
                list.push((mime.trim().to_owned(), id.trim().to_owned()));
            }
        }
        for (mime, id) in defaults.into_iter().chain(added) {
            let v = out.entry(mime).or_default();
            if !v.contains(&id) {
                v.push(id);
            }
        }
    }

    /// An Exec line as argv for one file: field codes filled in, the
    /// deprecated ones dropped (desktop entry spec, "The Exec key").
    pub fn expand_exec(app: &DesktopApp, file: &Path) -> Result<Vec<String>, String> {
        let words = split_words(&app.exec)
            .ok_or_else(|| format!("{}: can't read its Exec line", app.file.display()))?;
        let file = file.to_string_lossy();
        let mut argv = Vec::new();
        for w in words {
            match w.as_str() {
                "%f" | "%F" | "%u" | "%U" => argv.push(file.to_string()),
                "%i" | "%d" | "%D" | "%n" | "%N" | "%v" | "%m" => {}
                _ => {
                    let mut out = String::new();
                    let mut chars = w.chars();
                    while let Some(c) = chars.next() {
                        if c != '%' {
                            out.push(c);
                            continue;
                        }
                        match chars.next() {
                            Some('%') => out.push('%'),
                            Some('f' | 'F' | 'u' | 'U') => out.push_str(&file),
                            Some('c') => out.push_str(&app.name),
                            Some('k') => out.push_str(&app.file.to_string_lossy()),
                            _ => {}
                        }
                    }
                    argv.push(out);
                }
            }
        }
        if argv.is_empty() {
            return Err(format!("{}: empty Exec line", app.file.display()));
        }
        Ok(argv)
    }
}

#[cfg(test)]
mod tests {
    use super::desktop::*;
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wtf-launch-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn config(entries: &str) -> Config {
        Config::parse(entries).unwrap()
    }

    const ENTRIES: &str = r#"
        [[open_with]]
        name = "Nuke"
        types = ["exr", "dpx", "sequence"]
        cmd = "nuke --view {seq_hash} --range {start}-{end}"

        [[open_with]]
        name = "mpv"
        types = ["mov", "mp4"]
        cmd = "mpv '{path}'"
        default = true

        [[open_with]]
        name = "Terminal here"
        types = ["folder"]
        cmd = "kitty --directory {path}"
    "#;

    #[test]
    fn templates_fill_in_sequences_and_files() {
        let dir = temp("tpl dir");
        for f in [1001, 1002, 1005] {
            std::fs::write(dir.join(format!("sh010.{f}.exr")), b"").unwrap();
        }
        std::fs::write(dir.join("ref.mov"), b"").unwrap();
        let cfg = config(ENTRIES);
        let seq = Opening::from_target(&Target::Sequence {
            dir: dir.clone(),
            prefix: "sh010.".into(),
            padding: 4,
            ext: "exr".into(),
        })
        .unwrap();
        let argv = expand_template(&cfg.open_with[0].cmd, &seq).unwrap();
        let hash = dir.join("sh010.####.exr").to_string_lossy().into_owned();
        // The folder has a space: still one argument.
        assert_eq!(argv, ["nuke", "--view", &hash, "--range", "1001-1005"]);

        let mov = Opening::from_target(&Target::Path(dir.join("ref.mov"))).unwrap();
        let argv = expand_template(&cfg.open_with[1].cmd, &mov).unwrap();
        assert_eq!(argv, ["mpv".to_owned(), dir.join("ref.mov").to_string_lossy().into_owned()]);
        // No token: the path goes on the end. Unknown braces are left alone.
        assert_eq!(expand_template("djv", &mov).unwrap()[1], dir.join("ref.mov").to_string_lossy());
        assert_eq!(expand_template("x {nope} {start}", &mov).unwrap(), ["x", "{nope}", ""]);
        assert!(expand_template("x 'open", &mov).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn configured_choices_and_defaults() {
        let dir = temp("choices");
        std::fs::create_dir_all(dir.join("plates")).unwrap();
        for f in [1, 2] {
            std::fs::write(dir.join(format!("p.{f:04}.exr")), b"").unwrap();
        }
        std::fs::write(dir.join("a.mov"), b"").unwrap();
        let cfg = config(ENTRIES);
        let configured = |t: Target| -> Vec<(String, bool)> {
            let o = Opening::from_target(&t).unwrap();
            choices(&o, &cfg).into_iter().filter(|c| c.configured).map(|c| (c.name, c.default)).collect()
        };
        let seq = Target::Sequence { dir: dir.clone(), prefix: "p.".into(), padding: 4, ext: "exr".into() };
        // A sequence with no configured default: its first app is.
        assert_eq!(configured(seq), [("Nuke".to_owned(), true)]);
        assert_eq!(configured(Target::Path(dir.join("a.mov"))), [("mpv".to_owned(), true)]);
        assert_eq!(configured(Target::Path(dir.join("plates"))), [("Terminal here".to_owned(), false)]);
        // A single EXR is "exr", not "sequence"; still Nuke, but no default.
        assert_eq!(configured(Target::Path(dir.join("p.0001.exr"))), [("Nuke".to_owned(), false)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A real launch: the command runs in the item's folder with the
    /// tokens filled in, and launch doesn't wait for it.
    #[cfg(unix)]
    #[test]
    fn launch_runs_the_command_in_the_folder() {
        let dir = temp("launch");
        for f in [7, 9] {
            std::fs::write(dir.join(format!("r.{f:03}.png")), b"").unwrap();
        }
        let cfg = config(
            "[[open_with]]\nname = \"Probe\"\ntypes = [\"sequence\"]\ncmd = \"sh -c 'echo $0 > out.txt' {start}-{end}\"\n",
        );
        let o = Opening::from_target(&Target::Sequence {
            dir: dir.clone(),
            prefix: "r.".into(),
            padding: 3,
            ext: "png".into(),
        })
        .unwrap();
        let id = choices(&o, &cfg).into_iter().find(|c| c.default).unwrap().id;
        assert_eq!(launch(&o, &cfg, &id).unwrap(), "Opened r.###.png in Probe");
        let out = dir.join("out.txt");
        for _ in 0..100 {
            if std::fs::read_to_string(&out).is_ok_and(|s| s.ends_with('\n')) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "7-9\n");
        let missing =
            config("[[open_with]]\nname = \"Gone\"\ntypes = [\"*\"]\ncmd = \"wtf-no-such-app {path}\"\n");
        let err = launch(&o, &missing, "config:0").unwrap_err();
        assert!(err.starts_with("Couldn't start Gone (wtf-no-such-app)"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn words_split_like_a_shell() {
        assert_eq!(split_words(r#"a "b c" 'd e' f\ g"#).unwrap(), ["a", "b c", "d e", "f g"]);
        assert_eq!(split_words(r#""say \"hi\"""#).unwrap(), [r#"say "hi""#]);
        // Windows paths keep their backslashes.
        assert_eq!(split_words(r"C:\Apps\nuke.exe {path}").unwrap(), [r"C:\Apps\nuke.exe", "{path}"]);
        assert_eq!(split_words("  ").unwrap(), Vec::<String>::new());
        assert_eq!(split_words("a 'b"), None);
    }

    #[test]
    fn desktop_entries_parse_and_expand() {
        let text = "[Desktop Entry]\nType=Application\nName=DJV\\sPlayer\nName[de]=DJV Spieler\n\
                    Exec=djv --name %c %U %i\nMimeType=image/x-exr;video/quicktime;\n\
                    [Desktop Action new]\nExec=djv --new\n";
        let app =
            parse_desktop("djv.desktop", text, Path::new("/usr/share/applications/djv.desktop")).unwrap();
        assert_eq!(app.name, "DJV Player");
        assert_eq!(app.mime, ["image/x-exr", "video/quicktime"]);
        assert_eq!(
            expand_exec(&app, Path::new("/shots/a b/p.1001.exr")).unwrap(),
            ["djv", "--name", "DJV Player", "/shots/a b/p.1001.exr"]
        );
        // Not shown: no file argument, hidden, terminal, or not an app.
        let no_file = "[Desktop Entry]\nType=Application\nName=X\nExec=x\nMimeType=image/png;\n";
        assert!(parse_desktop("x.desktop", no_file, Path::new("x")).is_none());
        let hidden =
            "[Desktop Entry]\nType=Application\nName=X\nExec=x %f\nMimeType=image/png;\nNoDisplay=true\n";
        assert!(parse_desktop("x.desktop", hidden, Path::new("x")).is_none());
        let link = "[Desktop Entry]\nType=Link\nName=X\nURL=x\n";
        assert!(parse_desktop("x.desktop", link, Path::new("x")).is_none());
    }

    #[test]
    fn mime_tables_parse() {
        let mut globs = HashMap::new();
        parse_globs2(
            "# comment\n50:image/x-exr:*.exr\n40:image/apng:*.png\n50:image/png:*.png\n50:text/x-x:Makefile\n",
            &mut globs,
        );
        assert_eq!(globs["exr"], [(50, "image/x-exr".to_owned())]);
        assert_eq!(globs["png"].len(), 2);
        assert!(!globs.contains_key("makefile"));

        let mut prefs = HashMap::new();
        parse_mimeapps(
            "[Added Associations]\nimage/png=gimp.desktop;eog.desktop;\n[Default Applications]\nimage/png=eog.desktop\n",
            &mut prefs,
        );
        assert_eq!(prefs["image/png"], ["eog.desktop", "gimp.desktop"]);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn this_desktop_lists_without_panicking() {
        let _ = apps_for_ext("png");
    }
}
