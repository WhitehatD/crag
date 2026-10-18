//! What crag says about a statement: one of five facts, and nothing else.
//!
//! crag states what it observed, in the statement's own terms, with where
//! and when. It never concludes that a statement is false: a reading that
//! no longer finds what a statement names says the thing CHANGED, and
//! whether the statement still holds is the agent's to conclude (a function
//! renamed, a command removed on purpose).
//!
//! This module is the one place a check's reading becomes a word a person or
//! an agent reads. Every surface (the prompt block, the post-tool line,
//! every MCP reply, the status block in an instruction file, `crag check`,
//! the UI) renders through [`Fact`].

use crate::verdict::Verdict;

/// One statement's fact, as every surface says it. Ordered by what someone
/// acts on first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Fact {
    /// A thing the statement forbids is there: a forbidden file or import, a
    /// session rule broken, an answer the agent gave that a prohibition does
    /// not hold.
    Violated,
    /// What the statement names is no longer as it says: not there, or there
    /// with another value. What is there now is shown beside it.
    Changed,
    /// Only the agent can answer: never answered, its answer changed, or
    /// what the answer read changed since.
    Answer,
    /// What the statement names is there, as it says.
    Holds,
    /// crag cannot say, and says why ([`Unknown`]).
    Unknown,
}

impl Fact {
    pub const ALL: [Fact; 5] = [
        Fact::Violated,
        Fact::Changed,
        Fact::Answer,
        Fact::Holds,
        Fact::Unknown,
    ];

    /// The word as data carries it: `violated`, `changed`, `answer`,
    /// `holds`, `unknown`.
    pub fn as_str(self) -> &'static str {
        match self {
            Fact::Violated => "violated",
            Fact::Changed => "changed",
            Fact::Answer => "answer",
            Fact::Holds => "holds",
            Fact::Unknown => "unknown",
        }
    }

    /// The word as a line leads with it: `VIOLATED`, `CHANGED`, `ANSWER`,
    /// `HOLDS`, `UNKNOWN`.
    pub fn heading(self) -> &'static str {
        match self {
            Fact::Violated => "VIOLATED",
            Fact::Changed => "CHANGED",
            Fact::Answer => "ANSWER",
            Fact::Holds => "HOLDS",
            Fact::Unknown => "UNKNOWN",
        }
    }

    /// The word after a count: `2 changed`, `1 to answer`.
    pub fn counted(self) -> &'static str {
        match self {
            Fact::Answer => "to answer",
            Fact::Holds => "hold",
            f => f.as_str(),
        }
    }

    /// The fact [`Fact::as_str`] spells `s`.
    pub fn parse(s: &str) -> Option<Fact> {
        Fact::ALL.into_iter().find(|f| f.as_str() == s)
    }

    /// Whether someone is asked to act on it.
    pub fn asks_for_action(self) -> bool {
        matches!(self, Fact::Violated | Fact::Changed | Fact::Answer)
    }

    /// The fact of one check, from its latest reading's verdict
    /// ([`crate::verdict::verdict`]) and what is known about the check:
    ///
    /// * `judged`: the agent answers it, crag never reads it.
    /// * `absent`: the statement forbids the thing (`expect: absent`).
    /// * `trusted`: crag has seen the check hold at least once. A check crag
    ///   reads and never saw hold is `Unknown` whatever it read: it may be
    ///   reading the wrong thing, and crag says nothing from a reading it has
    ///   not established.
    /// * `anchored`: the statement names what the check reads
    ///   ([`crate::anchor`]). An unanchored check is `Unknown` whatever it
    ///   read: a change to something the statement never mentions is not a
    ///   change to what it says, so no fact about the statement comes of it.
    /// * `due`: an answer that held whose reads changed since, or that is
    ///   older than the check asks to be answered again.
    pub fn of(judged: bool, anchored: bool, trusted: bool, verdict: Verdict, due: bool) -> Fact {
        if !anchored {
            return Fact::Unknown;
        }
        if judged {
            return match verdict {
                Verdict::Holds if due => Fact::Answer,
                Verdict::Holds => Fact::Holds,
                // The agent's own ruling that the statement is not met.
                Verdict::Violated => Fact::Violated,
                Verdict::Stale | Verdict::Unproven | Verdict::Unanswered => Fact::Answer,
                Verdict::NotHere => Fact::Unknown,
            };
        }
        if !trusted {
            return Fact::Unknown;
        }
        match verdict {
            Verdict::Holds => Fact::Holds,
            Verdict::Stale => Fact::Changed,
            Verdict::Violated => Fact::Violated,
            Verdict::Unproven | Verdict::Unanswered | Verdict::NotHere => Fact::Unknown,
        }
    }
}

/// Why a check's fact is `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unknown {
    /// The statement does not name what the check reads: name it in the
    /// claim, or check what the statement does name.
    Unanchored,
    /// crag reads it and has never seen it hold: fix the check or retire it.
    NeverHeld,
    /// This machine cannot look: the repository is not here, the host does
    /// not answer.
    CannotLook,
    /// Nothing has been read yet.
    NotYet,
}

impl Unknown {
    /// Why a check whose fact is `Unknown` is unknown, from the same inputs
    /// as [`Fact::of`]; `None` for any other fact.
    pub fn of(judged: bool, anchored: bool, trusted: bool, verdict: Verdict) -> Option<Unknown> {
        if !anchored {
            return Some(Unknown::Unanchored);
        }
        match verdict {
            Verdict::NotHere => Some(Unknown::CannotLook),
            _ if judged => None,
            Verdict::Unproven | Verdict::Unanswered if trusted => Some(Unknown::NotYet),
            _ if !trusted => Some(Unknown::NeverHeld),
            _ => None,
        }
    }

    /// `not named by its statement`, `never seen to hold`, `cannot look
    /// from here`, `not read yet`.
    pub fn as_str(self) -> &'static str {
        match self {
            Unknown::Unanchored => "not named by its statement",
            Unknown::NeverHeld => "never seen to hold",
            Unknown::CannotLook => "cannot look from here",
            Unknown::NotYet => "not read yet",
        }
    }
}

/// How many statements of one source have each fact. A source is summarised
/// by these counts, never by a verdict of its own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Summary {
    counts: [usize; 5],
}

impl Summary {
    pub fn of(facts: impl IntoIterator<Item = Fact>) -> Summary {
        let mut s = Summary::default();
        for f in facts {
            s.counts[f as usize] += 1;
        }
        s
    }

    pub fn count(&self, fact: Fact) -> usize {
        self.counts[fact as usize]
    }

    pub fn total(&self) -> usize {
        self.counts.iter().sum()
    }

    /// The fact someone would act on first, or `None` for a source with no
    /// checks.
    pub fn first(&self) -> Option<Fact> {
        Fact::ALL.into_iter().find(|f| self.count(*f) > 0)
    }

    /// Whether at least half of what crag could look at is no longer as the
    /// source says: such a source ranks lower in recall. What only the agent
    /// answers, and what crag cannot say, count neither way.
    pub fn mostly_changed(&self) -> bool {
        let off = self.count(Fact::Violated) + self.count(Fact::Changed);
        off > 0 && 2 * off >= off + self.count(Fact::Holds)
    }

    /// `2 changed · 6 hold`, in the order of [`Fact::ALL`], zeros left
    /// out; `no checks` when there are none.
    pub fn line(&self) -> String {
        let parts: Vec<String> = Fact::ALL
            .into_iter()
            .filter(|f| self.count(*f) > 0)
            .map(|f| match (f, self.count(f)) {
                (Fact::Holds, 1) => "1 holds".to_string(),
                (f, n) => format!("{n} {}", f.counted()),
            })
            .collect();
        if parts.is_empty() {
            "no checks".into()
        } else {
            parts.join(" · ")
        }
    }

    /// The counts as data carries them: `{"violated": 0, "changed": 2, ...}`.
    pub fn json(&self) -> serde_json::Value {
        let mut m = serde_json::Map::new();
        for f in Fact::ALL {
            m.insert(f.as_str().to_string(), self.count(f).into());
        }
        serde_json::Value::Object(m)
    }

    /// The counts back from [`Summary::json`].
    pub fn from_json(v: &serde_json::Value) -> Summary {
        let mut s = Summary::default();
        for f in Fact::ALL {
            s.counts[f as usize] = v[f.as_str()].as_u64().unwrap_or(0) as usize;
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Verdict::*;

    #[test]
    fn a_check_crag_reads_says_what_it_saw_once_it_has_seen_it_hold() {
        let read = |trusted, v| Fact::of(false, true, trusted, v, false);
        assert_eq!(read(true, Holds), Fact::Holds);
        assert_eq!(read(true, Stale), Fact::Changed);
        assert_eq!(read(true, Violated), Fact::Violated);
        assert_eq!(read(true, NotHere), Fact::Unknown);
        assert_eq!(read(true, Unproven), Fact::Unknown);
        // Never seen to hold: whatever it read, crag says nothing from it.
        for v in [Holds, Stale, Violated, Unproven, NotHere] {
            assert_eq!(read(false, v), Fact::Unknown, "{v:?}");
            assert!(Unknown::of(false, true, false, v).is_some(), "{v:?}");
        }
        assert_eq!(
            Unknown::of(false, true, false, Stale),
            Some(Unknown::NeverHeld)
        );
        assert_eq!(
            Unknown::of(false, true, true, NotHere),
            Some(Unknown::CannotLook)
        );
        assert_eq!(
            Unknown::of(false, true, true, Unproven),
            Some(Unknown::NotYet)
        );
        assert_eq!(Unknown::of(false, true, true, Holds), None);
    }

    #[test]
    fn an_unanchored_check_says_nothing_about_its_statement_whatever_it_read() {
        for judged in [true, false] {
            for v in [Holds, Stale, Violated, Unproven, Unanswered, NotHere] {
                assert_eq!(
                    Fact::of(judged, false, true, v, false),
                    Fact::Unknown,
                    "{v:?}"
                );
                assert_eq!(
                    Unknown::of(judged, false, true, v),
                    Some(Unknown::Unanchored),
                    "{v:?}"
                );
            }
        }
    }

    #[test]
    fn a_judged_check_is_said_by_the_agents_answer_whatever_its_trust() {
        for trusted in [true, false] {
            let j = |_absent: bool, v, due| Fact::of(true, true, trusted, v, due);
            assert_eq!(j(false, Holds, false), Fact::Holds);
            assert_eq!(j(false, Holds, true), Fact::Answer, "due again");
            assert_eq!(j(false, Violated, false), Fact::Violated);
            assert_eq!(j(true, Violated, false), Fact::Violated, "a prohibition");
            assert_eq!(j(false, Stale, false), Fact::Answer, "its answer changed");
            assert_eq!(j(false, Unanswered, false), Fact::Answer);
            assert_eq!(j(false, Unproven, false), Fact::Answer);
        }
    }

    #[test]
    fn a_fact_parses_from_its_own_spelling_and_sorts_by_what_is_acted_on_first() {
        for f in Fact::ALL {
            assert_eq!(Fact::parse(f.as_str()), Some(f));
        }
        assert_eq!(Fact::parse("out of date"), None);
        let mut v = vec![
            Fact::Unknown,
            Fact::Holds,
            Fact::Changed,
            Fact::Answer,
            Fact::Violated,
        ];
        v.sort();
        assert_eq!(v, Fact::ALL.to_vec());
    }

    #[test]
    fn a_source_is_summarised_by_counts_never_by_a_verdict() {
        let s = Summary::of([Fact::Holds, Fact::Changed, Fact::Holds, Fact::Answer]);
        assert_eq!(s.line(), "1 changed · 1 to answer · 2 hold");
        assert_eq!(s.first(), Some(Fact::Changed));
        assert_eq!(s.total(), 4);
        assert_eq!(Summary::default().line(), "no checks");
        assert_eq!(Summary::default().first(), None);
        assert_eq!(Summary::from_json(&s.json()), s);
    }

    #[test]
    fn a_source_is_mostly_changed_when_half_of_what_crag_could_look_at_is_not_as_it_says() {
        assert!(Summary::of([Fact::Changed, Fact::Holds]).mostly_changed());
        assert!(!Summary::of([Fact::Changed, Fact::Holds, Fact::Holds]).mostly_changed());
        assert!(!Summary::of([Fact::Holds]).mostly_changed());
        assert!(!Summary::of([]).mostly_changed());
        assert!(!Summary::of([Fact::Answer, Fact::Unknown, Fact::Holds]).mostly_changed());
        assert!(Summary::of([Fact::Violated, Fact::Unknown]).mostly_changed());
    }
}
