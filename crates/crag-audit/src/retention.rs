//! What a server may destroy: retention, and the legal holds that stop it.

use crate::Error;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::num::NonZeroU32;
use std::ops::Range;

const DAY: u64 = 24 * 60 * 60 * 1000;

/// The times that can be meant, in milliseconds: from 2026-04-01, when crag was
/// begun, to 2100. A time in seconds is before them and one in microseconds,
/// which crag's entries have, after them. A failed conversion that became 0
/// is outside as well.
const POSSIBLE: Range<u64> = 1_775_001_600_000..4_102_444_800_000;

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
/// Names are compared without regard to case, as crag does with subjects. A
/// writer has three kinds of name. A hold on one kind holds every entry of
/// which the server does not know that kind ([`Reason::MayBeHeld`]).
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
    /// What was signed with this Ed25519 key. It is the bytes, because a key
    /// has several spellings as text. In JSON they are lower-case hex.
    WriterKey(#[serde(with = "hex_key")] [u8; 32]),
    /// What the member with this label wrote.
    WriterLabel(String),
    /// What this person wrote, and what agents wrote that worked for them.
    Person(String),
}

mod hex_key {
    use crag_crypto::encoding::{hex, unhex};
    use serde::{de::Error, Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(key: &[u8; 32], to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&hex(key))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<[u8; 32], D::Error> {
        let key = unhex(&String::deserialize(from)?).ok();
        let key = key.and_then(|key| key.try_into().ok());
        key.ok_or_else(|| D::Error::custom("a key is 64 lower-case hex characters"))
    }
}

/// What a server knows of an entry that it might destroy. `None` is what it
/// does not know, and never means "none": a hold on that keeps the entry.
#[derive(Debug, Clone, Copy, Default)]
pub struct Entry<'a> {
    /// When the server got it, in milliseconds. Not the time in the entry,
    /// which is the writer's own claim: a wrong clock there would have it
    /// destroyed early.
    pub received_at: Option<u64>,
    /// `None` when the server cannot tell, because the entry is sealed. An
    /// entry without a subject has `Some("")`.
    pub subject: Option<&'a str>,
    /// The key that signed it. Who *sent* the entry is somebody else at times:
    /// members also send what others wrote.
    pub writer_key: Option<[u8; 32]>,
    /// The label of the member who wrote it. An empty one counts as `None`.
    pub writer_label: Option<&'a str>,
    /// The person who wrote it or whom the agent worked for. An empty one
    /// counts as `None`.
    pub person: Option<&'a str>,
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
    /// The hold is on a subject, a key, a label or a person, and the server
    /// does not know that of this entry.
    MayBeHeld(&'a Hold),
    /// Retention has not run out. It does at this time.
    Until(u64),
    /// The core keeps its entries for ever.
    Forever,
    /// The server does not know for how long it has had the entry: the time it
    /// came is missing, or that or the time now cannot be a time in
    /// milliseconds.
    UnknownAge,
}

impl Hold {
    /// Refuses a hold without a reason or without who placed it, and one on a
    /// name that is blank and so would hold nothing.
    pub fn new(on: Scope, reason: &str, by: &str, at: u64) -> Result<Hold, Error> {
        let blank = |text: &str| text.trim().is_empty();
        match &on {
            Scope::Subject(name) if blank(name) => return Err(Error::Hold("which subject")),
            Scope::WriterLabel(name) | Scope::Person(name) if blank(name) => {
                return Err(Error::Hold("which writer"))
            }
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
        let named = |of: Option<&str>, name| {
            let of = of.filter(|of| !of.trim().is_empty())?;
            Some(same(of, name))
        };
        // `None` when the server cannot tell.
        let on_it = match &self.on {
            Scope::Core => Some(true),
            Scope::Subject(name) => entry.subject.map(|of| same(of, name)),
            Scope::WriterKey(key) => entry.writer_key.map(|of| of == *key),
            Scope::WriterLabel(name) => named(entry.writer_label, name),
            Scope::Person(name) => named(entry.person, name),
        };
        match on_it {
            Some(true) => Some(Reason::Held(self)),
            Some(false) => None,
            None => Some(Reason::MayBeHeld(self)),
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
        let received_at = entry.received_at.filter(|at| POSSIBLE.contains(at));
        let Some(received_at) = received_at.filter(|_| POSSIBLE.contains(&now)) else {
            return Verdict::Keep(vec![Reason::UnknownAge]);
        };
        let since = received_at + u64::from(kept_days.get()) * DAY;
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

/// For whoever runs the server. A hold can be confidential: tell a member who
/// wanted to delete something only that a hold keeps it, also when they own the
/// core. In the audit log it goes into [`Refused::held`], which does the same.
///
/// [`Refused::held`]: crate::Refused::held
impl fmt::Display for Reason<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Reason::Held(hold) => write!(f, "legal hold by {}: {}", hold.by, hold.reason),
            Reason::MayBeHeld(hold) => {
                let what = match hold.on {
                    Scope::Core | Scope::Subject(_) => "its subject",
                    Scope::WriterKey(_) => "its writer's key",
                    Scope::WriterLabel(_) => "its writer's label",
                    Scope::Person(_) => "which person it is from",
                };
                write!(
                    f,
                    "legal hold by {}: {} (this server does not know {what})",
                    hold.by, hold.reason
                )
            }
            Reason::Until(_) => f.write_str("its retention time has not run out"),
            Reason::Forever => f.write_str("this core keeps its entries for ever"),
            Reason::UnknownAge => f.write_str("this server does not know how old it is"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In 2044, so that an entry can be thousands of days old.
    const NOW: u64 = 2_350_000_000_000;
    const EMILY: [u8; 32] = [0x4f; 32];
    const JOSH: [u8; 32] = [0x1c; 32];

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
            received_at: Some(NOW - days_old * DAY),
            subject: Some("deploy.database"),
            writer_key: Some(EMILY),
            writer_label: Some("emily-laptop"),
            person: Some("Emily Carter"),
        }
    }

    fn on(subject: &str) -> Scope {
        Scope::Subject(subject.into())
    }

    fn label(label: &str) -> Scope {
        Scope::WriterLabel(label.into())
    }

    fn person(name: &str) -> Scope {
        Scope::Person(name.into())
    }

    #[test]
    fn without_a_hold_the_age_decides() {
        let ninety = policy(90, vec![]);
        let old = entry(90);
        let since = old.received_at.unwrap() + 90 * DAY;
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
        let verdict = kept.evaluate(&entry(5000), NOW);
        assert_eq!(verdict, Verdict::Keep(vec![Reason::Forever]));
    }

    #[test]
    fn an_entry_from_the_future_is_kept() {
        let p = policy(1, vec![]);
        for received_at in [NOW + 1, u64::MAX] {
            let entry = Entry {
                received_at: Some(received_at),
                ..entry(0)
            };
            assert!(matches!(p.evaluate(&entry, NOW), Verdict::Keep(_)));
        }
        // The longest retention there is does not overflow into "over".
        let p = policy(u32::MAX, vec![]);
        assert!(matches!(p.evaluate(&entry(5000), NOW), Verdict::Keep(_)));
    }

    /// Each of these made an entry look as old as 1970.
    #[test]
    fn an_entry_of_unknown_age_is_kept() {
        let p = policy(1, vec![]);
        let unknown = Verdict::Keep(vec![Reason::UnknownAge]);
        let in_seconds = NOW / 1000;
        for received_at in [None, Some(0), Some(in_seconds), Some(POSSIBLE.start - 1)] {
            let entry = Entry {
                received_at,
                ..entry(0)
            };
            assert_eq!(p.evaluate(&entry, NOW), unknown, "{received_at:?}");
        }
        // The clock can be read wrong as well. This one is in microseconds.
        assert_eq!(p.evaluate(&entry(0), NOW * 1000), unknown);
        assert_eq!(p.evaluate(&entry(0), 0), unknown);

        // From the first day crag had, a time is a time.
        let first = Entry {
            received_at: Some(POSSIBLE.start),
            ..entry(0)
        };
        let verdict = p.evaluate(&first, NOW);
        assert!(matches!(verdict, Verdict::MayShred { .. }));
    }

    #[test]
    fn a_hold_wins_over_retention() {
        for scope in [
            Scope::Core,
            on("deploy.database"),
            on(" Deploy.Database"),
            Scope::WriterKey(EMILY),
            label("EMILY-laptop "),
            person("emily carter"),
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
            on("Emily Carter"),
            Scope::WriterKey(JOSH),
            label("josh-laptop"),
            label("emily"),
            label("Emily Carter"),
            person("Josh Miller"),
            person("emily-laptop"),
        ] {
            let p = policy(1, vec![hold(scope.clone())]);
            let verdict = p.evaluate(&entry(5000), NOW);
            assert!(matches!(verdict, Verdict::MayShred { .. }), "{scope:?}");
            assert!(p.holding(&entry(5000)).is_empty());
        }
    }

    #[test]
    fn what_the_server_cannot_tell_is_held() {
        let on_others = [
            on("payroll"),
            Scope::WriterKey(JOSH),
            label("josh-laptop"),
            person("Josh Miller"),
        ];
        let p = policy(1, on_others.map(hold).to_vec());
        let known = entry(5000);
        assert!(matches!(p.evaluate(&known, NOW), Verdict::MayShred { .. }));

        // Each of them alone, whatever else the server knows of the writer.
        let without = [
            Entry {
                subject: None,
                ..known
            },
            Entry {
                writer_key: None,
                ..known
            },
            Entry {
                writer_label: None,
                ..known
            },
            Entry {
                person: None,
                ..known
            },
        ];
        for (entry, hold) in without.iter().zip(&p.holds) {
            let kept = Verdict::Keep(vec![Reason::MayBeHeld(hold)]);
            assert_eq!(p.evaluate(entry, NOW), kept, "{entry:?}");
        }
        let sealed = p.holding(&Entry::default());
        let all: Vec<_> = p.holds.iter().map(Reason::MayBeHeld).collect();
        assert_eq!(sealed, all);
    }

    #[test]
    fn a_name_that_is_empty_is_not_known() {
        let p = policy(1, vec![hold(label("josh-laptop")), hold(person("josh"))]);
        let empty = Entry {
            writer_label: Some(""),
            person: Some(" "),
            ..entry(5000)
        };
        let both = [0, 1].map(|i| Reason::MayBeHeld(&p.holds[i]));
        assert_eq!(p.holding(&empty), both);

        // To have no subject is something a server can know.
        let p = policy(1, vec![hold(on("payroll"))]);
        let no_subject = Entry {
            subject: Some(""),
            ..entry(5000)
        };
        assert!(p.holding(&no_subject).is_empty());
    }

    #[test]
    fn every_hold_that_applies_is_named_and_releasing_one_leaves_the_other() {
        let mut p = policy(
            1,
            vec![
                hold(person("Emily Carter")),
                hold(person("Josh Miller")),
                hold(Scope::Core),
            ],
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
        for blank in [label(""), person("\t")] {
            let error = refused(blank, "matter 7", "sarah");
            assert_eq!(error, Error::Hold("which writer"));
        }
        assert_eq!(
            refused(Scope::Core, " \n", "sarah"),
            Error::Hold("a reason")
        );
        let e = refused(Scope::Core, "matter 7", "");
        assert_eq!(e.to_string(), "a legal hold needs who placed it");
    }

    #[test]
    fn a_scope_has_one_form_as_json() {
        let key = "4f".repeat(32);
        for (scope, json) in [
            (Scope::Core, r#"{"type":"core"}"#.to_string()),
            (on("x"), r#"{"type":"subject","name":"x"}"#.into()),
            (label("x"), r#"{"type":"writer_label","name":"x"}"#.into()),
            (person("x"), r#"{"type":"person","name":"x"}"#.into()),
            (
                Scope::WriterKey(EMILY),
                format!(r#"{{"type":"writer_key","name":"{key}"}}"#),
            ),
        ] {
            assert_eq!(serde_json::to_string(&scope).unwrap(), json);
            assert_eq!(serde_json::from_str::<Scope>(&json).unwrap(), scope);
        }
        // Another spelling of a key is an error and not another key.
        for bad in [key.to_uppercase(), format!("ed25519:{key}"), "4f1c".into()] {
            let json = format!(r#"{{"type":"writer_key","name":"{bad}"}}"#);
            assert!(serde_json::from_str::<Scope>(&json).is_err(), "{bad}");
        }
    }

    #[test]
    fn reasons_read_as_sentences() {
        let said = |reason: Reason<'_>| reason.to_string();
        let whole = hold(Scope::Core);
        assert_eq!(
            said(Reason::Held(&whole)),
            "legal hold by sarah: Acme v. Initech"
        );
        for (scope, end) in [
            (on("x"), "does not know its subject)"),
            (Scope::WriterKey(JOSH), "does not know its writer's key)"),
            (label("x"), "does not know its writer's label)"),
            (person("x"), "does not know which person it is from)"),
        ] {
            let hold = hold(scope);
            assert!(said(Reason::MayBeHeld(&hold)).ends_with(end), "{end}");
        }
    }
}
