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
//!
//! The dependency runs one way: the dispatcher in [`crate::read`] calls into
//! this module, and nothing here calls back into it.

use crate::read::config;
use crate::read::redact::scrub;
use crate::reply::{CheckResult, Location};
use crate::spec::{Kind, MatchMode, Spec};
use regex::RegexBuilder;
use std::path::{Path, PathBuf};

/// Bytes of a file read before the read counts as truncated.
pub const FILE_READ_CAP: usize = 8 * 1024 * 1024;

/// The reply shaper's cap for every line-oriented reader.
pub(crate) const MAX_MATCH_LINES: usize = 20;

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
            "file_contains {location} /{}/ ({}){}",
            spec.str("pattern").unwrap_or_default(),
            if spec.match_mode() == MatchMode::Regex {
                "regex"
            } else {
                "substring"
            },
            spec.glob()
                .map(|g| format!(" glob {g}"))
                .unwrap_or_default()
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
        Found::Missing => CheckResult::missing(receipt, "no such file or directory"),
        Found::File(_) if target.directory() => {
            CheckResult::missing(receipt, "a file, where the path names a directory")
        }
        Found::Directory => match kind {
            Kind::Path => CheckResult::found("directory".into(), receipt, None),
            // The path resolved and names a directory, which no file reader
            // can read: the check points at the wrong thing.
            _ => CheckResult::malformed(receipt, "target is a directory"),
        },
        Found::File(bytes) => match kind {
            Kind::Path => CheckResult::found("file".into(), receipt, None),
            Kind::FileContains => {
                let (text, truncated) = capped_text(&bytes);
                contains_in(&text, truncated, spec, receipt)
            }
            Kind::ConfigKey => {
                let (text, truncated) = capped_text(&bytes);
                let name = spec_path(spec).unwrap_or_default();
                config_in(Path::new(name), &text, truncated, spec, receipt)
            }
            _ => CheckResult::malformed(receipt, "not a file check"),
        },
    }
}

/// The `file_contains` answer for a file's text, whichever source it came
/// from.
fn contains_in(text: &str, truncated: bool, spec: &Spec, receipt: String) -> CheckResult {
    let pattern = spec.str("pattern").unwrap_or_default();
    let mode = spec.match_mode();
    let matches = match matches_with_lineno(text, pattern, mode, spec.bool("ignore_case")) {
        Ok(m) => m,
        Err(e) => return CheckResult::malformed(receipt, "bad pattern").with_error(e),
    };

    if truncated && matches.is_empty() {
        // No representation of the WHOLE file was obtained — a no-match under
        // truncation could still be sitting in the unread remainder, so this is
        // not a trustworthy empty `found`.
        return CheckResult::unreachable(
            receipt,
            &format!(
                "file exceeds the {}MB read cap; no match in the portion read, \
                 but the rest is unsearched",
                FILE_READ_CAP / (1024 * 1024)
            ),
        );
    }

    let (reply, locations) = line_match_reply(&matches);
    CheckResult::found(reply, receipt, locations)
}

/// The `config_key` answer for a file's text, whichever source it came from.
fn config_in(
    path: &Path,
    text: &str,
    truncated: bool,
    spec: &Spec,
    receipt: String,
) -> CheckResult {
    let key = spec.str("key").unwrap_or_default();
    // A key's value is a property of the whole document: a table cut by the
    // cap reads as a smaller table, and in formats where a later assignment
    // wins, the winning one may be past the cut. A document not read whole
    // answers nothing about its keys — neither their absence nor their value.
    if truncated {
        return CheckResult::unreachable(
            receipt,
            &format!(
                "file exceeds the {}MB read cap; a configuration document is only \
                 read whole",
                FILE_READ_CAP / (1024 * 1024)
            ),
        );
    }
    let doc = match config::load(path, text) {
        config::Loaded::Ok(doc) => doc,
        // The file is there but could not be read AS a document: no
        // representation was obtained, so this is `unreachable`, not `missing`.
        // A document that does not parse may parse after the next edit; a
        // format crag has no parser for never will.
        config::Loaded::ParseFailed(why) => return CheckResult::unreachable(receipt, &why),
        config::Loaded::Unsupported(why) => return CheckResult::malformed(receipt, &why),
    };

    match config::dig(&doc, key) {
        Some(value) => CheckResult::found(scrub(&config::render(value)), receipt, None),
        None => CheckResult::missing(receipt, "key not present"),
    }
}

/// Every line matching `pattern`, as `(lineno, line)` pairs, 1-indexed.
fn matches_with_lineno(
    text: &str,
    pattern: &str,
    mode: MatchMode,
    ignore_case: bool,
) -> Result<Vec<(usize, String)>, String> {
    let test = line_matcher(pattern, mode, ignore_case)?;
    Ok(lines_matching(text, &test))
}

/// Every line of `text` for which `test` is true, as `(lineno, line)` pairs,
/// 1-indexed.
pub(crate) fn lines_matching(text: &str, test: &dyn Fn(&str) -> bool) -> Vec<(usize, String)> {
    split_lines(text)
        .into_iter()
        .enumerate()
        .filter(|(_, line)| test(line))
        .map(|(i, line)| (i + 1, line.to_string()))
        .collect()
}

/// Whether one line matches a `file_contains` pattern.
pub(crate) type LineTest = Box<dyn Fn(&str) -> bool>;

/// The test one line passes when it matches `pattern` — compiled once, so a
/// reader searching many files compiles a regex once.
pub(crate) fn line_matcher(
    pattern: &str,
    mode: MatchMode,
    ignore_case: bool,
) -> Result<LineTest, String> {
    let test: LineTest = match mode {
        MatchMode::Regex => {
            let rx = RegexBuilder::new(pattern)
                .case_insensitive(ignore_case)
                .build()
                .map_err(|e| format!("bad regex: {e}"))?;
            Box::new(move |line: &str| rx.is_match(line))
        }
        MatchMode::Substring => {
            let needle = if ignore_case {
                pattern.to_lowercase()
            } else {
                pattern.to_string()
            };
            Box::new(move |line: &str| {
                if ignore_case {
                    line.to_lowercase().contains(&needle)
                } else {
                    line.contains(&needle)
                }
            })
        }
    };
    Ok(test)
}

/// Split on line boundaries: `\r\n`, `\n` and a bare `\r` are each ONE break,
/// and a final trailing newline does not produce a trailing empty line.
///
/// Written out rather than composed from `split_inclusive` because that splits
/// `\r\n` into two pieces, which silently DOUBLES every line number in a CRLF
/// file — the locations are receipts pointing a human at a line, so an
/// off-by-2x is a lie about where to look.
///
/// These three and nothing else. A form feed, a vertical tab and U+2028 are
/// page and paragraph separators, not line breaks: an editor renders them
/// inside a line, so counting them would hand a human a number their editor
/// disagrees with. Measured on a 417KB document carrying 152 form feeds, 122 of
/// them above the match, that is a receipt pointing 122 lines past it.
pub(crate) fn split_lines(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let (mut start, mut i) = (0usize, 0usize);
    while i < bytes.len() {
        match bytes[i] {
            b'\r' => {
                out.push(&text[start..i]);
                i += if bytes.get(i + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
                start = i;
            }
            b'\n' => {
                out.push(&text[start..i]);
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    if start < bytes.len() {
        out.push(&text[start..]);
    }
    out
}

/// Split `(lineno, line)` pairs into `(reply, locations)` — DECOMPOSED, never
/// folded into one string.
///
/// `reply` is content only: the matched text, verbatim, with no position baked
/// in. That is what gets canonicalized and diffed, and a line number is not
/// content — it is where the content was found. `locations` is a parallel list
/// of receipts, same order, same slice.
///
/// This exists because folding them produced a manufactured `different` every
/// time anything was inserted ABOVE a match: the file never changed at that
/// line, only grew above it, and `"3006:@app.get(...)"` becoming
/// `"3081:@app.get(...)"` reported the fact as changed twice in twenty minutes.
///
/// The overflow marker describes the batch, not one line, so it carries no
/// location: `locations.len() <= reply.lines().count()`, never equal when the
/// marker is present.
pub(crate) fn line_match_reply(matches: &[(usize, String)]) -> (String, Option<Vec<Location>>) {
    let capped = &matches[..matches.len().min(MAX_MATCH_LINES)];
    let mut lines: Vec<&str> = capped.iter().map(|(_, l)| l.as_str()).collect();
    let locations: Vec<Location> = capped
        .iter()
        .map(|(ln, _)| Location { line: *ln })
        .collect();

    let overflow;
    if matches.len() > MAX_MATCH_LINES {
        overflow = format!("(+{} more)", matches.len() - MAX_MATCH_LINES);
        lines.push(&overflow);
    }

    let reply = if lines.is_empty() {
        String::new()
    } else {
        scrub(&lines.join("\n"))
    };
    (reply, (!locations.is_empty()).then_some(locations))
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

    #[test]
    fn crlf_does_not_double_the_line_numbers() {
        // A CRLF file must number its lines exactly like an LF one. Splitting
        // "\r\n" into two breaks silently doubles every location, and a
        // location is a receipt pointing a human at a line — an off-by-2x is a
        // lie about where to look, not a rounding error.
        assert_eq!(split_lines("a\r\nb\r\nc"), vec!["a", "b", "c"]);
        assert_eq!(split_lines("a\nb\nc"), vec!["a", "b", "c"]);
        assert_eq!(split_lines("a\rb\rc"), vec!["a", "b", "c"]);
        // A trailing newline does not manufacture an empty final line.
        assert_eq!(split_lines("a\r\n"), vec!["a"]);
        assert_eq!(split_lines("a\n"), vec!["a"]);
        // An interior blank line IS a line and must keep its position.
        assert_eq!(split_lines("a\r\n\r\nc"), vec!["a", "", "c"]);
        assert_eq!(split_lines(""), Vec::<&str>::new());
    }
}
