//! Nuke Read nodes as script text: what "Copy for Nuke" puts on the
//! clipboard, for Ctrl+V in Nuke's Node Graph. Dropping files into Nuke
//! needs X11 drag and drop, which a Wayland app's drag doesn't reach.

/// One node to make.
#[derive(Debug, Clone, PartialEq)]
pub struct Read {
    /// The file: a sequence's `####` pattern, with `/` for separators.
    pub file: String,
    /// The frames it runs over: a sequence's range, a video's 1..=frames;
    /// None for a still.
    pub range: Option<(u64, u64)>,
    /// A deep EXR: a DeepRead instead.
    pub deep: bool,
}

/// How far apart the nodes sit, left to right, so they don't stack.
const STEP_X: i64 = 110;

/// The nodes as one script, in order.
pub fn script(reads: &[Read]) -> String {
    let mut out = String::new();
    for (i, r) in reads.iter().enumerate() {
        out.push_str(if r.deep { "DeepRead {\n" } else { "Read {\n" });
        out.push_str(" inputs 0\n");
        out.push_str(&format!(" file {}\n", quote(&r.file)));
        if let Some((first, last)) = r.range {
            let last = last.max(first);
            out.push_str(&format!(
                " first {first}\n last {last}\n origfirst {first}\n origlast {last}\n origset true\n"
            ));
        }
        out.push_str(&format!(" xpos {}\n ypos 0\n}}\n", i as i64 * STEP_X));
    }
    out
}

/// A file path as Nuke's script parser (Tcl) reads it: bare when that's
/// safe, else in braces, else in quotes with the specials escaped.
pub fn quote(s: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-#%:+,@=~".contains(c);
    if !s.is_empty() && s.chars().all(plain) {
        return s.to_owned();
    }
    // Braces keep everything literal, if they balance and none is escaped.
    let mut depth = 0i32;
    let balanced = s.chars().all(|c| {
        depth += match c {
            '{' => 1,
            '}' => -1,
            _ => 0,
        };
        depth >= 0 && c != '\\'
    }) && depth == 0;
    if balanced && !s.ends_with('\\') {
        return format!("{{{s}}}");
    }
    let mut q = String::with_capacity(s.len() + 2);
    q.push('"');
    for c in s.chars() {
        if matches!(c, '"' | '\\' | '$' | '[' | ']' | '{' | '}') {
            q.push('\\');
        }
        q.push(c);
    }
    q.push('"');
    q
}

/// A path as Nuke wants it: forward slashes, on Windows too.
pub fn nuke_path(path: &str) -> String {
    if cfg!(windows) { path.replace('\\', "/") } else { path.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sequence_a_video_and_a_still() {
        let reads = [
            Read { file: "/mnt/raid/sh010/plate.####.exr".into(), range: Some((1001, 1100)), deep: false },
            Read { file: "/mnt/raid/sh010/ref.mov".into(), range: Some((1, 240)), deep: false },
            Read { file: "/mnt/raid/sh010/still.png".into(), range: None, deep: false },
        ];
        assert_eq!(
            script(&reads),
            "Read {\n inputs 0\n file /mnt/raid/sh010/plate.####.exr\n first 1001\n last 1100\n \
             origfirst 1001\n origlast 1100\n origset true\n xpos 0\n ypos 0\n}\n\
             Read {\n inputs 0\n file /mnt/raid/sh010/ref.mov\n first 1\n last 240\n \
             origfirst 1\n origlast 240\n origset true\n xpos 110\n ypos 0\n}\n\
             Read {\n inputs 0\n file /mnt/raid/sh010/still.png\n xpos 220\n ypos 0\n}\n"
        );
    }

    #[test]
    fn deep_exr_is_a_deep_read() {
        let r = Read { file: "/a/deep.####.exr".into(), range: Some((1, 2)), deep: true };
        assert!(script(&[r]).starts_with("DeepRead {\n"));
    }

    #[test]
    fn awkward_paths_are_quoted() {
        assert_eq!(quote("/a/b c.exr"), "{/a/b c.exr}");
        assert_eq!(quote("/a/$HOME [x].exr"), "{/a/$HOME [x].exr}");
        assert_eq!(quote("/a/b}c.exr"), "\"/a/b\\}c.exr\"");
        assert_eq!(quote("/a/b\\c\".exr"), "\"/a/b\\\\c\\\".exr\"");
        assert_eq!(quote(""), "{}");
        assert_eq!(quote("C:/shows/a.mov"), "C:/shows/a.mov");
    }
}
