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

use crate::config;
use crate::reply::{CheckResult, Location};
use crate::scrub::{scrub, scrub_capped};
use crate::spec::{GitMode, MatchMode, Spec};
use regex::{Regex, RegexBuilder};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Bytes pulled from one file before the read is treated as truncated.
pub(crate) const FILE_READ_CAP: usize = 8 * 1024 * 1024;

/// Bytes pulled from an HTTP body.
const READ_CAP: usize = 64 * 1024;

/// The reply shaper's cap for every line-oriented reader.
const MAX_MATCH_LINES: usize = 20;

const DEFAULT_TIMEOUT_S: f64 = 10.0;
const MAX_TIMEOUT_S: f64 = 30.0;

fn timeout_for(spec: &Spec) -> Duration {
    let raw = spec
        .0
        .get("timeout_s")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(DEFAULT_TIMEOUT_S);
    Duration::from_secs_f64(raw.clamp(0.5, MAX_TIMEOUT_S))
}

/// How long one ADDRESS may take to answer a connect, as distinct from how
/// long the whole read may take. A host that publishes AAAA records to a
/// machine with no IPv6 route hangs on every one of them until this expires;
/// the overall timeout still bounds the check, this bounds each dead address.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// Resolve a host and order the answers IPv4 first.
///
/// Resolvers return AAAA records ahead of A records, and a great many machines
/// resolve IPv6 addresses they cannot route to. Tried in the published order,
/// every such address costs a full connect timeout before the first one that
/// works is reached — measured here as 28 seconds to fetch a file from GitHub
/// under a 4-second timeout. Putting IPv4 first is not a preference for IPv4;
/// it is putting the address family that is broken-but-present on more
/// machines second.
fn resolve_v4_first(host: &str, port: u16) -> std::io::Result<Vec<std::net::SocketAddr>> {
    use std::net::ToSocketAddrs;
    let mut addrs: Vec<_> = (host, port).to_socket_addrs()?.collect();
    order_v4_first(&mut addrs);
    Ok(addrs)
}

/// Stable partition: IPv4 before IPv6, and the resolver's own order preserved
/// within each family.
fn order_v4_first(addrs: &mut [std::net::SocketAddr]) {
    addrs.sort_by_key(|a| a.is_ipv6());
}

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

/// Where a spec's `path` points on this device.
enum Located {
    /// Absolute, or relative and present under its root with this exact
    /// spelling. The file may still be missing when it is absolute — the
    /// reader decides that, as it always has.
    At(PathBuf),
    /// Relative, and no entry with this exact spelling exists under the root.
    Missing(PathBuf),
    /// Relative, and no root for the spec's project on this device.
    NoRoot,
    /// Relative, and a directory on the way could not be listed.
    Unlisted(PathBuf),
}

/// Ask one check's reader. The single dispatch from a kind to the function
/// that reads it; `None` for the kinds whose answer is not in the world —
/// `command_output` and `judged`, which the agent answers, and `session`,
/// which [`crate::session::answer`] answers from the tool log.
pub fn read(kind: crate::spec::Kind, spec: &Spec, ctx: &ExecContext) -> Option<CheckResult> {
    use crate::spec::Kind;
    Some(match kind {
        Kind::Path => path(spec, ctx),
        Kind::FileContains => file_contains(spec, ctx),
        Kind::ConfigKey => config_key(spec, ctx),
        Kind::GitHistory => git_history(spec, ctx),
        Kind::Port => port(spec),
        Kind::Http => http(spec),
        Kind::Session | Kind::CommandOutput | Kind::Judged => return None,
    })
}

/// Absolute paths are used as-is. Relative ones resolve against the spec's
/// project root on this device AND must match the real spelling of every
/// component under it (see [`exists_exact`]), so a check answers the same way
/// on a case-insensitive laptop as on a case-sensitive CI runner.
fn locate(raw: &str, spec: &Spec, ctx: &ExecContext) -> Located {
    let p = Path::new(raw);
    if p.is_absolute() || is_drive_absolute(raw) {
        return Located::At(p.to_path_buf());
    }
    let Some(root) = ctx.root_for(spec.project()) else {
        return Located::NoRoot;
    };
    let full = root.join(raw);
    match exists_exact(&root, raw) {
        // Windows resolves `a.js/.` and `a.js/` to the file; Linux answers
        // "not a directory". A rule must read the same on every machine, so
        // the spelling decides: a path naming a directory is not a file.
        Some(true) if names_a_directory(raw) && !full.is_dir() => Located::Missing(full),
        Some(true) => Located::At(full),
        Some(false) => Located::Missing(full),
        None => Located::Unlisted(full),
    }
}

/// Whether a path is written as naming a directory: it ends in a separator,
/// or in a `.` component. Separators are `/` everywhere and `\` on Windows,
/// where the platform itself splits on it. Shared by the present and past
/// readers, which must never disagree about what a spelling names.
pub(crate) fn names_a_directory(raw: &str) -> bool {
    let is_sep = |c: char| c == '/' || (cfg!(windows) && c == '\\');
    raw.ends_with(is_sep) || raw.rsplit(is_sep).next() == Some(".")
}

/// How a path is written into a receipt.
///
/// Forward slashes, always, on every OS. A receipt is the record of the exact
/// read that was attempted, and one that renders `D:\a\b` here and `D:/a/b` on
/// a colleague's machine is claiming two different reads for one. The same rule
/// the substrate fingerprints already follow, for the same reason: a separator
/// is a spelling of the host, not a fact about the file.
fn receipt_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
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
fn line_match_reply(matches: &[(usize, String)]) -> (String, Option<Vec<Location>>) {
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

// ---------------------------------------------------------------------------
// path
// ---------------------------------------------------------------------------

/// Whether `rel` exists under `base` with EXACTLY this spelling.
///
/// `Path::exists` is case-insensitive on Windows and macOS. A claim naming
/// `readme.md` for a file called `README.md` would hold on the author's laptop
/// and go GONE in a Linux CI run — the same check answering two ways depending
/// on where it is asked. So every component of the relative part is compared
/// against its parent's real listing. `.` and `..` are resolved lexically and
/// never compared; the base itself is trusted as given.
fn exists_exact(base: &Path, rel: &str) -> Option<bool> {
    let mut at = base.to_path_buf();
    for comp in Path::new(rel).components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                at.pop();
            }
            std::path::Component::Normal(name) => {
                let listing = match std::fs::read_dir(&at) {
                    Ok(l) => l,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(false),
                    // The base is not a directory: nothing lives beneath it.
                    Err(_) if at.is_file() => return Some(false),
                    Err(_) => return None,
                };
                if !listing
                    .filter_map(std::result::Result::ok)
                    .any(|entry| entry.file_name() == name)
                {
                    return Some(false);
                }
                at.push(name);
            }
            std::path::Component::RootDir | std::path::Component::Prefix(_) => return None,
        }
    }
    Some(true)
}

/// A file or directory exists. The reply is which of the two it is — the one
/// fact about an existing path that can change without it disappearing.
pub fn path(spec: &Spec, ctx: &ExecContext) -> CheckResult {
    let Some(raw) = spec_path(spec) else {
        return CheckResult::unreachable("path".into(), "spec has no path");
    };
    let receipt_for = |p: &Path| format!("path {}", receipt_path(p));
    match locate(raw, spec, ctx) {
        Located::NoRoot => CheckResult::unreachable(
            format!("path {raw}"),
            "relative path and no project root on this device",
        ),
        Located::Unlisted(p) => {
            CheckResult::unreachable(receipt_for(&p), "a parent directory is unreadable")
        }
        Located::Missing(p) => CheckResult::absent(receipt_for(&p), "no such file or directory"),
        Located::At(p) if p.is_dir() => {
            CheckResult::reply("directory".into(), receipt_for(&p), None)
        }
        Located::At(p) if p.exists() => CheckResult::reply("file".into(), receipt_for(&p), None),
        Located::At(p) => CheckResult::absent(receipt_for(&p), "no such file or directory"),
    }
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

/// A file's bytes as the readers see them: at most [`FILE_READ_CAP`] of
/// them, and when the file is longer, only up to the last whole line before
/// the cap — a line cut in two would be read as a line that says something
/// else (`n = 12345` as `n = 12`). Lossy, deliberately: a reader must answer
/// about a file with one bad byte in it, and U+FFFD is stable, so the reply
/// stays diffable. Shared by the present and the past readers.
pub(crate) fn capped_text(bytes: &[u8]) -> (std::borrow::Cow<'_, str>, bool) {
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

/// The path a spec addresses, as every reader — present and past — takes it:
/// surrounding whitespace is not part of a path.
pub(crate) fn spec_path(spec: &Spec) -> Option<&str> {
    spec.non_empty("path")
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
            let (text, truncated) = capped_text(&bytes);
            FileRead::Text {
                text: text.into_owned(),
                truncated,
            }
        }
    }
}

pub fn file_contains(spec: &Spec, ctx: &ExecContext) -> CheckResult {
    let Some(raw) = spec_path(spec) else {
        return CheckResult::unreachable("file_contains".into(), "spec has no path");
    };
    let receipt_for = |p: &Path| {
        format!(
            "file_contains {} /{}/ ({})",
            receipt_path(p),
            spec.str("pattern").unwrap_or_default(),
            if spec.match_mode() == MatchMode::Regex {
                "regex"
            } else {
                "substring"
            }
        )
    };
    let path = match locate(raw, spec, ctx) {
        Located::NoRoot => {
            return CheckResult::unreachable(
                format!("file_contains {raw}"),
                "relative path and no project root on this device",
            )
        }
        Located::Unlisted(p) => {
            return CheckResult::unreachable(receipt_for(&p), "a parent directory is unreadable")
        }
        Located::Missing(p) => {
            return CheckResult::absent(receipt_for(&p), "target file does not exist")
        }
        Located::At(p) => p,
    };
    let receipt = receipt_for(&path);

    match read_file(&path) {
        // Positive evidence of absence: the binding was reachable, the file
        // simply is not there.
        FileRead::Missing => CheckResult::absent(receipt, "target file does not exist"),
        FileRead::IsDir => CheckResult::unreachable(receipt, "target is a directory"),
        FileRead::Unreadable(e) => CheckResult::unreachable(receipt, "unreadable").with_error(e),
        FileRead::Text { text, truncated } => contains_in(&text, truncated, spec, receipt),
    }
}

/// The `file_contains` answer for text already in hand — read from disk now,
/// or from a commit by [`crate::past`]. One function, so the present and the
/// past can never disagree about what "contains" means.
pub(crate) fn contains_in(
    text: &str,
    truncated: bool,
    spec: &Spec,
    receipt: String,
) -> CheckResult {
    let pattern = spec.str("pattern").unwrap_or_default();
    let mode = spec.match_mode();
    let matches = match matches_with_lineno(text, pattern, mode, spec.bool("ignore_case")) {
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
// config_key
// ---------------------------------------------------------------------------

pub fn config_key(spec: &Spec, ctx: &ExecContext) -> CheckResult {
    let raw = spec_path(spec).unwrap_or_default();
    let key = spec.str("key").unwrap_or_default();
    let receipt_for = |p: &Path| format!("config_key {}:{}", receipt_path(p), key);
    let path = match locate(raw, spec, ctx) {
        Located::NoRoot => {
            return CheckResult::unreachable(
                format!("config_key {raw}:{key}"),
                "relative path and no project root on this device",
            )
        }
        Located::Unlisted(p) => {
            return CheckResult::unreachable(receipt_for(&p), "a parent directory is unreadable")
        }
        Located::Missing(p) => {
            return CheckResult::absent(receipt_for(&p), "target file does not exist")
        }
        Located::At(p) => p,
    };
    let receipt = receipt_for(&path);

    // A missing file collapses into the same ABSENT as a missing key: both mean
    // "this address has nothing at it right now".
    match read_file(&path) {
        FileRead::Missing => CheckResult::absent(receipt, "target file does not exist"),
        FileRead::IsDir => CheckResult::unreachable(receipt, "target is a directory"),
        FileRead::Unreadable(e) => CheckResult::unreachable(receipt, "unreadable").with_error(e),
        FileRead::Text { text, truncated } => config_in(&path, &text, truncated, key, receipt),
    }
}

/// The `config_key` answer for text already in hand. Shared with
/// [`crate::past`] for the same reason [`contains_in`] is.
pub(crate) fn config_in(
    path: &Path,
    text: &str,
    truncated: bool,
    key: &str,
    receipt: String,
) -> CheckResult {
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
        // representation was obtained, so this is UNREACHABLE, not ABSENT.
        config::Loaded::ParseFailed(why) | config::Loaded::Unsupported(why) => {
            return CheckResult::unreachable(receipt, &why)
        }
    };

    match config::dig(&doc, key) {
        Some(value) => CheckResult::reply(scrub(&config::render(value)), receipt, None),
        None => CheckResult::absent(receipt, "key not present"),
    }
}

// ---------------------------------------------------------------------------
// port
// ---------------------------------------------------------------------------

/// `open` or `closed` — and the distinction between "closed" and "I could not
/// tell" is the whole reader contract in miniature.
///
/// A REFUSAL means the host answered: it is reachable and nothing is listening.
/// That is an observation, and `closed` is a valid definitive REPLY. Silence (a
/// timeout, an unroutable network) and a name that does not resolve here are
/// statements about this machine's vantage point, not about the world, so they
/// are UNREACHABLE.
pub fn port(spec: &Spec) -> CheckResult {
    use std::net::TcpStream;

    let host = spec.str("host").unwrap_or_default();
    let port_n = spec
        .0
        .get("port")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let receipt = format!("port {host}:{port_n}");
    let timeout = timeout_for(spec);

    let addrs = match resolve_v4_first(host, port_n as u16) {
        Ok(a) => a,
        // The name does not resolve HERE. That is a statement about this
        // machine's view, not about whether the service exists.
        Err(e) => return CheckResult::unreachable(receipt, &format!("dns: {e}")),
    };
    let Some(addr) = addrs.first() else {
        return CheckResult::unreachable(receipt, "dns: no addresses");
    };

    let mut detail = String::from("timed out");
    for attempt in 0..2 {
        match TcpStream::connect_timeout(addr, timeout) {
            Ok(_) => return CheckResult::reply("open".into(), receipt, None),
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                return CheckResult::reply("closed".into(), receipt, None)
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => detail = "timed out".into(),
            Err(e) => detail = format!("unreachable: {e}"),
        }
        if attempt == 0 {
            // Never a fail on the first miss.
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    CheckResult::unreachable(receipt, &detail)
}

// ---------------------------------------------------------------------------
// http
// ---------------------------------------------------------------------------

/// GET only, no request body, size-capped.
///
/// An application error is an observation, not a failure to observe: a 403 or a
/// 500 WITH a body is a REPLY and gets recorded verbatim. Only the absence of
/// any HTTP response at all — DNS, connect, timeout, TLS — is UNREACHABLE.
pub fn http(spec: &Spec) -> CheckResult {
    let url = spec.str("url").unwrap_or_default();
    let receipt = format!("http GET {url}");
    let timeout = timeout_for(spec);

    let agent = ureq::AgentBuilder::new()
        .timeout(timeout)
        .timeout_connect(CONNECT_TIMEOUT)
        .redirects(8)
        .resolver(|addr: &str| {
            let (host, port) = addr.rsplit_once(':').unwrap_or((addr, "443"));
            resolve_v4_first(host, port.parse().unwrap_or(443))
        })
        .build();

    let mut last_err = String::new();
    for attempt in 0..2 {
        match agent.get(url).call() {
            Ok(resp) => return http_reply(resp.status(), resp.into_reader(), spec, receipt),
            // A status response IS a response. Its body is read the same way a
            // 200's is.
            Err(ureq::Error::Status(status, resp)) => {
                return http_reply(status, resp.into_reader(), spec, receipt)
            }
            Err(e) => {
                let refused = e.to_string().to_lowercase().contains("refused");
                last_err = format!("{e}");
                // A refusal is definitive — retrying only delays the same
                // answer. Everything else gets one more try.
                if refused || attempt == 1 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }
    CheckResult::unreachable(receipt, &format!("no response ({last_err})"))
}

/// The reply is the ANSWER TO THE QUESTION THE SPEC ASKS, not the response.
///
/// A spec saying `expect_status: 200` is asking "does it still answer 200?".
/// Returning the whole body for that question means the reply changes every
/// time a byte of it does — an uptime counter, a timestamp, a request id —
/// and the check reports `different` forever while the thing it asks about
/// never changed. Two checks on this ledger did exactly that: both asked
/// whether the daemon still serves /health, both answered `different` on
/// every ask for ten and six asks running, and both were reported as
/// `unsettled` — a question worth retiring — when the daemon had been up and
/// answering the whole time.
///
/// So: a spec that names what it wants gets exactly that, and only a spec
/// that names NOTHING gets the body, because then the body is the question.
fn http_reply(status: u16, body: impl std::io::Read, spec: &Spec, receipt: String) -> CheckResult {
    use std::io::Read;
    let mut buf = Vec::new();
    let _ = body.take(READ_CAP as u64).read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);

    let mut parts: Vec<String> = Vec::new();
    if spec.0.get("expect_status").is_some() {
        parts.push(format!("status {status}"));
    }
    if let Some(needle) = spec.str("body_matches") {
        // Present or absent — a stable two-valued answer, which is what
        // "does the body still contain X" actually is.
        parts.push(format!(
            "body_matches {:?}: {}",
            needle,
            if text.contains(needle) { "yes" } else { "no" }
        ));
    }

    let reply = if parts.is_empty() {
        // Nothing declared: the question IS "what does it say", so say it.
        let head: String = text.chars().take(2000).collect();
        format!("{status}\n{}", scrub_capped(&head, 2000))
    } else {
        parts.join("\n")
    };
    CheckResult::reply(scrub_capped(&reply, 2000), receipt, None)
}

// ---------------------------------------------------------------------------
// git_history
// ---------------------------------------------------------------------------

fn git_repo_dir(spec: &Spec, ctx: &ExecContext) -> Option<PathBuf> {
    match spec.non_empty("repo") {
        Some(raw) if Path::new(raw).is_absolute() || is_drive_absolute(raw) => Some(raw.into()),
        Some(raw) => Some(ctx.root_for(spec.project())?.join(raw)),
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

    let Some(repo) = git_repo_dir(spec, ctx) else {
        return not_here();
    };
    // "A repo you do not have can never make a claim false here."
    if !repo.exists() || !repo.join(".git").exists() {
        return not_here();
    }

    let mode = spec.git_mode();
    // The argv gets the path exactly as this OS spells it; only the RECEIPT is
    // normalised. Normalising what git is handed would be changing the
    // invocation to make a record look tidier.
    let repo_s = repo.to_string_lossy().into_owned();
    let argv: Vec<String> = match mode {
        GitMode::FileAtRev => {
            let rev = spec.non_empty("rev").unwrap_or("HEAD");
            let path = spec.str("path").unwrap_or_default();
            // `rev` and `path` are FUSED into one argv token ("rev:path"), so
            // there is no argv boundary for either half to land on as its own
            // option: git parses the whole string as one object name and a
            // flag-shaped rev just fails to resolve, never executes as an
            // option. Structurally safe regardless of validation.
            vec![
                "-C".into(),
                repo_s.clone(),
                "show".into(),
                format!("{rev}:{path}"),
            ]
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

    let receipt = format!(
        "git_history {} @ {}",
        argv[2..].join(" "),
        receipt_path(&repo)
    );

    let out = match std::process::Command::new("git")
        .args(&argv)
        .current_dir(&repo)
        .output()
    {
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
            let matches: Vec<(usize, String)> = split_lines(&stdout)
                .into_iter()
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
            let matched: Vec<&str> = split_lines(&stdout)
                .into_iter()
                .filter(|l| rx.is_match(l))
                .collect();
            let mut lines: Vec<&str> = matched.iter().take(MAX_MATCH_LINES).copied().collect();
            let overflow;
            if matched.len() > MAX_MATCH_LINES {
                overflow = format!("(+{} more)", matched.len() - MAX_MATCH_LINES);
                lines.push(&overflow);
            }
            let reply = if lines.is_empty() {
                String::new()
            } else {
                scrub(&lines.join("\n"))
            };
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
    fn a_toml_key_past_the_read_cap_is_unreadable_never_absent() {
        let d = tmpdir("toml-cap");
        let path = d.join("cfg.toml");
        let mut text = String::new();
        while text.len() <= FILE_READ_CAP {
            text.push_str("# padding line to grow the document past the cap\n");
        }
        text.push_str("[tool]\nversion = \"1\"\n");
        fs::write(&path, &text).unwrap();
        let roots = no_roots();
        let ctx = ExecContext {
            resolve_root: &roots,
        };
        let s = Spec(serde_json::json!({
            "path": path.to_string_lossy(), "key": "tool.version"
        }));
        let r = config_key(&s, &ctx);
        let _ = fs::remove_dir_all(&d);
        assert_eq!(r.outcome, Outcome::Unreachable, "{r:?}");
    }

    #[test]
    fn a_config_document_not_read_whole_answers_nothing_about_its_keys() {
        // Every value line sits well inside the cap, yet the table or the
        // winning assignment is not: a key's value is the whole document's.
        let d = tmpdir("config-whole");
        let roots = no_roots();
        let ctx = ExecContext {
            resolve_root: &roots,
        };
        let pad = |text: &mut String| {
            while text.len() <= FILE_READ_CAP {
                text.push_str("# padding to grow the document past the read cap\n");
            }
        };
        let mut toml = String::from("[tail]\na = 1\nb = 2\n");
        pad(&mut toml);
        toml.push_str("[tail2]\nc = 3\n");
        let mut env = String::from("N=1\n");
        pad(&mut env);
        env.push_str("N=2\n");
        for (name, text, key) in [("t.toml", toml, "tail.a"), ("x.env", env, "N")] {
            let path = d.join(name);
            fs::write(&path, &text).unwrap();
            let s = Spec(serde_json::json!({ "path": path.to_string_lossy(), "key": key }));
            let r = config_key(&s, &ctx);
            assert_eq!(r.outcome, Outcome::Unreachable, "{name}: {r:?}");
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_line_cut_by_the_read_cap_is_never_read_as_a_shorter_line() {
        // Each file puts the read cap in the middle of `12345`, so the text
        // read ends in `... = 12` / `...: 12`.
        let d = tmpdir("line-cut");
        let roots = no_roots();
        let ctx = ExecContext {
            resolve_root: &roots,
        };
        for (name, key, head, value_line) in [
            ("cfg.toml", "tail.n", "[tail]\n", "n = 12345\n"),
            ("cfg.yaml", "n", "", "n: 12345\n"),
            ("app.env", "N", "", "N=12345\n"),
        ] {
            let cut_at = head.len() + value_line.find("345").unwrap();
            let mut text = "#".repeat(FILE_READ_CAP - cut_at - 1);
            text.push('\n');
            text.push_str(head);
            text.push_str(value_line);
            let path = d.join(name);
            fs::write(&path, &text).unwrap();
            let s = Spec(serde_json::json!({
                "path": path.to_string_lossy(), "key": key, "equals": "12345",
            }));
            let r = config_key(&s, &ctx);
            assert_ne!(r.reply.as_deref(), Some("12"), "{name}: {r:?}");
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_relative_path_with_no_root_here_is_unreachable_not_absent() {
        // The single most important distinction in the whole reader contract.
        // "I could not look" must never be recorded as "I looked and it is
        // gone" — that is how a check on a repo you do not have starts
        // manufacturing absences.
        let roots = no_roots();
        let ctx = ExecContext {
            resolve_root: &roots,
        };
        let r = file_contains(
            &spec(r#"{"path":"a.rs","pattern":"x","project":"nope"}"#),
            &ctx,
        );
        assert_eq!(r.outcome, Outcome::Unreachable);
        assert!(r.reply.is_none());
    }

    #[test]
    fn a_missing_file_under_a_real_root_is_absent() {
        let dir = tmpdir("absent");
        let d = dir.clone();
        let roots = move |_: &str| Some(d.clone());
        let ctx = ExecContext {
            resolve_root: &roots,
        };
        let r = file_contains(
            &spec(r#"{"path":"nope.rs","pattern":"x","project":"p"}"#),
            &ctx,
        );
        assert_eq!(r.outcome, Outcome::Absent);
    }

    #[test]
    fn zero_matches_is_an_empty_reply_never_absent() {
        // The thing was opened and said nothing matching. That is an answer.
        let dir = tmpdir("empty");
        fs::write(dir.join("a.rs"), "fn main() {}\n").unwrap();
        let d = dir.clone();
        let roots = move |_: &str| Some(d.clone());
        let ctx = ExecContext {
            resolve_root: &roots,
        };
        let r = file_contains(
            &spec(r#"{"path":"a.rs","pattern":"zzz","project":"p"}"#),
            &ctx,
        );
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
        let ctx = ExecContext {
            resolve_root: &roots,
        };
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
        let ctx = ExecContext {
            resolve_root: &roots,
        };
        let r = file_contains(
            &spec(r#"{"path":"a.rs","pattern":"hit","project":"p"}"#),
            &ctx,
        );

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
        let ctx = ExecContext {
            resolve_root: &roots,
        };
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
        let ctx = ExecContext {
            resolve_root: &roots,
        };
        let r = file_contains(
            &spec(r#"{"path":"a.rs","pattern":"TARGET","project":"p"}"#),
            &ctx,
        );
        assert_eq!(r.locations, Some(vec![Location { line: 3 }]));
        // And the reply carries no stray carriage return.
        assert_eq!(r.reply.as_deref(), Some("TARGET"));
    }

    #[test]
    fn v4_addresses_are_tried_before_v6_without_reshuffling_either() {
        // Resolvers hand back AAAA first, and a machine that resolves IPv6 it
        // cannot route to pays a full connect timeout per address before
        // reaching one that works — measured at 28s to fetch a file from
        // GitHub under a 4s budget. Order within each family must survive, so
        // a working v6-only host still connects to its first address.
        let a = |s: &str| s.parse::<std::net::SocketAddr>().unwrap();
        let mut addrs = vec![
            a("[2606:50c0:8002::154]:443"),
            a("[2606:50c0:8001::154]:443"),
            a("185.199.110.133:443"),
            a("185.199.109.133:443"),
        ];
        order_v4_first(&mut addrs);
        assert_eq!(
            addrs,
            vec![
                a("185.199.110.133:443"),
                a("185.199.109.133:443"),
                a("[2606:50c0:8002::154]:443"),
                a("[2606:50c0:8001::154]:443"),
            ]
        );
    }

    #[test]
    fn a_receipt_spells_a_path_the_same_way_on_every_os() {
        // A receipt records the exact read that was attempted. One that renders
        // D:\a\b here and D:/a/b on a colleague's machine is claiming two
        // different reads for one, so the separator is normalised out — the
        // same rule the substrate fingerprints already follow.
        assert_eq!(receipt_path(Path::new(r"D:\a\b.rs")), "D:/a/b.rs");
        assert_eq!(receipt_path(Path::new("D:/a/b.rs")), "D:/a/b.rs");
        assert_eq!(receipt_path(Path::new("/home/a/b.rs")), "/home/a/b.rs");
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
        let ctx = ExecContext {
            resolve_root: &roots,
        };
        let r = file_contains(
            &spec(r#"{"path":"conf","pattern":"key","project":"p"}"#),
            &ctx,
        );
        assert_eq!(
            r.reply.as_deref(),
            Some("[redacted: reply matched aws_access_key]")
        );
    }

    /// A body that changes on every request must not make a stable question
    /// answer `different` forever.
    fn reply_for(spec_json: &str, body: &str) -> String {
        http_reply(200, body.as_bytes(), &spec(spec_json), "receipt".into())
            .reply
            .unwrap_or_default()
    }

    #[test]
    fn a_status_question_is_answered_by_the_status_alone() {
        let s = r#"{"url":"http://x","expect_status":200}"#;
        let a = reply_for(s, r#"{"ok":true,"uptime_seconds":11}"#);
        let b = reply_for(s, r#"{"ok":true,"uptime_seconds":9999}"#);
        assert_eq!(a, "status 200");
        assert_eq!(a, b, "the same daemon must not read as `different`");
    }

    #[test]
    fn a_body_match_question_is_answered_yes_or_no() {
        let s = r#"{"url":"http://x","body_matches":"\"ok\":true"}"#;
        let a = reply_for(s, r#"{"ok":true,"uptime_seconds":11}"#);
        let b = reply_for(s, r#"{"ok":true,"uptime_seconds":9999}"#);
        assert_eq!(a, "body_matches \"\\\"ok\\\":true\": yes");
        assert_eq!(a, b);
        // And it still MOVES when the thing asked about actually changes.
        assert_ne!(a, reply_for(s, r#"{"ok":false}"#));
    }

    #[test]
    fn both_declared_answers_ride_together() {
        let s = r#"{"url":"http://x","expect_status":200,"body_matches":"ok"}"#;
        assert_eq!(
            reply_for(s, "all ok here"),
            "status 200\nbody_matches \"ok\": yes"
        );
    }

    #[test]
    fn a_spec_declaring_nothing_still_gets_the_body() {
        // Nothing was named, so "what does it say" IS the question, and the
        // answer has to stay the whole response.
        let r = reply_for(r#"{"url":"http://x"}"#, "hello");
        assert_eq!(r, "200\nhello");
    }
}
