//! Where a note stands on its subject, signed or not.
//!
//! A signed note stands over what its header links to. One that is not signed
//! yet stands over the notes it was saved over, which `note_origin.held` keeps.
//! A note from before the record, or from an older crag, has neither. Its place
//! is worked out from the date it was saved, here for showing it and in `enter`
//! for signing it. Both use this, so a subject has the same heads before its
//! notes are signed, while they are, and after.
//!
//! This machine can treat a note as replaced on the word of one in another core,
//! which its own core never hears of. It is not shown then. It still stands for
//! everybody else, so what is signed is placed among the notes that are live by
//! the record of the core ([`Places::live_in_core`]), and never only among those
//! that are shown.

use super::{header_of, links, view, write};
use anyhow::Result;
use crag_record::Links;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The order notes were saved in, for a query that calls `insights` `i`: by
/// date as text, one without a date first, then by number. It is the only place
/// that says what "saved before" means.
pub(super) const SAVED_ORDER: &str = "i.created_at, i.id";

/// Whether the note of row `i` is live.
const LIVE: &str = "i.origin = 'ledger' AND i.status = 'active' AND i.superseded_by IS NULL";

/// A note as [`crag_record::heads`] walks over it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum At {
    /// By its entry, whether or not the note has a row here.
    Entry(i64),
    /// By its number, while it has no entry.
    Note(i64),
}

/// A note of a subject.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Placed {
    pub id: i64,
    pub entry: Option<i64>,
    /// Whether it is known what it was saved over.
    held: bool,
    /// Whether nothing is known to keep it from being signed.
    able: bool,
}

impl Placed {
    pub fn at(&self) -> At {
        match self.entry {
            Some(entry) => At::Entry(entry),
            None => At::Note(self.id),
        }
    }

    /// Whether its place is the date it was saved, for want of anything better.
    fn is_dated(&self) -> bool {
        self.entry.is_none() && !self.held
    }

    /// Whether it has a place of its own in the record, or will have the one it
    /// was saved at.
    fn is_settled(&self) -> bool {
        self.entry.is_some() || self.held && self.able
    }
}

/// The columns a [`Placed`] is read from.
pub(super) const PLACED: &str = "i.id, o.entry, o.held IS NOT NULL, o.unsigned_why IS NULL";

pub(super) fn placed(r: &rusqlite::Row) -> rusqlite::Result<Placed> {
    Ok(Placed {
        id: r.get(0)?,
        entry: r.get(1)?,
        held: r.get(2)?,
        able: r.get(3)?,
    })
}

/// The live notes of a subject in core `core`, in saved order, as this machine
/// shows them. An absent project is the same as an empty one. A note without a
/// `note_origin` row was saved by an older crag and is in the first core.
pub(crate) fn live(
    conn: &Connection,
    core: i64,
    project: Option<&str>,
    subject: &str,
) -> Result<Vec<Placed>> {
    live_and(conn, core, project, subject, NONE)
}

/// [`live`], and those of these notes that are on the subject, a list in JSON.
fn live_and(
    conn: &Connection,
    core: i64,
    project: Option<&str>,
    subject: &str,
    also: &str,
) -> Result<Vec<Placed>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {PLACED} FROM insights i LEFT JOIN note_origin o ON o.note_id = i.id
          WHERE i.subject = ?2 AND COALESCE(i.project, '') = COALESCE(?3, '')
            AND COALESCE(o.core, 1) = ?1
            AND ({LIVE} OR i.id IN (SELECT value FROM json_each(?4)))
          ORDER BY {SAVED_ORDER}"
    ))?;
    let notes = stmt.query_map(params![core, subject, project, also], placed)?;
    Ok(notes.collect::<rusqlite::Result<_>>()?)
}

/// The notes on a subject that are live and those that were replaced, in saved
/// order.
pub(super) fn live_or_replaced(
    conn: &Connection,
    core: i64,
    project: &str,
    subject: &str,
) -> Result<Vec<Placed>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {PLACED} FROM insights i LEFT JOIN note_origin o ON o.note_id = i.id
          WHERE i.subject = ?2 AND COALESCE(i.project, '') = ?3 AND COALESCE(o.core, 1) = ?1
            AND i.origin = 'ledger' AND i.status IN ('active', 'superseded')
          ORDER BY {SAVED_ORDER}"
    ))?;
    let notes = stmt.query_map(params![core, subject, project], placed)?;
    Ok(notes.collect::<rusqlite::Result<_>>()?)
}

/// A list of no notes, in JSON.
const NONE: &str = "[]";

/// The notes on the subject of a note that are live by the record of its core.
/// None for one without a subject.
#[derive(Default)]
pub(crate) struct Around {
    /// Those saved before it and after it, each in saved order.
    pub before: Vec<Placed>,
    pub after: Vec<Placed>,
}

fn around(conn: &Connection, id: i64, also: &str) -> Result<Around> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {PLACED} FROM insights n LEFT JOIN note_origin no ON no.note_id = n.id
           JOIN insights i ON i.subject = n.subject
                          AND COALESCE(i.project, '') = COALESCE(n.project, '')
           LEFT JOIN note_origin o ON o.note_id = i.id
          WHERE n.id = ?1 AND COALESCE(o.core, 1) = COALESCE(no.core, 1)
            AND ({LIVE} OR i.id = n.id OR i.id IN (SELECT value FROM json_each(?2)))
          ORDER BY {SAVED_ORDER}"
    ))?;
    let notes = stmt.query_map(params![id, also], placed)?;
    let mut before = notes.collect::<rusqlite::Result<Vec<_>>>()?;
    let Some(at) = before.iter().position(|note| note.id == id) else {
        return Ok(Around::default());
    };
    let after = before.split_off(at + 1);
    before.pop();
    Ok(Around { before, after })
}

/// What the ledger has of a note that another one was saved over.
enum Found {
    Signed(i64),
    Unsigned { able: bool },
    Gone,
}

/// The height from which a note without an entry is walked. No entry that
/// counts is this high: heights go up one at a time from the first entry.
const UNSIGNED: u32 = 1 << 31;

/// Answers where notes stand. What it worked out about notes without an entry is
/// kept, so that questions about the same ones read each of them once, and is
/// true until one is signed or changed ([`Places::forget`]).
pub(crate) struct Places<'c> {
    conn: &'c Connection,
    around: HashMap<i64, Rc<Around>>,
    over: HashMap<i64, Vec<i64>>,
    known: HashMap<i64, Links<At>>,
    /// The links of entries that were read. A recall asks for those of one subject
    /// again for each note it finds there.
    entries: HashMap<i64, Links<At>>,
    /// The notes whose place by date is being worked out. Dates can lead back to
    /// one of them when a clock was set back twice, and it then has none.
    open: HashSet<i64>,
    /// The notes of [`view::only_here`], a list in JSON, once they were asked for.
    /// Signing a note makes no other one of them, so [`Places::forget`] keeps it.
    only_here: Option<Rc<str>>,
}

impl<'c> Places<'c> {
    pub fn new(conn: &'c Connection) -> Places<'c> {
        Places {
            conn,
            around: HashMap::new(),
            over: HashMap::new(),
            known: HashMap::new(),
            entries: HashMap::new(),
            open: HashSet::new(),
            only_here: None,
        }
    }

    fn only_here(&mut self) -> Result<Rc<str>> {
        if let Some(found) = &self.only_here {
            return Ok(Rc::clone(found));
        }
        let mut found = Vec::from_iter(view::only_here(self.conn)?);
        found.sort_unstable();
        let found: Rc<str> = serde_json::to_string(&found)?.into();
        self.only_here = Some(Rc::clone(&found));
        Ok(found)
    }

    /// The notes of a subject that are live by the record of core `core`, in saved
    /// order: those that are shown, and those only this machine treats as replaced.
    pub fn live_in_core(
        &mut self,
        core: i64,
        project: Option<&str>,
        subject: &str,
    ) -> Result<Vec<Placed>> {
        let also = self.only_here()?;
        live_and(self.conn, core, project, subject, &also)
    }

    pub fn forget(&mut self) {
        self.around.clear();
        self.over.clear();
        self.known.clear();
        self.entries.clear();
    }

    pub fn around(&mut self, id: i64) -> Result<Rc<Around>> {
        if let Some(around) = self.around.get(&id) {
            return Ok(Rc::clone(around));
        }
        let also = self.only_here()?;
        let around = Rc::new(around(self.conn, id, &also)?);
        self.around.insert(id, Rc::clone(&around));
        Ok(around)
    }

    /// The heads among live notes of one subject given in saved order: those no
    /// other one stands over, in the same order.
    ///
    /// Of the notes that are only placed by date, no other than the newest can
    /// be a head, and only when it is newer than every other live note. It
    /// stands over the newest of what were the heads before it, and any other
    /// stays one: nobody wrote it as the answer to all of them.
    pub fn heads(&mut self, live: &[Placed]) -> Result<Vec<Placed>> {
        if live.len() < 2 {
            return Ok(live.to_vec());
        }
        let last = live.len() - 1;
        let can_be = |(at, note): &(usize, &Placed)| *at == last || !note.is_dated();
        let mut heads: Vec<Placed> = live
            .iter()
            .enumerate()
            .filter(can_be)
            .map(|(_, note)| *note)
            .collect();
        let all: Vec<At> = heads.iter().map(Placed::at).collect();
        let found = crag_record::heads(&all, |at| self.links(at))?;
        heads.retain(|note| found.contains(&note.at()));

        // The record cannot link to a note that cannot be signed. Whichever head
        // was saved after it and stands over all that it stands over was saved
        // over it, or could not be told from one that was.
        let stuck = heads
            .iter()
            .filter(|n| n.held && n.entry.is_none() && !n.able);
        for note in stuck.copied().collect::<Vec<_>>() {
            let under = self.standing_for(vec![note.id])?;
            let later = heads.iter().skip_while(|n| n.id != note.id).skip(1);
            for other in later.copied().collect::<Vec<_>>() {
                let found = crag_record::under(other.at(), &under, |at| self.links(at))?;
                if found.len() == under.len() {
                    heads.retain(|n| n.id != note.id);
                    break;
                }
            }
        }
        Ok(heads)
    }

    /// Of the live notes of a subject with several `heads`, both in saved order,
    /// those no head stands over because nothing links to them yet, each with the
    /// heads it is an earlier value of all the same: one that is placed by date and
    /// will be signed behind a note a head stands over, or one that cannot be
    /// signed.
    pub fn loose(&mut self, live: &[Placed], heads: &[Placed]) -> Result<HashMap<i64, Vec<i64>>> {
        let [all, upper] = [live, heads].map(|notes| -> Vec<At> {
            let notes = notes.iter().map(Placed::at);
            notes.collect()
        });
        let under = crag_record::under_any(&upper, &all, |at| self.links(at))?;
        let linked: HashSet<At> = upper.into_iter().chain(under).collect();
        let mut loose = HashMap::new();
        for note in live.iter().filter(|note| !linked.contains(&note.at())) {
            let above = match self.unaware(note.id)? {
                // It can be one that is not shown, and in no list here.
                Some(later) => {
                    let mut above = Vec::new();
                    for head in heads {
                        if *head == later || self.stands_over(head.at(), later.at())? {
                            above.push(head.id);
                        }
                    }
                    above
                }
                // It cannot be signed. The next head took its place.
                None => {
                    let mut later = live.iter().skip_while(|n| n.id != note.id);
                    let next = later.find(|n| heads.contains(n));
                    next.map(|head| head.id).into_iter().collect()
                }
            };
            loose.insert(note.id, above);
        }
        Ok(loose)
    }

    /// The notes that note `id` stands over directly: those it was saved over,
    /// or the newest head among those saved before it.
    pub fn over(&mut self, id: i64) -> Result<Vec<i64>> {
        if let Some(over) = self.over.get(&id) {
            return Ok(over.clone());
        }
        let over = match self.held(id)? {
            Some(held) => held,
            None if self.open.insert(id) => {
                let over = self.over_by_date(id);
                self.open.remove(&id);
                over?
            }
            None => return Ok(Vec::new()),
        };
        self.over.insert(id, over.clone());
        Ok(over)
    }

    /// The notes `id` was saved over. `None` when that is not known.
    fn held(&self, id: i64) -> Result<Option<Vec<i64>>> {
        let held: Option<String> = self
            .conn
            .prepare_cached("SELECT held FROM note_origin WHERE note_id = ?1")?
            .query_row([id], |r| r.get(0))
            .optional()?
            .flatten();
        Ok(held.map(|held| serde_json::from_str(&held)).transpose()?)
    }

    fn over_by_date(&mut self, id: i64) -> Result<Vec<i64>> {
        let before = self.before(id)?;
        let newest = match before.last() {
            Some(newest) if newest.is_dated() => Some(*newest),
            _ => self.heads(&before)?.pop(),
        };
        Ok(newest.map(|note| note.id).into_iter().collect())
    }

    /// The notes a note that is placed by date can stand over: the live ones on its
    /// subject that were saved before it. One that was saved over it all the
    /// same has the date of a clock that was set back.
    pub fn before(&mut self, id: i64) -> Result<Vec<Placed>> {
        let mut before = self.around(id)?.before.clone();
        let mut above = Vec::new();
        for note in before
            .iter()
            .filter(|note| note.entry.is_none() && note.held)
        {
            if self.was_saved_over(note.id, id)? {
                above.push(note.id);
            }
        }
        before.retain(|note| !above.contains(&note.id));
        Ok(before)
    }

    /// Whether `upper` was saved over `lower`, or over a note that was.
    fn was_saved_over(&self, upper: i64, lower: i64) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached(
                "WITH RECURSIVE under (id) AS (
                     SELECT value FROM note_origin, json_each(held) WHERE note_id = ?1
                      UNION
                     SELECT value FROM under JOIN note_origin ON note_id = under.id, json_each(held))
                 SELECT 1 FROM under WHERE id = ?2",
            )?
            .exists([upper, lower])?)
    }

    /// The oldest of the live notes around `id` that has a place of its own,
    /// was saved after it, and does not stand over it. None for a note whose
    /// place is known.
    pub fn unaware(&mut self, id: i64) -> Result<Option<Placed>> {
        if self.held(id)?.is_some() {
            return Ok(None);
        }
        let around = self.around(id)?;
        for later in around.after.iter().filter(|note| note.is_settled()) {
            // Nothing that is signed links to a note that is not.
            if later.entry.is_some() || !self.stands_over(later.at(), At::Note(id))? {
                return Ok(Some(*later));
            }
        }
        Ok(None)
    }

    /// The notes that speak for these in the record: each that is signed or can
    /// be, and for any other those it stands over.
    pub fn standing_for(&mut self, notes: Vec<i64>) -> Result<Vec<At>> {
        let mut found = Vec::new();
        let mut seen: HashSet<i64> = HashSet::new();
        let mut next = notes;
        while let Some(id) = next.pop() {
            if !seen.insert(id) {
                continue;
            }
            match self.find(id)? {
                Found::Signed(entry) => found.push(At::Entry(entry)),
                Found::Unsigned { able: true } => found.push(At::Note(id)),
                Found::Unsigned { able: false } => next.extend(self.over(id)?),
                Found::Gone => {}
            }
        }
        Ok(found)
    }

    /// The notes to sign for `id` to be signed, itself last, each after those it
    /// stands over.
    pub fn below(&mut self, id: i64) -> Result<Vec<i64>> {
        let mut order = Vec::new();
        let mut done: HashSet<i64> = HashSet::new();
        // A note comes up twice: first to put what it stands over before it.
        let mut next = vec![(id, false)];
        while let Some((id, ready)) = next.pop() {
            if ready {
                order.push(id);
                continue;
            }
            if !done.insert(id) {
                continue;
            }
            next.push((id, true));
            let over = self.over(id)?;
            for at in self.standing_for(over)? {
                if let At::Note(id) = at {
                    next.push((id, false));
                }
            }
        }
        Ok(order)
    }

    pub fn stands_over(&mut self, upper: At, lower: At) -> Result<bool> {
        crag_record::stands_over(upper, lower, |at| self.links(at))
    }

    /// The notes of `live` that `upper` stands over, in the order of `live`.
    pub fn under(&mut self, upper: At, live: &[Placed]) -> Result<Vec<Placed>> {
        let all: Vec<At> = live.iter().map(Placed::at).collect();
        let found = crag_record::under(upper, &all, |at| self.links(at))?;
        let is_under = |note: &&Placed| found.contains(&note.at());
        Ok(live.iter().filter(is_under).copied().collect())
    }

    fn find(&self, id: i64) -> Result<Found> {
        let row: Option<(Option<i64>, bool, bool)> = self
            .conn
            .prepare_cached(
                "SELECT o.entry, o.unsigned_why IS NULL, i.status IS 'deleted'
                   FROM insights i LEFT JOIN note_origin o ON o.note_id = i.id
                  WHERE i.id = ?1 AND i.origin = 'ledger'",
            )?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        Ok(match row {
            Some((Some(entry), ..)) => Found::Signed(entry),
            Some((None, able, false)) => Found::Unsigned { able },
            _ => Found::Gone,
        })
    }

    fn links(&mut self, at: At) -> Result<Links<At>> {
        match at {
            At::Entry(entry) => {
                if let Some(links) = self.entries.get(&entry) {
                    return Ok(links.clone());
                }
                let Links {
                    height,
                    over,
                    behind,
                } = links(self.conn, entry)?;
                let links = Links {
                    height,
                    over: over.into_iter().map(At::Entry).collect(),
                    behind: behind.map(At::Entry),
                };
                self.entries.insert(entry, links.clone());
                Ok(links)
            }
            At::Note(id) => self.unsigned_links(id),
        }
    }

    /// The links of a note without an entry. The walk stops by height, so each
    /// such note is higher than every entry and than the notes it stands over.
    fn unsigned_links(&mut self, id: i64) -> Result<Links<At>> {
        let mut open: HashMap<i64, Vec<At>> = HashMap::new();
        let mut next = vec![id];
        while let Some(&id) = next.last() {
            if self.known.contains_key(&id) {
                next.pop();
                continue;
            }
            let over = match open.remove(&id) {
                Some(over) => over,
                None => {
                    let mut over = Vec::new();
                    for id in self.over(id)? {
                        match self.find(id)? {
                            Found::Signed(entry) => over.push(At::Entry(entry)),
                            Found::Unsigned { .. } => over.push(At::Note(id)),
                            Found::Gone => {}
                        }
                    }
                    let lower = |at: &At| match at {
                        At::Note(id) if !self.known.contains_key(id) => Some(*id),
                        _ => None,
                    };
                    let lower: Vec<i64> = over.iter().filter_map(lower).collect();
                    if !lower.is_empty() {
                        // No note is saved over itself. A ledger that says so
                        // was changed by hand, and must not stop a recall.
                        open.insert(id, over);
                        next.extend(lower.into_iter().filter(|id| !open.contains_key(id)));
                        continue;
                    }
                    over
                }
            };
            let height = |at: &At| match at {
                At::Note(id) => self.known.get(id).map(|links| links.height),
                At::Entry(_) => None,
            };
            let highest = over.iter().filter_map(height).max();
            let links = Links {
                height: highest.map_or(UNSIGNED, |height| height.saturating_add(1)),
                over,
                behind: None,
            };
            self.known.insert(id, links);
            next.pop();
        }
        Ok(self.known[&id].clone())
    }
}

/// Lets the notes that are not signed yet and were saved over note `id` stand
/// over what it stands over instead, because it leaves its core or loses its
/// words before they are signed. What led down through it still does.
pub(super) fn pass_on(conn: &Connection, id: i64) -> Result<()> {
    let holders: Vec<(i64, String)> = conn
        .prepare_cached(
            "SELECT o.note_id, o.held FROM note_origin o
              WHERE o.entry IS NULL AND o.held IS NOT NULL
                AND EXISTS (SELECT 1 FROM json_each(o.held) WHERE value = ?1)",
        )?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if holders.is_empty() {
        return Ok(());
    }
    let mut places = Places::new(conn);
    let under = match places.find(id)? {
        Found::Signed(entry) => {
            let under = write::held(conn, &header_of(conn, entry)?)?;
            under.into_iter().collect()
        }
        _ => places.over(id)?,
    };
    for (holder, held) in holders {
        let mut held: Vec<i64> = serde_json::from_str(&held)?;
        held.retain(|note| *note != id);
        held.extend(&under);
        held.sort_unstable();
        held.dedup();
        conn.prepare_cached("UPDATE note_origin SET held = ?2 WHERE note_id = ?1")?
            .execute(params![holder, serde_json::to_string(&held)?])?;
    }
    Ok(())
}
