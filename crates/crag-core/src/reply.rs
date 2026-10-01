//! What one attempted read produced, and what "the same reply" means.
//!
//! A check never proves or refutes anything. It reads the world, records the
//! reply verbatim, and the next ask is compared against it. Everything in this
//! module is that comparison and nothing more.

/// The three outcomes of the reader contract (THE-LOOP §4). Not a verdict:
/// this says whether the attempt got an answer, never whether the answer is
/// good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The read happened and something came back. An empty reply is still a
    /// reply — the thing was opened and said nothing matching.
    Reply,
    /// Positive evidence of absence: the binding was reachable, the target is
    /// not there.
    Absent,
    /// No vantage. The repo is not on this device, the port refused, the
    /// reader faulted. A repo you do not have can never make a claim false
    /// here.
    Unreachable,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Reply => "REPLY",
            Outcome::Absent => "ABSENT",
            Outcome::Unreachable => "UNREACHABLE",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "REPLY" => Some(Outcome::Reply),
            "ABSENT" => Some(Outcome::Absent),
            "UNREACHABLE" => Some(Outcome::Unreachable),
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
    /// `None` for ABSENT/UNREACHABLE — there is nothing to store. For REPLY it
    /// is the verbatim (scrubbed, capped) text that came back.
    pub reply: Option<String>,
    /// The exact read that was attempted.
    pub receipt: String,
    /// Machine-readable why, especially for ABSENT/UNREACHABLE.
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
}

impl CheckResult {
    pub fn reply(reply: String, receipt: String, locations: Option<Vec<Location>>) -> Self {
        Self {
            outcome: Outcome::Reply,
            reply: Some(reply),
            receipt,
            reason: String::new(),
            duration_ms: 0,
            error: None,
            locations,
            holds: None,
        }
    }

    pub fn absent(receipt: String, reason: &str) -> Self {
        Self {
            outcome: Outcome::Absent,
            reply: None,
            receipt,
            reason: reason.to_string(),
            duration_ms: 0,
            error: None,
            locations: None,
            holds: None,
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
}

/// The six states (THE-LOOP §5) — the tree for one refresh ATTEMPT.
///
/// **None of these is stored as a current state.** crag stores events and
/// observations; a state is a view computed over them at read, so there is no
/// `current_state` column to drift. The `state` recorded beside a result is
/// what that one attempt was, which is an observation like any other.
///
/// Three are observations — baseline, same, different — and three are the
/// reasons no observation was produced, each naming its boundary: capability
/// ([`NeedsTheAgent`](State::Unanswered)), vantage
/// ([`NotOnThisMachine`](State::NotHere)), address
/// ([`Gone`](State::Gone)). Every branch of the tree ends in one of the six, so
/// there is no seventh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// The first time crag looked in this lane — either ever, or the first
    /// look after an absence broke continuity. Named for what happened rather
    /// than for what it produced: there is no earlier reply to compare
    /// against, so this answer is not evidence of anything staying or moving.
    FirstLook,
    Same,
    Changed,
    /// No answer, because crag may not run a command or make a judgment. This
    /// is the CAPABILITY boundary, and it clears when the agent answers.
    ///
    /// Never produced by [`derive_state`]: it is a delivery-time fact about a
    /// check that was not run, and no result row is ever written for it.
    Unanswered,
    /// UNREACHABLE — could not look from here. The VANTAGE boundary; clears
    /// when the binding is back in reach.
    NotHere,
    /// ABSENT — the binding was reached and the addressed thing was absent.
    /// The ADDRESS boundary.
    ///
    /// An observation, never a retirement: crag has no basis for deciding an
    /// absence is terminal. A gone check stays eligible and answers again the
    /// moment its address does.
    Gone,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::FirstLook => "first_look",
            State::Same => "same",
            State::Changed => "changed",
            State::Unanswered => "unanswered",
            State::NotHere => "not_here",
            State::Gone => "gone",
        }
    }

    /// Reads the current vocabulary AND the one it replaced.
    ///
    /// The migration rewrites every stored `state` in one pass, so nothing in
    /// a migrated ledger still says `baseline`. This still accepts the old
    /// words because a ledger is not the only place they occur: a row read
    /// mid-migration, if it is ever interrupted, would otherwise parse as
    /// `None` and render as "unknown" — turning a real recorded answer into a
    /// non-answer. Cheap to accept; the alternative failure is invisible.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "first_look" | "baseline" => State::FirstLook,
            "same" => State::Same,
            "changed" | "different" => State::Changed,
            "unanswered" | "needs_the_agent" => State::Unanswered,
            "not_here" | "not_on_this_machine" => State::NotHere,
            "gone" => State::Gone,
            _ => return None,
        })
    }

    /// Whether this state is put in front of the agent on its own.
    ///
    /// `same` is not surfaced because it is the promise being kept, and
    /// `baseline` has nothing to compare. `not on this machine` and `gone` are
    /// silent because neither is news about the world — one is news about this
    /// vantage, the other is an address that will answer again when it comes
    /// back.
    pub fn is_surfaced(self) -> bool {
        matches!(self, State::Changed | State::Unanswered)
    }
}

/// §5 "What counts as the same reply" — the canonical form, fixed, published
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

/// §5 "The six states" — the tree for one refresh attempt.
///
/// `previous` is the previous result in the SAME lane, or `None` if this lane
/// has never answered.
pub fn derive_state(
    outcome: Outcome,
    reply: Option<&str>,
    previous: Option<&PreviousResult>,
) -> State {
    match outcome {
        Outcome::Unreachable => return State::NotHere,
        Outcome::Absent => return State::Gone,
        Outcome::Reply => {}
    }

    // The epoch rule: the first REPLY after no history, or after a gone /
    // not-on-this-machine attempt, is a baseline — never a `same`. Comparing
    // across the gap would assert a continuity nobody observed (§5: "an epoch
    // is the stretch between absences").
    let Some(previous) = previous else {
        return State::FirstLook;
    };
    if previous.outcome != Outcome::Reply {
        return State::FirstLook;
    }

    if canonical(reply) == canonical(previous.reply.as_deref()) {
        State::Same
    } else {
        State::Changed
    }
}

/// Whether the claim holds — THE-LOOP §3's first question, as opposed to
/// [`State`], which answers only whether the world looks the same as the last
/// time it was read. The two are independent: a file whose matching line was
/// reworded is `Changed` as a state and still `Holds` as a verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Holds,
    Violated,
    /// Found, but not what the claim says — the file exists without the
    /// pattern, the key has a different value, the port is closed.
    Changed,
    Gone,
    NotHere,
    /// Nothing has been read yet on this device.
    Unproven,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Holds => "holds",
            Verdict::Violated => "violated",
            Verdict::Changed => "changed",
            Verdict::Gone => "gone",
            Verdict::NotHere => "not_here",
            Verdict::Unproven => "unproven",
        }
    }
}

/// Whether a reply that came back is the thing the claim names — the
/// "matches" column of THE-LOOP §3.
///
/// A spec's `equals` is an explicit answer and wins for every kind. Without
/// one, each kind's reply already says it:
///
/// * `path`, `config_key` — the reply exists only when the address does, so
///   found IS matched.
/// * `file_contains`, `git_history` — the reply is the matching lines; empty
///   means the file or history was read and nothing in it matched.
/// * `port` — `open`.
/// * `http` — every declared expectation in the reply is met.
/// * `session` — the reply's first line is `holds`.
/// * `command_output`, `judged` — the reply is an answer, not a reading, so
///   it matches unless it differs from the one before (`drift`). This is the
///   fallback for an answer that carries no `holds`; [`verdict`] reads
///   `holds` first when the agent stated one.
pub fn matches(
    kind: crate::spec::Kind,
    spec: &crate::spec::Spec,
    reply: &str,
    drift: Option<State>,
) -> bool {
    use crate::spec::Kind;
    if let Some(want) = spec.str("equals") {
        return canonical(Some(reply)).trim() == want.trim();
    }
    match kind {
        Kind::Path | Kind::ConfigKey => true,
        Kind::FileContains | Kind::GitHistory => !reply.trim().is_empty(),
        Kind::Port => reply.trim() == "open",
        Kind::Http => {
            let status_ok = match spec.0.get("expect_status").and_then(|v| v.as_u64()) {
                Some(want) => reply.lines().any(|l| l.trim() == format!("status {want}")),
                None => true,
            };
            let body_ok = spec.str("body_matches").is_none()
                || reply
                    .lines()
                    .any(|l| l.starts_with("body_matches") && l.trim_end().ends_with(": yes"));
            status_ok && body_ok
        }
        Kind::Session => crate::read::tool_log::holds(reply),
        Kind::CommandOutput | Kind::Judged => drift != Some(State::Changed),
    }
}

/// THE-LOOP §3's table, a pure function of the latest reading and the
/// claim's polarity:
///
/// | reader returned | `present` | `absent` |
/// |---|---|---|
/// | found, matches    | HOLDS   | VIOLATED |
/// | found, no match   | CHANGED | HOLDS    |
/// | missing           | GONE    | HOLDS    |
/// | unreachable       | NOT HERE | NOT HERE |
///
/// `None` — nothing read on this device yet — is `Unproven`: no reading, no
/// verdict.
///
/// A `session` rule that did not hold is VIOLATED, never CHANGED: its reply
/// is about what an agent did, not about a target that may have been
/// reworded, so a miss is a broken rule and never a stale line.
///
/// A `command_output` or `judged` answer that carries `holds` is decided by
/// it, never by drift: under `present` true is HOLDS and false VIOLATED;
/// under `absent` the two swap. Without `holds` the drift rule in
/// [`matches`] decides, as it did before `holds` existed.
pub fn verdict(
    kind: crate::spec::Kind,
    spec: &crate::spec::Spec,
    latest: Option<&PreviousResult>,
    drift: Option<State>,
) -> Verdict {
    use crate::spec::Expect;
    let Some(latest) = latest else {
        return Verdict::Unproven;
    };
    let present = spec.expect() == Expect::Present;
    match latest.outcome {
        Outcome::Unreachable => Verdict::NotHere,
        Outcome::Absent if present => Verdict::Gone,
        Outcome::Absent => Verdict::Holds,
        Outcome::Reply => {
            use crate::spec::Kind;
            if let (Kind::CommandOutput | Kind::Judged, Some(h)) = (kind, latest.holds) {
                return if h == present {
                    Verdict::Holds
                } else {
                    Verdict::Violated
                };
            }
            let hit = matches(kind, spec, latest.reply.as_deref().unwrap_or(""), drift);
            match (hit, present) {
                (true, true) => Verdict::Holds,
                (true, false) => Verdict::Violated,
                (false, true) if kind == crate::spec::Kind::Session => Verdict::Violated,
                (false, true) => Verdict::Changed,
                (false, false) => Verdict::Holds,
            }
        }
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
    fn unreachable_and_absent_never_compare() {
        let prev = PreviousResult {
            outcome: Outcome::Reply,
            reply: Some("x".into()),
            holds: None,
        };
        assert_eq!(
            derive_state(Outcome::Unreachable, None, Some(&prev)),
            State::NotHere
        );
        assert_eq!(
            derive_state(Outcome::Absent, None, Some(&prev)),
            State::Gone
        );
    }

    #[test]
    fn first_answer_is_a_baseline_not_a_same() {
        assert_eq!(
            derive_state(Outcome::Reply, Some("x"), None),
            State::FirstLook
        );
    }

    #[test]
    fn first_reply_after_an_absence_is_a_baseline() {
        // The epoch rule. Even though the reply is byte-identical to the last
        // REPLY, an absence happened in between and nobody observed continuity
        // across it.
        for gap in [Outcome::Absent, Outcome::Unreachable] {
            let prev = PreviousResult {
                outcome: gap,
                reply: None,
                holds: None,
            };
            assert_eq!(
                derive_state(Outcome::Reply, Some("x"), Some(&prev)),
                State::FirstLook
            );
        }
    }

    #[test]
    fn same_and_different_compare_canonical_forms() {
        let prev = PreviousResult {
            outcome: Outcome::Reply,
            reply: Some("a\nb".into()),
            holds: None,
        };
        assert_eq!(
            derive_state(Outcome::Reply, Some("a\r\nb"), Some(&prev)),
            State::Same
        );
        assert_eq!(
            derive_state(Outcome::Reply, Some("a\nc"), Some(&prev)),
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
            outcome: Outcome::Reply,
            reply: Some("a\nb\n".into()),
            holds: None,
        };
        assert_eq!(
            derive_state(Outcome::Reply, Some("a\nb\n\n\n"), Some(&ends_with_newline)),
            State::Same
        );
        assert_eq!(
            derive_state(Outcome::Reply, Some("a\nb"), Some(&ends_with_newline)),
            State::Changed
        );
    }

    #[test]
    fn an_empty_reply_is_a_reply_and_can_be_same() {
        let prev = PreviousResult {
            outcome: Outcome::Reply,
            reply: Some(String::new()),
            holds: None,
        };
        assert_eq!(
            derive_state(Outcome::Reply, Some(""), Some(&prev)),
            State::Same
        );
    }

    mod verdicts {
        use super::super::*;
        use crate::spec::{Kind, Spec};

        fn spec(v: serde_json::Value) -> Spec {
            Spec(v)
        }
        fn found(reply: &str) -> PreviousResult {
            PreviousResult {
                outcome: Outcome::Reply,
                reply: Some(reply.into()),
                holds: None,
            }
        }
        fn missing() -> PreviousResult {
            PreviousResult {
                outcome: Outcome::Absent,
                reply: None,
                holds: None,
            }
        }
        fn unreachable() -> PreviousResult {
            PreviousResult {
                outcome: Outcome::Unreachable,
                reply: None,
                holds: None,
            }
        }

        #[test]
        fn the_first_reading_is_already_a_verdict() {
            // A claim that holds the first time it is read holds. Waiting for
            // a second identical reading would show every healthy rule as
            // unproven until the next session.
            let s = spec(serde_json::json!({"path": "src/"}));
            assert_eq!(
                verdict(
                    Kind::Path,
                    &s,
                    Some(&found("directory")),
                    Some(State::FirstLook)
                ),
                Verdict::Holds
            );
        }

        #[test]
        fn the_table_for_a_claim_that_something_is_there() {
            let s = spec(serde_json::json!({"path": "a.md", "pattern": "x"}));
            let k = Kind::FileContains;
            assert_eq!(verdict(k, &s, Some(&found("x here")), None), Verdict::Holds);
            assert_eq!(verdict(k, &s, Some(&found("")), None), Verdict::Changed);
            assert_eq!(verdict(k, &s, Some(&missing()), None), Verdict::Gone);
            assert_eq!(verdict(k, &s, Some(&unreachable()), None), Verdict::NotHere);
            assert_eq!(verdict(k, &s, None, None), Verdict::Unproven);
        }

        #[test]
        fn the_table_for_a_prohibition() {
            let s = spec(serde_json::json!({
                "path": "src/app.js", "pattern": "console.log", "expect": "absent"
            }));
            let k = Kind::FileContains;
            // The forbidden thing is there: violated, however long it has
            // been there.
            assert_eq!(
                verdict(k, &s, Some(&found("console.log(1)")), None),
                Verdict::Violated
            );
            // The file is there and clean: the prohibition is kept.
            assert_eq!(verdict(k, &s, Some(&found("")), None), Verdict::Holds);
            assert_eq!(verdict(k, &s, Some(&missing()), None), Verdict::Holds);
            assert_eq!(verdict(k, &s, Some(&unreachable()), None), Verdict::NotHere);
        }

        #[test]
        fn a_forbidden_directory_existing_is_violated() {
            let s = spec(serde_json::json!({"path": "pages/api/", "expect": "absent"}));
            assert_eq!(
                verdict(Kind::Path, &s, Some(&found("directory")), None),
                Verdict::Violated
            );
            assert_eq!(
                verdict(Kind::Path, &s, Some(&missing()), None),
                Verdict::Holds
            );
        }

        #[test]
        fn equals_is_an_explicit_answer_for_any_kind() {
            let s = spec(
                serde_json::json!({"path": "package.json", "key": "type", "equals": "module"}),
            );
            assert_eq!(
                verdict(Kind::ConfigKey, &s, Some(&found("module")), None),
                Verdict::Holds
            );
            assert_eq!(
                verdict(Kind::ConfigKey, &s, Some(&found("commonjs")), None),
                Verdict::Changed
            );
        }

        #[test]
        fn a_closed_port_does_not_hold_a_listening_claim() {
            let s = spec(serde_json::json!({"host": "127.0.0.1", "port": 8786}));
            assert_eq!(
                verdict(Kind::Port, &s, Some(&found("open")), None),
                Verdict::Holds
            );
            assert_eq!(
                verdict(Kind::Port, &s, Some(&found("closed")), None),
                Verdict::Changed
            );
        }

        #[test]
        fn http_holds_only_when_every_declared_expectation_is_met() {
            let s = spec(serde_json::json!({
                "url": "http://x/health", "expect_status": 200, "body_matches": "ok"
            }));
            let k = Kind::Http;
            assert_eq!(
                verdict(
                    k,
                    &s,
                    Some(&found("status 200\nbody_matches \"ok\": yes")),
                    None
                ),
                Verdict::Holds
            );
            assert_eq!(
                verdict(
                    k,
                    &s,
                    Some(&found("status 503\nbody_matches \"ok\": yes")),
                    None
                ),
                Verdict::Changed
            );
            assert_eq!(
                verdict(
                    k,
                    &s,
                    Some(&found("status 200\nbody_matches \"ok\": no")),
                    None
                ),
                Verdict::Changed
            );
        }

        #[test]
        fn a_session_rule_holds_or_is_violated_never_stale() {
            // A broken behavioural rule is a fault in the session, not rot in
            // the file. Reporting it as CHANGED would route it to STALE and
            // tell the reader to fix the instruction file for an agent's
            // lapse — laundering a defect into policy.
            let s = spec(serde_json::json!({
                "rule": "never", "call": {"tool": "Bash", "matches": "push --force"}
            }));
            let k = Kind::Session;
            assert_eq!(
                verdict(
                    k,
                    &s,
                    Some(&found("holds\nno calls matching push --force")),
                    None
                ),
                Verdict::Holds
            );
            assert_eq!(
                verdict(
                    k,
                    &s,
                    Some(&found("violated\n1 call(s) matching push --force")),
                    None
                ),
                Verdict::Violated
            );
            assert_eq!(verdict(k, &s, Some(&unreachable()), None), Verdict::NotHere);
        }

        #[test]
        fn an_answered_question_holds_until_its_answer_moves() {
            let s = spec(serde_json::json!({"command": "cargo test"}));
            let k = Kind::CommandOutput;
            let r = found("ok. 57 passed");
            assert_eq!(
                verdict(k, &s, Some(&r), Some(State::FirstLook)),
                Verdict::Holds
            );
            assert_eq!(verdict(k, &s, Some(&r), Some(State::Same)), Verdict::Holds);
            assert_eq!(
                verdict(k, &s, Some(&r), Some(State::Changed)),
                Verdict::Changed
            );
        }

        fn answered(reply: &str, holds: bool) -> PreviousResult {
            PreviousResult {
                holds: Some(holds),
                ..found(reply)
            }
        }

        #[test]
        fn an_answer_that_says_the_claim_holds_holds_under_present() {
            for k in [Kind::Judged, Kind::CommandOutput] {
                let s = spec(serde_json::json!({"target": "src/errors/"}));
                // Whatever the drift: the agent's stated conclusion decides.
                for drift in [
                    None,
                    Some(State::FirstLook),
                    Some(State::Same),
                    Some(State::Changed),
                ] {
                    assert_eq!(
                        verdict(k, &s, Some(&answered("yes", true)), drift),
                        Verdict::Holds
                    );
                }
            }
        }

        #[test]
        fn an_answer_that_says_the_claim_does_not_hold_is_violated_under_present() {
            // The defect this replaces: the same "no" twice in a row read as
            // Same, and Same read as HOLDS.
            for k in [Kind::Judged, Kind::CommandOutput] {
                let s = spec(serde_json::json!({"target": "src/errors/"}));
                for drift in [
                    None,
                    Some(State::FirstLook),
                    Some(State::Same),
                    Some(State::Changed),
                ] {
                    assert_eq!(
                        verdict(k, &s, Some(&answered("no", false)), drift),
                        Verdict::Violated
                    );
                }
            }
        }

        #[test]
        fn under_absent_holds_true_is_violated() {
            let s = spec(serde_json::json!({"target": "src/", "expect": "absent"}));
            for k in [Kind::Judged, Kind::CommandOutput] {
                assert_eq!(
                    verdict(k, &s, Some(&answered("found it", true)), Some(State::Same)),
                    Verdict::Violated
                );
            }
        }

        #[test]
        fn under_absent_holds_false_holds() {
            let s = spec(serde_json::json!({"target": "src/", "expect": "absent"}));
            for k in [Kind::Judged, Kind::CommandOutput] {
                assert_eq!(
                    verdict(k, &s, Some(&answered("none", false)), Some(State::Changed)),
                    Verdict::Holds
                );
            }
        }

        #[test]
        fn an_answer_without_holds_keeps_the_drift_rule() {
            let s = spec(serde_json::json!({"target": "src/errors/"}));
            let r = found("an answer");
            assert_eq!(r.holds, None);
            for k in [Kind::Judged, Kind::CommandOutput] {
                assert_eq!(verdict(k, &s, Some(&r), Some(State::Same)), Verdict::Holds);
                assert_eq!(
                    verdict(k, &s, Some(&r), Some(State::Changed)),
                    Verdict::Changed
                );
            }
        }

        #[test]
        fn holds_is_never_read_for_a_kind_crag_reads_itself() {
            let s = spec(serde_json::json!({"path": "a.md", "pattern": "x"}));
            assert_eq!(
                verdict(Kind::FileContains, &s, Some(&answered("", true)), None),
                Verdict::Changed
            );
            assert_eq!(
                verdict(Kind::FileContains, &s, Some(&answered("x", false)), None),
                Verdict::Holds
            );
        }
    }
}
