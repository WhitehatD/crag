//! What a session was given of the past, so that it is not given it again.
//!
//! What ranks first of what was said ranks first for many prompts that share a
//! common word with it, and one session was handed the same words some twenty times
//! under prompts about something else. What a session has is given again only to a
//! prompt that is about it ([`about`]).
//!
//! It is kept where the notes shown are, `notes_shown`: a note by its number, and
//! anything else (words that were said, a page) by a number below zero made of its
//! name ([`key`]).
//!
//! A note counts as seen however it came: a hook showed it, the agent saved it, or a
//! reply of crag gave its words ([`hold`]). That lasts until the context of the session is
//! folded ([`super::Folds`]).

use crate::index::seen;
use crate::store::stamp;
use anyhow::Result;
use crag_find::words;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeSet, HashSet};

/// The number a thing that is no note goes by: `name` is what tells it from every
/// other of its `kind`. Always below zero.
pub fn key(kind: &str, name: &str) -> i64 {
    let hash = hash(kind.bytes().chain([0]).chain(name.bytes()));
    -((hash >> 1) as i64) - 1
}

/// FNV-1a, which every version of crag makes the same.
pub(super) fn hash(bytes: impl Iterator<Item = u8>) -> u64 {
    bytes.fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Writes down that `session` was given `keys` now: notes by their numbers, and what
/// else there is by its [`key`].
pub fn mark(conn: &Connection, session: &str, keys: impl Iterator<Item = i64>) -> Result<()> {
    let now = stamp::utcnow_iso();
    let mut mark = conn.prepare_cached(
        "INSERT INTO notes_shown (session_id, note_id, shown_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (session_id, note_id) DO UPDATE SET shown_at = ?3",
    )?;
    for key in keys {
        mark.execute(params![session, key, now])?;
    }
    Ok(())
}

/// What a note goes by that `session` has from somewhere else than a hook, beside its
/// number.
fn held(note: i64) -> i64 {
    key("held", &note.to_string())
}

/// Writes down that `session` has `notes` by itself: it saved them, or a reply of crag
/// gave it their words.
pub fn hold(conn: &Connection, session: &str, notes: &[i64]) -> Result<()> {
    mark(conn, session, notes.iter().flat_map(|n| [*n, held(*n)]))
}

/// The notes a session has seen.
#[derive(Debug, Default)]
pub struct Seen(HashSet<i64>);

impl Seen {
    /// Those `session` has seen since `folded`, in microseconds since 1970.
    pub fn since(conn: &Connection, session: &str, folded: u64) -> Result<Seen> {
        let sql = "SELECT note_id FROM notes_shown WHERE session_id = ?1 AND shown_at > ?2";
        let mut stmt = conn.prepare_cached(sql)?;
        let since = stamp::iso_of_micros(folded);
        let keys = stmt.query_map([session, &since], |r| r.get(0))?;
        Ok(Seen(keys.collect::<rusqlite::Result<_>>()?))
    }

    pub fn has(&self, note: i64) -> bool {
        self.0.contains(&note)
    }

    /// Whether it has the note by itself, and not only from a hook.
    fn holds(&self, note: i64) -> bool {
        self.0.contains(&held(note))
    }

    /// Those it has by itself.
    pub fn held(&self) -> impl Iterator<Item = i64> + '_ {
        self.0.iter().copied().filter(|note| self.holds(*note))
    }
}

/// How much of a note has to stand in a text for that to have given it: so many letters
/// and digits of its headline, or of the beginning of its story. Of one with fewer than
/// [`LEAST`] it cannot be told.
const OF_HEADLINE: usize = 30;
const OF_STORY: usize = 40;
const LEAST: usize = 20;

/// The most numbers of a text that are looked up.
const NUMBERS: usize = 400;

/// The notes whose own words stand in `reply`, which crag gave an agent. One it only
/// names by its number the agent has not read.
pub fn words_in(conn: &Connection, reply: &str) -> Result<Vec<i64>> {
    let numbers = reply
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.bytes().all(|b| b.is_ascii_digit()));
    let numbers: BTreeSet<i64> = numbers.filter_map(|n| n.parse().ok()).collect();
    let bare = |text: &str, most: usize| -> String {
        let letters = text.chars().flat_map(char::to_lowercase);
        letters.filter(|c| c.is_alphanumeric()).take(most).collect()
    };
    let said = bare(reply, usize::MAX);
    let stands = |text: &str, most: usize| {
        let opens = bare(text, most);
        opens.chars().count() >= LEAST && said.contains(&opens)
    };
    let mut note = conn.prepare_cached(
        "SELECT COALESCE(headline, ''), content FROM insights WHERE id = ?1 AND origin = 'ledger'",
    )?;
    let mut given = Vec::new();
    for id in numbers.into_iter().take(NUMBERS) {
        let row = note.query_row([id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        });
        let Some((headline, story)) = row.optional()? else {
            continue;
        };
        if stands(&headline, OF_HEADLINE) || stands(&story, OF_STORY) {
            given.push(id);
        }
    }
    Ok(given)
}

/// Whether `session` was given any of `keys`.
pub fn before(conn: &Connection, session: &str, keys: &[i64]) -> Result<bool> {
    let mut shown =
        conn.prepare_cached("SELECT 1 FROM notes_shown WHERE session_id = ?1 AND note_id = ?2")?;
    for key in keys {
        if shown.exists(params![session, key])? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Takes out that a session was given one of `words`, which are erased: somebody who
/// guesses them could tell by the number that they are right. `words` is asked for only
/// where a session was given anything of the kind.
pub(crate) fn take_back(
    conn: &Connection,
    kind: &str,
    words: impl FnOnce() -> Result<Vec<String>>,
) -> Result<()> {
    let mut stmt = conn.prepare("SELECT DISTINCT note_id FROM notes_shown WHERE note_id < 0")?;
    let given = stmt.query_map([], |r| r.get(0))?;
    let given: HashSet<i64> = given.collect::<rusqlite::Result<_>>()?;
    if given.is_empty() {
        return Ok(());
    }
    let gone: HashSet<i64> = words()?.iter().map(|words| key(kind, words)).collect();
    for key in gone.intersection(&given) {
        conn.prepare_cached("DELETE FROM notes_shown WHERE note_id = ?1")?
            .execute([key])?;
    }
    Ok(())
}

/// Whether `prompt` is about `text`: it has more of the prompt's words, the rare
/// ones counting for more, than the best of everything that was said would have by
/// chance.
///
/// How often each word is said is asked of the index, so it works in any language
/// and there is no list of common words and no score of likeness.
pub fn about(conn: &Connection, prompt: &str, text: &str) -> Result<bool> {
    let (all, with) = seen::held(conn, prompt)?;
    let has = words::query(text);
    let asked: Vec<Word> = words::query(prompt)
        .into_iter()
        .zip(with)
        .map(|(word, with)| Word {
            share: (with as f64 + 0.5) / (all as f64 + 1.0),
            there: has.contains(&word),
        })
        .collect();
    Ok(by_chance(&asked, all) < 1.0)
}

/// A word of a prompt: the share of all that was said that has it, and whether the
/// text in question does.
struct Word {
    share: f64,
    there: bool,
}

/// Of `all` that was said, how many would by chance have words of the prompt that
/// are together at least as rare as those the text has: no more than this
/// (Chernoff's bound, at the best of a few exponents).
fn by_chance(asked: &[Word], all: u64) -> f64 {
    let there: f64 = asked
        .iter()
        .filter(|w| w.there)
        .map(|w| -w.share.ln())
        .sum();
    let bound = |s: f64| {
        let each = |w: &Word| (1.0 + w.share * (w.share.powf(-s) - 1.0)).ln();
        asked.iter().map(each).sum::<f64>() - s * there
    };
    let least = (1..=10)
        .map(|k| bound(f64::from(k) / 10.0))
        .fold(0.0, f64::min);
    all.max(1) as f64 * least.exp()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(shares: &[(f64, bool)]) -> Vec<Word> {
        let word = |(share, there): &(f64, bool)| Word {
            share: *share,
            there: *there,
        };
        shares.iter().map(word).collect()
    }

    #[test]
    fn a_few_rare_words_are_more_than_chance_and_many_common_ones_are_not() {
        let all = 14_000;
        let rare = words(&[(0.002, true), (0.001, true), (0.2, false)]);
        assert!(by_chance(&rare, all) < 1.0);
        // One rare word: some passage has it whatever is asked.
        let one = words(&[(0.001, true), (0.2, true), (0.1, false), (0.05, false)]);
        assert!(by_chance(&one, all) >= 1.0);
        // A long prompt shares common words with anything.
        let mut long = vec![(0.2, true); 6];
        long.extend([(0.05, false); 24]);
        assert!(by_chance(&words(&long), all) >= 1.0);
        assert!(by_chance(&[], all) >= 1.0);
    }

    #[test]
    fn a_key_is_below_zero_and_of_its_kind() {
        assert!(key("said", "a") < 0 && key("said", "") < 0);
        assert_ne!(key("said", "a"), key("page", "a"));
        assert_ne!(key("said", "a"), key("said", "b"));
    }
}
