//! Whether the first prompt of a session goes on with what the last one did.
//!
//! A prompt that does ("continue", "where were we", or a word about what was
//! done there) is told where to read it. One about anything else is not: an
//! agent that is pointed to a session reads it, needed or not.
//!
//! This is counted, in any language, and nothing is asked of what a word means.
//! The ledger's own index says how many notes, and how many passages of what was
//! said, have each word of the prompt. A word that is in many of them is an
//! everyday one. There is no list of phrases, and no score of likeness.

use super::State;
use crate::index;
use anyhow::Result;
use crag_find::words;
use rusqlite::Connection;
use std::collections::HashSet;

/// Below this many notes, or passages, they do not tell an everyday word from a
/// rare one, and are not asked.
const ENOUGH: u64 = 50;

/// A word in one of this many is an everyday one: "continue", "last", "today".
const EVERYDAY: u64 = 50;

/// A word in one of this many is too common to name a subject, or to be what two
/// sessions have in common.
const COMMON: u64 = 20;

/// A word names a subject when one in this many of the notes that have it are
/// labelled with it.
const LABELS: u64 = 5;

/// How many rare words a prompt with no subject may have: a slip of the finger, a
/// name, "yesterday".
const STRAY: usize = 1;

/// Whether `prompt` goes on with what `last` did: it names a file that session
/// touched, it has a word in common with it that is not common, or it has no
/// subject of its own.
///
/// It has one when a word of it names one, or when more than [`STRAY`] of its
/// words are rare. A word the ledger never met says nothing either way. So a
/// ledger that is nearly empty, or in another language, tells every session where
/// the last one stopped.
pub fn goes_on(conn: &Connection, prompt: &str, last: &State) -> Result<bool> {
    if names_a_file(prompt, last) {
        return Ok(true);
    }
    let words = words::query(prompt);
    let (notes, in_notes) = index::notes::held(conn, &words)?;
    let (said, in_said) = index::seen::held(conn, prompt)?;
    let words: Vec<Word> = words
        .iter()
        .zip(in_notes)
        .zip(in_said)
        .map(|((word, [notes_with, labelled]), said_with)| Word {
            word: *word,
            of: [(notes_with, notes), (said_with, said)],
            labelled,
        })
        .collect();

    // By chance alone a long prompt shares a word with anything. One counts only
    // where a prompt of this length would be expected to have less than one so
    // common.
    let chance = COMMON.max(words.len() as u64);
    let did = last.words();
    if words
        .iter()
        .any(|w| did.contains(&w.word) && !w.in_one_of(chance))
    {
        return Ok(true);
    }
    let rare = words.iter().filter(|w| w.met() && !w.in_one_of(EVERYDAY));
    Ok(rare.count() <= STRAY && !words.iter().any(Word::names))
}

/// A word of a prompt, and where the ledger has it.
struct Word {
    word: u32,
    /// How many notes have it, of how many; how many passages, of how many.
    of: [(u64, u64); 2],
    /// How many notes are labelled with it.
    labelled: u64,
}

impl Word {
    fn asked(&self) -> impl Iterator<Item = &(u64, u64)> {
        self.of.iter().filter(|(_, all)| *all >= ENOUGH)
    }

    fn met(&self) -> bool {
        self.asked().any(|(with, _)| *with > 0)
    }

    /// Whether one in `many` of the notes, or of the passages, has it.
    fn in_one_of(&self, many: u64) -> bool {
        self.asked().any(|(with, all)| with * many >= *all)
    }

    fn names(&self) -> bool {
        self.met()
            && self.labelled > 0
            && self.labelled * LABELS >= self.of[0].0
            && !self.in_one_of(COMMON)
    }
}

impl State {
    /// The words of everything that is known of what it did.
    fn words(&self) -> HashSet<u32> {
        let mut out = HashSet::new();
        let files = self.files.iter().map(|f| f.1.as_str());
        let asked = self.asked.iter().map(String::as_str);
        for text in files.chain(asked).chain([&*self.prompt, &*self.reply]) {
            words::each(text, |word, _, _| {
                out.insert(word);
            });
        }
        out
    }
}

/// Whether `prompt` has the name of a file `last` touched, ending and all.
fn names_a_file(prompt: &str, last: &State) -> bool {
    let between = |c: char| c.is_whitespace() || r#"/\"'`()[]{}<>,;:@"#.contains(c);
    let names: Vec<&str> = last
        .files
        .iter()
        .map(|(_, path)| path.rsplit('/').next().unwrap_or(path))
        .filter(|name| name.trim_start_matches('.').contains('.'))
        .collect();
    prompt
        .split(between)
        .map(|word| word.trim_end_matches(['.', '?', '!']))
        .any(|word| names.iter().any(|name| name.eq_ignore_ascii_case(word)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observe::{record_at, Observation, Seen};
    use crate::recall::save_note;
    use crate::record::NewNote;

    /// Subjects, each with what is said of it: once in what was said, and in four
    /// notes.
    const KNOWN: [(&str, &str); 30] = [
        ("kettle", "boils at ninety degrees"),
        ("teapot", "is green with a chipped lid"),
        ("invoice", "leaves on the first of the month"),
        ("refund", "is rounded half up"),
        ("gateway", "listens on port 5433"),
        ("backup", "is copied to the second disk"),
        ("release", "happens on Tuesday"),
        ("login", "locks after five tries"),
        ("carousel", "shows three slides"),
        ("newsletter", "goes to the subscribers"),
        ("thermostat", "holds nineteen degrees"),
        ("warehouse", "counts stock at noon"),
        ("payroll", "closes on the twentieth"),
        ("scanner", "reads both sides"),
        ("calendar", "starts on Monday"),
        ("voucher", "expires after a year"),
        ("elevator", "stops at the third floor"),
        ("compass", "points north"),
        ("printer", "prefers thick paper"),
        ("garden", "is watered at dawn"),
        ("ledger", "keeps every row"),
        ("satellite", "passes twice a day"),
        ("bakery", "opens before six"),
        ("violin", "needs new strings"),
        ("harbour", "freezes in January"),
        ("museum", "is free on Sundays"),
        ("tractor", "burns diesel"),
        ("lantern", "hangs by the door"),
        ("orchard", "gives pears"),
        ("puzzle", "misses one piece"),
    ];

    /// How people and agents talk of any of them, whatever they are.
    const TALK: [&str; 4] = [
        "lets continue with the last thing, where we left off",
        "Done. What is left goes on in the next session; say when to continue.",
        "look at what the last session did and go on from there",
        "I stopped here. To continue, open the last session.",
    ];

    fn empty() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    fn say(conn: &Connection, session: usize, text: &str) {
        let o = Observation {
            folder: "/w".into(),
            project: None,
            harness: None,
            session_id: Some(format!("s{session}")),
            seen: Seen::Message,
            tool: None,
            subject: None,
            text: text.into(),
            said_by: None,
        };
        record_at(conn, &o, "2026-01-01T00:00:00Z").unwrap();
    }

    fn with_notes(conn: &Connection) {
        for (i, (subject, what)) in KNOWN.iter().cycle().take(120).enumerate() {
            let headline = format!("The {subject} {what}");
            let story = format!("{headline}. Agreed in session {i}, and we continue so.");
            let new = NewNote {
                story: &story,
                note_type: "decision",
                headline: Some(&headline),
                subject: Some(subject),
                ..Default::default()
            };
            save_note(conn, &new).unwrap();
        }
        index::settle(conn).unwrap();
    }

    fn with_talk(conn: &Connection) {
        for i in 0..120 {
            let of = KNOWN.get(i).map(|k| format!("The {} {}. ", k.0, k.1));
            let everyday = TALK[i % TALK.len()];
            say(conn, i, &format!("{}{everyday}", of.unwrap_or_default()));
        }
    }

    /// Every kind of ledger that knows which words are everyday ones.
    fn ledgers() -> [(&'static str, Connection); 3] {
        let made = |fill: &[fn(&Connection)]| {
            let conn = empty();
            fill.iter().for_each(|f| f(&conn));
            conn
        };
        [
            ("notes and talk", made(&[with_notes, with_talk])),
            ("notes only", made(&[with_notes])),
            ("talk only", made(&[with_talk])),
        ]
    }

    /// A session that worked on the thermostat.
    fn last() -> State {
        State {
            files: vec![("house".into(), "src/heating/Thermostat.tsx".into())],
            asked: vec!["compass calibration".into()],
            prompt: "the violin sounds off".into(),
            reply: "The orchard is done. Shall I go on?".into(),
            ..Default::default()
        }
    }

    const NO_SUBJECT: [&str; 21] = [
        "continue",
        "Continue.",
        "where were we",
        "where were we?",
        "yes do it",
        "go on",
        "ok",
        "",
        "lets see where we left off in the last session and continue",
        "lets conitnue",
        "weiter",
        "wo waren wir stehen geblieben?",
        "où en étions-nous ?",
        "sí, hazlo",
        "continúa donde lo dejamos",
        "hai să continuăm de unde am rămas",
        "продолжай",
        "devam et",
        "继续",
        "続けて",
        "계속해",
    ];

    #[test]
    fn a_prompt_with_no_subject_goes_on_in_any_language_and_on_any_ledger() {
        for (which, conn) in ledgers().iter().chain(&[("empty", empty())]) {
            for prompt in NO_SUBJECT {
                assert!(goes_on(conn, prompt, &last()).unwrap(), "{which}: {prompt}");
            }
        }
    }

    #[test]
    fn a_prompt_about_something_else_does_not() {
        for (which, conn) in ledgers() {
            for prompt in [
                "does the gateway listen on the port of the warehouse?",
                "what is a refund rounded to, and when does an invoice leave?",
                "the printer and the scanner stopped in the last session, continue there",
            ] {
                assert!(
                    !goes_on(&conn, prompt, &last()).unwrap(),
                    "{which}: {prompt}"
                );
            }
        }
    }

    #[test]
    fn one_word_that_notes_are_labelled_with_is_a_subject() {
        let [(_, notes), _, (_, talk)] = ledgers();
        assert!(!goes_on(&notes, "fix the teapot", &last()).unwrap());
        // Without a note about it, it may as well be a slip of the finger.
        assert!(goes_on(&talk, "fix the teapot", &last()).unwrap());
    }

    #[test]
    fn a_prompt_that_shares_a_rare_word_or_a_file_goes_on() {
        for (which, conn) in ledgers() {
            for (by, prompt) in [
                ("a file's word", "is the thermostat as warm as the bakery?"),
                ("a search", "the compass, and the harbour in January"),
                ("the prompt", "tune the violin before the museum opens"),
                ("the reply", "the orchard, then the garden at dawn"),
                (
                    "a file",
                    "gateway, warehouse, refund: see heating\\thermostat.tsx.",
                ),
            ] {
                assert!(
                    goes_on(&conn, prompt, &last()).unwrap(),
                    "{which}, {by}: {prompt}"
                );
            }
            let nothing = State::default();
            let prompt = "tune the violin before the museum opens";
            assert!(!goes_on(&conn, prompt, &nothing).unwrap(), "{which}");
        }
    }

    #[test]
    fn a_long_prompt_shares_a_word_by_chance() {
        let (_, conn) = &ledgers()[0];
        let of = |n: usize| -> String {
            let all = KNOWN.iter().filter(|k| k.0 != "violin").take(n);
            let all: Vec<String> = all.map(|k| format!("The {} {}.", k.0, k.1)).collect();
            format!("{} And the violin.", all.join(" "))
        };
        let last = State {
            reply: "The violin is tuned.".into(),
            ..Default::default()
        };
        assert!(goes_on(conn, &of(2), &last).unwrap());
        assert!(!goes_on(conn, &of(29), &last).unwrap());
    }

    #[test]
    fn a_files_name_is_a_whole_word_with_its_ending() {
        let at = |path: &str| State {
            files: vec![("p".into(), path.into())],
            ..Default::default()
        };
        let last = at("src/hook.rs");
        for prompt in ["see `hook.rs`", "@src/hook.rs:12", "is it in Hook.rs?"] {
            assert!(names_a_file(prompt, &last), "{prompt}");
        }
        for prompt in ["see hook", "webhook.rs", "hook.rst"] {
            assert!(!names_a_file(prompt, &last), "{prompt}");
        }
        assert!(!names_a_file("the build", &at("build")));
        assert!(!names_a_file("the .env", &at(".env")));
    }
}
