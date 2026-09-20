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
        }
    }

    pub fn with_error(mut self, error: impl Into<String>) -> Self {
        self.error = Some(error.into());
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
/// same/different depends on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousResult {
    pub outcome: Outcome,
    pub reply: Option<String>,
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

/// THE-LOOP §3's table: what a [`State`] means once its [`crate::spec::Expect`]
/// is known.
///
/// `State` never asks whether the world SHOULD look this way — only whether it
/// looks the same as last time. A prohibition inverts that entirely: for
/// `expect: absent`, `Same` (the forbidden thing is unchanged) is the fault,
/// and `Gone` (it isn't there) is the promise kept. Conflating the two would
/// mean a check for "`pages/api/` must not exist" reports HOLDS the moment
/// someone creates it and it stops changing.
///
/// `FirstLook` and `Unanswered` sit outside THE-LOOP's four rows on purpose:
/// both answer "has this ever been compared to anything", never "does the
/// claim hold" — there is no reply yet to judge, so nothing here is entitled
/// to call it HOLDS, VIOLATED, or GONE. Forcing a verdict onto a check that
/// has not yet answered even once would assert something nobody observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Holds,
    Violated,
    Changed,
    Gone,
    NotHere,
    /// No comparison exists yet for this lane to have an opinion about.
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

pub fn verdict(state: State, expect: crate::spec::Expect) -> Verdict {
    use crate::spec::Expect;
    match (state, expect) {
        (State::Same, Expect::Present) => Verdict::Holds,
        (State::Same, Expect::Absent) => Verdict::Violated,
        (State::Changed, Expect::Present) => Verdict::Changed,
        (State::Changed, Expect::Absent) => Verdict::Violated,
        (State::Gone, Expect::Present) => Verdict::Gone,
        (State::Gone, Expect::Absent) => Verdict::Holds,
        (State::NotHere, _) => Verdict::NotHere,
        (State::FirstLook, _) | (State::Unanswered, _) => Verdict::Unproven,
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
        };
        assert_eq!(
            derive_state(Outcome::Reply, Some(""), Some(&prev)),
            State::Same
        );
    }

    #[test]
    fn a_prohibition_holds_when_the_forbidden_thing_stays_gone() {
        use crate::spec::Expect;
        assert_eq!(verdict(State::Gone, Expect::Absent), Verdict::Holds);
        assert_eq!(verdict(State::Gone, Expect::Present), Verdict::Gone);
    }

    #[test]
    fn a_prohibition_is_violated_the_moment_the_thing_appears() {
        use crate::spec::Expect;
        // Unchanged since last time is normally the promise being kept.
        // Inverted here: the forbidden thing sitting there, stable, is the
        // fault — this is the whole reason `Verdict` exists rather than
        // reading `State` directly.
        assert_eq!(verdict(State::Same, Expect::Absent), Verdict::Violated);
        assert_eq!(verdict(State::Changed, Expect::Absent), Verdict::Violated);
        assert_eq!(verdict(State::Same, Expect::Present), Verdict::Holds);
        assert_eq!(verdict(State::Changed, Expect::Present), Verdict::Changed);
    }

    #[test]
    fn no_vantage_outranks_polarity() {
        use crate::spec::Expect;
        // A check that cannot be read here says so regardless of what it
        // would mean if it could be — NOT HERE is not a verdict about the
        // claim, it is a verdict about the vantage.
        assert_eq!(verdict(State::NotHere, Expect::Present), Verdict::NotHere);
        assert_eq!(verdict(State::NotHere, Expect::Absent), Verdict::NotHere);
    }

    #[test]
    fn nothing_to_compare_against_is_unproven_not_a_guess() {
        use crate::spec::Expect;
        assert_eq!(
            verdict(State::FirstLook, Expect::Present),
            Verdict::Unproven
        );
        assert_eq!(verdict(State::FirstLook, Expect::Absent), Verdict::Unproven);
        assert_eq!(
            verdict(State::Unanswered, Expect::Present),
            Verdict::Unproven
        );
    }
}
