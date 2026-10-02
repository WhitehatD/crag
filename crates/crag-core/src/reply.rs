//! What one attempted read produced, and what "the same reply" means.
//!
//! A check never proves or refutes anything. It reads the world, records the
//! reply verbatim, and the next ask is compared against it. Everything in this
//! module is that comparison and nothing more.

pub use crate::verdict::{matches, verdict, Verdict};

/// The three outcomes of one reading (THE-LOOP §3). Not a verdict: this says
/// whether the attempt got an answer, never whether the answer is good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The read happened and something came back. An empty reply is still a
    /// reply — the thing was opened and said nothing matching.
    Found,
    /// Positive evidence of absence: the binding was reachable, the target is
    /// not there.
    Missing,
    /// No vantage. The repo is not on this device, the port refused, the
    /// reader faulted. A repo you do not have can never make a claim false
    /// here.
    Unreachable,
}

impl Outcome {
    /// `check_results.outcome` as stored: `found`, `missing`, `unreachable`.
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Found => "found",
            Outcome::Missing => "missing",
            Outcome::Unreachable => "unreachable",
        }
    }

    /// Reads the stored words, and for one release the uppercase ones
    /// migration v9 (`vocabulary`) rewrites — `REPLY`, `ABSENT`,
    /// `UNREACHABLE` — so a row an older engine writes into a migrated
    /// ledger still parses.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "found" | "REPLY" => Some(Outcome::Found),
            "missing" | "ABSENT" => Some(Outcome::Missing),
            "unreachable" | "UNREACHABLE" => Some(Outcome::Unreachable),
            _ => None,
        }
    }
}

/// Where the reply's content was found — proof of place, carried beside proof
/// of content and never folded into it. A line number moving because something
/// was edited above it is not the fact changing, so this is never compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Location {
    pub line: usize,
}

/// One attempted read of one check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    pub outcome: Outcome,
    /// `None` for `missing`/`unreachable` — there is nothing to store. For
    /// `found` it is the verbatim (scrubbed, capped) text that came back.
    pub reply: Option<String>,
    /// The exact read that was attempted.
    pub receipt: String,
    /// Machine-readable why, especially for `missing`/`unreachable`.
    pub reason: String,
    pub duration_ms: u64,
    /// Reader-fault detail (timeout, OS refusal, bad pattern).
    pub error: Option<String>,
    /// `None` for readers with no location concept (config_key, port, http)
    /// and for git_history's log mode, whose matches have no stable position
    /// at all to report.
    pub locations: Option<Vec<Location>>,
    /// The agent's conclusion beside its answer, for the kinds it answers:
    /// `Some(true)` "what I found satisfies the spec", `Some(false)` "it does
    /// not", `None` when it stated none. Always `None` for a reading crag took.
    pub holds: Option<bool>,
    /// Set only on an `unreachable` reading whose reader found where to look
    /// and could not read what is there as this kind: a directory handed to
    /// a file reader, a pattern that does not compile, a config format crag
    /// does not parse, a URL the client refuses before connecting. The CHECK
    /// is wrong, not this device's view — a root that does not resolve here,
    /// git or the network missing, a permission refused all leave it unset.
    /// Read at birth only, where such a check is refused instead of admitted.
    pub malformed: bool,
    /// Where the target went, for a failing `path`, `file_contains` or
    /// `config_key` reading ([`crate::read::whereabouts`]); stored on the
    /// result row beside it. `None` for every other reading.
    pub whereabouts: Option<crate::read::whereabouts::Whereabouts>,
}

impl CheckResult {
    pub fn found(reply: String, receipt: String, locations: Option<Vec<Location>>) -> Self {
        Self {
            outcome: Outcome::Found,
            reply: Some(reply),
            receipt,
            reason: String::new(),
            duration_ms: 0,
            error: None,
            locations,
            holds: None,
            malformed: false,
            whereabouts: None,
        }
    }

    pub fn missing(receipt: String, reason: &str) -> Self {
        Self {
            outcome: Outcome::Missing,
            reply: None,
            receipt,
            reason: reason.to_string(),
            duration_ms: 0,
            error: None,
            locations: None,
            holds: None,
            malformed: false,
            whereabouts: None,
        }
    }

    pub fn unreachable(receipt: String, reason: &str) -> Self {
        Self {
            outcome: Outcome::Unreachable,
            reply: None,
            receipt,
            reason: reason.to_string(),
            duration_ms: 0,
            error: None,
            locations: None,
            holds: None,
            malformed: false,
            whereabouts: None,
        }
    }

    /// An `unreachable` reading of a check that cannot be read as its kind
    /// where it points — see [`CheckResult::malformed`].
    pub fn malformed(receipt: String, reason: &str) -> Self {
        Self {
            malformed: true,
            ..Self::unreachable(receipt, reason)
        }
    }

    pub fn with_error(mut self, error: impl Into<String>) -> Self {
        self.error = Some(error.into());
        self
    }

    pub fn with_holds(mut self, holds: Option<bool>) -> Self {
        self.holds = holds;
        self
    }

    /// One line saying what was read and what came back — the evidence shown
    /// beside a check that did not hold:
    /// `not found in src/a.rs: "fn x"`, `src/a.rs does not exist`,
    /// `could not read here — port 10.0.0.1:22: refused`.
    pub fn gist(&self, kind: crate::spec::Kind, spec: &crate::spec::Spec) -> String {
        use crate::spec::Kind;
        let path = crate::read::file::spec_path(spec).filter(|_| kind.reads_a_path());
        let first_line = |r: &str| -> String {
            let line = r.lines().next().unwrap_or_default();
            let mut cut: String = line.chars().take(120).collect();
            if cut.len() < line.len() {
                cut.push('…');
            }
            cut
        };
        match (self.outcome, path) {
            (Outcome::Unreachable, _) => {
                format!("could not read here — {}: {}", self.receipt, self.reason)
            }
            (Outcome::Missing, Some(path)) if kind != Kind::ConfigKey => {
                format!("{path} does not exist")
            }
            (Outcome::Missing, Some(path)) => format!(
                "{}: {} in {path}",
                spec.str("key").unwrap_or_default(),
                self.reason
            ),
            (Outcome::Missing, None) => format!("{}: {}", self.receipt, self.reason),
            (Outcome::Found, Some(path)) if kind == Kind::FileContains => {
                match self
                    .reply
                    .as_deref()
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                {
                    None => format!(
                        "not found in {path}: \"{}\"",
                        spec.str("pattern").unwrap_or_default()
                    ),
                    Some(r) => format!("found in {path}: {}", first_line(r)),
                }
            }
            (Outcome::Found, _) => match self.reply.as_deref().map(str::trim) {
                Some(r) if !r.is_empty() => format!("{} returned: {}", self.receipt, first_line(r)),
                _ => format!("{} returned nothing", self.receipt),
            },
        }
    }
}

/// How one reading compares with the reading before it in the same lane —
/// THE-LOOP §3. Not a verdict: a reworded line that still matches is
/// `changed` and still holds.
///
/// Stored beside each result as what that one reading was; nothing stores a
/// current state. A check with no reading yet has no state at all (`None`),
/// never a fourth value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Nothing earlier to compare against: the lane's first reading, or the
    /// first `found` after a `missing` or `unreachable` one — comparing
    /// across that gap would assert a continuity nobody observed.
    First,
    /// The same outcome, and for `found` the same reply in canonical form.
    Same,
    /// A different outcome, or for `found` a different reply.
    Changed,
}

impl State {
    /// `check_results.state` as stored: `first`, `same`, `changed`.
    pub fn as_str(self) -> &'static str {
        match self {
            State::First => "first",
            State::Same => "same",
            State::Changed => "changed",
        }
    }

    /// Reads the stored words, and for one release the ones migration v9
    /// (`vocabulary`) rewrites: `first_look` and `baseline` are `first`,
    /// `different` is `changed`. `gone`, `not_here` and `unanswered` were
    /// outcomes or the absence of a row, never a comparison; they parse as
    /// `None`, which every reader treats as "no drift known".
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "first" | "first_look" | "baseline" => State::First,
            "same" => State::Same,
            "changed" | "different" => State::Changed,
            _ => return None,
        })
    }
}

/// What counts as the same reply (THE-LOOP §3's `same`) — the canonical form, fixed, published
/// and NOT extensible. Exactly two rules and nothing else, ever, and never per
/// check:
///
///   1. line endings: CRLF and CR become LF
///   2. at most one trailing newline at the very end
///
/// Raw bytes are what get stored and what get shown in a diff; this exists only
/// for the same/different comparison in [`derive_state`].
pub fn canonical(text: Option<&str>) -> String {
    let Some(text) = text else {
        return String::new();
    };
    if text.is_empty() {
        return String::new();
    }
    let t = text.replace("\r\n", "\n").replace('\r', "\n");
    let stripped = t.trim_end_matches('\n');
    if stripped.len() < t.len() {
        format!("{stripped}\n")
    } else {
        stripped.to_string()
    }
}

/// The previous result in the SAME lane — outcome and reply are all that
/// same/different depends on. `holds` is the agent's stated conclusion, read
/// only by [`verdict`] for the kinds the agent answers; `None` for every
/// reading crag took and every answer that stated none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousResult {
    pub outcome: Outcome,
    pub reply: Option<String>,
    pub holds: Option<bool>,
}

/// How a reading compares with `previous`, the reading before it in the SAME
/// lane (`None` when the lane has none):
///
/// * no previous reading — `first`
/// * `found` after a `found` — `same` when the replies agree in canonical
///   form, else `changed`
/// * `found` after `missing` or `unreachable` — `first`: the epoch rule
///   (THE-LOOP §3: an epoch is the stretch between absences)
/// * `missing` or `unreachable` — `same` after the same outcome, else
///   `changed`
pub fn derive_state(
    outcome: Outcome,
    reply: Option<&str>,
    previous: Option<&PreviousResult>,
) -> State {
    let Some(previous) = previous else {
        return State::First;
    };
    match outcome {
        Outcome::Found if previous.outcome != Outcome::Found => State::First,
        Outcome::Found if canonical(reply) == canonical(previous.reply.as_deref()) => State::Same,
        Outcome::Found => State::Changed,
        _ if previous.outcome == outcome => State::Same,
        _ => State::Changed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_applies_exactly_two_rules() {
        assert_eq!(canonical(Some("a\r\nb")), "a\nb");
        assert_eq!(canonical(Some("a\rb")), "a\nb");
        assert_eq!(canonical(Some("a\n\n\n")), "a\n");
        assert_eq!(canonical(Some("a")), "a");
        assert_eq!(canonical(Some("")), "");
        assert_eq!(canonical(None), "");
        // Interior whitespace is content. The canonical form is not a
        // normalizer — it settles line endings and nothing else.
        assert_eq!(canonical(Some("  a  ")), "  a  ");
        assert_eq!(canonical(Some("a\n\nb")), "a\n\nb");
    }

    #[test]
    fn missing_and_unreachable_compare_by_outcome_only() {
        let found = PreviousResult {
            outcome: Outcome::Found,
            reply: Some("x".into()),
            holds: None,
        };
        let missing = PreviousResult {
            outcome: Outcome::Missing,
            reply: None,
            holds: None,
        };
        assert_eq!(
            derive_state(Outcome::Unreachable, None, Some(&found)),
            State::Changed
        );
        assert_eq!(
            derive_state(Outcome::Missing, None, Some(&found)),
            State::Changed
        );
        assert_eq!(
            derive_state(Outcome::Missing, None, Some(&missing)),
            State::Same
        );
        assert_eq!(derive_state(Outcome::Missing, None, None), State::First);
    }

    #[test]
    fn the_stored_words_and_the_ones_v9_rewrites_both_parse() {
        for (old, new) in [
            ("REPLY", Outcome::Found),
            ("ABSENT", Outcome::Missing),
            ("UNREACHABLE", Outcome::Unreachable),
        ] {
            assert_eq!(Outcome::parse(old), Some(new));
            assert_eq!(Outcome::parse(new.as_str()), Some(new));
        }
        assert_eq!(State::parse("first_look"), Some(State::First));
        assert_eq!(State::parse("first"), Some(State::First));
        assert_eq!(State::parse("gone"), None);
        assert_eq!(State::parse("not_here"), None);
    }

    #[test]
    fn the_first_reading_is_first_not_same() {
        assert_eq!(derive_state(Outcome::Found, Some("x"), None), State::First);
    }

    #[test]
    fn the_first_found_after_an_absence_is_first() {
        // The epoch rule. Even though the reply is byte-identical to the last
        // `found`, an absence happened in between and nobody observed continuity
        // across it.
        for gap in [Outcome::Missing, Outcome::Unreachable] {
            let prev = PreviousResult {
                outcome: gap,
                reply: None,
                holds: None,
            };
            assert_eq!(
                derive_state(Outcome::Found, Some("x"), Some(&prev)),
                State::First
            );
        }
    }

    #[test]
    fn same_and_changed_compare_canonical_forms() {
        let prev = PreviousResult {
            outcome: Outcome::Found,
            reply: Some("a\nb".into()),
            holds: None,
        };
        assert_eq!(
            derive_state(Outcome::Found, Some("a\r\nb"), Some(&prev)),
            State::Same
        );
        assert_eq!(
            derive_state(Outcome::Found, Some("a\nc"), Some(&prev)),
            State::Changed
        );
    }

    #[test]
    fn rule_two_collapses_many_trailing_newlines_and_nothing_else() {
        // "At most ONE trailing newline" bounds how many there may be. It does
        // NOT equate "ends with a newline" and "does not" — those are genuinely
        // different bytes, and a reader that stopped emitting a final newline
        // has changed what it returns.
        assert_eq!(canonical(Some("a\n\n\n")), canonical(Some("a\n")));
        assert_ne!(canonical(Some("a\n")), canonical(Some("a")));

        let ends_with_newline = PreviousResult {
            outcome: Outcome::Found,
            reply: Some("a\nb\n".into()),
            holds: None,
        };
        assert_eq!(
            derive_state(Outcome::Found, Some("a\nb\n\n\n"), Some(&ends_with_newline)),
            State::Same
        );
        assert_eq!(
            derive_state(Outcome::Found, Some("a\nb"), Some(&ends_with_newline)),
            State::Changed
        );
    }

    #[test]
    fn a_gist_names_what_was_read_and_what_came_back() {
        use crate::spec::{Kind, Spec};
        let contains = Spec(serde_json::json!({"path": "src/a.rs", "pattern": "fn x"}));
        assert_eq!(
            CheckResult::found(String::new(), "r".into(), None).gist(Kind::FileContains, &contains),
            r#"not found in src/a.rs: "fn x""#
        );
        assert_eq!(
            CheckResult::found(
                "fn x() {}
more"
                    .into(),
                "r".into(),
                None
            )
            .gist(Kind::FileContains, &contains),
            "found in src/a.rs: fn x() {}"
        );
        assert_eq!(
            CheckResult::missing("r".into(), "no such file or directory")
                .gist(Kind::FileContains, &contains),
            "src/a.rs does not exist"
        );
        let key = Spec(serde_json::json!({"path": "package.json", "key": "type"}));
        assert_eq!(
            CheckResult::missing("r".into(), "key not present").gist(Kind::ConfigKey, &key),
            "type: key not present in package.json"
        );
        let port = Spec(serde_json::json!({"host": "127.0.0.1", "port": 1}));
        assert_eq!(
            CheckResult::found("closed".into(), "port 127.0.0.1:1".into(), None)
                .gist(Kind::Port, &port),
            "port 127.0.0.1:1 returned: closed"
        );
        assert_eq!(
            CheckResult::unreachable("port 10.0.0.1:22".into(), "refused").gist(Kind::Port, &port),
            "could not read here — port 10.0.0.1:22: refused"
        );
    }

    #[test]
    fn an_empty_reply_is_a_reply_and_can_be_same() {
        let prev = PreviousResult {
            outcome: Outcome::Found,
            reply: Some(String::new()),
            holds: None,
        };
        assert_eq!(
            derive_state(Outcome::Found, Some(""), Some(&prev)),
            State::Same
        );
    }
}
