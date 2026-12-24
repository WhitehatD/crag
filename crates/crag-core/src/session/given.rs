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

use crate::index::seen;
use anyhow::Result;
use crag_find::words;
use rusqlite::{params, Connection};
use std::collections::HashSet;

/// The number a thing that is no note goes by: `name` is what tells it from every
/// other of its `kind`. Always below zero.
pub fn key(kind: &str, name: &str) -> i64 {
    // FNV-1a, which every version of crag makes the same.
    let bytes = kind.bytes().chain([0]).chain(name.bytes());
    let hash = bytes.fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    -((hash >> 1) as i64) - 1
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
