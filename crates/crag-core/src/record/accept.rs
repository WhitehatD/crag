//! Taking an entry in.
//!
//! An entry is checked alone, stored, and judged once everything it links to is
//! here. Until then it waits. What it is worth then follows from the entries a
//! copy holds and never from the order they came in: merging two copies is
//! taking in each other's entries.
//!
//! The usual entry costs one read for each link. A removal reads the entries of
//! the seat it ends as well, and only the removal of an owner reads what every
//! seat that has ended wrote. So does what takes the computer that made the core
//! out, which no removal can name.
//!
//! A ledger holds several cores, and an entry can name any id. It is only ever
//! judged by entries of its own core: one of another core is as good as missing.

use super::identity::{self, SaidOut};
use super::{core_id, header_of, links, number, state_of, view};
use crate::store::stamp;
use anyhow::{Context, Result};
use crag_record::{cuts, id_of, json, judge, stands_over, Chains, Cuts, Entry, Header, Id, Kind};
use crag_record::{LetIn, Linked, Payload, Place, Removal, Removed, Role, Seat, State};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeSet, HashMap};

/// What became of an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken {
    New,
    /// It was here. Its words were taken when they were missing.
    Known,
    /// It is kept until the entries it links to come.
    Waits,
    /// It fails by itself: nobody can say who wrote it or what it says. Nothing
    /// was stored.
    Refused(String),
}

/// Takes one entry of core `core` in, inside the caller's transaction
/// ([`super::begin`]).
///
/// `on_server` is what is known of the server's copy: 0 for an entry that came
/// from a file, 1 when the server has it, 2 when it has it without the words
/// its sender lacked, 3 when its words were dropped there. An error is a
/// failure of the database; what is wrong with the entry is `Refused`.
pub fn accept(conn: &Connection, core: i64, e: &Entry, on_server: u8) -> Result<Taken> {
    let id = core_id(conn, core)?.context("the core has no first entry yet")?;
    match e.check(&id) {
        Ok((id, header)) => take(conn, core, &id, &header, e, on_server),
        Err(why) => Ok(Taken::Refused(why.to_string())),
    }
}

/// [`accept`] for an entry that passed [`Entry::check`], with what that gave.
pub(super) fn take(
    conn: &Connection,
    core: i64,
    id: &Id,
    header: &Header,
    e: &Entry,
    on_server: u8,
) -> Result<Taken> {
    if let Some(n) = number(conn, id)? {
        known(conn, n, header, e, on_server)?;
        return Ok(Taken::Known);
    }
    let came = Came {
        ours: false,
        note: None,
        on_server,
    };
    let (n, _) = put(conn, core, id, header, e, came)?;
    Ok(match state(conn, n)? {
        State::Waits => Taken::Waits,
        _ => Taken::New,
    })
}

/// How a new entry came to this ledger.
pub(super) struct Came {
    /// This ledger signed it just now.
    pub ours: bool,
    /// The note it signs, which has its row already.
    pub note: Option<i64>,
    pub on_server: u8,
}

/// Stores an entry that is not here yet and that passed
/// [`Entry::check`], and settles it if it does not have to wait. Returns its
/// number and the row of its writer.
pub(super) fn put(
    conn: &Connection,
    core: i64,
    id: &Id,
    header: &Header,
    e: &Entry,
    came: Came,
) -> Result<(i64, i64)> {
    let writer = writer_row(conn, core, &header.writer)?;
    // Two entries of one key with one number are a fork. One signed with a key
    // of this ledger that this ledger did not write says that the key is in use
    // somewhere else. `tip` is only set for a key this ledger has written with.
    conn.prepare_cached(
        "UPDATE record_writers SET fork = MIN(COALESCE(fork, ?2), ?2)
          WHERE w = ?1 AND EXISTS (SELECT 1 FROM record_entries WHERE writer = ?1 AND seq = ?2)",
    )?
    .execute(params![writer, header.seq])?;
    if !came.ours {
        conn.prepare_cached(
            "UPDATE record_writers SET elsewhere = MIN(COALESCE(elsewhere, ?2), ?2)
              WHERE w = ?1 AND tip IS NOT NULL",
        )?
        .execute(params![writer, header.seq])?;
    }
    conn.prepare_cached(
        "INSERT INTO record_entries (id, core, kind, writer, seq, height, state, on_server,
                                     received_at, header, signature)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
    )?
    .execute(params![
        id.0,
        core,
        header.kind,
        writer,
        header.seq,
        header.height,
        State::Waits as i64,
        came.on_server,
        stamp::now().as_secs() as i64,
        e.header,
        e.signature,
    ])?;
    let n = conn.last_insert_rowid();
    match &e.body {
        Some(body) => view::keep_words(conn, n, header, body, came.note)?,
        None if header.known() == Some(Kind::Note) => view::keep_no_words(conn, n)?,
        None => {}
    }

    let mut waits = false;
    for link in linked_ids(header) {
        let settled = conn
            .prepare_cached(
                "SELECT 1 FROM record_entries WHERE id = ?1 AND core = ?2 AND state != 1",
            )?
            .exists(params![link.0, core])?;
        if !settled {
            waits = true;
            conn.prepare_cached("INSERT OR IGNORE INTO record_waiting (on_id, n) VALUES (?1, ?2)")?
                .execute(params![link.0, n])?;
        }
    }
    if !waits {
        settle(conn, core, n)?;
    }
    Ok((n, writer))
}

/// An entry that is here already came again.
fn known(conn: &Connection, n: i64, header: &Header, e: &Entry, on_server: u8) -> Result<()> {
    // Of two valid signatures every copy keeps the smaller, so that copies
    // agree.
    conn.prepare_cached(
        "UPDATE record_entries SET signature = ?2 WHERE n = ?1 AND signature > ?2",
    )?
    .execute(params![n, e.signature])?;
    // A copy without the words says nothing about another one the server has.
    if on_server != 0 {
        conn.prepare_cached(
            "UPDATE record_entries SET on_server = ?2
              WHERE n = ?1 AND (?2 != 2 OR on_server = 0)",
        )?
        .execute(params![n, on_server])?;
    }
    let Some(body) = &e.body else {
        return Ok(());
    };
    let gone = conn
        .prepare_cached("SELECT 1 FROM record_entries WHERE n = ?1 AND payload IS NULL")?
        .exists([n])?;
    if gone && !view::is_deleted(conn, n)? {
        view::keep_words(conn, n, header, body, None)?;
        judge_again(conn, n)?;
        take_effect(conn, n)?;
        // Who took whom out is in the words of an identity.
        if header.known() == Some(Kind::Identity) {
            let state = state(conn, n)?;
            if state != State::Waits && changes_outs(conn, n, &judged(conn, n)?, state)? {
                remove(conn, core_of(conn, n)?)?;
            }
        }
    }
    Ok(())
}

fn core_of(conn: &Connection, n: i64) -> Result<i64> {
    let sql = "SELECT core FROM record_entries WHERE n = ?1";
    Ok(conn.prepare_cached(sql)?.query_row([n], |r| r.get(0))?)
}

/// The row of a key in a core, made when there is none.
fn writer_row(conn: &Connection, core: i64, key: &[u8; 32]) -> Result<i64> {
    let mut find =
        conn.prepare_cached("SELECT w FROM record_writers WHERE core = ?1 AND key = ?2")?;
    if let Some(w) = find
        .query_row(params![core, key], |r| r.get(0))
        .optional()?
    {
        return Ok(w);
    }
    conn.execute(
        "INSERT INTO record_writers (core, key) VALUES (?1, ?2)",
        params![core, key],
    )?;
    Ok(conn.last_insert_rowid())
}

/// The entries a header names. The first entry of a core waits for none,
/// whatever it says.
fn linked_ids(header: &Header) -> impl Iterator<Item = &Id> {
    let waits = header.known() != Some(Kind::Genesis);
    let named = [&header.prev].into_iter().chain(&header.parents);
    named.filter(move |_| waits)
}

fn state(conn: &Connection, n: i64) -> Result<State> {
    let state = conn
        .prepare_cached("SELECT state FROM record_entries WHERE n = ?1")?
        .query_row([n], |r| r.get(0))?;
    state_of(state)
}

/// Settles an entry of core `core` that waits for nothing, then every entry
/// whose last wait that was, and so on. One of another core that names it goes
/// on waiting: it never comes there.
fn settle(conn: &Connection, core: i64, first: i64) -> Result<()> {
    let mut ready = vec![first];
    while let Some(n) = ready.pop() {
        let id = settle_one(conn, n)?;
        let waited: Vec<i64> = conn
            .prepare_cached(
                "DELETE FROM record_waiting WHERE on_id = ?1
                    AND (SELECT core FROM record_entries e WHERE e.n = record_waiting.n) = ?2
                 RETURNING n",
            )?
            .query_map(params![id.0, core], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for n in waited {
            if !still_waits(conn, n)? {
                ready.push(n);
            }
        }
    }
    Ok(())
}

fn still_waits(conn: &Connection, n: i64) -> Result<bool> {
    let mut waits =
        conn.prepare_cached("SELECT 1 FROM record_waiting WHERE on_id = ?1 AND n = ?2")?;
    for link in linked_ids(&header_of(conn, n)?) {
        if waits.exists(params![link.0, n])? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Says what an entry is worth, now that all it links to is settled, and lets
/// it take effect.
fn settle_one(conn: &Connection, n: i64) -> Result<Id> {
    let found = judged(conn, n)?;
    let Found { id, header, .. } = &found;
    // A removal that applies names entries that were here before it applied. So
    // whatever comes later from the seat it ended is not among those it keeps.
    let state = match found.state {
        State::Counts if is_cut(conn, found.seat)? => State::AfterRemoval,
        state => state,
    };
    let about = match header.known() {
        Some(Kind::Relation | Kind::Deletion | Kind::Ask) => match header.parents.first() {
            Some(first) => number(conn, first)?,
            None => None,
        },
        _ => None,
    };
    conn.prepare_cached(
        "UPDATE record_entries SET state = ?2, seat = ?3, about = ?4 WHERE n = ?1",
    )?
    .execute(params![n, state as i64, found.seat, about])?;

    let admitted = matches!(state, State::Counts | State::AfterRemoval);
    // A key of this ledger that was used elsewhere goes on after what it wrote
    // there, unless it handed its seat over there: nothing can follow that.
    let handed_over = matches!(found.let_in, Some(LetIn::Continues { .. })) && admitted;
    if state != State::Unadmitted && !handed_over {
        conn.prepare_cached(
            "UPDATE record_writers SET tip = ?1
              WHERE w = (SELECT writer FROM record_entries WHERE n = ?1)
                AND tip = (SELECT n FROM record_entries WHERE id = ?2)",
        )?
        .execute(params![n, header.prev.0])?;
    }

    match header.known() {
        Some(Kind::Genesis) if found.seat.is_some() => {
            // The seat is there even when the words that name it are not
            // understood: rule 1 looks at the header alone.
            let label = match words(conn, n, header)? {
                Some(Payload::Genesis(genesis)) => genesis.label,
                _ => String::new(),
            };
            let_key_in(conn, n, found.core, id, header, &header.writer)?;
            seat(conn, n, found.core, &label, Role::Owner, false)?;
        }
        Some(Kind::Writer) if admitted => {
            if let Some(LetIn::Added { key, .. } | LetIn::Continues { key }) = &found.let_in {
                let_key_in(conn, n, found.core, id, header, key)?;
            }
            if let Some(LetIn::Added { role, label, .. }) = &found.let_in {
                let cut = state == State::AfterRemoval;
                seat(conn, n, found.core, label, *role, cut)?;
            }
        }
        Some(Kind::WriterRemoved) if state == State::Counts => {
            end_seat(conn, found.core, n, header)?;
        }
        _ => take_effect(conn, n)?,
    }
    if changes_outs(conn, n, &found, state)? {
        remove(conn, found.core)?;
    }
    Ok(*id)
}

/// Whether an entry in this state can change who has taken the computer that made the core
/// out. It says so, or it is what one that says so names, or that computer says in it whose
/// others are, or it removes somebody after it was out: all but the first can come later.
fn changes_outs(conn: &Connection, n: i64, found: &Found, state: State) -> Result<bool> {
    let kind = found.header.known();
    let passed = matches!(state, State::Counts | State::AfterRemoval);
    if kind == Some(Kind::Identity) && passed && identity::keep_out(conn, n)? {
        return Ok(true);
    }
    let Some(seat) = found.seat else {
        return Ok(false);
    };
    if !identity::has_outs(conn, found.core)? {
        return Ok(false);
    }
    let is_the_makers = match kind {
        Some(Kind::Identity | Kind::WriterRemoved) if passed => {
            let id = core_id(conn, found.core)?;
            id.map(|id| number(conn, &id)).transpose()?.flatten() == Some(seat)
        }
        _ => false,
    };
    Ok(is_the_makers || identity::is_awaited(conn, found.core, &found.id)?)
}

/// Remembers the entry that let a key in. Of several, the first in the order of
/// places, which is the same on every copy.
fn let_key_in(
    conn: &Connection,
    n: i64,
    core: i64,
    id: &Id,
    header: &Header,
    key: &[u8; 32],
) -> Result<()> {
    let w = writer_row(conn, core, key)?;
    conn.execute(
        "UPDATE record_writers SET let_in = ?2
          WHERE w = ?1 AND (let_in IS NULL OR
                (?3, ?4) < (SELECT height, id FROM record_entries WHERE n = let_in))",
        params![w, n, header.height, id.0],
    )?;
    Ok(())
}

fn seat(conn: &Connection, n: i64, core: i64, label: &str, role: Role, cut: bool) -> Result<()> {
    conn.execute(
        "INSERT INTO record_seats (n, core, label, owner, cut) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![n, core, label, role == Role::Owner, cut],
    )?;
    Ok(())
}

fn is_cut(conn: &Connection, seat: Option<i64>) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM record_seats WHERE n = ?1 AND cut = 1")?
        .exists([seat])?)
}

/// What an entry whose state was set or changed does to the notes tables. The
/// entries that say who may write do nothing there.
fn take_effect(conn: &Connection, n: i64) -> Result<()> {
    match header_of(conn, n)?.known() {
        Some(Kind::Note) => view::note_entry(conn, n),
        Some(Kind::Relation) => view::relation_entry(conn, n),
        Some(Kind::Deletion) => view::deletion_entry(conn, n),
        _ => Ok(()),
    }
}

// --- Rules 1 to 7

/// What rules 1 to 7 say of a stored entry.
pub(super) struct Found {
    pub id: Id,
    core: i64,
    pub header: Header,
    pub state: State,
    /// The number of the entry that made its seat.
    pub seat: Option<i64>,
    /// What a `writer` entry says, when it is understood.
    pub let_in: Option<LetIn>,
}

/// An entry another one links to, with the number of the one that made its seat.
struct Link {
    n: i64,
    seat: Option<i64>,
    linked: Linked,
}

/// Judges entry `n` from the states of what it links to.
pub(super) fn judged(conn: &Connection, n: i64) -> Result<Found> {
    let (core, header, stored): (i64, Vec<u8>, Option<Vec<u8>>) = conn
        .prepare_cached(
            "SELECT e.core, e.header,
                    CASE WHEN o.note_id IS NULL THEN e.payload END
               FROM record_entries e LEFT JOIN note_origin o ON o.entry = e.n
              WHERE e.n = ?1",
        )?
        .query_row([n], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    let id = id_of(&header);
    let header = Header::from_bytes(&header)?;

    let genesis = header.known() == Some(Kind::Genesis);
    let prev = if genesis {
        None
    } else {
        link(conn, core, &header.prev)?
    };
    let parents = header.parents.iter().map(|parent| link(conn, core, parent));
    let parents = parents.collect::<Result<Vec<_>>>()?;
    let seat = |rank: &Id| {
        let prev = prev.as_ref();
        match prev {
            _ if *rank == id => Some(n),
            Some(prev) if *rank == prev.linked.id => Some(prev.n),
            _ => prev.and_then(|prev| prev.seat),
        }
    };
    let parents: Vec<Option<Linked>> = parents
        .into_iter()
        .map(|link| link.map(|link| link.linked))
        .collect();
    let stands = |upper: &Id, lower: &Id| {
        let here = |id| number(conn, id)?.with_context(|| format!("entry {id} is not here"));
        stands_over(here(upper)?, here(lower)?, |n| links(conn, n))
    };
    // Words that are not understood have no row. Those of a note that has one
    // need not be put together again for that: without them it gets the same
    // answer.
    let before = prev.as_ref().map(|prev| &prev.linked);
    let judged = judge(&id, &header, stored.as_deref(), before, &parents, stands)?;
    Ok(Found {
        id,
        core,
        state: judged.state,
        seat: judged.seat.and_then(|s| seat(&s.rank.id)),
        let_in: stored.and_then(|payload| let_in(&header, &payload)),
        header,
    })
}

/// The entry with this id, when core `core` has it here.
fn link(conn: &Connection, core: i64, id: &Id) -> Result<Option<Link>> {
    type Row = (
        i64,
        Vec<u8>,
        i64,
        Option<Vec<u8>>,
        Option<i64>,
        Option<[u8; 32]>,
        Option<u32>,
        Option<bool>,
    );
    let row: Option<Row> = conn
        .prepare_cached(
            "SELECT e.n, e.header, e.state, CASE WHEN e.kind IN (1, 6) THEN e.payload END,
                    e.seat, made.id, made.height, s.owner
               FROM record_entries e
               LEFT JOIN record_entries made ON made.n = e.seat
               LEFT JOIN record_seats s ON s.n = e.seat
              WHERE e.id = ?1 AND e.core = ?2",
        )?
        .query_row(params![id.0, core], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            ))
        })
        .optional()?;
    let Some((n, header, state, payload, seat, made, height, owner)) = row else {
        return Ok(None);
    };
    let header = Header::from_bytes(&header)?;
    let linked = Linked {
        id: *id,
        state: state_of(state)?,
        seat: match (made, height, owner) {
            (Some(made), Some(height), Some(owner)) => Some(Seat {
                role: if owner { Role::Owner } else { Role::Writer },
                rank: Place {
                    height,
                    id: Id(made),
                },
            }),
            _ => None,
        },
        stays: header.known() == Some(Kind::Identity)
            && payload.as_deref().is_some_and(identity::stays),
        let_in: payload.and_then(|payload| let_in(&header, &payload)),
        header,
    };
    Ok(Some(Link { n, seat, linked }))
}

/// What the words of a `writer` entry say, when they are understood.
fn let_in(header: &Header, payload: &[u8]) -> Option<LetIn> {
    match read(header, payload)? {
        Payload::Writer(let_in) => Some(let_in),
        _ => None,
    }
}

/// Whether entry `n` gave its writer's seat to another key. Nothing of the same
/// key can follow it.
pub(super) fn hands_over(conn: &Connection, n: i64) -> Result<bool> {
    let row: Option<(Vec<u8>, Vec<u8>)> = conn
        .prepare_cached(
            "SELECT header, payload FROM record_entries
              WHERE n = ?1 AND kind = 1 AND state IN (0, 3)",
        )?
        .query_row([n], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((header, payload)) = row else {
        return Ok(false);
    };
    let says = let_in(&Header::from_bytes(&header)?, &payload);
    Ok(matches!(says, Some(LetIn::Continues { .. })))
}

/// The words of an entry that has them all in `record_entries`.
pub(super) fn words(conn: &Connection, n: i64, header: &Header) -> Result<Option<Payload>> {
    let payload: Option<Vec<u8>> = conn
        .prepare_cached("SELECT payload FROM record_entries WHERE n = ?1")?
        .query_row([n], |r| r.get(0))?;
    Ok(payload.and_then(|payload| read(header, &payload)))
}

fn read(header: &Header, payload: &[u8]) -> Option<Payload> {
    let words = json::decode(payload).ok()?;
    Payload::read(header.known()?, &words, header.parents.len()).ok()
}

/// Judges an entry again whose words came or went: whether they are understood
/// is asked only while they are here. No other entry depends on the answer.
pub(super) fn judge_again(conn: &Connection, n: i64) -> Result<()> {
    let was = state(conn, n)?;
    if was == State::Waits {
        return Ok(());
    }
    let found = judged(conn, n)?;
    let passed = |state| matches!(state, State::Counts | State::AfterRemoval);
    let state = match found.state {
        // Whether a removal keeps it does not depend on the words.
        State::Counts if passed(was) => was,
        State::Counts if is_cut(conn, found.seat)? => State::AfterRemoval,
        state => state,
    };
    if state == was {
        return Ok(());
    }
    conn.execute(
        "UPDATE record_entries SET state = ?2 WHERE n = ?1",
        params![n, state as i64],
    )?;
    if state == State::AfterRemoval {
        // Unlike an entry that just came, it can be one the removal keeps.
        remove(conn, found.core)?;
    }
    Ok(())
}

// --- Rule 8

/// The entries of this ledger, as the removals ask about them.
struct Stored<'a>(&'a Connection);

impl Chains for Stored<'_> {
    type Error = anyhow::Error;

    fn seat(&mut self, id: &Id) -> Result<Id> {
        let made = self
            .0
            .prepare_cached(
                "SELECT made.id FROM record_entries e JOIN record_entries made ON made.n = e.seat
                  WHERE e.id = ?1",
            )?
            .query_row([id.0], |r| r.get(0))?;
        Ok(Id(made))
    }

    fn last(&mut self, removal: &Id) -> Result<Vec<Id>> {
        let header: Vec<u8> = self
            .0
            .prepare_cached("SELECT header FROM record_entries WHERE id = ?1")?
            .query_row([removal.0], |r| r.get(0))?;
        Ok(Header::from_bytes(&header)?.parents)
    }

    fn leads(&mut self, last: &Id, id: &Id) -> Result<bool> {
        let seat = self.seat(last)?;
        let mut at = *last;
        while at != *id {
            let mut prev = self.0.prepare_cached(
                "SELECT substr(header, 83, 32) FROM record_entries WHERE id = ?1",
            )?;
            at = Id(prev.query_row([at.0], |r| r.get(0))?);
            // The first entry of a core comes after nothing.
            if at == Id::NONE || self.seat(&at)? != seat {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// What the removals of a core do to one of its seats.
pub(super) struct End {
    /// The entry that made the seat.
    pub n: i64,
    pub was_cut: bool,
    /// A removal names it, or the entry that made it does not count.
    pub cut: bool,
    /// The entries it keeps, with all that lead to them.
    pub last: Vec<i64>,
}

/// The removals of a core that rules 1 to 7 let through, what takes the computer that made
/// it out, and what all of them together do.
struct Ended {
    cuts: Cuts,
    removals: Vec<(Removal, u32)>,
    outs: Vec<SaidOut>,
}

fn ended(conn: &Connection, core: i64) -> Result<Ended> {
    let genesis = core_id(conn, core)?.context("the core has no first entry yet")?;
    let (removals, outs) = (removals(conn, core)?, identity::said_out(conn, core)?);
    let list = removals.iter().map(|(removal, _)| removal.clone());
    let leaving = outs.iter().map(|out| out.leaving.clone());
    let cuts = cuts(
        &genesis,
        leaving.collect(),
        list.collect(),
        &mut Stored(conn),
    )?;
    Ok(Ended {
        cuts,
        removals,
        outs,
    })
}

/// What ends a seat besides a removal that counts: for the entry that made the seat, the
/// number of the first core key it does not get and the entry that says so. It is the
/// computer that made the core, taken out by another one of the same person, and that one,
/// when the computer had removed it and neither knew of the other.
pub(super) fn left_out(conn: &Connection, core: i64) -> Result<Vec<(i64, u32, i64)>> {
    if !identity::has_outs(conn, core)? {
        return Ok(Vec::new());
    }
    let Ended {
        cuts,
        removals,
        outs,
    } = ended(conn, core)?;
    let genesis = core_id(conn, core)?.context("the core has no first entry yet")?;
    let mut found = Vec::new();
    for out in outs
        .iter()
        .filter(|out| cuts.takes_out(&out.leaving.place.id))
    {
        found.push((out.maker, out.until, out.n));
        let by_it =
            |removal: &Removal| removal.rank.id == genesis && removal.seat == out.leaving.rank.id;
        for (removal, epoch) in removals.iter().filter(|(removal, _)| by_it(removal)) {
            let n = number(conn, &removal.place.id)?.context("a removal is missing")?;
            found.push((out.seat, *epoch, n));
        }
    }
    Ok(found)
}

/// What the removals of a core that rules 1 to 7 let through do, all of them
/// together: to each seat that is cut or was, and the highest epoch one of them
/// that applies asks for.
pub(super) fn ends(conn: &Connection, core: i64) -> Result<(Vec<End>, u32)> {
    let genesis = core_id(conn, core)?.context("the core has no first entry yet")?;
    let Ended {
        cuts,
        removals,
        outs,
    } = ended(conn, core)?;
    let mut chains = Stored(conn);
    let ended: HashMap<&Id, &BTreeSet<Id>> = cuts.seats().collect();

    let seats: Vec<(i64, [u8; 32], bool)> = conn
        .prepare(
            "SELECT s.n, e.id, s.cut FROM record_seats s JOIN record_entries e ON e.n = s.n
              WHERE s.core = ?1",
        )?
        .query_map([core], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut ends = Vec::new();
    for (n, id, was_cut) in seats {
        let id = Id(id);
        // A seat ends with the entry that made it as well.
        let made = id == genesis || cuts.keeps(&id, &mut chains)?;
        let last = ended.get(&id).copied();
        let cut = last.is_some() || !made;
        if was_cut || cut {
            let last = last.filter(|_| made).into_iter().flatten();
            let last = last.map(|id| number(conn, id));
            ends.push(End {
                n,
                was_cut,
                cut,
                last: last.filter_map(Result::transpose).collect::<Result<_>>()?,
            });
        }
    }
    let taken = outs
        .iter()
        .filter(|out| cuts.takes_out(&out.leaving.place.id));
    let mut floor = taken.map(|out| out.until).max().unwrap_or(0);
    for (removal, epoch) in &removals {
        if cuts.keeps(&removal.place.id, &mut chains)? {
            floor = floor.max(*epoch);
        }
    }
    Ok((ends, floor))
}

/// Applies removal `n`, which counts: its own seat has not ended, so none that
/// is here can undo it.
///
/// Whoever makes a file can fill it with removals. So one that keeps nothing the
/// seat had lost costs no more than what it names, and a writer's seat, which
/// lets nobody in and removes nobody, is ended without a look at any other. The
/// removal of an owner can change what other removals do, and takes all of them.
fn end_seat(conn: &Connection, core: i64, n: i64, header: &Header) -> Result<()> {
    let Some(Payload::WriterRemoved(Removed { seat, epoch })) = words(conn, n, header)? else {
        return Ok(());
    };
    // What is sealed after a removal is sealed with a key its member never had.
    conn.execute(
        "UPDATE cores SET epoch_floor = MAX(epoch_floor, ?2) WHERE n = ?1",
        params![core, epoch],
    )?;
    let (seat, is_owner, is_cut, is_made): (i64, bool, bool, bool) = conn
        .prepare_cached(
            "SELECT s.n, s.owner, s.cut, e.state = 0
               FROM record_seats s JOIN record_entries e ON e.n = s.n
              WHERE e.id = ?1 AND e.core = ?2",
        )?
        .query_row(params![seat.0, core], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
    // With the entry that made it all of a seat has ended, whatever is named.
    if !is_made {
        return Ok(());
    }
    let last = header.parents.iter().map(|id| number(conn, id));
    let last: Vec<i64> = last.filter_map(Result::transpose).collect::<Result<_>>()?;
    let last = serde_json::to_string(&last)?;
    let given = params![seat, last];
    // Of a seat that had ended, an entry that counts was kept with all before it.
    // Each cross join keeps SQLite from starting with every entry there is.
    let lost = "WITH RECURSIVE lost (n) AS (
             SELECT e.n FROM json_each(?2) last CROSS JOIN record_entries e ON e.n = last.value
              WHERE e.seat = ?1 AND e.state != 0
             UNION
             SELECT p.n FROM lost CROSS JOIN record_entries e ON e.n = lost.n
               CROSS JOIN record_entries p ON p.id = substr(e.header, 83, 32)
              WHERE p.seat = ?1 AND p.state != 0
         )";
    if is_cut {
        let any = format!(
            "{lost} SELECT 1 FROM lost CROSS JOIN record_entries e ON e.n = lost.n
                     WHERE e.state = 3"
        );
        if !conn.prepare_cached(&any)?.exists(given)? {
            return Ok(());
        }
    }
    if is_owner {
        return remove(conn, core);
    }
    let sql = if is_cut {
        format!(
            "{lost} UPDATE record_entries SET state = 0
                     WHERE state = 3 AND n IN (SELECT n FROM lost) RETURNING n"
        )
    } else {
        conn.execute("UPDATE record_seats SET cut = 1 WHERE n = ?1", [seat])?;
        format!(
            "{KEPT} UPDATE record_entries SET state = 3
                     WHERE seat = ?1 AND state = 0 AND n NOT IN (SELECT n FROM kept) RETURNING n"
        )
    };
    let changed: Vec<i64> = conn
        .prepare_cached(&sql)?
        .query_map(given, |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for n in changed {
        take_effect(conn, n)?;
    }
    Ok(())
}

/// Applies the removals of a core again, all of them, and lets every entry whose
/// state that changes take effect.
fn remove(conn: &Connection, core: i64) -> Result<()> {
    let (ends, floor) = ends(conn, core)?;
    let mut changed: Vec<i64> = Vec::new();
    for end in &ends {
        conn.execute(
            "UPDATE record_seats SET cut = ?2 WHERE n = ?1",
            params![end.n, end.cut],
        )?;
        changed.extend(mark(conn, end)?);
    }
    conn.execute(
        "UPDATE cores SET epoch_floor = MAX(epoch_floor, ?2) WHERE n = ?1",
        params![core, floor],
    )?;
    for n in changed {
        take_effect(conn, n)?;
    }
    Ok(())
}

/// The removals of a core that rules 1 to 7 let through, each with its epoch,
/// and without what it names: [`Chains::last`] reads that when it is applied.
fn removals(conn: &Connection, core: i64) -> Result<Vec<(Removal, u32)>> {
    type Row = ([u8; 32], Vec<u8>, Vec<u8>, u32, [u8; 32]);
    let mut stmt = conn.prepare(
        "SELECT e.id, e.header, e.payload, made.height, made.id
           FROM record_entries e JOIN record_entries made ON made.n = e.seat
          WHERE e.core = ?1 AND e.kind = 2 AND e.state IN (0, 3)",
    )?;
    let rows = stmt.query_map([core], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
    })?;
    let mut removals = Vec::new();
    for row in rows {
        let (id, header, payload, height, made): Row = row?;
        let header = Header::from_bytes(&header)?;
        let Some(Payload::WriterRemoved(Removed { seat, epoch })) = read(&header, &payload) else {
            continue;
        };
        let place = |height, id| Place { height, id: Id(id) };
        let removal = Removal {
            place: place(header.height, id),
            rank: place(height, made),
            seat,
        };
        removals.push((removal, epoch));
    }
    Ok(removals)
}

/// The entries a seat keeps, for a query about the one with the number `?1`
/// whose last ones are `?2`: those, and what is reached from one by following
/// `prev`.
const KEPT: &str = "WITH RECURSIVE kept (n) AS (
         SELECT e.n FROM json_each(?2) last CROSS JOIN record_entries e ON e.n = last.value
          WHERE e.seat = ?1
         UNION
         SELECT p.n FROM kept CROSS JOIN record_entries e ON e.n = kept.n
           CROSS JOIN record_entries p ON p.id = substr(e.header, 83, 32)
          WHERE p.seat = ?1
     )";

/// The entries of the seat whose state says the opposite of what it should. When
/// the seat is cut those count that it keeps, and otherwise all do.
const WRONG: &str = "seat = ?1
     AND state = CASE WHEN ?3 = 0 OR n IN (SELECT n FROM kept) THEN 3 ELSE 0 END";

/// Sets which entries of a seat count. Returns those whose state changed.
fn mark(conn: &Connection, end: &End) -> Result<Vec<i64>> {
    let sql =
        format!("{KEPT} UPDATE record_entries SET state = 3 - state WHERE {WRONG} RETURNING n");
    of_seat(conn, &sql, end)
}

/// The entries of a seat that count and should not, or do not and should.
pub(super) fn wrong(conn: &Connection, end: &End) -> Result<Vec<i64>> {
    let sql = format!("{KEPT} SELECT n FROM record_entries WHERE {WRONG}");
    of_seat(conn, &sql, end)
}

fn of_seat(conn: &Connection, sql: &str, end: &End) -> Result<Vec<i64>> {
    let last = serde_json::to_string(&end.last)?;
    let mut stmt = conn.prepare_cached(sql)?;
    let found = stmt.query_map(params![end.n, last, end.cut], |r| r.get(0))?;
    Ok(found.collect::<rusqlite::Result<_>>()?)
}
