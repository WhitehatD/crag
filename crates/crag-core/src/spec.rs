//! What a check asks, and how it addresses the thing it asks about.
//!
//! The kinds split on ONE axis: how the answer is got. Readable surfaces are an
//! OPEN list (file, config, git, port, http today; a queue or a bucket tomorrow,
//! each a new reader adding reach and never a rule). The closed part is one
//! kind, `judged`: what crag never does — run a command, decide a judgment —
//! the agent does and reports, and that part does not grow.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    // Readable — crag opens it and looks. Asking is not executing.
    /// A file or directory exists. The most common claim an instruction file
    /// makes — "the entry is `bin/x.js`", "adapters live in `src/adapters/`".
    Path,
    FileContains,
    ConfigKey,
    Port,
    Http,
    GitHistory,
    /// A rule about what the agent did — answered by the engine from the tool
    /// log a session left behind, never from the world. See [`crate::read::tool_log`].
    Session,
    /// Answered by the agent through `report`, never read by crag. The spec
    /// may name a `command` the agent runs to get its answer; with or without
    /// one the handling is the same. crag keeps what came back and diffs it
    /// like any other reply.
    Judged,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Path => "path",
            Kind::FileContains => "file_contains",
            Kind::ConfigKey => "config_key",
            Kind::Port => "port",
            Kind::Http => "http",
            Kind::GitHistory => "git_history",
            Kind::Session => "session",
            Kind::Judged => "judged",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "path" => Kind::Path,
            "file_contains" => Kind::FileContains,
            "config_key" => Kind::ConfigKey,
            "port" => Kind::Port,
            "http" => Kind::Http,
            "git_history" => Kind::GitHistory,
            "session" => Kind::Session,
            "judged" => Kind::Judged,
            // The kind `judged` replaced: a judged check whose spec names the
            // `command` to run. Read for one release so a client or a row that
            // still says it is understood; migration v12 rewrote the rows.
            "command_output" => Kind::Judged,
            _ => return None,
        })
    }

    /// Whether crag can obtain this kind's answer itself. `false` means the
    /// answer is the agent's to supply — crag stores the question and waits,
    /// it does not degrade to guessing. `session` is readable: the engine
    /// answers it from the tool log, deterministically, with no model.
    pub fn is_readable(self) -> bool {
        !matches!(self, Kind::Judged)
    }

    /// Whether this kind reads this device and nothing else, whatever its
    /// spec says: a file, a config document, the repository's history.
    /// `port` and `http` are not here — where they read depends on the host
    /// the spec names, which is [`is_local_read`]'s question.
    fn reads_this_device(self) -> bool {
        matches!(
            self,
            Kind::Path | Kind::FileContains | Kind::ConfigKey | Kind::GitHistory
        )
    }

    /// Whether this kind addresses one file-system path through `spec.path` —
    /// the kinds a relative path is stamped with a project for, fingerprinted
    /// by that path, and selected by the git trigger when that path moves.
    pub fn reads_a_path(self) -> bool {
        matches!(self, Kind::Path | Kind::FileContains | Kind::ConfigKey)
    }

    /// Whether this kind's reader can be asked about a past commit — THE-LOOP
    /// §2's "can read the past" column, and the gate on corroboration.
    pub fn reads_the_past(self) -> bool {
        matches!(self, Kind::Path | Kind::FileContains | Kind::ConfigKey)
    }

    /// Whether this kind opens a socket — `port` and `http`. Which side of
    /// the local/remote split the read falls on is then the host's to say.
    fn opens_a_socket(self) -> bool {
        matches!(self, Kind::Port | Kind::Http)
    }

    /// Whether a vantage OUTSIDE this device could ever answer this kind.
    ///
    /// This is the whole client/cloud boundary and it is a capability fact, not
    /// a policy: a server has no vantage on your filesystem, your git history,
    /// or a port on your loopback. Only a public URL is askable from
    /// elsewhere. The privacy line and the capability line are the same line.
    pub fn is_remotely_askable(self) -> bool {
        matches!(self, Kind::Http)
    }
}

/// Whether a claim says the thing IS there, or says it must NOT be.
///
/// A prohibition — "never create `pages/api/`", "no `console.log` in committed
/// code" — is a check that goes red when the thing APPEARS, and without this
/// it cannot be written down at all: the reader would find the forbidden
/// directory, report that it is unchanged since last time, and crag would call
/// that the promise being kept.
///
/// `Present` is the default because the overwhelming majority of claims assert
/// that something exists. A spec that omits the field is asking `present`,
/// which is a stated default rather than a guess — the same reason an
/// unrecognised match mode never becomes a regex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    Present,
    Absent,
}

impl Expect {
    pub fn as_str(self) -> &'static str {
        match self {
            Expect::Present => "present",
            Expect::Absent => "absent",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "absent" => Expect::Absent,
            _ => Expect::Present,
        }
    }
}

/// How a `file_contains` pattern is matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchMode {
    Substring,
    Regex,
}

impl MatchMode {
    pub fn parse(s: &str) -> Self {
        match s {
            "regex" => MatchMode::Regex,
            // Substring is the default and the fallback: an unrecognised mode
            // must not become a regex, which would change what the question
            // means.
            _ => MatchMode::Substring,
        }
    }
}

/// How `git_history` addresses the repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitMode {
    /// `git log` — the matching lines have no stable position to report.
    Log,
    /// `git show rev:path` — real file content, real line numbers.
    FileAtRev,
}

impl GitMode {
    pub fn parse(s: &str) -> Self {
        match s {
            "file_at_rev" => GitMode::FileAtRev,
            _ => GitMode::Log,
        }
    }
}

/// The typed fields of a check, as stored in `checks.spec_json`.
///
/// Kept as the raw JSON object plus typed accessors rather than a per-kind enum:
/// the stored corpus is the authority on shape, and a spec whose kind gained a
/// field must still load. An accessor that finds nothing returns `None` and the
/// reader decides what that means — this layer never invents a default that
/// would silently change the question.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Spec(pub serde_json::Value);

impl Spec {
    pub fn parse(json: &str) -> Result<Self, serde_json::Error> {
        Ok(Spec(serde_json::from_str(json)?))
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        self.0.get(key)?.as_str()
    }

    pub fn bool(&self, key: &str) -> bool {
        self.0.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
    }

    /// A trimmed string field, treating empty as absent — the corpus contains
    /// both `null` and `""` for "not set" and they mean the same thing.
    pub fn non_empty(&self, key: &str) -> Option<&str> {
        let v = self.str(key)?.trim();
        (!v.is_empty()).then_some(v)
    }

    pub fn project(&self) -> Option<&str> {
        self.non_empty("project")
    }

    pub fn match_mode(&self) -> MatchMode {
        MatchMode::parse(self.str("mode").unwrap_or("substring"))
    }

    pub fn git_mode(&self) -> GitMode {
        GitMode::parse(self.str("mode").unwrap_or("log"))
    }

    pub fn expect(&self) -> Expect {
        Expect::parse(self.str("expect").unwrap_or("present"))
    }

    /// A `file_contains` check's `glob`: the files under `path` (a directory)
    /// it searches, as a pattern relative to `path`. `None` when the check
    /// reads one file.
    pub fn glob(&self) -> Option<&str> {
        self.non_empty("glob")
    }

    /// The host a socket-opening check connects to, lower-cased: `host` for
    /// `port`, the authority's host for `http`'s `url`. `None` when the spec
    /// names none, or names a URL with no host in it.
    pub fn host(&self, kind: Kind) -> Option<String> {
        match kind {
            Kind::Port => self.non_empty("host").map(str::to_ascii_lowercase),
            Kind::Http => url_host(self.non_empty("url")?),
            _ => None,
        }
    }
}

/// Whether a check of `kind` with this `spec` can be asked at all — the shape
/// every admission path checks before anything is stored, so a malformed
/// check is refused with the field it lacks instead of reading `not_here`
/// forever. The message names the kind and the field:
/// `file_contains needs a non-empty "pattern"`.
///
/// Only the fields a reader uses are checked; any other field is left alone.
/// `reads`, which lives beside the spec and not in it, is
/// [`validate_reads`]'s.
pub fn validate(kind: Kind, spec: &Spec) -> Result<(), String> {
    let k = kind.as_str();
    let Some(obj) = spec.0.as_object() else {
        return Err(format!("{k} needs a spec that is a JSON object"));
    };
    let field = |name: &str| obj.get(name).filter(|v| !v.is_null());
    let need = |name: &str| -> Result<&str, String> {
        match field(name) {
            Some(serde_json::Value::String(s)) if !s.trim().is_empty() => Ok(s.as_str()),
            _ => Err(format!("{k} needs a non-empty \"{name}\"")),
        }
    };
    let optional_str = |name: &str| -> Result<Option<&str>, String> {
        match field(name) {
            None => Ok(None),
            Some(serde_json::Value::String(s)) => Ok(Some(s.as_str())),
            Some(_) => Err(format!("{k} \"{name}\" must be a string")),
        }
    };
    let regex_compiles = |name: &str, pattern: &str| -> Result<(), String> {
        regex::RegexBuilder::new(pattern)
            .case_insensitive(spec.bool("ignore_case"))
            .build()
            .map(|_| ())
            .map_err(|e| format!("{k} \"{name}\" is not a regex: {e}"))
    };
    let a_path = || -> Result<(), String> {
        let path = need("path")?;
        if path.chars().any(char::is_control) {
            return Err(format!("{k} \"path\" holds a control character"));
        }
        Ok(())
    };

    match kind {
        Kind::Path => a_path(),
        Kind::FileContains => {
            a_path()?;
            let pattern = need("pattern")?;
            match optional_str("mode")? {
                None | Some("substring") => {}
                Some("regex") => regex_compiles("pattern", pattern)?,
                Some(other) => {
                    return Err(format!(
                        "{k} \"mode\" must be \"substring\" or \"regex\", not {other:?}"
                    ))
                }
            }
            match optional_str("glob")? {
                Some(glob) if !glob.trim().is_empty() => crate::read::glob::Glob::new(glob)
                    .map(|_| ())
                    .map_err(|e| format!("{k} \"glob\" {e}")),
                _ => Ok(()),
            }
        }
        Kind::ConfigKey => {
            a_path()?;
            need("key").map(|_| ())
        }
        Kind::GitHistory => {
            if spec.non_empty("rev").is_none() && spec.non_empty("path").is_none() {
                return Err(format!("{k} needs a non-empty \"rev\" or \"path\""));
            }
            if let Some(matches) = optional_str("matches")? {
                regex::Regex::new(matches)
                    .map_err(|e| format!("{k} \"matches\" is not a regex: {e}"))?;
            }
            Ok(())
        }
        Kind::Port => {
            need("host")?;
            match field("port").and_then(serde_json::Value::as_u64) {
                Some(1..=65535) => Ok(()),
                _ => Err(format!(
                    "{k} needs a \"port\" that is an integer in 1..=65535"
                )),
            }
        }
        Kind::Http => {
            let url = need("url")?;
            let parsed =
                url::Url::parse(url).map_err(|e| format!("{k} \"url\" is not a URL: {e}"))?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(format!(
                    "{k} \"url\" must be http or https, not {:?}",
                    parsed.scheme()
                ));
            }
            if url_host(url).is_none() {
                return Err(format!("{k} \"url\" names no host"));
            }
            if let Some(status) = field("expect_status") {
                if status.as_u64().is_none() {
                    return Err(format!("{k} \"expect_status\" must be an integer"));
                }
            }
            optional_str("body_matches").map(|_| ())
        }
        Kind::Session => crate::read::tool_log::Rule::parse(spec)
            .map(|_| ())
            .map_err(|e| format!("session spec: {e}")),
        // What the agent answers is described by `reads`, beside the spec.
        Kind::Judged => Ok(()),
    }
}

/// Every spec field read for `kind`, beyond [`COMMON_FIELDS`]. A static list
/// beside [`validate`] rather than derived from it, because `validate` checks
/// only the fields that can make a check unanswerable; this is everything the
/// readers take — `read/mod.rs` (`timeout_s`, `repo`, `matches`), `read/file.rs`
/// and `read/glob.rs` (`ignore_case`, `glob`), `read/tool_log.rs` (the session
/// rule), `verdict.rs` (`expect_status`, `body_matches`) and the judged cadence
/// (`every_days`). The MCP tool text is tested against it, so a field a reader
/// gains without the agent being told fails a test.
pub fn fields(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Path => &["path"],
        Kind::FileContains => &["path", "pattern", "mode", "ignore_case", "glob"],
        Kind::ConfigKey => &["path", "key"],
        Kind::GitHistory => &["path", "rev", "matches", "mode", "repo"],
        Kind::Port => &["host", "port", "timeout_s"],
        Kind::Http => &["url", "expect_status", "body_matches", "timeout_s"],
        Kind::Session => &["rule", "first", "then", "call"],
        Kind::Judged => &["every_days", "command"],
    }
}

/// The spec fields read for every kind: `expect` (the claim's polarity,
/// [`Spec::expect`]) and `equals` (the reply must equal it,
/// `verdict::matches`).
pub const COMMON_FIELDS: &[&str] = &["expect", "equals"];

/// Whether a check of `kind` declares the read surface it needs. The two
/// kinds the agent answers name what they look at, because the gate that
/// decides when they are asked again has nothing else to compare; every kind
/// crag reads derives its surface from the spec and needs none.
pub fn validate_reads(kind: Kind, reads: &[String]) -> Result<(), String> {
    match kind {
        Kind::Judged if reads.iter().all(|r| r.trim().is_empty()) => {
            Err(format!("{} needs a non-empty \"reads\"", kind.as_str()))
        }
        _ => Ok(()),
    }
}

/// The host of a URL, as the fetcher will see it: parsed by the same `url`
/// crate `ureq` resolves with, so the host crag classifies and the host it
/// connects to can never be two different strings (`http://evil.com\@127.0.0.1/`
/// is `evil.com` to both). A bracketed IPv6 literal keeps its brackets.
/// `None` for a URL with no scheme or an empty host.
fn url_host(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// The port an `http` URL addresses on this device's loopback, or `None` when
/// its host is not loopback ([`is_loopback_host`]) or it does not parse. The
/// scheme's default port when the URL names none.
pub fn loopback_port(url: &str) -> Option<u16> {
    let host = url_host(url)?;
    if !is_loopback_host(&host) {
        return None;
    }
    url::Url::parse(url).ok()?.port_or_known_default()
}

/// Whether a host name is this device's loopback interface — exactly one of
/// the four spellings, never a name that merely begins with one.
/// `localhost.evil.com` and `127.0.0.1.nip.io` are someone else's machine.
pub fn is_loopback_host(host: &str) -> bool {
    matches!(
        host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1" | "[::1]"
    )
}

/// Whether reading this check costs this device alone — a filesystem access,
/// a `git` call, or a socket to its own loopback — rather than a round trip
/// to another host.
///
/// This is the split behind refresh-on-delivery: a local read refreshes on
/// EVERY delivery with no floor, no batch and no interval, because opening a
/// file or a loopback socket is not expensive and bothers nobody else. A
/// remote one is asked by the daemon's remote sweep, on its own cadence,
/// because it is, and does.
///
/// `port` and `http` are local exactly when their host is loopback
/// ([`is_loopback_host`]). A spec that names no host, or a URL with none, is
/// treated as remote: nothing is asked on every turn on a guess.
pub fn is_local_read(kind: Kind, spec: &Spec) -> bool {
    kind.reads_this_device()
        || (kind.opens_a_socket() && spec.host(kind).is_some_and(|h| is_loopback_host(&h)))
}

/// Whether reading this check crosses to another host — the other half of
/// the [`is_local_read`] split; the two together cover every kind that reads
/// the world. `session` is neither: it reads crag's own tool log and is
/// answered when its session is.
///
/// A remote read is never asked on delivery. Delivery runs on every user
/// turn, and a network read on every turn costs someone else's latency and
/// rate limit and writes into someone else's audit log; delivery sites filter
/// to `is_local_read`, and the daemon's remote sweep asks these instead.
pub fn is_remote_read(kind: Kind, spec: &Spec) -> bool {
    kind.opens_a_socket() && !is_local_read(kind, spec)
}

/// What a check reads, mechanically, in one line: its kind and the address
/// its spec names. `path src/index.ts`; `file_contains crates/x.rs "panic"`
/// (`file_contains "panic" in crates/**/*.rs` with a glob, ` (regex)` in
/// regex mode); `config_key settings.toml server.port` (` = 8786` with
/// `equals`); `git_history a41f2c9 src/x.rs`; `port 8786`; `http <url>`;
/// `session precedes Bash then Bash`, `session never Bash`; `judged` (`:
/// <command>` when it names one). A prohibition reads the same address; the
/// polarity is the claim's, not the read's.
pub fn read_of(kind: Kind, spec: &Spec) -> String {
    let field = |k: &str| spec.non_empty(k).unwrap_or_default();
    let quoted = |s: &str| format!("\"{}\"", s.replace('"', "\\\""));
    match kind {
        Kind::Path => format!("path {}", field("path")),
        Kind::FileContains => {
            let regex = if spec.match_mode() == MatchMode::Regex {
                " (regex)"
            } else {
                ""
            };
            let pattern = quoted(field("pattern"));
            match spec.glob() {
                Some(glob) => format!(
                    "file_contains {pattern} in {}/{glob}{regex}",
                    field("path").trim_end_matches('/')
                ),
                None => format!("file_contains {} {pattern}{regex}", field("path")),
            }
        }
        Kind::ConfigKey => {
            let equals = spec
                .non_empty("equals")
                .map(|e| format!(" = {e}"))
                .unwrap_or_default();
            format!("config_key {} {}{equals}", field("path"), field("key"))
        }
        Kind::GitHistory => {
            let mut out = "git_history".to_string();
            for k in ["rev", "path"] {
                if let Some(v) = spec.non_empty(k) {
                    out.push(' ');
                    out.push_str(v);
                }
            }
            out
        }
        Kind::Port => {
            let port = spec
                .0
                .get("port")
                .map(|p| p.to_string())
                .unwrap_or_default();
            match spec.host(Kind::Port) {
                Some(h) if !is_loopback_host(&h) => format!("port {h}:{port}"),
                _ => format!("port {port}"),
            }
        }
        Kind::Http => format!("http {}", field("url")),
        Kind::Session => {
            let tool = |at: &str| {
                spec.0
                    .get(at)
                    .and_then(|c| c.get("tool"))
                    .and_then(|t| t.as_str())
                    .unwrap_or("?")
                    .to_string()
            };
            match spec.str("rule").unwrap_or_default() {
                "never" => format!("session never {}", tool("call")),
                rule => format!("session {rule} {} then {}", tool("first"), tool("then")),
            }
        }
        Kind::Judged => match spec.non_empty("command") {
            Some(c) => format!("judged: {c}"),
            None => "judged".to_string(),
        },
    }
}

/// [`read_of`] as a sentence names it after "reads": a file check's address
/// without its kind word (`settings.toml server.port`,
/// `crates/x.rs "panic"`), every other kind as [`read_of`] gives it.
pub fn reads_phrase(kind: Kind, spec: &Spec) -> String {
    let full = read_of(kind, spec);
    for word in ["path ", "file_contains ", "config_key "] {
        if let Some(rest) = full.strip_prefix(word) {
            return rest.to_string();
        }
    }
    full
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_http_is_askable_from_elsewhere() {
        // The client/cloud boundary. If this ever admits another kind, a server
        // gained a vantage on someone's machine and the privacy claim is no
        // longer arithmetic.
        for kind in [
            Kind::FileContains,
            Kind::ConfigKey,
            Kind::Port,
            Kind::GitHistory,
            Kind::Judged,
        ] {
            assert!(
                !kind.is_remotely_askable(),
                "{} became remotely askable",
                kind.as_str()
            );
        }
        assert!(Kind::Http.is_remotely_askable());
    }

    #[test]
    fn crag_reads_every_kind_but_judged() {
        assert!(!Kind::Judged.is_readable());
        for kind in [
            Kind::Path,
            Kind::Session,
            Kind::FileContains,
            Kind::ConfigKey,
            Kind::Port,
            Kind::Http,
            Kind::GitHistory,
        ] {
            assert!(kind.is_readable());
        }
    }

    fn spec(v: serde_json::Value) -> Spec {
        Spec(v)
    }

    #[test]
    fn every_readable_kind_is_exactly_local_or_remote_never_both_never_neither() {
        let file = spec(serde_json::json!({ "path": "x" }));
        let far = spec(
            serde_json::json!({ "host": "example.com", "port": 443, "url": "https://example.com/" }),
        );
        let near = spec(
            serde_json::json!({ "host": "127.0.0.1", "port": 1, "url": "http://127.0.0.1:1/" }),
        );
        for (kind, s) in [
            (Kind::FileContains, &file),
            (Kind::ConfigKey, &file),
            (Kind::GitHistory, &file),
            (Kind::Port, &far),
            (Kind::Http, &far),
            (Kind::Port, &near),
            (Kind::Http, &near),
        ] {
            assert_ne!(
                is_local_read(kind, s),
                is_remote_read(kind, s),
                "{} must be exactly one of local or remote",
                kind.as_str()
            );
        }
        // The kind crag cannot read at all belongs to neither split.
        assert!(!is_remote_read(Kind::Judged, &file));
        assert!(!is_local_read(Kind::Judged, &near));
    }

    #[test]
    fn session_is_answered_by_the_engine_from_its_own_log_and_nothing_else() {
        // Readable — the engine answers it, so it is never grouped as judged —
        // yet neither a filesystem nor a network read: delivery must not ask
        // it, the git trigger must not select it, and corroboration has no
        // past to read it at.
        let k = Kind::Session;
        let s = spec(serde_json::json!({ "rule": "never", "call": { "tool": "Bash" } }));
        assert!(k.is_readable());
        assert!(!is_local_read(k, &s));
        assert!(!is_remote_read(k, &s));
        assert!(!k.reads_a_path());
        assert!(!k.reads_the_past());
        assert!(!k.is_remotely_askable());
    }

    #[test]
    fn a_file_read_is_local_whatever_its_spec_says() {
        let s = spec(serde_json::json!({ "path": "x", "host": "example.com" }));
        for kind in [
            Kind::Path,
            Kind::FileContains,
            Kind::ConfigKey,
            Kind::GitHistory,
        ] {
            assert!(is_local_read(kind, &s), "{} is a local read", kind.as_str());
            assert!(!is_remote_read(kind, &s));
        }
    }

    #[test]
    fn a_socket_to_loopback_is_a_local_read_and_any_other_host_is_remote() {
        // THE-LOOP calls a loopback socket a local read: the split looks at
        // the host, not the kind alone.
        for host in ["127.0.0.1", "localhost", "LOCALHOST", "::1", "[::1]"] {
            let p = spec(serde_json::json!({ "host": host, "port": 1 }));
            assert!(is_local_read(Kind::Port, &p), "port {host}");
            assert!(!is_remote_read(Kind::Port, &p), "port {host}");
            // In a URL an IPv6 literal is only ever written bracketed.
            let authority = if host == "::1" { "[::1]" } else { host };
            let h = spec(serde_json::json!({ "url": format!("http://{authority}:1/health") }));
            assert!(is_local_read(Kind::Http, &h), "http {host}");
            assert!(!is_remote_read(Kind::Http, &h), "http {host}");
        }
        for host in [
            "example.com",
            "10.0.0.1",
            "0.0.0.0",
            "127.0.0.2",
            "localhost.evil.com",
            "127.0.0.1.nip.io",
            "evil.localhost",
        ] {
            let p = spec(serde_json::json!({ "host": host, "port": 1 }));
            assert!(is_remote_read(Kind::Port, &p), "port {host}");
            assert!(!is_local_read(Kind::Port, &p), "port {host}");
            let h = spec(serde_json::json!({ "url": format!("https://{host}/") }));
            assert!(is_remote_read(Kind::Http, &h), "http {host}");
            assert!(!is_local_read(Kind::Http, &h), "http {host}");
        }
    }

    #[test]
    fn a_url_host_is_read_by_the_grammar_not_by_substring() {
        let host = |u: &str| url_host(u);
        assert_eq!(
            host("http://localhost:8786/health").as_deref(),
            Some("localhost")
        );
        assert_eq!(host("http://127.0.0.1/").as_deref(), Some("127.0.0.1"));
        assert_eq!(host("http://[::1]:8786/x").as_deref(), Some("[::1]"));
        assert_eq!(host("http://[::1]/x").as_deref(), Some("[::1]"));
        assert_eq!(
            host("http://user:pw@localhost/x").as_deref(),
            Some("localhost")
        );
        assert_eq!(host("HTTP://LocalHost?x=1").as_deref(), Some("localhost"));
        assert_eq!(host("http://localhost#frag").as_deref(), Some("localhost"));
        // The evil ones: loopback as a prefix, a suffix, or a path.
        assert_eq!(
            host("http://localhost.evil.com/").as_deref(),
            Some("localhost.evil.com")
        );
        assert_eq!(
            host("http://127.0.0.1.nip.io/").as_deref(),
            Some("127.0.0.1.nip.io")
        );
        assert_eq!(
            host("http://evil.com/127.0.0.1").as_deref(),
            Some("evil.com")
        );
        assert_eq!(
            host("http://evil.com/?r=http://localhost").as_deref(),
            Some("evil.com")
        );
        assert_eq!(
            host("http://evil.com@localhost/").as_deref(),
            Some("localhost")
        );
        assert_eq!(
            host("http://localhost@evil.com/").as_deref(),
            Some("evil.com")
        );
        // A backslash ends the authority in an http URL, as the fetcher reads
        // it; a hand-rolled scan that stopped only at `/ ? #` called this
        // loopback.
        assert_eq!(
            host(r"http://evil.com\@127.0.0.1/").as_deref(),
            Some("evil.com")
        );
        assert_eq!(
            host("http://127.0.0.1:80@evil.com:81/").as_deref(),
            Some("evil.com")
        );
        // No scheme, no host: nothing to classify, and the read stays remote.
        assert_eq!(host("localhost:8786"), None);
        // `http:///path` has an empty authority, which the WHATWG grammar
        // repairs to host `path`; a scheme the fetcher never sends has no host.
        assert_eq!(host("file:///etc/hosts"), None);
        assert_eq!(host("ftp://127.0.0.1/"), None);
        let bare = spec(serde_json::json!({ "url": "localhost:8786/health" }));
        assert!(is_remote_read(Kind::Http, &bare));
        let none = spec(serde_json::json!({ "port": 1 }));
        assert!(is_remote_read(Kind::Port, &none));
    }

    #[test]
    fn exactly_four_spellings_name_loopback() {
        for h in ["127.0.0.1", "localhost", "::1", "[::1]", "Localhost"] {
            assert!(is_loopback_host(h), "{h}");
        }
        for h in [
            "",
            "127.0.0.2",
            "127.1",
            "0.0.0.0",
            "localhost.evil.com",
            "127.0.0.1.nip.io",
            "::2",
            "[::1",
        ] {
            assert!(!is_loopback_host(h), "{h}");
        }
    }

    #[test]
    fn kind_names_round_trip() {
        for kind in [
            Kind::FileContains,
            Kind::ConfigKey,
            Kind::Port,
            Kind::Http,
            Kind::GitHistory,
            Kind::Session,
            Kind::Judged,
        ] {
            assert_eq!(Kind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(Kind::parse("nonsense"), None);
    }

    #[test]
    fn command_output_is_read_as_judged() {
        // One agent-answered kind: the old name parses to it, and the name it
        // writes back is `judged`.
        assert_eq!(Kind::parse("command_output"), Some(Kind::Judged));
        assert_eq!(Kind::Judged.as_str(), "judged");
    }

    #[test]
    fn an_unrecognised_match_mode_never_becomes_a_regex() {
        // Silently upgrading to regex would change what the question means and
        // could match far more than the author intended.
        assert_eq!(MatchMode::parse("wat"), MatchMode::Substring);
        assert_eq!(MatchMode::parse("regex"), MatchMode::Regex);
    }

    #[test]
    fn a_spec_with_no_expect_asks_present() {
        // The overwhelming majority of claims assert something exists. Silence
        // on this field is a stated default, not a guess about a prohibition
        // nobody wrote.
        let spec = Spec::parse(r#"{"path": "a.rs"}"#).unwrap();
        assert_eq!(spec.expect(), Expect::Present);
    }

    #[test]
    fn only_the_word_absent_asks_absent() {
        assert_eq!(
            Spec::parse(r#"{"expect": "absent"}"#).unwrap().expect(),
            Expect::Absent
        );
        assert_eq!(
            Spec::parse(r#"{"expect": "gone"}"#).unwrap().expect(),
            Expect::Present,
            "an unrecognised value is not entitled to invert the claim's polarity"
        );
    }

    #[test]
    fn every_kind_admits_a_well_formed_spec() {
        for (kind, s) in [
            (Kind::Path, serde_json::json!({ "path": "src/" })),
            (
                Kind::FileContains,
                serde_json::json!({ "path": "a.rs", "pattern": "fn main" }),
            ),
            (
                Kind::FileContains,
                serde_json::json!({ "path": "a.rs", "pattern": "fn \\w+", "mode": "regex" }),
            ),
            (
                Kind::FileContains,
                serde_json::json!({ "path": "crates", "pattern": "x", "glob": "**/*.rs" }),
            ),
            (
                Kind::ConfigKey,
                serde_json::json!({ "path": "package.json", "key": "type" }),
            ),
            (Kind::GitHistory, serde_json::json!({ "rev": "HEAD" })),
            (Kind::GitHistory, serde_json::json!({ "path": "src/a.rs" })),
            (
                Kind::Port,
                serde_json::json!({ "host": "127.0.0.1", "port": 8786 }),
            ),
            (
                Kind::Http,
                serde_json::json!({ "url": "https://example.com/health",
                                    "expect_status": 200, "body_matches": "ok" }),
            ),
            (
                Kind::Session,
                serde_json::json!({ "rule": "never", "call": { "tool": "Bash" } }),
            ),
            (Kind::Judged, serde_json::json!({})),
            (Kind::Judged, serde_json::json!({ "command": "cargo test" })),
        ] {
            assert_eq!(validate(kind, &Spec(s.clone())), Ok(()), "{kind:?} {s}");
        }
        assert_eq!(validate_reads(Kind::Judged, &["src/".into()]), Ok(()));
        assert_eq!(validate_reads(Kind::Path, &[]), Ok(()));
    }

    #[test]
    fn a_malformed_spec_is_refused_with_its_kind_and_field_named() {
        for (kind, s, want) in [
            (
                Kind::Path,
                serde_json::json!({}),
                "path needs a non-empty \"path\"",
            ),
            (
                Kind::Path,
                serde_json::json!({ "path": "   " }),
                "path needs a non-empty \"path\"",
            ),
            (
                Kind::Path,
                serde_json::json!({ "path": 3 }),
                "path needs a non-empty \"path\"",
            ),
            (
                Kind::FileContains,
                serde_json::json!({ "path": "a.rs" }),
                "file_contains needs a non-empty \"pattern\"",
            ),
            (
                Kind::FileContains,
                serde_json::json!({ "pattern": "x" }),
                "file_contains needs a non-empty \"path\"",
            ),
            (
                Kind::FileContains,
                serde_json::json!({ "path": "a.rs", "pattern": "[unclosed", "mode": "regex" }),
                "file_contains \"pattern\" is not a regex",
            ),
            (
                Kind::FileContains,
                serde_json::json!({ "path": "a.rs", "pattern": "x", "mode": "glob" }),
                "file_contains \"mode\" must be \"substring\" or \"regex\"",
            ),
            (
                Kind::FileContains,
                serde_json::json!({ "path": "crates", "pattern": "x", "glob": 7 }),
                "file_contains \"glob\" must be a string",
            ),
            (
                Kind::FileContains,
                serde_json::json!({ "path": "crates", "pattern": "x", "glob": "../*.rs" }),
                "file_contains \"glob\" must stay under \"path\"",
            ),
            (
                Kind::FileContains,
                serde_json::json!({ "path": "crates", "pattern": "x", "glob": "[ab" }),
                "file_contains \"glob\" has an unclosed [",
            ),
            (
                Kind::ConfigKey,
                serde_json::json!({ "path": "package.json" }),
                "config_key needs a non-empty \"key\"",
            ),
            (
                Kind::GitHistory,
                serde_json::json!({ "matches": "fix" }),
                "git_history needs a non-empty \"rev\" or \"path\"",
            ),
            (
                Kind::GitHistory,
                serde_json::json!({ "rev": "HEAD", "matches": "(" }),
                "git_history \"matches\" is not a regex",
            ),
            (
                Kind::Port,
                serde_json::json!({ "port": 22 }),
                "port needs a non-empty \"host\"",
            ),
            (
                Kind::Port,
                serde_json::json!({ "host": "h", "port": 0 }),
                "port needs a \"port\" that is an integer in 1..=65535",
            ),
            (
                Kind::Port,
                serde_json::json!({ "host": "h", "port": 70000 }),
                "port needs a \"port\" that is an integer in 1..=65535",
            ),
            (
                Kind::Port,
                serde_json::json!({ "host": "h", "port": "22" }),
                "port needs a \"port\" that is an integer in 1..=65535",
            ),
            (
                Kind::Http,
                serde_json::json!({}),
                "http needs a non-empty \"url\"",
            ),
            (
                Kind::Http,
                serde_json::json!({ "url": "not a url" }),
                "http \"url\" is not a URL",
            ),
            (
                Kind::Http,
                serde_json::json!({ "url": "ftp://example.com/" }),
                "http \"url\" must be http or https",
            ),
            (
                Kind::Http,
                serde_json::json!({ "url": "https://example.com/", "expect_status": "200" }),
                "http \"expect_status\" must be an integer",
            ),
            (
                Kind::Http,
                serde_json::json!({ "url": "https://example.com/", "body_matches": true }),
                "http \"body_matches\" must be a string",
            ),
            (
                Kind::Session,
                serde_json::json!({ "rule": "never" }),
                "session spec: `call` must be an object",
            ),
            (
                Kind::Judged,
                serde_json::json!("a string"),
                "judged needs a spec that is a JSON object",
            ),
        ] {
            let Err(err) = validate(kind, &Spec(s.clone())) else {
                panic!("{kind:?} {s} was admitted");
            };
            assert!(err.starts_with(want), "{kind:?} {s}: {err}");
        }
        for kind in [Kind::Judged] {
            for reads in [vec![], vec!["  ".to_string()]] {
                assert_eq!(
                    validate_reads(kind, &reads),
                    Err(format!("{} needs a non-empty \"reads\"", kind.as_str()))
                );
            }
        }
    }

    #[test]
    fn empty_and_null_both_read_as_absent() {
        let spec = Spec::parse(r#"{"project": "  ", "repo": null, "path": "a.rs"}"#).unwrap();
        assert_eq!(spec.project(), None);
        assert_eq!(spec.non_empty("repo"), None);
        assert_eq!(spec.non_empty("path"), Some("a.rs"));
    }

    #[test]
    fn what_a_check_reads_is_one_line_per_kind() {
        let r = |kind, v: serde_json::Value| read_of(kind, &Spec(v));
        assert_eq!(
            r(Kind::Path, serde_json::json!({"path": "src/index.ts"})),
            "path src/index.ts"
        );
        assert_eq!(
            r(
                Kind::FileContains,
                serde_json::json!({"path": "crates/crag/src/hook.rs", "pattern": "panic"})
            ),
            "file_contains crates/crag/src/hook.rs \"panic\""
        );
        assert_eq!(
            r(
                Kind::FileContains,
                serde_json::json!({"path": "crates/", "pattern": "panic", "glob": "**/*.rs"})
            ),
            "file_contains \"panic\" in crates/**/*.rs"
        );
        assert_eq!(
            r(
                Kind::FileContains,
                serde_json::json!({"path": "a.rs", "pattern": "fn x+", "mode": "regex"})
            ),
            "file_contains a.rs \"fn x+\" (regex)"
        );
        assert_eq!(
            r(
                Kind::ConfigKey,
                serde_json::json!({"path": "settings.toml", "key": "server.port"})
            ),
            "config_key settings.toml server.port"
        );
        assert_eq!(
            r(
                Kind::ConfigKey,
                serde_json::json!({"path": "settings.toml", "key": "server.port", "equals": "8786"})
            ),
            "config_key settings.toml server.port = 8786"
        );
        assert_eq!(
            r(Kind::GitHistory, serde_json::json!({"rev": "a41f2c9"})),
            "git_history a41f2c9"
        );
        assert_eq!(
            r(
                Kind::GitHistory,
                serde_json::json!({"rev": "a41f2c9", "path": "src/x.rs"})
            ),
            "git_history a41f2c9 src/x.rs"
        );
        assert_eq!(
            r(
                Kind::Port,
                serde_json::json!({"host": "127.0.0.1", "port": 8786})
            ),
            "port 8786"
        );
        assert_eq!(
            r(
                Kind::Port,
                serde_json::json!({"host": "example.com", "port": 443})
            ),
            "port example.com:443"
        );
        assert_eq!(
            r(
                Kind::Http,
                serde_json::json!({"url": "http://127.0.0.1:8786/health"})
            ),
            "http http://127.0.0.1:8786/health"
        );
        assert_eq!(
            r(
                Kind::Session,
                serde_json::json!({"rule": "precedes", "first": {"tool": "Bash"}, "then": {"tool": "Edit"}})
            ),
            "session precedes Bash then Edit"
        );
        assert_eq!(
            r(
                Kind::Session,
                serde_json::json!({"rule": "never", "call": {"tool": "Bash"}})
            ),
            "session never Bash"
        );
        assert_eq!(r(Kind::Judged, serde_json::json!({})), "judged");
        assert_eq!(
            r(Kind::Judged, serde_json::json!({"command": "cargo test"})),
            "judged: cargo test"
        );
    }

    #[test]
    fn a_file_checks_reads_phrase_drops_its_kind_word() {
        let s = Spec(serde_json::json!({"path": "settings.toml", "key": "server.port"}));
        assert_eq!(
            reads_phrase(Kind::ConfigKey, &s),
            "settings.toml server.port"
        );
        let p = Spec(serde_json::json!({"host": "127.0.0.1", "port": 8786}));
        assert_eq!(reads_phrase(Kind::Port, &p), "port 8786");
    }
}
