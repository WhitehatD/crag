//! The notes a prompt is given though it asked for none.
//!
//! One is said only where it is likely enough to help ([`likely`]), so with
//! most prompts comes none. That takes what the notes mean, which `crag tidy` reads: until
//! it has read most of them, and in a program without the network, they are ranked as for
//! a search and the best are said, whatever they are worth.
//!
//! Either way a note the session has by itself gives up its place to the next one, and
//! one the prompt names is always said.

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
    /// ([`crag_core::session::State::folded`]).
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
    let found = likely(conn, question, &near, ask.limit())?;
    let look = |found: Found| -> Result<Option<(Hit, bool)>> {
        let is_named = named.has(found.id);
        if found.score < 0.0 && !is_named {
            return Ok(None);
        }
        let id = match seen.has(found.id) && !is_named {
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

/// The notes a prompt names.
#[derive(Debug, Default, PartialEq, Eq)]
struct Named {
    /// By `#12`, or by their whole subject: said whatever else is known of them.
    outright: Vec<i64>,
    /// By a number that can be something else, a year or a port: said where they are
    /// among the best that were found.
    perhaps: Vec<i64>,
}

/// With so many digits a number without a mark can be that of a note, and is no amount
/// or count.
const DIGITS: usize = 4;

impl Named {
    fn of(conn: &Connection, prompt: &str) -> Result<Named> {
        let mut named = Named::default();
        let mut slots = Slots::new(conn)?;
        let mut current = |id: i64| slots.current(id);
        let is_apart = |c: char| !(c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | '#'));
        for word in prompt.split(is_apart) {
            let word = word.trim_matches(['.', '-', '/']);
            let (is_marked, number) = match word.strip_prefix('#') {
                Some(number) => (true, number),
                None => (false, word),
            };
            let is_number = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
            if is_number && (is_marked || number.len() >= DIGITS) {
                let id = number.parse().ok().map(&mut current).transpose()?;
                let list = match is_marked {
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
