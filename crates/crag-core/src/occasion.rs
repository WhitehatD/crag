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
    Changed { run_length: usize },

    /// This question never settles on an answer. crag knows it differed on
    /// each of its last N asks; the agent decides whether it is still the right
    /// question to keep asking.
    KeepsChanging { run_length: usize },

    /// crag has never once had anywhere to look. Every result this check has
    /// ever produced, across every lane, is `not here`.
    ///
    /// `not here` is silent by design, and that is right for "that repo is not
    /// on this laptop" — the check is simply waiting for a machine that can
    /// see it. It is wrong for a check that can resolve NOWHERE: a relative
    /// path with no project to resolve against is silent on every machine
    /// forever. Those two are the same state and opposite situations, and only
    /// the shape of a whole history tells them apart.
    NowhereToLook { attempts: usize },

    /// A question only the agent can answer, that nobody has ever answered.
    ///
    /// This is the CAPABILITY boundary sitting still. crag cannot run a
    /// command or make a judgment, so it can do exactly one thing with such a
    /// question: hand it over. Without this occasion it never does — the
    /// check renders its `unanswered` state beside its note forever and is
    /// never actually PUT to anyone. Measured on the live ledger the day this
    /// was added: 16 of 23 agent-answerable checks had never been answered
    /// once, and the whole corpus held 3,996 results crag measured itself
    /// against 7 the agent had ever given back.
    NeverAnswered,

    /// A question only the agent can answer, answered before, whose answer
    /// is due again: what it reads changed since, or its cadence elapsed.
    /// THE-LOOP §4: delivered "when its target changes or on a cadence, never
    /// per prompt".
    Due { why: DueBecause },
}

/// Why an answered question is due again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DueBecause {
    /// Something it reads changed since it was last answered.
    TargetChanged,
    /// It was last answered this many whole days ago, at or past its cadence.
    Cadence { days: u64 },
}

/// The default number of days after which an answered question is asked
/// again, when its spec names no `every_days`.
pub const DEFAULT_CADENCE_DAYS: u64 = 7;

/// Whether an agent-answered question is due again. `age_days` is how long
/// ago it was last answered; `target_changed` whether anything it reads moved
/// since then. `None` for a kind crag reads itself, and for one never
/// answered — that is [`never_answered`]'s occasion.
pub fn due(
    kind: crate::Kind,
    age_days: Option<u64>,
    target_changed: bool,
    cadence_days: u64,
) -> Option<Occasion> {
    if kind.is_readable() {
        return None;
    }
    let days = age_days?;
    if target_changed {
        return Some(Occasion::Due {
            why: DueBecause::TargetChanged,
        });
    }
    (days >= cadence_days).then_some(Occasion::Due {
        why: DueBecause::Cadence { days },
    })
}

impl Occasion {
    pub fn kind(&self) -> &'static str {
        match self {
            Occasion::Changed { .. } => "changed",
            Occasion::KeepsChanging { .. } => "keeps_changing",
            Occasion::NowhereToLook { .. } => "nowhere_to_look",
            Occasion::NeverAnswered => "never_answered",
            Occasion::Due { .. } => "due",
        }
    }

    /// The one question crag cannot answer, handed over verbatim.
    pub fn asks(&self) -> &'static str {
        match self {
            Occasion::Changed { .. } => "what does this change mean?",
            Occasion::KeepsChanging { .. } => "is this still the right question to keep asking?",
            Occasion::NowhereToLook { .. } => {
                "can this question resolve on any machine, as written?"
            }
            Occasion::NeverAnswered | Occasion::Due { .. } => {
                "run this and report what came back, with whether it holds"
            }
        }
    }
}

/// The occasion for a question only the agent can answer that nobody has.
///
/// Not derived from a lane's history like the others, because it is defined by
/// the ABSENCE of one: a check nobody has answered has no results, and often
/// no lane at all, so a per-lane derivation can never see it. The caller
/// supplies the two facts instead — what the check's kind is, and how many
/// results it has anywhere.
pub fn never_answered(kind: crate::Kind, results_anywhere: usize) -> Option<Occasion> {
    (!kind.is_readable() && results_anywhere == 0).then_some(Occasion::NeverAnswered)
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
        .take_while(|a| a.state == State::Changed)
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
    if history.iter().all(|a| a.state == State::NotHere) {
        out.push(Occasion::NowhereToLook {
            attempts: history.len(),
        });
        return out;
    }

    let run = run_length(history);
    if run > 0 {
        out.push(Occasion::Changed { run_length: run });
        if run >= UNSETTLED_RUN {
            out.push(Occasion::KeepsChanging { run_length: run });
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
        assert_eq!(run_length(&h(&[Changed, Changed, Same, Changed])), 2);
        assert_eq!(run_length(&h(&[Same, Changed, Changed])), 0);
        assert_eq!(run_length(&h(&[])), 0);
        assert_eq!(run_length(&h(&[Changed])), 1);
    }

    #[test]
    fn a_gone_breaks_a_run_because_it_broke_the_continuity() {
        use State::*;
        // The absence is an epoch boundary. Whatever differed before it is a
        // different thing's life, and counting across would assert a
        // continuity nobody observed.
        assert_eq!(run_length(&h(&[Changed, Gone, Changed, Changed])), 1);
    }

    #[test]
    fn unsettled_fires_at_six_and_not_at_five() {
        use State::*;
        let five = h(&[Changed; 5]);
        assert_eq!(
            occasions_for_lane(&five),
            vec![Occasion::Changed { run_length: 5 }],
            "five differents is a diff, not yet a bad question"
        );

        let six = h(&[Changed; 6]);
        assert_eq!(
            occasions_for_lane(&six),
            vec![
                Occasion::Changed { run_length: 6 },
                Occasion::KeepsChanging { run_length: 6 },
            ],
            "the run travels WITH the diff — unsettled never replaces different"
        );
    }

    #[test]
    fn a_check_that_never_had_a_vantage_is_not_a_quiet_check() {
        use State::*;
        assert_eq!(
            occasions_for_lane(&h(&[NotHere; 4])),
            vec![Occasion::NowhereToLook { attempts: 4 }]
        );
        // One real answer anywhere in its life and it was never vantage-less:
        // it is a check on a repo that comes and goes, which is silent by
        // design and correctly so.
        assert!(occasions_for_lane(&h(&[NotHere, Same, NotHere])).is_empty());
    }

    #[test]
    fn a_fresh_answer_retires_no_vantage_on_the_spot() {
        use State::*;
        // Why refresh-on-delivery is an invariant and not an optimisation.
        // A check repaired but not re-asked has a history that is entirely out
        // of reach, and deriving over it alone says "this can never resolve
        // anywhere" about a check that answers immediately. Measured on the
        // live ledger: 317 such occasions, 246 of them false.
        let stale = h(&[NotHere; 9]);
        assert_eq!(
            occasions_for_lane(&stale),
            vec![Occasion::NowhereToLook { attempts: 9 }]
        );

        let mut refreshed = vec![Attempt { state: FirstLook }];
        refreshed.extend(stale);
        assert!(
            occasions_for_lane(&refreshed).is_empty(),
            "one real answer proves the vantage exists; the occasion must go quiet"
        );
    }

    #[test]
    fn a_settled_check_is_silent() {
        use State::*;
        assert!(occasions_for_lane(&h(&[Same, Same, Changed])).is_empty());
        assert!(occasions_for_lane(&h(&[FirstLook])).is_empty());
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
        let sixty = h(&[Changed; 60]);
        let occasions = occasions_for_lane(&sixty);
        assert!(occasions.contains(&Occasion::Changed { run_length: 60 }));
        assert!(occasions.contains(&Occasion::KeepsChanging { run_length: 60 }));
    }

    #[test]
    fn an_answered_question_is_due_when_its_target_moves_or_its_cadence_elapses() {
        use crate::Kind;
        assert_eq!(
            due(Kind::Judged, Some(1), true, 7),
            Some(Occasion::Due {
                why: DueBecause::TargetChanged
            })
        );
        assert_eq!(
            due(Kind::Judged, Some(7), false, 7),
            Some(Occasion::Due {
                why: DueBecause::Cadence { days: 7 }
            })
        );
        assert_eq!(due(Kind::Judged, Some(6), false, 7), None);
        assert_eq!(
            due(Kind::Judged, None, true, 7),
            None,
            "never answered is its own occasion"
        );
        assert_eq!(
            due(Kind::Path, Some(30), true, 7),
            None,
            "crag reads that itself"
        );
    }

    #[test]
    fn a_question_only_the_agent_can_answer_is_put_to_them_until_it_has_been() {
        assert_eq!(
            never_answered(crate::Kind::CommandOutput, 0),
            Some(Occasion::NeverAnswered)
        );
        assert_eq!(
            never_answered(crate::Kind::Judged, 0),
            Some(Occasion::NeverAnswered)
        );
        // One answer anywhere in its life and it is no longer unasked, even if
        // that lane's own history is what a per-lane view never sees at all.
        assert_eq!(never_answered(crate::Kind::CommandOutput, 1), None);
        // A kind crag can read itself is never this occasion's business, no
        // matter how many results it has.
        assert_eq!(never_answered(crate::Kind::FileContains, 0), None);
    }
}
