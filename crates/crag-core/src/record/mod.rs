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
//! - [`writer`] gives the place this ledger writes at in a core, and is the
//!   only thing here that signs.
//! - [`Install`] is who writes: the ledger's key, the person, the machine.
//!
//! Everything takes a connection and works in a process that lives for one
//! call. Nothing here knows the daemon.

mod accept;
mod key;
mod view;
mod write;

#[cfg(test)]
mod tests;

pub use accept::{accept, Taken};
pub use key::{file_of, Install, Seen};
pub use write::{writer, Next, Writer};

use anyhow::{anyhow, Context, Result};
use crag_record::json::{self, Object, Value};
use crag_record::{Body, Entry, Header, Id, Kind, Links, Note, Payload, State};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use std::ops::Deref;

/// The transaction everything that writes to the record runs in ([`begin`]).
/// Dropped without [`Change::commit`], it changes nothing.
pub struct Change<'c>(Transaction<'c>);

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
    Ok(Change(transaction))
}

impl Change<'_> {
    /// Keeps the change, without a trace of the words it erased.
    pub fn commit(self) -> Result<()> {
        view::merge_index(&self.0)?;
        Ok(self.0.commit()?)
    }
}

impl Deref for Change<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.0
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

/// The number of the entry with this id, when it is here.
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
pub(crate) fn links(conn: &Connection, n: i64) -> Result<Links<i64>> {
    let header = header_of(conn, n)?;
    let (over, behind) = header.split();
    let here = |id: Id| number(conn, &id)?.with_context(|| format!("entry {id} is not here"));
    Ok(Links {
        height: header.height,
        over: over.into_iter().map(here).collect::<Result<_>>()?,
        behind: behind.map(here).transpose()?,
    })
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
