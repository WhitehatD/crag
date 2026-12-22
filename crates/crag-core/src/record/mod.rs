//! The signed record in this ledger: what `crag-record` makes, stored, and the
//! notes tables as a view of it.
//!
//! An entry is a signed header and the words it commits to. `record_entries`
//! holds the header and the signature, and of a note's words only what the six
//! text columns of `insights` do not, so that nothing is stored twice.
//! [`payload_of`] is the only function that puts the words together again, and
//! it checks them against what was signed.
//!
//! - [`accept`] takes an entry in, this ledger's own and everyone else's, and
//!   says what it is worth ([`crag_record::judge`]).
//! - `view` sets the notes tables from the entries: which notes are live, which
//!   are replaced, what they say about each other.
//! - [`save`] stores a new note. [`writer`] gives the place this ledger writes at
//!   in a core, and is the only thing here that signs. [`declare`] and
//!   [`delete`] write what is said about notes that are there.
//! - [`enter`] signs the notes that have no entry, and [`put`] puts one in
//!   another core. `place` says where a note stands before it is signed.
//! - [`export`] and [`import`] pass a core on as a file, and [`verify`] checks a
//!   whole one again.
//! - [`server`] keeps what the server a core is shared through has of it. A
//!   [`Sealer`] seals entries for that, and [`let_in`], [`take_seat`] and
//!   [`remove`] say who may write to such a core.
//! - [`Install`] is who writes: the ledger's key, the person, the machine.
//!   [`writers`] and [`about`] say who wrote.
//! - [`decisions`] finds the notes about files somebody changes, for
//!   [`crate::check`].
//! - [`ask`] is a person's word that they want to be asked before something is
//!   changed about a note. [`asked_first`] and [`asked_about`] say who asked.
//!
//! Everything takes a connection and works in a process that lives for one
//! call. Nothing here knows the daemon.

mod accept;
mod asks;
mod decisions;
mod enter;
mod file;
mod key;
mod place;
pub mod server;
mod verify;
mod view;
mod who;
mod write;

#[cfg(test)]
mod tests;

pub use accept::{accept, Taken};
pub use asks::{ask, asked_about, asked_first, asks_of, has_asks, heard};
pub use asks::{own_asks, unclear, unheard};
pub use asks::{AskDone, Asked, AskedAbout, Asker, Heard, NewAsk, OwnAsk, OwnAsks, Unheard};
pub use decisions::{decisions, named_files, projects, topics};
pub use decisions::{Decision, Decisions, NamedFile, Topic, Topics};
pub use enter::{enter, put, put_wanted, saved_order, try_again, waits_for_a_session};
pub use enter::{Entered, Moved, Scope, Wanted, SESSION_WAIT};
pub use file::{export, import, Imported, Meant};
pub use key::{file_of, Install, Seen};
pub use verify::{verify, verify_file, Verified};
pub use view::forget_vectors;
pub use who::{about, entry_named, outside, own_keys_used_twice, uncounted, unsigned, writers};
pub use who::{About, Signed, Twice, Unsigned, Words, WriterSeen, Writers};
pub use write::{declare, delete, label, may_write, save, started_again, writer};
pub use write::{let_in, maker, newcomer, remove, take_seat, Maker, Sealer};
pub use write::{Deleted, NewNote, Next, Saved, Writer};

/// What [`crate::subject`] asks where notes stand by.
pub(crate) use asks::learn;
pub(crate) use place::{live, Placed, Places};
pub(crate) use view::is_circle;

/// What callers outside this crate read entries by.
pub use crag_record::{Id, Late, Link, State};

use crate::cores::name_of as core_name;
use anyhow::{anyhow, Context, Result};
use crag_record::json::{self, Object, Value};
use crag_record::{Body, Entry, Header, Kind, Links, Note, Payload};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use std::ops::Deref;

/// The transaction everything that writes to the record runs in ([`begin`]).
/// Dropped without [`Change::commit`], it changes nothing.
pub struct Change<'c> {
    transaction: Transaction<'c>,
    conn: &'c Connection,
}

/// Starts a [`Change`]. It takes the ledger's write lock at once, so no other
/// process takes the same place in a chain or makes a second key.
///
/// What it deletes is overwritten in the file, and so is the old place of a row
/// that moves. Erasing a note could not do that later: SQLite leaves such
/// copies behind in unused parts of its pages, where nothing finds them again.
pub fn begin(conn: &Connection) -> Result<Change<'_>> {
    conn.query_row("PRAGMA secure_delete = ON", [], |_| Ok(()))?;
    // Taking an entry in runs about thirty statements, more than are kept ready
    // by default.
    conn.set_prepared_statement_cache_capacity(64);
    let transaction = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    Ok(Change { transaction, conn })
}

impl Change<'_> {
    /// Keeps the change, without a trace of the words it erased: in the
    /// full-text index, and in the write-ahead log unless somebody is reading
    /// from that ([`has_erased_in_log`]).
    pub fn commit(self) -> Result<()> {
        view::merge_index(&self.transaction)?;
        self.transaction.commit()?;
        // The change is kept whatever comes of this, and the next one tries
        // again.
        let _ = view::empty_log(self.conn);
        Ok(())
    }
}

/// Whether the ledger's file, or the write-ahead log beside it, can still hold
/// words that were erased, because somebody was reading. The next change to the
/// ledger overwrites them.
pub fn has_erased_in_log(conn: &Connection) -> Result<bool> {
    Ok(view::in_log(conn)?.is_some())
}

/// Runs `f` in the caller's [`Change`], or in one of its own when there is none.
/// After an error the caller drops its change.
fn within<T>(conn: &Connection, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    if !conn.is_autocommit() {
        return f(conn);
    }
    let change = begin(conn)?;
    let done = f(&change)?;
    change.commit()?;
    Ok(done)
}

/// Holds what is read until it is dropped to one moment, unless the caller's
/// change does that already.
pub(crate) fn one_moment(conn: &Connection) -> Result<Option<Transaction<'_>>> {
    let alone = conn.is_autocommit();
    Ok(alone.then(|| conn.unchecked_transaction()).transpose()?)
}

impl Deref for Change<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.transaction
    }
}

/// The keys of a note's payload that `insights` holds. The rest of the payload
/// is in `record_entries`.
const KEYS: [&str; 6] = ["story", "type", "headline", "subject", "project", "tags"];
/// The columns they are in, in the same order.
const COLUMNS: &str = "content, type, headline, subject, project, tags";

/// The payload of entry `n`, byte for byte as it was signed; `None` once its
/// words are gone. For a note with a row the words come from `insights`. An
/// error when they are not the ones that were signed.
pub fn payload_of(conn: &Connection, n: i64) -> Result<Option<Vec<u8>>> {
    Ok(body_of(conn, n)?.map(|body| body.payload))
}

/// Entry `n` as it is passed on.
pub fn entry_of(conn: &Connection, n: i64) -> Result<Entry> {
    let (header, signature) = conn.query_row(
        "SELECT header, signature FROM record_entries WHERE n = ?1",
        [n],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(Entry {
        header,
        signature,
        body: body_of(conn, n)?,
    })
}

fn body_of(conn: &Connection, n: i64) -> Result<Option<Body>> {
    type Stored = (
        [u8; 32],
        Vec<u8>,
        Option<[u8; 32]>,
        Option<Vec<u8>>,
        Option<i64>,
    );
    let (id, header, blinder, stored, note): Stored = conn
        .prepare_cached(
            "SELECT e.id, e.header, e.blinder, e.payload, o.note_id
               FROM record_entries e LEFT JOIN note_origin o ON o.entry = e.n
              WHERE e.n = ?1",
        )?
        .query_row([n], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
    let Some(stored) = stored else {
        return Ok(None);
    };
    let changed = || {
        let whose = match note {
            Some(note) => format!("#{note}"),
            None => format!("entry {}", Id(id).short()),
        };
        anyhow!("the words of {whose} in this ledger are not the ones signed")
    };
    // Whatever keeps the words from being put together is a change to them: a
    // row that is gone, text that is no longer UTF-8.
    let payload = match note {
        Some(note) => whole(conn, note, &stored).map_err(|_| changed())?,
        None => stored,
    };
    let blinder = blinder.ok_or_else(changed)?;
    let body = Body { blinder, payload };
    if body.commitment() != Header::from_bytes(&header)?.commitment {
        return Err(changed());
    }
    Ok(Some(body))
}

/// The whole payload of a note, from what its entry keeps of it and its row.
fn whole(conn: &Connection, note: i64, stored: &[u8]) -> Result<Vec<u8>> {
    let mut words = json::decode(stored)?;
    let row: [Option<String>; 6] = conn
        .prepare_cached(&format!("SELECT {COLUMNS} FROM insights WHERE id = ?1"))?
        .query_row([note], |r| {
            Ok([
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ])
        })?;
    for (key, text) in KEYS.iter().zip(row) {
        if let Some(text) = text {
            words.insert(key.to_string(), Value::Str(text));
        }
    }
    Ok(json::encode(&words)?)
}

/// A note's payload, taken apart into what `insights` holds of it and the rest.
struct Parts {
    /// In the order of [`KEYS`].
    columns: [Option<String>; 6],
    rest: Vec<u8>,
    note: Note,
}

impl Parts {
    /// `None` for an entry that is no note, or whose words are not understood.
    /// Its payload is kept whole.
    fn of(header: &Header, payload: &[u8]) -> Result<Option<Parts>> {
        if header.known() != Some(Kind::Note) {
            return Ok(None);
        }
        let mut words = json::decode(payload)?;
        let Ok(Payload::Note(note)) = Payload::read(Kind::Note, &words, header.parents.len())
        else {
            return Ok(None);
        };
        let columns = KEYS.map(|key| match words.remove(key) {
            Some(Value::Str(text)) => Some(text),
            _ => None,
        });
        Ok(Some(Parts {
            columns,
            rest: json::encode(&words)?,
            note,
        }))
    }
}

/// What the rest of a note's payload says ([`Parts::rest`]): its chain, files
/// and relations, and whether it was signed late. The six texts are empty.
fn rest_of(stored: &[u8], header: &Header) -> Result<Note> {
    let mut words: Object = json::decode(stored)?;
    for required in ["story", "type"] {
        words.insert(required.into(), Value::Str(String::new()));
    }
    match Payload::read(Kind::Note, &words, header.parents.len())? {
        Payload::Note(note) => Ok(note),
        _ => Err(anyhow!("not a note")),
    }
}

/// The number of the entry with this id, when it is here. Asked for what an
/// entry links to once that no longer waits, it is one of the same core: an entry
/// that names one of another core waits for good.
fn number(conn: &Connection, id: &Id) -> Result<Option<i64>> {
    Ok(conn
        .prepare_cached("SELECT n FROM record_entries WHERE id = ?1")?
        .query_row([id.0], |r| r.get(0))
        .optional()?)
}

fn header_of(conn: &Connection, n: i64) -> Result<Header> {
    let bytes: Vec<u8> = conn
        .prepare_cached("SELECT header FROM record_entries WHERE n = ?1")?
        .query_row([n], |r| r.get(0))?;
    Ok(Header::from_bytes(&bytes)?)
}

/// The number of the note entry `n` stands for in this ledger, when it has a
/// row.
fn note_of(conn: &Connection, n: i64) -> Result<Option<i64>> {
    Ok(conn
        .prepare_cached("SELECT note_id FROM note_origin WHERE entry = ?1")?
        .query_row([n], |r| r.get(0))
        .optional()?)
}

/// The number of the note the entry with this id stands for, when it has a row.
fn note_named(conn: &Connection, id: &Id) -> Result<Option<i64>> {
    match number(conn, id)? {
        Some(n) => note_of(conn, n),
        None => Ok(None),
    }
}

/// What entry `n` was written over, for the walks of [`crag_record::heads`].
/// Everything an entry links to is here once it does not wait.
fn links(conn: &Connection, n: i64) -> Result<Links<i64>> {
    let header = header_of(conn, n)?;
    let (over, behind) = header.split();
    let here = |id: Id| number(conn, &id)?.with_context(|| format!("entry {id} is not here"));
    Ok(Links {
        height: header.height,
        over: over.into_iter().map(here).collect::<Result<_>>()?,
        behind: behind.map(here).transpose()?,
    })
}

/// The heads of a subject in a core, the newest first: see
/// [`crate::subject::heads`].
pub(crate) fn heads(
    conn: &Connection,
    core: i64,
    project: Option<&str>,
    subject: &str,
) -> Result<Vec<i64>> {
    let live = live(conn, core, project, subject)?;
    let heads = Places::new(conn).heads(&live)?;
    Ok(heads.iter().rev().map(|note| note.id).collect())
}

/// What a note saved on a subject now is saved over: the heads by the record of
/// its core, the newest first. Then the heads this machine shows. They differ
/// only where it treats a note as replaced and the core does not say so.
fn heads_to_save_over(
    conn: &Connection,
    core: i64,
    project: Option<&str>,
    subject: &str,
) -> Result<[Vec<i64>; 2]> {
    let mut places = Places::new(conn);
    let in_core = places.live_in_core(core, project, subject)?;
    let shown = live(conn, core, project, subject)?;
    let mut newest_first = |live: &[Placed]| -> Result<Vec<i64>> {
        let heads = places.heads(live)?;
        Ok(heads.iter().rev().map(|note| note.id).collect())
    };
    let over = newest_first(&in_core)?;
    let shown = match shown == in_core {
        true => over.clone(),
        false => newest_first(&shown)?,
    };
    Ok([over, shown])
}

/// The id of entry `n`.
fn id_of(conn: &Connection, n: i64) -> Result<Id> {
    let id = conn
        .prepare_cached("SELECT id FROM record_entries WHERE n = ?1")?
        .query_row([n], |r| r.get(0))?;
    Ok(Id(id))
}

/// The id of core `n`; `None` while its first entry is not signed.
fn core_id(conn: &Connection, n: i64) -> Result<Option<Id>> {
    let id: Option<[u8; 32]> = conn
        .prepare_cached("SELECT id FROM cores WHERE n = ?1")?
        .query_row([n], |r| r.get(0))?;
    Ok(id.map(Id))
}

/// The state a number of `record_entries.state` stands for.
fn state_of(number: i64) -> Result<State> {
    use State::*;
    [
        Counts,
        Waits,
        Unadmitted,
        AfterRemoval,
        NotPermitted,
        NotUnderstood,
    ]
    .into_iter()
    .find(|state| *state as i64 == number)
    .ok_or_else(|| anyhow!("{number} is not the state of an entry"))
}
