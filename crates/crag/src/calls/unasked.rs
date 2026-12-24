//! The notes a prompt is given though it asked for none.
//!
//! One is said only where it is likely enough to help ([`likely`]), so with
//! most prompts comes none. That takes what the notes mean, which `crag tidy` reads: until
//! it has read most of them, and in a program without the network, they are ranked as for
//! a search and the best are said, whatever they are worth.
//!
//! Either way a note the session has by itself gives up its place to the next one, and
//! one the prompt names ([`Named`]) is said though the session has it.

use super::reading::Reading;
use super::recall::{historical_of, Recall};
use super::Ledger;
use crate::say;
use anyhow::Result;
use crag_core::index::meant::{self, Asked, Nearness};
use crag_core::index::notes::{likely, Found};
use crag_core::recall::{choose, hit_of};
use crag_core::session::given::Seen;
use crag_core::session::Meant;
use crag_core::subject::{self, Slots};
use crag_core::{Ask, Hit};
use rusqlite::Connection;
use std::collections::HashSet;

/// What the prompt hook knows beside the question.
#[derive(Debug, Clone, Default)]
pub(crate) struct Unasked {
    /// The prompt, as the network reads it meanwhile. It is waited for once somebody else
    /// looks for what was said, which takes longer.
    pub(crate) prompt: Option<Reading>,
    /// What the reply before it means, where that was read.
    pub(crate) reply: Option<Meant>,
    /// When the context of the session was last folded
    /// ([`crag_core::session::Folds::last`]).
    pub(crate) folded: u64,
}

/// The notes for `question`, best first, and which of them the prompt names. `seen` is what
/// the session has. Reads.
pub(super) fn notes(
    on: Ledger,
    question: &Ask,
    ask: &Recall,
    how: &Unasked,
    seen: &Seen,
) -> Result<(Vec<Hit>, Vec<i64>)> {
    let conn = on.conn;
    let named = Named::of(conn, question.prompt)?;
    let Some(near) = nearness(conn, how)? else {
        let found = as_searched(on, question, ask, &named, seen)?;
        return Ok((found, named.all()));
    };
    let mut slots = Slots::new(conn)?;
    let mut said: HashSet<i64> = HashSet::new();
    let found = likely(conn, question, &near)?;
    let look = |found: Found| -> Result<Option<(Hit, bool)>> {
        let id = match seen.has(found.id) && !named.has(found.id) {
            false => Some(found.id),
            true => another_answer(found.id, seen, &mut slots)?,
        };
        let Some(id) = id.filter(|id| said.insert(*id)) else {
            return Ok(None);
        };
        let hit = hit_of(conn, &Found { id, ..found })?;
        let hit = hit.filter(|hit| historical_of(hit).is_none());
        Ok(hit.map(|hit| {
            let is_here = say::in_scope(hit.project.as_deref(), &ask.projects);
            (hit, !is_here)
        }))
    };
    let (places, away) = (say::MEMORY_NOTES, say::ELSEWHERE);
    let found = choose(named.found().chain(found), places, away, look)?;
    Ok((found, named.all()))
}

/// How near the notes are to the prompt and the reply. None until `crag tidy` has read
/// them, and then nobody waits for the network either.
fn nearness(conn: &Connection, how: &Unasked) -> Result<Option<Nearness>> {
    let Some(prompt) = how.prompt.as_ref().filter(|_| cfg!(feature = "vectors")) else {
        return Ok(None);
    };
    if !meant::are_listed(conn)? {
        return Ok(None);
    }
    let reply = how.reply.as_ref().map(|meant| meant.vector.as_slice());
    let asked = Asked::of(&prompt.get(), reply);
    let near = asked.map(|asked| meant::nearness(conn, &asked));
    Ok(near.transpose()?.flatten())
}

/// Of a subject with more than one answer, the newest the session has not seen: that one
/// speaks for it in the place of `id`, which it has.
fn another_answer(id: i64, seen: &Seen, slots: &mut Slots) -> Result<Option<i64>> {
    let open = subject::slot(id, 0, slots)?.and_then(|slot| slot.open);
    let answers = open.into_iter().flat_map(|open| open.notes);
    Ok(answers.map(|note| note.id).find(|id| !seen.has(*id)))
}

/// The best for `question` as a search ranks them, but for two things: what the session
/// has by itself is passed over, and a project nobody has a folder for is no project.
/// What a hook showed it keeps its place: without a floor there is always a next one, and
/// a session would be given five notes with every prompt.
fn as_searched(
    on: Ledger,
    question: &Ask,
    ask: &Recall,
    named: &Named,
    seen: &Seen,
) -> Result<Vec<Hit>> {
    let without = seen.held().filter(|id| !named.has(*id));
    let question = Ask {
        nowhere: &on.roots.nowhere(on.conn)?,
        without: &without.collect::<Vec<_>>(),
        ..*question
    };
    let mut found = Vec::new();
    for note in named.found() {
        found.extend(hit_of(on.conn, &note)?);
    }
    let others = crag_core::recall(on.conn, &question, ask.limit())?;
    found.extend(
        others
            .into_iter()
            .filter(|h| !named.outright.contains(&h.id)),
    );
    found.truncate(ask.limit());
    Ok(found)
}

/// The notes a prompt names. One that does not stand, or that is from elsewhere where three
/// others are, is not said for that.
#[derive(Debug, Default, PartialEq, Eq)]
struct Named {
    /// By `#4711`, or by their whole subject: said whatever they are worth.
    outright: Vec<i64>,
    /// By a number that is as likely something else, `2026` or an issue `#7`: said again, and
    /// only where they would be said to a session that has not seen them.
    perhaps: Vec<i64>,
}

/// With so many digits a number can be that of a note. One with fewer is an amount or a count
/// or, with a mark, more often an issue than a note.
const DIGITS: usize = 4;

impl Named {
    fn of(conn: &Connection, prompt: &str) -> Result<Named> {
        let mut named = Named::default();
        let mut slots = Slots::new(conn)?;
        let mut current = |id: i64| slots.current(id);
        let is_apart = |c: char| !(c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | '#'));
        for word in without_stand_ins(prompt).split(is_apart) {
            let word = word.trim_matches(['.', '-', '/']);
            let (is_marked, number) = match word.strip_prefix('#') {
                Some(number) => (true, number),
                None => (false, word),
            };
            let is_number = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
            let is_long = number.len() >= DIGITS;
            if is_number && (is_marked || is_long) {
                let id = number.parse().ok().map(&mut current).transpose()?;
                let list = match is_marked && is_long {
                    true => &mut named.outright,
                    false => &mut named.perhaps,
                };
                list.extend(id.flatten());
            } else if word.contains('.') {
                for id in of_subject(conn, &word.to_lowercase())? {
                    named.outright.extend(current(id)?);
                }
            }
        }
        let mut once = HashSet::new();
        named.outright.retain(|id| once.insert(*id));
        named.outright.truncate(say::MEMORY_NOTES);
        Ok(named)
    }

    /// Those named outright, as if they had been found.
    fn found(&self) -> impl Iterator<Item = Found> + '_ {
        self.outright.iter().map(|id| Found {
            id: *id,
            score: 0.0,
            stood_in_for: None,
        })
    }

    fn has(&self, id: i64) -> bool {
        self.outright.contains(&id) || self.perhaps.contains(&id)
    }

    fn all(self) -> Vec<i64> {
        self.outright.into_iter().chain(self.perhaps).collect()
    }
}

/// `prompt` without what a harness puts in the place of something that was pasted, and
/// numbers: `[Image #1]`, `[Pasted text #2 +30 lines]`.
fn without_stand_ins(prompt: &str) -> String {
    let mut out = String::with_capacity(prompt.len());
    let mut rest = prompt;
    while let Some(at) = rest.find('[') {
        let (before, inside) = rest.split_at(at + 1);
        out.push_str(before);
        let end = inside.find(['[', ']', '\n']).unwrap_or(inside.len());
        let is_closed = inside[end..].starts_with(']');
        let numbered = inside[..end].split_once(" #");
        let is_stand_in = numbered.is_some_and(|(what, number)| {
            what.contains(char::is_alphabetic) && number.starts_with(|c: char| c.is_ascii_digit())
        });
        if !(is_closed && is_stand_in) {
            out.push_str(&inside[..end]);
        }
        rest = &inside[end..];
    }
    out + rest
}

/// The live notes whose subject is `subject`, in any project, the newest first.
fn of_subject(conn: &Connection, subject: &str) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM insights WHERE subject = ?1 AND origin = 'ledger'
            AND status = 'active' AND superseded_by IS NULL ORDER BY id DESC LIMIT 8",
    )?;
    let ids = stmt.query_map([subject], |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests;
