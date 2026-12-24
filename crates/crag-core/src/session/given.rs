//! What a session was given of the past, so that it is not given it again.
//!
//! It is kept where the notes shown are, `notes_shown`: a note by its number, and
//! anything else (a page) by a number below zero made of its name ([`key`]).
//!
//! A note counts as seen however it came: a hook showed it, the agent saved it, or a
//! reply of crag gave its words ([`hold`]). That lasts until the context of the session is
//! folded ([`super::Folds`]).

use crate::store::stamp;
use anyhow::Result;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_below_zero_and_of_its_kind() {
        assert!(key("page", "a") < 0 && key("page", "") < 0);
        assert_ne!(key("page", "a"), key("held", "a"));
        assert_ne!(key("page", "a"), key("page", "b"));
    }
}
