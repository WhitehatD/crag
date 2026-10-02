//! Whether a claim holds — THE-LOOP §3's table.
//!
//! [`crate::reply`] says what a read produced and whether the world looks the
//! same as last time; this module says whether the claim is true of that
//! reading. A pure function of the latest reading, the check's kind and its
//! declared polarity, the same for every check.

use crate::reply::{canonical, Outcome, PreviousResult, State};

/// Whether the claim holds — THE-LOOP §3's first question, as opposed to
/// [`State`], which answers only whether the world looks the same as the last
/// time it was read. The two are independent: a file whose matching line was
/// reworded is `changed` as a state and still `holds` as a verdict.
///
/// These six are the only words a person is shown about a check, and
/// [`word`] is the one place that picks which of them a check is shown as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Holds,
    /// The claim no longer describes the world: its target is missing, or
    /// is there without what the claim says — the file without the pattern,
    /// the key with another value, the port closed. Which of the two is
    /// [`stale_detail`] of the reading's outcome.
    Stale,
    /// A prohibition whose forbidden thing is there, a session rule broken,
    /// or an answer that says the claim does not hold.
    Violated,
    /// A check crag reads with no reading on this device yet — and, as the
    /// word shown ([`word`]), one crag has never seen hold.
    Unproven,
    /// A `judged` check the agent has not answered on this device.
    Unanswered,
    /// The latest reading was `unreachable`: this device cannot look.
    NotHere,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Holds => "holds",
            Verdict::Stale => "stale",
            Verdict::Violated => "violated",
            Verdict::Unproven => "unproven",
            Verdict::Unanswered => "unanswered",
            Verdict::NotHere => "not_here",
        }
    }

    /// The verdict [`Verdict::as_str`] spells `s`; `None` for any other word.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "holds" => Verdict::Holds,
            "stale" => Verdict::Stale,
            "violated" => Verdict::Violated,
            "unproven" => Verdict::Unproven,
            "unanswered" => Verdict::Unanswered,
            "not_here" => Verdict::NotHere,
            _ => return None,
        })
    }
}

/// The one word crag shows for a check, wherever it shows it — the prompt
/// hook, the session start, `recall`, `recall(check_id)`, the status block,
/// `crag check` — and the word [`dated`] weighs. `verdict` is the latest
/// reading's ([`verdict`]); `judged` whether the agent answers the check
/// rather than crag reading it; `trusted` the check's stored trust.
///
/// * A `judged` check is shown by the agent's answer: `holds`, `violated`
///   when the answer says it does not hold, `stale` when an answer that
///   stated nothing changed, `unanswered` with no answer. Trust says nothing
///   about it: crag never reads one.
/// * Any other check crag has never seen hold is `unproven`, whatever its
///   latest reading says: a stale or violated verdict from a reading crag
///   has not established is not one crag is entitled to assert.
/// * A trusted check is shown by its verdict.
pub fn word(judged: bool, trusted: bool, verdict: Verdict) -> Verdict {
    if judged {
        return match verdict {
            Verdict::Unproven | Verdict::Unanswered => Verdict::Unanswered,
            v => v,
        };
    }
    match verdict {
        _ if !trusted => Verdict::Unproven,
        Verdict::Unanswered => Verdict::Unproven,
        v => v,
    }
}

/// One live check of a note, as [`dated`] weighs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Weighed {
    /// Whether crag has seen the check hold.
    pub trusted: bool,
    /// Whether crag reads it itself, rather than the agent answering it.
    pub readable: bool,
    /// The verdict of its latest reading; [`Verdict::Unproven`] when it has
    /// none.
    pub verdict: Verdict,
}

impl Weighed {
    /// Whether this check counts toward [`dated`], and if it does, whether
    /// it no longer holds: `Some(true)` stale or violated, `Some(false)`
    /// holds, `None` not counted. Counted: a trusted check crag reads whose
    /// latest reading this device could take (not `unproven`, not
    /// `not_here`), and a judged check by its last answer — `holds` or
    /// `violated` (the agent said it does not hold). A judged check never
    /// answered, or whose answer only changed without saying, is neither;
    /// trust says nothing about a judged check, so it is not read.
    pub fn failing(self) -> Option<bool> {
        let counted = if self.readable {
            self.trusted && !matches!(self.verdict, Verdict::Unproven | Verdict::NotHere)
        } else {
            matches!(self.verdict, Verdict::Holds | Verdict::Violated)
        };
        counted.then_some(matches!(self.verdict, Verdict::Stale | Verdict::Violated))
    }
}

/// How many of a dated note's counted checks no longer hold, of how many.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dated {
    pub failing: usize,
    pub measured: usize,
}

/// Whether a note is dated: at least one of its counted checks
/// ([`Weighed::failing`]) no longer holds, and those are at least half of
/// them. `None` when it is not. Recall ranks a dated note lower and the
/// prompt hook says so above it; both decide it here.
pub fn dated(checks: impl IntoIterator<Item = Weighed>) -> Option<Dated> {
    let (mut failing, mut measured) = (0, 0);
    for f in checks.into_iter().filter_map(Weighed::failing) {
        measured += 1;
        failing += usize::from(f);
    }
    (failing > 0 && 2 * failing >= measured).then_some(Dated { failing, measured })
}

/// What a `stale` verdict's reading found, for a renderer that names it:
/// `gone` when the target was `missing`, `changed` when it was found without
/// what the claim says.
pub fn stale_detail(outcome: Outcome) -> &'static str {
    if outcome == Outcome::Missing {
        "gone"
    } else {
        "changed"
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
/// * `judged` — the reply is an answer, not a reading, so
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
        Kind::Judged => drift != Some(State::Changed),
    }
}

/// THE-LOOP §3's table, a pure function of the latest reading and the
/// claim's polarity:
///
/// | reading           | `present`  | `absent`   |
/// |---|---|---|
/// | found, matches    | `holds`    | `violated` |
/// | found, no match   | `stale`    | `holds`    |
/// | missing           | `stale`    | `holds`    |
/// | unreachable       | `not_here` | `not_here` |
///
/// `None` — nothing read on this device yet — is `unproven` for a check crag
/// reads and `unanswered` for a `judged` one: no reading, no verdict.
///
/// A `session` rule that did not hold is `violated`, never `stale`: its reply
/// is about what an agent did, not about a target that may have been
/// reworded, so a miss is a broken rule and never a stale line.
///
/// A `judged` answer that carries `holds` is decided by
/// it, never by drift: under `present` true is `holds` and false `violated`;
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
        return if kind == crate::spec::Kind::Judged {
            Verdict::Unanswered
        } else {
            Verdict::Unproven
        };
    };
    let present = spec.expect() == Expect::Present;
    match latest.outcome {
        Outcome::Unreachable => Verdict::NotHere,
        Outcome::Missing if present => Verdict::Stale,
        Outcome::Missing => Verdict::Holds,
        Outcome::Found => {
            use crate::spec::Kind;
            if let (Kind::Judged, Some(h)) = (kind, latest.holds) {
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
                (false, true) => Verdict::Stale,
                (false, false) => Verdict::Holds,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::{Kind, Spec};

    fn spec(v: serde_json::Value) -> Spec {
        Spec(v)
    }
    fn found(reply: &str) -> PreviousResult {
        PreviousResult {
            outcome: Outcome::Found,
            reply: Some(reply.into()),
            holds: None,
        }
    }
    fn missing() -> PreviousResult {
        PreviousResult {
            outcome: Outcome::Missing,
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
                Some(State::First)
            ),
            Verdict::Holds
        );
    }

    #[test]
    fn the_table_for_a_claim_that_something_is_there() {
        let s = spec(serde_json::json!({"path": "a.md", "pattern": "x"}));
        let k = Kind::FileContains;
        assert_eq!(verdict(k, &s, Some(&found("x here")), None), Verdict::Holds);
        assert_eq!(verdict(k, &s, Some(&found("")), None), Verdict::Stale);
        assert_eq!(verdict(k, &s, Some(&missing()), None), Verdict::Stale);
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
        let s =
            spec(serde_json::json!({"path": "package.json", "key": "type", "equals": "module"}));
        assert_eq!(
            verdict(Kind::ConfigKey, &s, Some(&found("module")), None),
            Verdict::Holds
        );
        assert_eq!(
            verdict(Kind::ConfigKey, &s, Some(&found("commonjs")), None),
            Verdict::Stale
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
            Verdict::Stale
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
            Verdict::Stale
        );
        assert_eq!(
            verdict(
                k,
                &s,
                Some(&found("status 200\nbody_matches \"ok\": no")),
                None
            ),
            Verdict::Stale
        );
    }

    #[test]
    fn a_session_rule_holds_or_is_violated_never_stale() {
        // A broken behavioural rule is a fault in the session, not rot in
        // the file. Reporting it as `stale` would tell the reader to fix the
        // instruction file for an agent's lapse — laundering a defect into
        // policy.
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
        let k = Kind::Judged;
        let r = found("ok. 57 passed");
        assert_eq!(verdict(k, &s, Some(&r), Some(State::First)), Verdict::Holds);
        assert_eq!(verdict(k, &s, Some(&r), Some(State::Same)), Verdict::Holds);
        assert_eq!(
            verdict(k, &s, Some(&r), Some(State::Changed)),
            Verdict::Stale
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
        for s in [
            spec(serde_json::json!({"target": "src/errors/"})),
            spec(serde_json::json!({"command": "cargo test"})),
        ] {
            let k = Kind::Judged;
            // Whatever the drift: the agent's stated conclusion decides.
            for drift in [
                None,
                Some(State::First),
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
        // `same`, and `same` read as `holds`.
        for s in [
            spec(serde_json::json!({"target": "src/errors/"})),
            spec(serde_json::json!({"command": "cargo test"})),
        ] {
            let k = Kind::Judged;
            for drift in [
                None,
                Some(State::First),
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
        let k = Kind::Judged;
        assert_eq!(
            verdict(k, &s, Some(&answered("found it", true)), Some(State::Same)),
            Verdict::Violated
        );
    }

    #[test]
    fn under_absent_holds_false_holds() {
        let s = spec(serde_json::json!({"target": "src/", "expect": "absent"}));
        let k = Kind::Judged;
        assert_eq!(
            verdict(k, &s, Some(&answered("none", false)), Some(State::Changed)),
            Verdict::Holds
        );
    }

    #[test]
    fn an_answer_without_holds_keeps_the_drift_rule() {
        let s = spec(serde_json::json!({"target": "src/errors/"}));
        let r = found("an answer");
        assert_eq!(r.holds, None);
        let k = Kind::Judged;
        assert_eq!(verdict(k, &s, Some(&r), Some(State::Same)), Verdict::Holds);
        assert_eq!(
            verdict(k, &s, Some(&r), Some(State::Changed)),
            Verdict::Stale
        );
    }

    #[test]
    fn a_note_is_dated_when_half_its_counted_checks_no_longer_hold() {
        let w = |trusted, readable, verdict| Weighed {
            trusted,
            readable,
            verdict,
        };
        let stale = w(true, true, Verdict::Stale);
        let holds = w(true, true, Verdict::Holds);
        assert_eq!(
            dated([stale, holds]),
            Some(Dated {
                failing: 1,
                measured: 2
            })
        );
        assert_eq!(dated([stale, holds, holds]), None, "less than half");
        assert_eq!(dated([holds]), None, "nothing failing");
        assert_eq!(dated([]), None);
        // Not counted: never seen to hold, unread, unreadable here, a judged
        // question never answered or whose answer only changed.
        let uncounted = [
            w(false, true, Verdict::Stale),
            w(true, true, Verdict::Unproven),
            w(true, true, Verdict::NotHere),
            w(true, false, Verdict::Unproven),
            w(false, false, Verdict::Stale),
        ];
        assert_eq!(dated(uncounted), None);
        assert_eq!(
            dated(
                uncounted
                    .into_iter()
                    .chain([w(true, true, Verdict::Violated), holds])
            ),
            Some(Dated {
                failing: 1,
                measured: 2
            })
        );
        // A judged check is weighed by its last answer, whatever its trust
        // column says: "does not hold" is a failing claim, "holds" is not.
        assert_eq!(
            dated([w(false, false, Verdict::Violated), holds]),
            Some(Dated {
                failing: 1,
                measured: 2
            })
        );
        assert_eq!(dated([w(false, false, Verdict::Holds), stale, holds]), None);
    }

    #[test]
    fn the_word_reads_kind_then_trust_then_verdict() {
        use Verdict::*;
        let (judged, path) = (true, false);
        // A judged check: the agent's answer, whatever the trust column says.
        for trusted in [true, false] {
            assert_eq!(word(judged, trusted, Holds), Holds);
            assert_eq!(word(judged, trusted, Violated), Violated);
            assert_eq!(word(judged, trusted, Stale), Stale);
            assert_eq!(word(judged, trusted, Unanswered), Unanswered);
            assert_eq!(word(judged, trusted, Unproven), Unanswered);
        }
        // A check crag reads and never saw hold: unproven, whatever it read.
        for v in [Holds, Stale, Violated, Unproven, NotHere] {
            assert_eq!(word(path, false, v), Unproven, "{v:?}");
        }
        // A trusted one: its verdict.
        for v in [Holds, Stale, Violated, Unproven, NotHere] {
            assert_eq!(word(path, true, v), v);
        }
    }

    #[test]
    fn a_verdict_parses_from_its_own_spelling() {
        for v in [
            Verdict::Holds,
            Verdict::Stale,
            Verdict::Violated,
            Verdict::Unproven,
            Verdict::Unanswered,
            Verdict::NotHere,
        ] {
            assert_eq!(Verdict::parse(v.as_str()), Some(v));
        }
        assert_eq!(Verdict::parse("changed"), None);
    }

    #[test]
    fn holds_is_never_read_for_a_kind_crag_reads_itself() {
        let s = spec(serde_json::json!({"path": "a.md", "pattern": "x"}));
        assert_eq!(
            verdict(Kind::FileContains, &s, Some(&answered("", true)), None),
            Verdict::Stale
        );
        assert_eq!(
            verdict(Kind::FileContains, &s, Some(&answered("x", false)), None),
            Verdict::Holds
        );
    }
}
