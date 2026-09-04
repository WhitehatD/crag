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
/// `needs the agent` is a delivery-time fact about a check that was NOT run
/// (no row is ever written for it), so it is not in this enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// This lane's first answer, or the first answer after an absence.
    Baseline,
    Same,
    Different,
    /// ABSENT — reachable, and the target is not there.
    Gone,
    /// UNREACHABLE — no vantage from here.
    NotOnThisMachine,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Baseline => "baseline",
            State::Same => "same",
            State::Different => "different",
            State::Gone => "gone",
            State::NotOnThisMachine => "not_on_this_machine",
        }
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
        Outcome::Unreachable => return State::NotOnThisMachine,
        Outcome::Absent => return State::Gone,
        Outcome::Reply => {}
    }

    // The epoch rule: the first REPLY after no history, or after a gone /
    // not-on-this-machine attempt, is a baseline — never a `same`. Comparing
    // across the gap would assert a continuity nobody observed (§5: "an epoch
    // is the stretch between absences").
    let Some(previous) = previous else {
        return State::Baseline;
    };
    if previous.outcome != Outcome::Reply {
        return State::Baseline;
    }

    if canonical(reply) == canonical(previous.reply.as_deref()) {
        State::Same
    } else {
        State::Different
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
        let prev = PreviousResult { outcome: Outcome::Reply, reply: Some("x".into()) };
        assert_eq!(derive_state(Outcome::Unreachable, None, Some(&prev)), State::NotOnThisMachine);
        assert_eq!(derive_state(Outcome::Absent, None, Some(&prev)), State::Gone);
    }

    #[test]
    fn first_answer_is_a_baseline_not_a_same() {
        assert_eq!(derive_state(Outcome::Reply, Some("x"), None), State::Baseline);
    }

    #[test]
    fn first_reply_after_an_absence_is_a_baseline() {
        // The epoch rule. Even though the reply is byte-identical to the last
        // REPLY, an absence happened in between and nobody observed continuity
        // across it.
        for gap in [Outcome::Absent, Outcome::Unreachable] {
            let prev = PreviousResult { outcome: gap, reply: None };
            assert_eq!(derive_state(Outcome::Reply, Some("x"), Some(&prev)), State::Baseline);
        }
    }

    #[test]
    fn same_and_different_compare_canonical_forms() {
        let prev = PreviousResult { outcome: Outcome::Reply, reply: Some("a\nb".into()) };
        assert_eq!(derive_state(Outcome::Reply, Some("a\r\nb"), Some(&prev)), State::Same);
        assert_eq!(derive_state(Outcome::Reply, Some("a\nc"), Some(&prev)), State::Different);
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
            State::Different
        );
    }

    #[test]
    fn an_empty_reply_is_a_reply_and_can_be_same() {
        let prev = PreviousResult { outcome: Outcome::Reply, reply: Some(String::new()) };
        assert_eq!(derive_state(Outcome::Reply, Some(""), Some(&prev)), State::Same);
    }
}
