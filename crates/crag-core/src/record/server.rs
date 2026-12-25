//! What the server a core is shared through has of it, as far as this ledger
//! knows: `record_entries.on_server`. The server holds sealed entries and can
//! say nothing about them, so each copy keeps for itself what it has sent, what
//! it has received, and which words the server dropped.

use super::accept::{take, Taken};
use super::{core_id, identity, number, view, who};
use anyhow::{Context, Result};
use crag_record::seal::{open, Envelope, Form};
use crag_record::{Entry, Header, Id, Kind};
use rusqlite::{params, Connection, OptionalExtension};

/// What `on_server` says of an entry the server has: whole, without the words
/// its sender lacked, or without words it was asked to drop. 0 stands for one it
/// is not known to have.
pub const WHOLE: u8 = 1;
pub const WORDLESS: u8 = 2;
pub const DROPPED: u8 = 3;

/// Takes in an entry a server sent ([`super::accept`]), with the key its envelope
/// names, and says what kind it is. [`open`] checks it, so it is not checked
/// again. Who sealed it is for the caller to look at.
///
/// More than one key can have had the number in the envelope, when the server was put back
/// to an earlier day. Each of `epoch_keys` is tried, and there is at least one.
pub fn accept_sealed(
    conn: &Connection,
    core: i64,
    sealed: &Envelope,
    epoch_keys: &[[u8; 32]],
) -> Result<(Taken, Option<Kind>)> {
    let id = core_id(conn, core)?.context("the core has no id yet")?;
    let mut opened = epoch_keys.iter().map(|key| open(&id, sealed, key));
    let first = opened.next().context("no key was given")?;
    let entry = match first.or_else(|why| opened.find_map(Result::ok).ok_or(why)) {
        Ok(entry) => entry,
        Err(why) => return Ok((Taken::Refused(why.to_string()), None)),
    };
    let on_server = match (sealed.form, &entry.body) {
        (Form::Dropped, _) => DROPPED,
        (Form::Whole, None) => WORDLESS,
        (Form::Whole, Some(_)) => WHOLE,
    };
    let header = Header::from_bytes(&entry.header)?;
    if is_too_late(conn, core, &sealed.id, &header, &entry)? {
        let why = "it takes out who had taken out its writer by then";
        return Ok((Taken::Refused(why.into()), None));
    }
    let taken = take(conn, core, &sealed.id, &header, &entry, on_server)?;
    Ok((taken, header.known()))
}

/// Whether an entry is the answer of somebody who is out to whoever took them out: the
/// computer that made the core removes the one that did it, or the other way round.
///
/// Of two that say it of each other the record believes neither, because nothing in it
/// shows who was first. A server that is honest shows that: it takes nothing from somebody
/// who is out. So what comes from one second comes from one that is not, and it would only
/// take the right one out as well.
fn is_too_late(
    conn: &Connection,
    core: i64,
    id: &Id,
    header: &Header,
    entry: &Entry,
) -> Result<bool> {
    let takes_out = match header.known() {
        Some(Kind::WriterRemoved) => true,
        Some(Kind::Identity) => {
            let words = entry.body.as_ref().map(|body| &body.payload[..]);
            words.is_some_and(identity::is_out)
        }
        _ => false,
    };
    if !takes_out || number(conn, id)?.is_some() {
        return Ok(false);
    }
    let Some(seat) = who::seat_with(conn, core, &header.writer)?.filter(|seat| seat.is_removed)
    else {
        return Ok(false);
    };
    let maker = core_id(conn, core)?
        .map(|id| number(conn, &id))
        .transpose()?;
    let is_maker = maker.flatten() == Some(seat.n);
    // A removal by anybody else who is out is judged by the order of the owners.
    Ok(is_maker || header.known() == Some(Kind::Identity))
}

/// Whether the server has the entry with this id whole, as far as is known.
pub fn has_whole(conn: &Connection, id: &Id) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM record_entries WHERE id = ?1 AND on_server = ?2")?
        .exists(params![id.0, WHOLE])?)
}

/// The first entries of a core after number `after` that the server is not known
/// to have, at most `limit`.
pub fn unsent(conn: &Connection, core: i64, after: i64, limit: usize) -> Result<Vec<i64>> {
    numbers(
        conn,
        "SELECT n FROM record_entries WHERE core = ?1 AND n > ?2 AND on_server = 0
          ORDER BY n LIMIT ?3",
        params![core, after, i64::try_from(limit)?],
    )
}

/// The entries of a core whose words came here after the server got them without:
/// the ones nobody deleted and that are not held back ([`is_held_back`]).
pub fn unsent_words(conn: &Connection, core: i64) -> Result<Vec<i64>> {
    let mut found = numbers(
        conn,
        "SELECT n FROM record_entries WHERE core = ?1 AND on_server = 2 AND payload IS NOT NULL
            AND n NOT IN (SELECT entry FROM words_held)
          ORDER BY n",
        params![core],
    )?;
    keep_undeleted(conn, &mut found)?;
    Ok(found)
}

/// Whether the words of entry `n` stay here for now ([`crate::forget::hold_back`]).
pub fn is_held_back(conn: &Connection, n: i64) -> Result<bool> {
    let sql = "SELECT 1 FROM words_held WHERE entry = ?1";
    Ok(conn.prepare_cached(sql)?.exists([n])?)
}

/// The entries of a core whose words the server still has although a deletion of
/// them counts here.
pub fn to_forget(conn: &Connection, core: i64) -> Result<Vec<(i64, Id)>> {
    // The index on `about` holds relations and deletions alone. It is named,
    // because SQLite would rather read every entry of the core.
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT e.n, e.id
           FROM record_entries d INDEXED BY record_entries_about JOIN record_entries e ON e.n = d.about
          WHERE d.about IS NOT NULL AND d.core = ?1 AND d.kind = 5 AND d.state = 0
            AND e.on_server = ?2
          ORDER BY e.n",
    )?;
    let found = stmt.query_map(params![core, WHOLE], |r| Ok((r.get(0)?, Id(r.get(1)?))))?;
    Ok(found.collect::<rusqlite::Result<_>>()?)
}

/// Of the entries of a core with these ids, those that have their words here and
/// that no deletion speaks of.
pub fn with_words(conn: &Connection, core: i64, ids: &[Id]) -> Result<Vec<i64>> {
    let mut find = conn.prepare_cached(
        "SELECT n FROM record_entries WHERE id = ?1 AND core = ?2 AND payload IS NOT NULL",
    )?;
    let mut found = Vec::new();
    for id in ids {
        let n: Option<i64> = find
            .query_row(params![id.0, core], |r| r.get(0))
            .optional()?;
        found.extend(n);
    }
    keep_undeleted(conn, &mut found)?;
    Ok(found)
}

/// Whether there is anything a sync would send or have dropped, after number
/// `pushed`.
pub fn has_news(conn: &Connection, core: i64, pushed: i64) -> Result<bool> {
    Ok(!unsent(conn, core, pushed, 1)?.is_empty()
        || !to_forget(conn, core)?.is_empty()
        || !unsent_words(conn, core)?.is_empty())
}

/// Records what the server has of entry `n` now.
pub fn on_server(conn: &Connection, n: i64, has: u8) -> Result<()> {
    conn.prepare_cached("UPDATE record_entries SET on_server = ?2 WHERE n = ?1")?
        .execute(params![n, has])?;
    Ok(())
}

/// Forgets what a server has of a core: from now on it is shared through
/// another one, or again.
pub fn no_server(conn: &Connection, core: i64) -> Result<()> {
    conn.execute(
        "UPDATE record_entries SET on_server = 0 WHERE core = ?1 AND on_server != 0",
        [core],
    )?;
    Ok(())
}

/// Whether an entry of the core lets this key in.
pub fn is_let_in(conn: &Connection, core: i64, key: &[u8; 32]) -> Result<bool> {
    Ok(conn
        .prepare_cached(
            "SELECT 1 FROM record_writers WHERE core = ?1 AND key = ?2 AND let_in IS NOT NULL",
        )?
        .exists(params![core, key])?)
}

/// How many entries of a core wait for one that is not here.
pub fn waiting(conn: &Connection, core: i64) -> Result<usize> {
    let sql = "SELECT COUNT(*) FROM record_entries WHERE core = ?1 AND state = 1";
    Ok(conn.query_row(sql, [core], |r| r.get(0))?)
}

/// How many notes of a core have no words here although no deletion that counts, and none
/// that is still to be signed, says why.
pub fn wordless(conn: &Connection, core: i64) -> Result<usize> {
    let sql = "SELECT COUNT(*) FROM record_entries e
          WHERE e.core = ?1 AND e.kind = 3 AND e.payload IS NULL
            AND NOT EXISTS (SELECT 1 FROM record_entries d
                             WHERE d.about = e.n AND d.kind = 5 AND d.state = 0)
            AND NOT EXISTS (SELECT 1 FROM note_origin o
                             WHERE o.entry = e.n AND o.deletion_owed IS NOT NULL)
            AND NOT EXISTS (SELECT 1 FROM note_left l
                             WHERE l.entry = e.n AND l.deletion_owed IS NOT NULL)";
    Ok(conn.query_row(sql, [core], |r| r.get(0))?)
}

/// Keeps what a person should know of the last sync of a core, for `crag status`. Nothing
/// is kept when there is nothing.
pub fn keep_trouble(conn: &Connection, core: i64, why: &str) -> Result<()> {
    if why == trouble(conn, core)?.unwrap_or_default() {
        return Ok(());
    }
    if why.is_empty() {
        conn.execute("DELETE FROM core_trouble WHERE core = ?1", [core])?;
    } else {
        // A core that was left meanwhile has none.
        conn.execute(
            "INSERT OR REPLACE INTO core_trouble (core, why)
             SELECT core, ?2 FROM core_remotes WHERE core = ?1",
            params![core, why],
        )?;
    }
    Ok(())
}

pub fn trouble(conn: &Connection, core: i64) -> Result<Option<String>> {
    let sql = "SELECT why FROM core_trouble WHERE core = ?1";
    Ok(conn.query_row(sql, [core], |r| r.get(0)).optional()?)
}

/// Whether the first entry of a core is here.
pub fn has_first(conn: &Connection, core: i64) -> Result<bool> {
    let sql = "SELECT 1 FROM cores c JOIN record_entries e ON e.id = c.id WHERE c.n = ?1";
    Ok(conn.prepare(sql)?.exists([core])?)
}

fn numbers(conn: &Connection, sql: &str, given: impl rusqlite::Params) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let found = stmt.query_map(given, |r| r.get(0))?;
    Ok(found.collect::<rusqlite::Result<_>>()?)
}

fn keep_undeleted(conn: &Connection, entries: &mut Vec<i64>) -> Result<()> {
    let mut kept = Vec::with_capacity(entries.len());
    for &n in entries.iter() {
        if !view::is_deleted(conn, n)? {
            kept.push(n);
        }
    }
    *entries = kept;
    Ok(())
}
