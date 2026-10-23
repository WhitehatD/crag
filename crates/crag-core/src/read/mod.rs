//! The readers. crag opens the thing and looks; asking is not executing.
//!
//! Every reader returns one of three outcomes and never a verdict:
//!
//! * `found` — the read happened. An EMPTY reply is still a reply: the thing was
//!   opened and said nothing matching. That is an answer, not a failure.
//! * `missing` — the binding was reachable and the target is not there. Positive
//!   evidence of absence.
//! * `unreachable` — no vantage. A repo you do not have can never make a claim
//!   false here.
//!
//! Reachability is settled BEFORE existence, everywhere. "I could not look" and
//! "I looked and it is gone" are different facts and collapsing them is how a
//! memory system starts lying.

pub mod config;
pub mod file;
pub mod git;
pub mod gitdir;
pub mod glob;
pub mod past;
pub mod reads_fp;
pub mod redact;
pub mod tool_log;
pub mod whereabouts;

use crate::read::file::{line_match_reply, split_lines, MAX_MATCH_LINES};
use crate::read::redact::{scrub, scrub_capped};
use crate::reply::CheckResult;
use crate::spec::{GitMode, Spec};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use crate::read::file::FILE_READ_CAP;

/// Bytes pulled from an HTTP body.
const READ_CAP: usize = 64 * 1024;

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
/// repo simply is not here — which is `unreachable`, never `missing`.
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

/// Ask one check's reader. The single dispatch from a kind to the function
/// that reads it; `None` for the kinds whose answer is not in the world —
/// `judged`, which the agent answers, and `session`,
/// which [`crate::read::tool_log::answer`] answers from the tool log.
pub fn read(kind: crate::spec::Kind, spec: &Spec, ctx: &ExecContext) -> Option<CheckResult> {
    use crate::spec::Kind;
    Some(match kind {
        Kind::Path => path(spec, ctx),
        Kind::FileContains => file_contains(spec, ctx),
        Kind::ConfigKey => config_key(spec, ctx),
        Kind::GitHistory => git_history(spec, ctx),
        Kind::Port => port(spec),
        Kind::Http => http(spec),
        Kind::Session | Kind::Judged => return None,
    })
}

/// How a path is written into a receipt.
///
/// Forward slashes, always, on every OS. A receipt is the record of the exact
/// read that was attempted, and one that renders `D:\a\b` here and `D:/a/b` on
/// a colleague's machine is claiming two different reads for one. The same rule
/// the substrate fingerprints already follow, for the same reason: a separator
/// is a spelling of the host, not a fact about the file.
fn receipt_path(p: &Path) -> String {
    crate::paths::slash(p)
}

/// `C:\...` / `C:/...` — absolute on Windows, and NOT recognised as absolute by
/// a POSIX path parser. A check authored on Windows must resolve the same way
/// when the ledger is read on Linux.
fn is_drive_absolute(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

// ---------------------------------------------------------------------------
// path · file_contains · config_key
// ---------------------------------------------------------------------------

/// A file check, read from this machine's working tree. Everything but the
/// fetching is [`file`]'s, shared with the past reader.
fn read_now(kind: crate::spec::Kind, spec: &Spec, ctx: &ExecContext) -> CheckResult {
    let Some(raw) = file::spec_path(spec) else {
        return CheckResult::malformed(kind.as_str().into(), "spec has no path");
    };
    let Some(target) = file::target(raw) else {
        return CheckResult::malformed(
            file::receipt(kind, spec, raw),
            "the path holds a control character",
        );
    };
    let (abs, found) = match &target {
        file::Target::Outside { path, .. }
            if path.has_root() || is_drive_absolute(raw) || Path::new(raw).is_absolute() =>
        {
            (path.clone(), file::find_at(path))
        }
        file::Target::Outside { .. } | file::Target::Relative { .. } => {
            let Some(root) = ctx.root_for(spec.project()) else {
                return CheckResult::unreachable(
                    file::receipt(kind, spec, raw),
                    "relative path and no project root on this device",
                );
            };
            match &target {
                file::Target::Relative { rel, .. } => (root.join(rel), file::find_now(&root, rel)),
                _ => {
                    let full = root.join(raw);
                    let found = file::find_at(&full);
                    (full, found)
                }
            }
        }
    };
    let location = receipt_path(&abs);
    // A `file_contains` with a `glob` searches the directory its path names.
    if kind == crate::spec::Kind::FileContains && spec.glob().is_some() {
        return glob::read_now(spec, &target, &abs, &location, found);
    }
    let receipt = file::receipt(kind, spec, &location);
    file::answer(kind, spec, &target, found, receipt)
}

/// A file or directory exists. The reply is which of the two it is — the one
/// fact about an existing path that can change without it disappearing.
pub fn path(spec: &Spec, ctx: &ExecContext) -> CheckResult {
    read_now(crate::spec::Kind::Path, spec, ctx)
}

pub fn file_contains(spec: &Spec, ctx: &ExecContext) -> CheckResult {
    read_now(crate::spec::Kind::FileContains, spec, ctx)
}

pub fn config_key(spec: &Spec, ctx: &ExecContext) -> CheckResult {
    read_now(crate::spec::Kind::ConfigKey, spec, ctx)
}

// ---------------------------------------------------------------------------
// port
// ---------------------------------------------------------------------------

/// `open` or `closed` — and the distinction between "closed" and "I could not
/// tell" is the whole reader contract in miniature.
///
/// A REFUSAL means the host answered: it is reachable and nothing is listening.
/// That is an observation, and `closed` is a valid definitive `found`. Silence (a
/// timeout, an unroutable network) and a name that does not resolve here are
/// statements about this machine's vantage point, not about the world, so they
/// are `unreachable`.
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
            Ok(_) => return CheckResult::found("open".into(), receipt, None),
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                return CheckResult::found("closed".into(), receipt, None)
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
/// 500 WITH a body is `found` and gets recorded verbatim. Only the absence of
/// any HTTP response at all — DNS, connect, timeout, TLS — is `unreachable`.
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
            // The client refused the URL before connecting: no network or
            // host could make this one readable.
            Err(e)
                if matches!(
                    e.kind(),
                    ureq::ErrorKind::InvalidUrl | ureq::ErrorKind::UnknownScheme
                ) =>
            {
                return CheckResult::malformed(receipt, &format!("the URL is not fetchable: {e}"))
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

/// An `http` reading answered without a socket, by the process the URL
/// addresses: `status` and `body` are what that process would have sent.
/// The reply is shaped exactly as a fetched response's is (`http_reply`);
/// the receipt says `in-process`, so it never passes for a network read.
pub fn http_in_process(spec: &Spec, status: u16, body: &str) -> CheckResult {
    let url = spec.str("url").unwrap_or_default();
    let receipt = format!("http GET {url} (in-process)");
    http_reply(status, body.as_bytes(), spec, receipt)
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
    CheckResult::found(scrub_capped(&reply, 2000), receipt, None)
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
            ];
            // A search for a subject reads the whole history: a commit past
            // any window is still in it. A plain listing is the newest 200.
            if spec.non_empty("matches").is_none() {
                a.push("-n".into());
                a.push("200".into());
            }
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

    // History is a function of the refs: the same question asked while no
    // commit, checkout, fetch, branch or tag moved has the same answer, so it
    // is asked once per state of the refs, not once per delivery.
    let state = crate::read::gitdir::discover(&repo).and_then(|r| r.refs_fingerprint());
    let key = state.map(|s| {
        format!(
            "{s}
{}",
            argv.join(
                "
"
            )
        )
    });
    if let Some(known) = key.as_deref().and_then(history_known) {
        return known;
    }
    let result = git_history_read(spec, &repo, &argv, receipt, mode);
    if let Some(key) = key {
        history_keep(key, &result);
    }
    result
}

/// The most history answers kept; past it the memo starts again.
const HISTORY_MEMO_CAP: usize = 4096;

fn history_memo() -> &'static std::sync::Mutex<std::collections::HashMap<String, CheckResult>> {
    static MEMO: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, CheckResult>>,
    > = std::sync::OnceLock::new();
    MEMO.get_or_init(Default::default)
}

fn history_known(key: &str) -> Option<CheckResult> {
    history_memo().lock().ok()?.get(key).cloned()
}

fn history_keep(key: String, result: &CheckResult) {
    if let Ok(mut m) = history_memo().lock() {
        if m.len() >= HISTORY_MEMO_CAP {
            m.clear();
        }
        m.insert(key, result.clone());
    }
}

/// [`git_history`]'s read, by running git.
fn git_history_read(
    spec: &Spec,
    repo: &Path,
    argv: &[String],
    receipt: String,
    mode: GitMode,
) -> CheckResult {
    let args: Vec<&str> = argv.iter().map(String::as_str).collect();
    let out = match crate::read::git::run(&args, repo) {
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
        return CheckResult::missing(receipt, "rev/path not found in this repository");
    }
    // A commit object outlives the history that held it: a rebase or a
    // filter-repo leaves the old commits on disk, where `git log <sha>`
    // still finds them. A commit is in this repository's history only when
    // HEAD, a branch, a remote branch or a tag reaches it.
    if let Some(rev) = spec.non_empty("rev").filter(|r| is_commit_name(r)) {
        if !reachable(repo, rev) {
            return CheckResult::missing(
                receipt,
                "the commit is on no branch, tag or remote here: rewritten history",
            );
        }
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    let matches_pat = spec.str("matches").unwrap_or_default();
    let rx = match Regex::new(matches_pat) {
        Ok(rx) => rx,
        Err(e) => return CheckResult::malformed(receipt, "bad pattern").with_error(e.to_string()),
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
            CheckResult::found(reply, receipt, locations)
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
            CheckResult::found(reply, receipt, None)
        }
    }
}

/// A hex object name, abbreviated or full: what a rev written as a commit
/// looks like, as against a branch, a tag or an expression.
fn is_commit_name(rev: &str) -> bool {
    (7..=64).contains(&rev.len()) && rev.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether HEAD or any branch, remote branch or tag reaches `rev`.
fn reachable(repo: &Path, rev: &str) -> bool {
    let ancestor = crate::read::git::run(
        &[
            "merge-base",
            "--is-ancestor",
            "--end-of-options",
            rev,
            "HEAD",
        ],
        repo,
    )
    .is_ok_and(|o| o.status.success());
    ancestor
        || crate::read::git::stdout(
            &[
                "for-each-ref",
                "--count=1",
                "--format=%(refname)",
                &format!("--contains={rev}"),
                "refs/heads",
                "refs/remotes",
                "refs/tags",
            ],
            repo,
        )
        .is_some_and(|o| !o.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reply::{Location, Outcome};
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
        assert!(r.malformed, "refused at birth");
        assert_eq!(r.reason, "too large: 9 MB > 8 MB cap");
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
    fn a_directory_read_as_a_file_is_malformed_and_no_root_is_only_unreachable() {
        // Both are `unreachable`, which is `not_here`. Only the first says the
        // CHECK is wrong: the root resolved and the reader found a directory.
        let dir = tmpdir("malformed");
        fs::create_dir_all(dir.join("crates")).unwrap();
        let d = dir.clone();
        let here = move |_: &str| Some(d.clone());
        let s = spec(r#"{"path":"crates","pattern":"x","key":"k","project":"p"}"#);
        for kind in [
            crate::spec::Kind::FileContains,
            crate::spec::Kind::ConfigKey,
        ] {
            let r = read(
                kind,
                &s,
                &ExecContext {
                    resolve_root: &here,
                },
            )
            .unwrap();
            assert_eq!(r.outcome, Outcome::Unreachable, "{kind:?}");
            assert!(r.malformed, "{kind:?}: {r:?}");
            assert_eq!(r.reason, "target is a directory");
        }
        let roots = no_roots();
        let r = file_contains(
            &s,
            &ExecContext {
                resolve_root: &roots,
            },
        );
        assert_eq!(r.outcome, Outcome::Unreachable);
        assert!(!r.malformed, "{r:?}");
        let r = http(&spec(r#"{"url":"gopher://example.com/"}"#));
        assert_eq!(r.outcome, Outcome::Unreachable);
        assert!(r.malformed, "{r:?}");
        let _ = fs::remove_dir_all(&dir);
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
        assert_eq!(r.outcome, Outcome::Missing);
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
        assert_eq!(r.outcome, Outcome::Found);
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

    fn history_repo(tag: &str) -> PathBuf {
        let git = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let dir = std::env::temp_dir().join(format!("crag-history-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["config", "user.email", "t@t"]);
        git(&dir, &["config", "user.name", "t"]);
        git(&dir, &["config", "commit.gpgsign", "false"]);
        for i in 0..3 {
            std::fs::write(
                dir.join("f.txt"),
                format!(
                    "{i}
"
                ),
            )
            .unwrap();
            git(&dir, &["add", "."]);
            git(&dir, &["commit", "-q", "-m", &format!("commit number {i}")]);
        }
        dir
    }

    fn history(dir: &Path, spec: serde_json::Value) -> CheckResult {
        let root = dir.to_path_buf();
        let resolve = move |_: &str| Some(root.clone());
        git_history(
            &Spec::parse(&spec.to_string()).unwrap(),
            &ExecContext {
                resolve_root: &resolve,
            },
        )
    }

    #[test]
    fn a_commit_only_rewritten_history_holds_is_not_in_the_history() {
        let dir = history_repo("rewrite");
        let sha = |rev: &str| {
            crate::read::git::stdout(&["rev-parse", "--short", rev], &dir)
                .unwrap()
                .trim()
                .to_string()
        };
        let old = sha("HEAD");
        let spec = serde_json::json!({ "project": "p", "rev": old });
        assert_eq!(history(&dir, spec.clone()).outcome, Outcome::Found);
        // Amending leaves the old commit object on disk, on no branch.
        crate::read::git::run(&["commit", "-q", "--amend", "-m", "rewritten"], &dir).unwrap();
        assert!(crate::read::git::run(&["cat-file", "-e", &old], &dir)
            .unwrap()
            .status
            .success());
        let after = history(&dir, spec);
        assert_eq!(after.outcome, Outcome::Missing, "{}", after.reason);
        // A tag reaching it puts it back in the history.
        crate::read::git::run(&["tag", "kept", &old], &dir).unwrap();
        let tagged = history(&dir, serde_json::json!({ "project": "p", "rev": old }));
        assert_eq!(tagged.outcome, Outcome::Found);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_subject_search_reads_the_whole_history_and_answers_again_only_when_it_moves() {
        let dir = history_repo("search");
        let spec = serde_json::json!({ "project": "p", "matches": "commit number 0" });
        let first = history(&dir, spec.clone());
        assert!(first
            .reply
            .as_deref()
            .unwrap_or_default()
            .contains("commit number 0"));
        assert_eq!(
            history(&dir, spec.clone()),
            first,
            "the same refs, the same answer"
        );
        crate::read::git::run(
            &[
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "commit number 0 again",
            ],
            &dir,
        )
        .unwrap();
        let moved = history(&dir, spec);
        assert!(
            moved.reply.as_deref().unwrap_or_default().contains("again"),
            "a new commit is read"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
