//! What a check asks, and how it addresses the thing it asks about.
//!
//! The kinds split on ONE axis: how the answer is got. Readable surfaces are an
//! OPEN list (file, config, git, port, http today; a queue or a bucket tomorrow,
//! each a new reader adding reach and never a rule). The closed part is the two
//! things crag never does — run a command, decide a judgment — and that part
//! does not grow.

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
    /// log a session left behind, never from the world. See [`crate::session`].
    Session,
    // Answered by the agent. crag keeps what came back and diffs it like any
    // other reply; its handling NEVER depends on which of the three produced it.
    CommandOutput,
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
            Kind::CommandOutput => "command_output",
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
            "command_output" => Kind::CommandOutput,
            "judged" => Kind::Judged,
            _ => return None,
        })
    }

    /// Whether crag can obtain this kind's answer itself. `false` means the
    /// answer is the agent's to supply — crag stores the question and waits,
    /// it does not degrade to guessing. `session` is readable: the engine
    /// answers it from the tool log, deterministically, with no model.
    pub fn is_readable(self) -> bool {
        !matches!(self, Kind::CommandOutput | Kind::Judged)
    }

    /// Whether reading this costs a filesystem access rather than a network
    /// round trip.
    ///
    /// This is the split behind refresh-on-delivery: a local read refreshes on
    /// EVERY delivery with no floor, no batch and no interval, because opening
    /// a file is not expensive. A remote one refreshes on its own published
    /// cadence — session start and an explicit recall — because it is.
    pub fn is_local_read(self) -> bool {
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
    /// §4's "can read the past" column, and the gate on corroboration.
    pub fn reads_the_past(self) -> bool {
        matches!(self, Kind::Path | Kind::FileContains | Kind::ConfigKey)
    }

    /// Whether reading this crosses to another host — the other half of the
    /// `is_local_read` split, and the two together cover every readable kind
    /// that reads the world. `session` is neither: it reads crag's own tool
    /// log, and is answered at session start rather than on delivery. Never a
    /// check crag cannot ask at all (`command_output`/`judged`).
    ///
    /// THE-LOOP §5 says this kind should refresh on its own published
    /// cadence — a genuinely explicit ask, session start, never an
    /// unattended per-turn one — rather than on every delivery, because a
    /// network read costs someone else's latency and rate limit and writes
    /// noise into someone else's audit log. That cadence is NOT implemented
    /// anywhere yet: every DELIVERY site (`deliver_checks`,
    /// `deliver_checks_locked` — session-start reconcile and recall) filters
    /// to `is_local_read` alone. The two exceptions are not delivery: `crag
    /// refresh` is a manual command that asks any readable kind on request,
    /// and `/reconcile` applies no kind filter at all but is unreachable for
    /// a remote check in practice — it selects by git-diff path
    /// intersection, and a port/http check's `reads` name a host, not a
    /// path. This predicate exists so the split has a name, not because a
    /// delivery site reads it. An attempt to wire it into the harness prompt
    /// hook's automatic recall was reverted after verification measured 60
    /// outbound requests for 60 delivered turns against the real corpus,
    /// including live SSH probes.
    pub fn is_remote_read(self) -> bool {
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
            Kind::CommandOutput,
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
    fn crag_reads_five_kinds_and_never_the_other_two() {
        assert!(!Kind::CommandOutput.is_readable());
        assert!(!Kind::Judged.is_readable());
        for kind in [
            Kind::FileContains,
            Kind::ConfigKey,
            Kind::Port,
            Kind::Http,
            Kind::GitHistory,
        ] {
            assert!(kind.is_readable());
        }
    }

    #[test]
    fn every_readable_kind_is_exactly_local_or_remote_never_both_never_neither() {
        for kind in [
            Kind::FileContains,
            Kind::ConfigKey,
            Kind::GitHistory,
            Kind::Port,
            Kind::Http,
        ] {
            assert_ne!(
                kind.is_local_read(),
                kind.is_remote_read(),
                "{} must be exactly one of local or remote",
                kind.as_str()
            );
        }
        // The two kinds crag cannot read at all belong to neither split.
        assert!(!Kind::CommandOutput.is_remote_read());
        assert!(!Kind::Judged.is_remote_read());
    }

    #[test]
    fn session_is_answered_by_the_engine_from_its_own_log_and_nothing_else() {
        // Readable — the engine answers it, so it is never grouped as judged —
        // yet neither a filesystem nor a network read: delivery must not ask
        // it, the git trigger must not select it, and corroboration has no
        // past to read it at.
        let k = Kind::Session;
        assert!(k.is_readable());
        assert!(!k.is_local_read());
        assert!(!k.is_remote_read());
        assert!(!k.reads_a_path());
        assert!(!k.reads_the_past());
        assert!(!k.is_remotely_askable());
    }

    #[test]
    fn remote_read_is_exactly_port_and_http() {
        assert!(Kind::Port.is_remote_read());
        assert!(Kind::Http.is_remote_read());
        for kind in [Kind::FileContains, Kind::ConfigKey, Kind::GitHistory] {
            assert!(!kind.is_remote_read(), "{} is a local read", kind.as_str());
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
            Kind::CommandOutput,
            Kind::Judged,
        ] {
            assert_eq!(Kind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(Kind::parse("nonsense"), None);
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
    fn empty_and_null_both_read_as_absent() {
        let spec = Spec::parse(r#"{"project": "  ", "repo": null, "path": "a.rs"}"#).unwrap();
        assert_eq!(spec.project(), None);
        assert_eq!(spec.non_empty("repo"), None);
        assert_eq!(spec.non_empty("path"), Some("a.rs"));
    }
}
