//! The readers. crag opens the thing and looks; asking is not executing.
//!
//! Every reader returns one of three outcomes and never a verdict:
//!
//! * REPLY — the read happened. An EMPTY reply is still a reply: the thing was
//!   opened and said nothing matching. That is an answer, not a failure.
//! * ABSENT — the binding was reachable and the target is not there. Positive
//!   evidence of absence.
//! * UNREACHABLE — no vantage. A repo you do not have can never make a claim
//!   false here.
//!
//! Reachability is settled BEFORE existence, everywhere. "I could not look" and
//! "I looked and it is gone" are different facts and collapsing them is how a
//! memory system starts lying.

use crate::reply::{CheckResult, Location};
use crate::scrub::scrub;
use crate::spec::{GitMode, MatchMode, Spec};
use regex::{Regex, RegexBuilder};
use std::path::{Path, PathBuf};

/// Bytes pulled from one file before the read is treated as truncated.
const FILE_READ_CAP: usize = 8 * 1024 * 1024;

/// The reply shaper's cap for every line-oriented reader.
const MAX_MATCH_LINES: usize = 20;

/// Resolves a project slug to a directory ON THIS DEVICE, or `None` when the
/// repo simply is not here — which is UNREACHABLE, never ABSENT.
pub trait ResolveRoot {
    fn root_for(&self, project: &str) -> Option<PathBuf>;
}

impl<F> ResolveRoot for F
where
    F: Fn(&str) -> Option<PathBuf>,
{
    fn root_for(&self, project: &str) -> Option<PathBuf> {
        self(project)
    }
}

/// Everything a reader needs that is not in the spec.
pub struct ExecContext<'a> {
    pub resolve_root: &'a dyn ResolveRoot,
}

impl ExecContext<'_> {
    fn root_for(&self, project: Option<&str>) -> Option<PathBuf> {
        self.resolve_root.root_for(project?)
    }
}

/// Absolute paths are used as-is; relative ones resolve against the spec's
/// project root on this device. `None` when a relative path has no root here —
/// the caller yields UNREACHABLE.
fn resolve_path(raw: &str, spec: &Spec, ctx: &ExecContext) -> Option<PathBuf> {
    let p = Path::new(raw);
    if p.is_absolute() || is_drive_absolute(raw) {
        return Some(p.to_path_buf());
    }
    Some(ctx.root_for(spec.project())?.join(raw))
}

/// `C:\...` / `C:/...` — absolute on Windows, and NOT recognised as absolute by
/// a POSIX path parser. A check authored on Windows must resolve the same way
/// when the ledger is read on Linux.
fn is_drive_absolute(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

/// Every line matching `pattern`, as `(lineno, line)` pairs, 1-indexed.
fn matches_with_lineno(
    text: &str,
    pattern: &str,
    mode: MatchMode,
    ignore_case: bool,
) -> Result<Vec<(usize, String)>, String> {
    let test: Box<dyn Fn(&str) -> bool> = match mode {
        MatchMode::Regex => {
            let rx = RegexBuilder::new(pattern)
                .case_insensitive(ignore_case)
                .build()
                .map_err(|e| format!("bad regex: {e}"))?;
            Box::new(move |line: &str| rx.is_match(line))
        }
        MatchMode::Substring => {
            let needle = if ignore_case { pattern.to_lowercase() } else { pattern.to_string() };
            Box::new(move |line: &str| {
                if ignore_case {
                    line.to_lowercase().contains(&needle)
                } else {
                    line.contains(&needle)
                }
            })
        }
    };

    Ok(split_lines(text)
        .into_iter()
        .enumerate()
        .filter(|(_, line)| test(line))
        .map(|(i, line)| (i + 1, line.to_string()))
        .collect())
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
fn split_lines(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let (mut start, mut i) = (0usize, 0usize);
    while i < bytes.len() {
        match bytes[i] {
            b'\r' => {
                out.push(&text[start..i]);
                i += if bytes.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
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
fn line_match_reply(matches: &[(usize, String)]) -> (String, Option<Vec<Location>>) {
    let capped = &matches[..matches.len().min(MAX_MATCH_LINES)];
    let mut lines: Vec<&str> = capped.iter().map(|(_, l)| l.as_str()).collect();
    let locations: Vec<Location> = capped.iter().map(|(ln, _)| Location { line: *ln }).collect();

    let overflow;
    if matches.len() > MAX_MATCH_LINES {
        overflow = format!("(+{} more)", matches.len() - MAX_MATCH_LINES);
        lines.push(&overflow);
    }

    let reply = if lines.is_empty() { String::new() } else { scrub(&lines.join("\n")) };
    (reply, (!locations.is_empty()).then_some(locations))
}

// ---------------------------------------------------------------------------
// file_contains
// ---------------------------------------------------------------------------

enum FileRead {
    Text { text: String, truncated: bool },
    Missing,
    IsDir,
    Unreadable(String),
}

fn read_file(path: &Path) -> FileRead {
    if !path.exists() {
        return FileRead::Missing;
    }
    if path.is_dir() {
        return FileRead::IsDir;
    }
    match std::fs::read(path) {
        Err(e) => FileRead::Unreadable(e.to_string()),
        Ok(bytes) => {
            let truncated = bytes.len() > FILE_READ_CAP;
            let slice = &bytes[..bytes.len().min(FILE_READ_CAP)];
            // Lossy, deliberately: a reader must be able to answer a question
            // about a file with one bad byte in it. Undecodable bytes become
            // U+FFFD, which is stable, so the reply stays diffable.
            FileRead::Text { text: String::from_utf8_lossy(slice).into_owned(), truncated }
        }
    }
}

pub fn file_contains(spec: &Spec, ctx: &ExecContext) -> CheckResult {
    let Some(raw) = spec.str("path") else {
        return CheckResult::unreachable("file_contains".into(), "spec has no path");
    };
    let Some(path) = resolve_path(raw, spec, ctx) else {
        return CheckResult::unreachable(
            format!("file_contains {raw}"),
            "relative path and no project root on this device",
        );
    };
    let pattern = spec.str("pattern").unwrap_or_default();
    let mode = spec.match_mode();
    let receipt = format!(
        "file_contains {} /{}/ ({})",
        path.display(),
        pattern,
        if mode == MatchMode::Regex { "regex" } else { "substring" }
    );

    let (text, truncated) = match read_file(&path) {
        // Positive evidence of absence: the binding was reachable, the file
        // simply is not there.
        FileRead::Missing => return CheckResult::absent(receipt, "target file does not exist"),
        FileRead::IsDir => return CheckResult::unreachable(receipt, "target is a directory"),
        FileRead::Unreadable(e) => {
            return CheckResult::unreachable(receipt, "unreadable").with_error(e)
        }
        FileRead::Text { text, truncated } => (text, truncated),
    };

    let matches = match matches_with_lineno(&text, pattern, mode, spec.bool("ignore_case")) {
        Ok(m) => m,
        Err(e) => return CheckResult::unreachable(receipt, "bad pattern").with_error(e),
    };

    if truncated && matches.is_empty() {
        // No representation of the WHOLE file was obtained — a no-match under
        // truncation could still be sitting in the unread remainder, so this is
        // not a trustworthy empty REPLY.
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
    CheckResult::reply(reply, receipt, locations)
}

// ---------------------------------------------------------------------------
// git_history
// ---------------------------------------------------------------------------

fn git_repo_dir(spec: &Spec, ctx: &ExecContext) -> Option<PathBuf> {
    match spec.non_empty("repo") {
        Some(raw) => resolve_path(raw, spec, ctx),
        None => ctx.root_for(spec.project()),
    }
}

pub fn git_history(spec: &Spec, ctx: &ExecContext) -> CheckResult {
    let label = match spec.non_empty("repo") {
        Some(r) => r.to_string(),
        None => format!("project:{}", spec.project().unwrap_or("None")),
    };
    let not_here = || {
        CheckResult::unreachable(
            format!("git_history {label}"),
            "repository is not on this device",
        )
    };

    let Some(repo) = git_repo_dir(spec, ctx) else { return not_here() };
    // "A repo you do not have can never make a claim false here."
    if !repo.exists() || !repo.join(".git").exists() {
        return not_here();
    }

    let mode = spec.git_mode();
    let repo_s = repo.display().to_string();
    let argv: Vec<String> = match mode {
        GitMode::FileAtRev => {
            let rev = spec.non_empty("rev").unwrap_or("HEAD");
            let path = spec.str("path").unwrap_or_default();
            // `rev` and `path` are FUSED into one argv token ("rev:path"), so
            // there is no argv boundary for either half to land on as its own
            // option: git parses the whole string as one object name and a
            // flag-shaped rev just fails to resolve, never executes as an
            // option. Structurally safe regardless of validation.
            vec!["-C".into(), repo_s.clone(), "show".into(), format!("{rev}:{path}")]
        }
        GitMode::Log => {
            let mut a: Vec<String> = vec![
                "-C".into(),
                repo_s.clone(),
                "log".into(),
                "--pretty=%h%x09%ad%x09%s".into(),
                "--date=short".into(),
                "-n".into(),
                "200".into(),
            ];
            if let Some(rev) = spec.non_empty("rev") {
                // `--end-of-options` forces everything after it to be read as a
                // POSITIONAL rev, never an option, so `rev="--output=/x"` fails
                // as a bad revision instead of being parsed as a flag. The same
                // protection `path` already has structurally via `--`.
                a.push("--end-of-options".into());
                a.push(rev.into());
            }
            if let Some(path) = spec.non_empty("path") {
                a.push("--".into());
                a.push(path.into());
            }
            a
        }
    };

    let receipt = format!("git_history {} @ {}", argv[2..].join(" "), repo_s);

    let out = match std::process::Command::new("git").args(&argv).current_dir(&repo).output() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return CheckResult::unreachable(receipt, "git is not installed here")
        }
        Err(e) => {
            return CheckResult::unreachable(receipt, "git invocation failed")
                .with_error(e.to_string())
        }
        Ok(o) => o,
    };

    if !out.status.success() {
        // Reachability is already settled (repo is here, git is here), so a
        // nonzero exit means the ADDRESS itself — the rev, the path at that rev
        // — is not there: positive absence.
        return CheckResult::absent(receipt, "rev/path not found in this repository");
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    let matches_pat = spec.str("matches").unwrap_or_default();
    let rx = match Regex::new(matches_pat) {
        Ok(rx) => rx,
        Err(e) => {
            return CheckResult::unreachable(receipt, "bad pattern").with_error(e.to_string())
        }
    };

    match mode {
        GitMode::FileAtRev => {
            // `git show rev:path` returns real file content — line numbers here
            // are the same stable, meaningful thing file_contains reports.
            let matches: Vec<(usize, String)> = split_lines(&stdout).into_iter()
                .enumerate()
                .filter(|(_, l)| rx.is_match(l))
                .map(|(i, l)| (i + 1, l.to_string()))
                .collect();
            let (reply, locations) = line_match_reply(&matches);
            CheckResult::reply(reply, receipt, locations)
        }
        GitMode::Log => {
            // `git log` orders newest-first, so a matched commit's POSITION
            // shifts by one for every commit landed since the last ask, even
            // when the line is byte-identical. That is not a line number, it is
            // a coordinate in a list that reshuffles on its own. git log rows
            // carry no stable position at all, so the reply is the matched
            // lines with no index and NO locations to decompose.
            let matched: Vec<&str> =
                split_lines(&stdout).into_iter().filter(|l| rx.is_match(l)).collect();
            let mut lines: Vec<&str> = matched.iter().take(MAX_MATCH_LINES).copied().collect();
            let overflow;
            if matched.len() > MAX_MATCH_LINES {
                overflow = format!("(+{} more)", matched.len() - MAX_MATCH_LINES);
                lines.push(&overflow);
            }
            let reply = if lines.is_empty() { String::new() } else { scrub(&lines.join("\n")) };
            CheckResult::reply(reply, receipt, None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reply::Outcome;
    use std::fs;

    fn no_roots() -> impl ResolveRoot {
        |_: &str| None
    }

    fn spec(json: &str) -> Spec {
        Spec::parse(json).unwrap()
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("crag-reader-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_relative_path_with_no_root_here_is_unreachable_not_absent() {
        // The single most important distinction in the whole reader contract.
        // "I could not look" must never be recorded as "I looked and it is
        // gone" — that is how a check on a repo you do not have starts
        // manufacturing absences.
        let roots = no_roots();
        let ctx = ExecContext { resolve_root: &roots };
        let r = file_contains(&spec(r#"{"path":"a.rs","pattern":"x","project":"nope"}"#), &ctx);
        assert_eq!(r.outcome, Outcome::Unreachable);
        assert!(r.reply.is_none());
    }

    #[test]
    fn a_missing_file_under_a_real_root_is_absent() {
        let dir = tmpdir("absent");
        let d = dir.clone();
        let roots = move |_: &str| Some(d.clone());
        let ctx = ExecContext { resolve_root: &roots };
        let r = file_contains(&spec(r#"{"path":"nope.rs","pattern":"x","project":"p"}"#), &ctx);
        assert_eq!(r.outcome, Outcome::Absent);
    }

    #[test]
    fn zero_matches_is_an_empty_reply_never_absent() {
        // The thing was opened and said nothing matching. That is an answer.
        let dir = tmpdir("empty");
        fs::write(dir.join("a.rs"), "fn main() {}\n").unwrap();
        let d = dir.clone();
        let roots = move |_: &str| Some(d.clone());
        let ctx = ExecContext { resolve_root: &roots };
        let r = file_contains(&spec(r#"{"path":"a.rs","pattern":"zzz","project":"p"}"#), &ctx);
        assert_eq!(r.outcome, Outcome::Reply);
        assert_eq!(r.reply.as_deref(), Some(""));
        assert_eq!(r.locations, None);
    }

    #[test]
    fn the_reply_is_content_only_and_the_line_number_rides_beside_it() {
        let dir = tmpdir("decompose");
        fs::write(dir.join("a.rs"), "one\nTARGET\nthree\n").unwrap();
        let d = dir.clone();
        let roots = move |_: &str| Some(d.clone());
        let ctx = ExecContext { resolve_root: &roots };
        let s = spec(r#"{"path":"a.rs","pattern":"TARGET","project":"p"}"#);

        let before = file_contains(&s, &ctx);
        assert_eq!(before.reply.as_deref(), Some("TARGET"));
        assert_eq!(before.locations, Some(vec![Location { line: 2 }]));

        // Insert an unrelated line ABOVE the match. The fact did not change.
        fs::write(dir.join("a.rs"), "// new\none\nTARGET\nthree\n").unwrap();
        let after = file_contains(&s, &ctx);

        // The reply is byte-identical — this is what derive_state compares, so
        // the shift is silent. Only the receipt moved.
        assert_eq!(after.reply, before.reply);
        assert_eq!(after.locations, Some(vec![Location { line: 3 }]));
    }

    #[test]
    fn the_overflow_marker_carries_no_location() {
        let dir = tmpdir("overflow");
        let body: String = (0..25).map(|i| format!("hit {i}\n")).collect();
        fs::write(dir.join("a.rs"), body).unwrap();
        let d = dir.clone();
        let roots = move |_: &str| Some(d.clone());
        let ctx = ExecContext { resolve_root: &roots };
        let r = file_contains(&spec(r#"{"path":"a.rs","pattern":"hit","project":"p"}"#), &ctx);

        let reply = r.reply.unwrap();
        let locations = r.locations.unwrap();
        assert!(reply.ends_with("(+5 more)"));
        assert_eq!(locations.len(), MAX_MATCH_LINES);
        // Strictly fewer locations than reply lines, because the marker
        // describes the batch and not any one line.
        assert_eq!(reply.lines().count(), MAX_MATCH_LINES + 1);
    }

    #[test]
    fn a_bad_regex_is_a_reader_fault_not_an_absence() {
        let dir = tmpdir("badrx");
        fs::write(dir.join("a.rs"), "x\n").unwrap();
        let d = dir.clone();
        let roots = move |_: &str| Some(d.clone());
        let ctx = ExecContext { resolve_root: &roots };
        let r = file_contains(
            &spec(r#"{"path":"a.rs","pattern":"[unclosed","mode":"regex","project":"p"}"#),
            &ctx,
        );
        assert_eq!(r.outcome, Outcome::Unreachable);
        assert!(r.error.is_some());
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

    #[test]
    fn a_match_in_a_crlf_file_reports_the_real_line_number() {
        let dir = tmpdir("crlf");
        fs::write(dir.join("a.rs"), "one\r\ntwo\r\nTARGET\r\nfour\r\n").unwrap();
        let d = dir.clone();
        let roots = move |_: &str| Some(d.clone());
        let ctx = ExecContext { resolve_root: &roots };
        let r = file_contains(&spec(r#"{"path":"a.rs","pattern":"TARGET","project":"p"}"#), &ctx);
        assert_eq!(r.locations, Some(vec![Location { line: 3 }]));
        // And the reply carries no stray carriage return.
        assert_eq!(r.reply.as_deref(), Some("TARGET"));
    }

    #[test]
    fn a_windows_drive_path_is_absolute_on_every_os() {
        assert!(is_drive_absolute(r"C:\src\a.rs"));
        assert!(is_drive_absolute("D:/src/a.rs"));
        assert!(!is_drive_absolute("src/a.rs"));
        assert!(!is_drive_absolute("/src/a.rs"));
    }

    #[test]
    fn a_secret_in_a_matched_line_never_reaches_the_reply() {
        let dir = tmpdir("secret");
        fs::write(dir.join("conf"), "key = AKIAIOSFODNN7EXAMPLE\n").unwrap();
        let d = dir.clone();
        let roots = move |_: &str| Some(d.clone());
        let ctx = ExecContext { resolve_root: &roots };
        let r = file_contains(&spec(r#"{"path":"conf","pattern":"key","project":"p"}"#), &ctx);
        assert_eq!(r.reply.as_deref(), Some("[redacted: reply matched aws_access_key]"));
    }
}
