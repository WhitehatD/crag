//! What a server may destroy: retention, and the legal holds that stop it.

use crate::Error;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::num::NonZeroU32;

const DAY: u64 = 24 * 60 * 60 * 1000;

/// The rules of one core.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Policy {
    /// How many days an entry is kept before the server may destroy it.
    /// `None` keeps entries for ever. There is no 0, which some would mean as
    /// "no limit" and others as "at once".
    pub keep_days: Option<NonZeroU32>,
    pub holds: Vec<Hold>,
}

/// An order to destroy nothing of what it is on, until it is released.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Hold {
    pub on: Scope,
    /// Why: the matter it was placed for.
    pub reason: String,
    /// Who placed it.
    pub by: String,
    /// When.
    pub at: u64,
}

/// What a hold is on, within its core.
///
/// Names are compared without regard to case, as crag does with subjects.
///
/// In JSON it is always an object, `{"type":"core"}` or
/// `{"type":"subject","name":"payroll"}`: a log store that gave a field one type
/// refuses an event where it has another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "name", rename_all = "snake_case")]
pub enum Scope {
    /// Everything in the core.
    Core,
    /// The notes on this subject.
    Subject(String),
    /// What this writer wrote: any of the names in [`Entry::writer`]. One that
    /// the server has for nobody holds nothing, so refuse to place that.
    Writer(String),
}

/// What a server knows of an entry that it might destroy.
#[derive(Debug, Clone, Copy)]
pub struct Entry<'a> {
    /// When the server got it. Not the time in the entry, which is the
    /// writer's own claim: a wrong clock there would have it destroyed early.
    pub received_at: u64,
    /// `None` when the server cannot tell, because the entry is sealed. An
    /// entry without a subject has `Some("")`.
    pub subject: Option<&'a str>,
    /// Every name the server has for who wrote it: the member's label, the
    /// key, the person an agent worked for. Empty when it cannot tell. Who
    /// *sent* the entry is not enough: members also send what others wrote.
    pub writer: &'a [&'a str],
}

/// Whether an entry may be destroyed, and why or why not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict<'a> {
    /// It stays. There is at least one reason, and when it is held, every hold
    /// that applies.
    Keep(Vec<Reason<'a>>),
    /// No hold applies, and it has been kept for as long as the core asks.
    MayShred {
        kept_days: NonZeroU32,
        /// Since when.
        since: u64,
    },
}

/// Why an entry stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason<'a> {
    /// The hold is on it.
    Held(&'a Hold),
    /// The hold is on a subject or a writer, and the server cannot tell
    /// whether this entry is one of them.
    MayBeHeld(&'a Hold),
    /// Retention has not run out. It does at this time.
    Until(u64),
    /// The core keeps its entries for ever.
    Forever,
}

impl Hold {
    /// Refuses a hold without a reason or without who placed it, and one on a
    /// name that is blank and so would hold nothing.
    pub fn new(on: Scope, reason: &str, by: &str, at: u64) -> Result<Hold, Error> {
        let blank = |text: &str| text.trim().is_empty();
        match &on {
            Scope::Subject(name) if blank(name) => return Err(Error::Hold("which subject")),
            Scope::Writer(name) if blank(name) => return Err(Error::Hold("which writer")),
            _ if blank(reason) => return Err(Error::Hold("a reason")),
            _ if blank(by) => return Err(Error::Hold("who placed it")),
            _ => {}
        }
        Ok(Hold {
            on,
            reason: reason.into(),
            by: by.into(),
            at,
        })
    }

    /// Why it keeps this entry, if it does.
    fn keeps(&self, entry: &Entry<'_>) -> Option<Reason<'_>> {
        let (known, on_it) = match &self.on {
            Scope::Core => (true, true),
            Scope::Subject(name) => (
                entry.subject.is_some(),
                entry.subject.is_some_and(|s| same(s, name)),
            ),
            Scope::Writer(name) => (
                !entry.writer.is_empty(),
                entry.writer.iter().any(|w| same(w, name)),
            ),
        };
        match (known, on_it) {
            (_, true) => Some(Reason::Held(self)),
            (false, _) => Some(Reason::MayBeHeld(self)),
            (true, false) => None,
        }
    }
}

/// Whether two names are one in lower case, which is how crag stores a subject.
fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim(), b.trim());
    // A sweep asks this for every entry and hold, so names in ASCII, which
    // nearly all are, are not copied.
    match a.is_ascii() && b.is_ascii() {
        true => a.eq_ignore_ascii_case(b),
        false => a.to_lowercase() == b.to_lowercase(),
    }
}

impl Policy {
    /// Whether the server may destroy this entry by itself, now that its time
    /// may be over. A hold always wins over retention.
    pub fn evaluate(&self, entry: &Entry<'_>, now: u64) -> Verdict<'_> {
        let held = self.holding(entry);
        if !held.is_empty() {
            return Verdict::Keep(held);
        }
        let Some(kept_days) = self.keep_days else {
            return Verdict::Keep(vec![Reason::Forever]);
        };
        let since = entry
            .received_at
            .saturating_add(u64::from(kept_days.get()) * DAY);
        if now < since {
            return Verdict::Keep(vec![Reason::Until(since)]);
        }
        Verdict::MayShred { kept_days, since }
    }

    /// The holds that keep this entry, whoever asks for it to be destroyed. A
    /// member may delete before retention runs out, but not what is held.
    pub fn holding(&self, entry: &Entry<'_>) -> Vec<Reason<'_>> {
        self.holds.iter().filter_map(|h| h.keeps(entry)).collect()
    }
}

/// For the audit log, and for whoever runs the core. A hold can be confidential:
/// tell a member who wanted to delete something only that a hold keeps it.
impl fmt::Display for Reason<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Reason::Held(hold) => write!(f, "legal hold by {}: {}", hold.by, hold.reason),
            Reason::MayBeHeld(hold) => {
                let what = match hold.on {
                    Scope::Writer(_) => "writer",
                    _ => "subject",
                };
                write!(
                    f,
                    "legal hold by {}: {} (this server cannot see the entry's {what})",
                    hold.by, hold.reason
                )
            }
            Reason::Until(_) => f.write_str("its retention time has not run out"),
            Reason::Forever => f.write_str("this core keeps its entries for ever"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_797_926_400_000;

    fn hold(on: Scope) -> Hold {
        Hold::new(on, "Acme v. Initech", "sarah", NOW - 5).unwrap()
    }

    fn policy(keep_days: u32, holds: Vec<Hold>) -> Policy {
        Policy {
            keep_days: NonZeroU32::new(keep_days),
            holds,
        }
    }

    fn entry(days_old: u64) -> Entry<'static> {
        Entry {
            received_at: NOW - days_old * DAY,
            subject: Some("deploy.database"),
            writer: &["emily", "ed25519:4f1c"],
        }
    }

    fn on(subject: &str) -> Scope {
        Scope::Subject(subject.into())
    }

    fn by(writer: &str) -> Scope {
        Scope::Writer(writer.into())
    }

    #[test]
    fn without_a_hold_the_age_decides() {
        let ninety = policy(90, vec![]);
        let old = entry(90);
        let since = old.received_at + 90 * DAY;
        let may = Verdict::MayShred {
            kept_days: NonZeroU32::new(90).unwrap(),
            since,
        };
        assert_eq!(ninety.evaluate(&old, since), may);
        assert_eq!(ninety.evaluate(&old, since + 1000 * DAY), may);
        let early = ninety.evaluate(&old, since - 1);
        assert_eq!(early, Verdict::Keep(vec![Reason::Until(since)]));
    }

    #[test]
    fn a_core_without_retention_keeps_everything() {
        let kept = Policy::default();
        let verdict = kept.evaluate(&entry(10_000), NOW);
        assert_eq!(verdict, Verdict::Keep(vec![Reason::Forever]));
    }

    #[test]
    fn an_entry_from_the_future_is_kept() {
        let p = policy(1, vec![]);
        for received_at in [NOW + 1, u64::MAX] {
            let entry = Entry {
                received_at,
                ..entry(0)
            };
            assert!(matches!(p.evaluate(&entry, NOW), Verdict::Keep(_)));
        }
        // The longest retention there is does not overflow into "over".
        let p = policy(u32::MAX, vec![]);
        assert!(matches!(p.evaluate(&entry(9999), NOW), Verdict::Keep(_)));
    }

    #[test]
    fn a_hold_wins_over_retention() {
        for scope in [
            Scope::Core,
            on("deploy.database"),
            on(" Deploy.Database"),
            by("emily"),
            by("ED25519:4F1C "),
        ] {
            let p = policy(1, vec![hold(scope.clone())]);
            let verdict = p.evaluate(&entry(5000), NOW);
            let held = Verdict::Keep(vec![Reason::Held(&p.holds[0])]);
            assert_eq!(verdict, held, "{scope:?}");
            assert_eq!(p.holding(&entry(5000)), [Reason::Held(&p.holds[0])]);
        }
    }

    #[test]
    fn names_are_one_in_lower_case_in_any_script() {
        for (a, b) in [
            ("Zoë", "ZOË"),
            ("ΟΔΟΣ", "οδος"),
            // The sign for kelvin, whose lower case is an ASCII k.
            ("\u{212a}ey", "KEY"),
            ("\u{a0}Payroll\n", "payroll"),
        ] {
            assert!(same(a, b) && same(b, a), "{a} {b}");
        }
        for (a, b) in [("Zoë", "Zoe"), ("pay roll", "payroll"), ("", "x")] {
            assert!(!same(a, b) && !same(b, a), "{a} {b}");
        }
    }

    #[test]
    fn a_hold_on_something_else_holds_nothing() {
        for scope in [
            on("deploy"),
            on("deploy.database.v2"),
            on("emily"),
            by("josh"),
            by("emil"),
            by("deploy.database"),
        ] {
            let p = policy(1, vec![hold(scope.clone())]);
            let verdict = p.evaluate(&entry(5000), NOW);
            assert!(matches!(verdict, Verdict::MayShred { .. }), "{scope:?}");
            assert!(p.holding(&entry(5000)).is_empty());
        }
    }

    #[test]
    fn what_the_server_cannot_tell_is_held() {
        let p = policy(1, vec![hold(on("payroll")), hold(by("josh"))]);
        let [subject, writer] = [0, 1].map(|i| Reason::MayBeHeld(&p.holds[i]));
        let known = entry(5000);
        assert!(matches!(p.evaluate(&known, NOW), Verdict::MayShred { .. }));

        let no_subject = Entry {
            subject: None,
            ..known
        };
        assert_eq!(p.evaluate(&no_subject, NOW), Verdict::Keep(vec![subject]));
        let no_writer = Entry {
            writer: &[],
            ..known
        };
        assert_eq!(p.evaluate(&no_writer, NOW), Verdict::Keep(vec![writer]));
        let sealed = Entry {
            subject: None,
            ..no_writer
        };
        assert_eq!(p.holding(&sealed), [subject, writer]);

        // Known to have no subject is not the same as unknown.
        let none = Entry {
            subject: Some(""),
            ..known
        };
        assert!(p.holding(&none).is_empty());
    }

    #[test]
    fn every_hold_that_applies_is_named_and_releasing_one_leaves_the_other() {
        let mut p = policy(
            1,
            vec![hold(by("emily")), hold(by("josh")), hold(Scope::Core)],
        );
        let both = [Reason::Held(&p.holds[0]), Reason::Held(&p.holds[2])];
        assert_eq!(p.evaluate(&entry(9), NOW), Verdict::Keep(both.to_vec()));
        p.holds.remove(2);
        assert_eq!(p.holding(&entry(9)), [Reason::Held(&p.holds[0])]);
        p.holds.remove(0);
        assert!(p.holding(&entry(9)).is_empty());
    }

    #[test]
    fn a_hold_says_what_why_and_who() {
        let refused = |on, reason, by| Hold::new(on, reason, by, NOW).unwrap_err();
        assert_eq!(
            refused(on(" "), "matter 7", "sarah"),
            Error::Hold("which subject")
        );
        assert_eq!(
            refused(by(""), "matter 7", "sarah"),
            Error::Hold("which writer")
        );
        assert_eq!(
            refused(Scope::Core, " \n", "sarah"),
            Error::Hold("a reason")
        );
        let e = refused(Scope::Core, "matter 7", "");
        assert_eq!(e.to_string(), "a legal hold needs who placed it");
    }

    #[test]
    fn reasons_read_as_sentences() {
        let holds = [hold(Scope::Core), hold(on("x")), hold(by("x"))];
        let said = |reason: Reason<'_>| reason.to_string();
        assert_eq!(
            said(Reason::Held(&holds[0])),
            "legal hold by sarah: Acme v. Initech"
        );
        assert!(said(Reason::MayBeHeld(&holds[1])).ends_with("see the entry's subject)"));
        assert!(said(Reason::MayBeHeld(&holds[2])).ends_with("see the entry's writer)"));
    }
}
