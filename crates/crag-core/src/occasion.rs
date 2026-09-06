//! What crag puts in front of the agent.
//!
//! One shape, every time: **crag states something it knows for certain, and
//! hands over the one question it cannot answer.**
//!
//! Every occasion here is DERIVED from results already in the ledger. Nothing
//! is stored, nothing is scored, and nothing counts what the agent did — a run
//! length counts what the world kept answering, never whether an offer was
//! taken or declined. Recording "offered, not answered" is exactly the thing
//! the design excludes, which is why nothing here writes at delivery time.
//!
//! And crag counts; it never suppresses. Monitoring solves a flood by muting —
//! flap detection, flaky-test quarantine — and both are the conclusion *this
//! signal is not worth showing you*, which is how a quarantine becomes a
//! permanent skip list. crag cannot make that call, because a check answering
//! differently every time might be the most important one in the ledger:
//! "is that key still absent from this repo?" flipping is not noise, it is the
//! emergency. The flood is answered by the fix being one call, offered next to
//! the noise, every time the noise arrives.

use crate::reply::State;

/// A question never settles after this many consecutive `different` results in
/// one lane.
///
/// Normative, not illustrative, and identical for every check. A per-check
/// threshold would be crag holding an opinion about which of your checks are
/// worth believing.
pub const UNSETTLED_RUN: usize = 6;

/// What crag is handing over. Distinct from [`State`], which says what happened
/// to one attempt — these are different channels, and a check can be in one
/// state and surfaced under an occasion that does not match it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Occasion {
    /// A check you kept now answers differently. crag knows both replies; the
    /// agent reads the diff and decides what it means.
    Different { run_length: usize },

    /// This question never settles on an answer. crag knows it differed on
    /// each of its last N asks; the agent decides whether it is still the right
    /// question to keep asking.
    Unsettled { run_length: usize },

    /// This check has never once had a vantage. Every result it has ever
    /// produced, across every lane, is `not on this machine`.
    ///
    /// `not on this machine` is silent by design, and that is right for "that
    /// repo is not on this laptop" — the check is simply waiting for a machine
    /// that can see it. It is wrong for a check that can never resolve
    /// ANYWHERE: a relative path with no project to resolve against will be
    /// silent on every machine forever. A check with no vantage is not a quiet
    /// check, and only the shape of its whole history tells the two apart.
    NoVantage { attempts: usize },
}

impl Occasion {
    pub fn kind(&self) -> &'static str {
        match self {
            Occasion::Different { .. } => "different",
            Occasion::Unsettled { .. } => "unsettled",
            Occasion::NoVantage { .. } => "no_vantage",
        }
    }

    /// The one question crag cannot answer, handed over verbatim.
    pub fn asks(&self) -> &'static str {
        match self {
            Occasion::Different { .. } => "what does this change mean?",
            Occasion::Unsettled { .. } => "is this still the right question to keep asking?",
            Occasion::NoVantage { .. } => "can this question resolve on any machine, as written?",
        }
    }
}

/// One recorded attempt, newest first, as the derived views read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attempt {
    pub state: State,
}

/// How many consecutive `different` results sit at the head of this lane.
///
/// Read off the results already there. A run counts what the world kept
/// answering — it is not a score, and it does not reset because anyone looked.
pub fn run_length(history: &[Attempt]) -> usize {
    history
        .iter()
        .take_while(|a| a.state == State::Different)
        .count()
}

/// Every occasion this lane's history supports, in the order they should be
/// handed over.
///
/// `unsettled` does not replace `different` — the run length travels WITH the
/// diff it describes, so the agent can triage without crag ranking anything.
pub fn occasions_for_lane(history: &[Attempt]) -> Vec<Occasion> {
    let mut out = Vec::new();

    if history.is_empty() {
        return out;
    }

    // A check with no vantage, ever. Only the whole history distinguishes this
    // from a check that is merely quiet right now.
    if history.iter().all(|a| a.state == State::NotOnThisMachine) {
        out.push(Occasion::NoVantage {
            attempts: history.len(),
        });
        return out;
    }

    let run = run_length(history);
    if run > 0 {
        out.push(Occasion::Different { run_length: run });
        if run >= UNSETTLED_RUN {
            out.push(Occasion::Unsettled { run_length: run });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(states: &[State]) -> Vec<Attempt> {
        states.iter().map(|&state| Attempt { state }).collect()
    }

    #[test]
    fn a_run_counts_only_the_head_of_the_lane() {
        use State::*;
        assert_eq!(run_length(&h(&[Different, Different, Same, Different])), 2);
        assert_eq!(run_length(&h(&[Same, Different, Different])), 0);
        assert_eq!(run_length(&h(&[])), 0);
        assert_eq!(run_length(&h(&[Different])), 1);
    }

    #[test]
    fn a_gone_breaks_a_run_because_it_broke_the_continuity() {
        use State::*;
        // The absence is an epoch boundary. Whatever differed before it is a
        // different thing's life, and counting across would assert a
        // continuity nobody observed.
        assert_eq!(run_length(&h(&[Different, Gone, Different, Different])), 1);
    }

    #[test]
    fn unsettled_fires_at_six_and_not_at_five() {
        use State::*;
        let five = h(&[Different; 5]);
        assert_eq!(
            occasions_for_lane(&five),
            vec![Occasion::Different { run_length: 5 }],
            "five differents is a diff, not yet a bad question"
        );

        let six = h(&[Different; 6]);
        assert_eq!(
            occasions_for_lane(&six),
            vec![
                Occasion::Different { run_length: 6 },
                Occasion::Unsettled { run_length: 6 },
            ],
            "the run travels WITH the diff — unsettled never replaces different"
        );
    }

    #[test]
    fn a_check_that_never_had_a_vantage_is_not_a_quiet_check() {
        use State::*;
        assert_eq!(
            occasions_for_lane(&h(&[NotOnThisMachine; 4])),
            vec![Occasion::NoVantage { attempts: 4 }]
        );
        // One real answer anywhere in its life and it was never vantage-less:
        // it is a check on a repo that comes and goes, which is silent by
        // design and correctly so.
        assert!(occasions_for_lane(&h(&[NotOnThisMachine, Same, NotOnThisMachine])).is_empty());
    }

    #[test]
    fn a_fresh_answer_retires_no_vantage_on_the_spot() {
        use State::*;
        // Why refresh-on-delivery is an invariant and not an optimisation.
        // A check repaired but not re-asked has a history that is entirely out
        // of reach, and deriving over it alone says "this can never resolve
        // anywhere" about a check that answers immediately. Measured on the
        // live ledger: 317 such occasions, 246 of them false.
        let stale = h(&[NotOnThisMachine; 9]);
        assert_eq!(
            occasions_for_lane(&stale),
            vec![Occasion::NoVantage { attempts: 9 }]
        );

        let mut refreshed = vec![Attempt { state: Baseline }];
        refreshed.extend(stale);
        assert!(
            occasions_for_lane(&refreshed).is_empty(),
            "one real answer proves the vantage exists; the occasion must go quiet"
        );
    }

    #[test]
    fn a_settled_check_is_silent() {
        use State::*;
        assert!(occasions_for_lane(&h(&[Same, Same, Different])).is_empty());
        assert!(occasions_for_lane(&h(&[Baseline])).is_empty());
        assert!(occasions_for_lane(&h(&[Gone, Same])).is_empty());
        assert!(occasions_for_lane(&[]).is_empty());
    }

    #[test]
    fn nothing_here_is_ever_suppressed() {
        use State::*;
        // A check that has differed sixty times still surfaces its diff every
        // single time, with the count beside it. There is no threshold above
        // which crag goes quiet — that would be crag deciding the signal is
        // not worth showing.
        let sixty = h(&[Different; 60]);
        let occasions = occasions_for_lane(&sixty);
        assert!(occasions.contains(&Occasion::Different { run_length: 60 }));
        assert!(occasions.contains(&Occasion::Unsettled { run_length: 60 }));
    }
}
