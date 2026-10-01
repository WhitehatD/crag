//! The one reader for checks about a file: `path`, `file_contains`,
//! `config_key`.
//!
//! A file can be read from the working tree now, or from a commit. Those are
//! two *sources*, and nothing else differs between them: how a spec's path is
//! spelled, whether it names a directory, how much of a file is read, what
//! "contains" and "has key" mean — all of it is decided here, once, by
//! [`target`] and [`answer`]. The present reader ([`crate::read`]) and the
//! past reader ([`crate::read::past`]) only fetch what a [`Target`] names and hand
//! the [`Found`] to [`answer`], so the two cannot disagree about a spelling,
//! a size, or a match.

use crate::reply::CheckResult;
use crate::spec::{Kind, MatchMode, Spec};
use std::path::{Path, PathBuf};

/// Bytes of a file read before the read counts as truncated.
pub const FILE_READ_CAP: usize = 8 * 1024 * 1024;

/// What a spec's path names, decided from its spelling alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Inside the project: `/`-joined components with `.` and repeated
    /// separators removed and `..` resolved. The only kind of target a
    /// commit can be asked about.
    Relative { rel: String, directory: bool },
    /// An absolute path, or a relative one that climbs out of the project.
    /// Read from this machine's filesystem only.
    Outside { path: PathBuf, directory: bool },
}

impl Target {
    /// Whether the spelling names a directory: it ends in a separator or a
    /// `.` component. Such a path is never a file, on any OS — Windows would
    /// resolve `a.js/.` to the file, Linux would not.
    pub fn directory(&self) -> bool {
        match self {
            Target::Relative { directory, .. } | Target::Outside { directory, .. } => *directory,
        }
    }
}

/// The path a spec addresses. Surrounding whitespace is not part of a path.
pub fn spec_path(spec: &Spec) -> Option<&str> {
    spec.non_empty("path")
}

/// What `raw` names. `None` for a path no reader should look up: one holding
/// a control character, which git would read as a different name.
///
/// Separators are `/`, and `\` on Windows where the platform splits on it.
pub fn target(raw: &str) -> Option<Target> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let is_sep = |c: char| c == '/' || (cfg!(windows) && c == '\\');
    let b = raw.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    let directory = raw.ends_with(is_sep) || raw.rsplit(is_sep).next() == Some(".");
    if drive || raw.starts_with(is_sep) {
        return Some(Target::Outside {
            path: PathBuf::from(raw),
            directory,
        });
    }
    let mut parts: Vec<&str> = Vec::new();
    for c in raw.split(is_sep) {
        match c {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Some(Target::Outside {
                        path: PathBuf::from(raw),
                        directory,
                    });
                }
            }
            name => parts.push(name),
        }
    }
    Some(Target::Relative {
        rel: parts.join("/"),
        directory,
    })
}

/// What a source found at a target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Missing,
    Directory,
    File(Vec<u8>),
    /// The source could not be read here — a directory on the way could not
    /// be listed, the file could not be opened.
    Unreadable(String),
}

/// What the working tree holds at `rel` under `root`.
///
/// Every component must match its parent's listing exactly: `Path::exists`
/// is case-insensitive on Windows and macOS, and a check has to answer the
/// same on a laptop as on a case-sensitive CI runner — and as git does.
pub fn find_now(root: &Path, rel: &str) -> Found {
    let mut at = root.to_path_buf();
    for name in rel.split('/').filter(|n| !n.is_empty()) {
        let listing = match std::fs::read_dir(&at) {
            Ok(l) => l,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Found::Missing,
            // A file on the way: nothing lives beneath it.
            Err(_) if at.is_file() => return Found::Missing,
            Err(e) => return Found::Unreadable(format!("a parent directory is unreadable: {e}")),
        };
        if !listing
            .filter_map(std::result::Result::ok)
            .any(|entry| entry.file_name().to_str() == Some(name))
        {
            return Found::Missing;
        }
        at.push(name);
    }
    find_at(&at)
}

/// What this machine's filesystem holds at `path`, as given.
pub fn find_at(path: &Path) -> Found {
    if path.is_dir() {
        return Found::Directory;
    }
    if !path.exists() {
        return Found::Missing;
    }
    match std::fs::read(path) {
        Ok(bytes) => Found::File(bytes),
        Err(e) => Found::Unreadable(e.to_string()),
    }
}

/// A file's text as every reader sees it: at most [`FILE_READ_CAP`] bytes,
/// and when the file is longer, only up to the last whole line before the cap
/// — a line cut in two reads as a line that says something else (`n = 12345`
/// as `n = 12`). Lossy, deliberately: a reader must answer about a file with
/// one bad byte in it, and U+FFFD is stable, so the reply stays diffable.
pub fn capped_text(bytes: &[u8]) -> (std::borrow::Cow<'_, str>, bool) {
    if bytes.len() <= FILE_READ_CAP {
        return (String::from_utf8_lossy(bytes), false);
    }
    let head = &bytes[..FILE_READ_CAP];
    let whole = head
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(&head[..0], |i| &head[..=i]);
    (String::from_utf8_lossy(whole), true)
}

/// The receipt for reading `spec` of `kind` at `location`.
pub fn receipt(kind: Kind, spec: &Spec, location: &str) -> String {
    match kind {
        Kind::FileContains => format!(
            "file_contains {location} /{}/ ({})",
            spec.str("pattern").unwrap_or_default(),
            if spec.match_mode() == MatchMode::Regex {
                "regex"
            } else {
                "substring"
            }
        ),
        Kind::ConfigKey => format!(
            "config_key {location}:{}",
            spec.str("key").unwrap_or_default()
        ),
        _ => format!("{} {location}", kind.as_str()),
    }
}

/// The answer to a `path`, `file_contains` or `config_key` check, given what
/// its source found at its target. The only place any of the three is
/// answered.
pub fn answer(
    kind: Kind,
    spec: &Spec,
    target: &Target,
    found: Found,
    receipt: String,
) -> CheckResult {
    match found {
        Found::Unreadable(why) => CheckResult::unreachable(receipt, &why),
        Found::Missing => CheckResult::absent(receipt, "no such file or directory"),
        Found::File(_) if target.directory() => {
            CheckResult::absent(receipt, "a file, where the path names a directory")
        }
        Found::Directory => match kind {
            Kind::Path => CheckResult::reply("directory".into(), receipt, None),
            _ => CheckResult::unreachable(receipt, "target is a directory"),
        },
        Found::File(bytes) => match kind {
            Kind::Path => CheckResult::reply("file".into(), receipt, None),
            Kind::FileContains => {
                let (text, truncated) = capped_text(&bytes);
                crate::read::contains_in(&text, truncated, spec, receipt)
            }
            Kind::ConfigKey => {
                let (text, truncated) = capped_text(&bytes);
                let name = spec_path(spec).unwrap_or_default();
                crate::read::config_in(Path::new(name), &text, truncated, spec, receipt)
            }
            _ => CheckResult::unreachable(receipt, "not a file check"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spelling_is_resolved_lexically_and_the_same_everywhere() {
        let rel = |raw: &str| match target(raw) {
            Some(Target::Relative { rel, directory }) => Some((rel, directory)),
            _ => None,
        };
        assert_eq!(rel("src/tool.js"), Some(("src/tool.js".into(), false)));
        assert_eq!(rel("./src//./tool.js"), Some(("src/tool.js".into(), false)));
        assert_eq!(rel("src/tool.js/"), Some(("src/tool.js".into(), true)));
        assert_eq!(rel("src/tool.js/."), Some(("src/tool.js".into(), true)));
        assert_eq!(rel("a/../b"), Some(("b".into(), false)));
        assert_eq!(rel("."), Some(("".into(), true)));
        assert!(matches!(target("../sibling"), Some(Target::Outside { .. })));
        assert!(matches!(target("/etc/hosts"), Some(Target::Outside { .. })));
        assert!(matches!(target("C:/Windows"), Some(Target::Outside { .. })));
        assert_eq!(target("a\nb"), None);
    }

    #[test]
    fn a_line_cut_by_the_cap_is_dropped_whole() {
        let mut bytes = vec![b'#'; FILE_READ_CAP - 3];
        bytes.extend_from_slice(b"\nn = 12345\n");
        let (text, truncated) = capped_text(&bytes);
        assert!(truncated);
        assert!(text.ends_with('\n') && !text.contains("12"));
    }
}
