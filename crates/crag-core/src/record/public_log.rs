//! What this ledger knows of the public lists its entries are on: the list of each
//! server, with its key, whose signatures it takes and the last state that was
//! checked, and for an entry the proofs that it is there.
//!
//! crag-tlog has the list and its proofs. Nothing of its types is stored or named
//! here: a key, a policy, a checkpoint and a proof are texts. So nothing here checks
//! one either, and what is stored was checked by whoever stores it.

use anyhow::Result;
use crag_record::{leaf, Id};
use rusqlite::{params, Connection, OptionalExtension};

/// Migration 70. One list for each server, because a server has one for all its cores.
pub(crate) fn tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "-- `key` is the list's, `policy` the witnesses' keys and how many of them it
         -- takes, `checkpoint` the last state that was checked here, of `size` codes
         -- and as of `time`, in seconds since the epoch. `broken` is a state the
         -- server signed that does not follow from it: together they show that the
         -- list was changed. A server that starts another list gets another row, and
         -- the one before is kept with `ended_at`, for the proofs that are on it.
         CREATE TABLE IF NOT EXISTS public_logs (
             l          INTEGER PRIMARY KEY,
             url        TEXT    NOT NULL,
             key        TEXT    NOT NULL,
             policy     TEXT    NOT NULL,
             checkpoint TEXT,
             size       INTEGER NOT NULL DEFAULT 0,
             time       INTEGER NOT NULL DEFAULT 0,
             broken     TEXT,
             since      TEXT    NOT NULL,
             ended_at   TEXT
         );
         CREATE UNIQUE INDEX IF NOT EXISTS public_logs_now ON public_logs (url)
          WHERE ended_at IS NULL;
         -- The first state of a list that had some codes, and the proof of all of
         -- them in one text. `time` is when: `witnesses` of those the policy named had
         -- signed by then, or with 0 the keeper of the list says so.
         CREATE TABLE IF NOT EXISTS list_proofs (
             p         INTEGER PRIMARY KEY,
             log       INTEGER NOT NULL,
             size      INTEGER NOT NULL,
             time      INTEGER NOT NULL,
             witnesses INTEGER NOT NULL,
             bundle    TEXT    NOT NULL
         );
         CREATE INDEX IF NOT EXISTS list_proofs_log ON list_proofs (log, size);
         -- Which entries those are: `n` is record_entries.n and `leaf` the number on
         -- the list. An entry can have a proof from before its list had witnesses and
         -- one from after.
         CREATE TABLE IF NOT EXISTS record_proofs (
             n    INTEGER NOT NULL,
             p    INTEGER NOT NULL,
             leaf INTEGER NOT NULL,
             PRIMARY KEY (n, p)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS record_proofs_p ON record_proofs (p, leaf);",
    )?;
    Ok(())
}

/// The list of a server, as this ledger knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct List {
    pub l: i64,
    pub url: String,
    pub key: String,
    pub policy: String,
    /// The last state that was checked here. `None` before the first.
    pub checkpoint: Option<String>,
    pub size: u64,
    pub time: u64,
    pub broken: Option<String>,
}

const LIST: &str = "l, url, key, policy, checkpoint, size, time, broken";

fn list(r: &rusqlite::Row) -> rusqlite::Result<List> {
    Ok(List {
        l: r.get(0)?,
        url: r.get(1)?,
        key: r.get(2)?,
        policy: r.get(3)?,
        checkpoint: r.get(4)?,
        size: r.get(5)?,
        time: r.get(6)?,
        broken: r.get(7)?,
    })
}

/// The list the server at `url` has now, as far as is known here.
pub fn of_server(conn: &Connection, url: &str) -> Result<Option<List>> {
    let sql = format!("SELECT {LIST} FROM public_logs WHERE url = ?1 AND ended_at IS NULL");
    Ok(conn.query_row(&sql, [url], list).optional()?)
}

/// Every list this ledger knows or knew.
pub fn lists(conn: &Connection) -> Result<Vec<List>> {
    let mut stmt = conn.prepare(&format!("SELECT {LIST} FROM public_logs ORDER BY l"))?;
    let all = stmt.query_map([], list)?;
    Ok(all.collect::<rusqlite::Result<_>>()?)
}

fn numbered(conn: &Connection, l: i64) -> Result<List> {
    let sql = format!("SELECT {LIST} FROM public_logs WHERE l = ?1");
    Ok(conn.query_row(&sql, [l], list)?)
}

/// Keeps the list of a server, in place of the one it had.
pub fn keep(conn: &Connection, url: &str, key: &str, policy: &str, now: &str) -> Result<List> {
    conn.execute(
        "UPDATE public_logs SET ended_at = ?2 WHERE url = ?1 AND ended_at IS NULL",
        [url, now],
    )?;
    conn.execute(
        "INSERT INTO public_logs (url, key, policy, since) VALUES (?1, ?2, ?3, ?4)",
        [url, key, policy, now],
    )?;
    numbered(conn, conn.last_insert_rowid())
}

/// Takes other signatures for the states of a list from now on.
pub fn set_policy(conn: &Connection, l: i64, policy: &str) -> Result<()> {
    let sql = "UPDATE public_logs SET policy = ?2 WHERE l = ?1";
    conn.execute(sql, params![l, policy])?;
    Ok(())
}

/// A state of a list that was checked.
#[derive(Debug, Clone, Copy)]
pub struct Seen<'a> {
    pub checkpoint: &'a str,
    pub size: u64,
    /// In seconds since the epoch.
    pub time: u64,
}

/// Keeps the last state of a list that was checked, in place of `before`. False when
/// that is not the last any more: another process of this machine was faster.
pub fn seen(conn: &Connection, before: &List, now: Seen) -> Result<bool> {
    let sql = "UPDATE public_logs SET checkpoint = ?2, size = ?3, time = ?4
                WHERE l = ?1 AND checkpoint IS ?5 AND policy = ?6 AND ended_at IS NULL";
    let Seen {
        checkpoint,
        size,
        time,
    } = now;
    let given = params![
        before.l,
        checkpoint,
        size,
        time,
        before.checkpoint,
        before.policy
    ];
    Ok(conn.execute(sql, given)? == 1)
}

/// Keeps a state the server signed that does not follow from the last one here. The
/// first of them stays: it is the evidence.
pub fn broke(conn: &Connection, l: i64, state: &str) -> Result<()> {
    let sql = "UPDATE public_logs SET broken = ?2 WHERE l = ?1 AND broken IS NULL";
    conn.execute(sql, params![l, state])?;
    Ok(())
}

/// The states of a list that proofs here are under and that only its keeper dated, on
/// either side of one of `size` codes: the latest time of a smaller one, and the
/// earliest of a larger one. The one between them is not before the first nor after
/// the second. Where witnesses signed there is no such order: each has its own clock,
/// and one can have signed late.
pub fn times_around(conn: &Connection, l: i64, size: u64) -> Result<(Option<u64>, Option<u64>)> {
    Ok(conn.query_row(
        "SELECT (SELECT MAX(time) FROM list_proofs
                  WHERE log = ?1 AND size < ?2 AND witnesses = 0),
                (SELECT MIN(time) FROM list_proofs
                  WHERE log = ?1 AND size > ?2 AND witnesses = 0)",
        params![l, size],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// The first entries of a core after number `after` that the server has and nothing
/// here proves on list `l`, at most `limit`, each with its code. With `witnessed` a
/// proof counts only when witnesses signed.
pub fn unproven(
    conn: &Connection,
    core: i64,
    l: i64,
    witnessed: bool,
    after: i64,
    limit: usize,
) -> Result<Vec<(i64, [u8; 32])>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT e.n, e.id, e.signature FROM record_entries e
          WHERE e.core = ?1 AND e.n > ?4 AND e.on_server != 0 AND NOT EXISTS ({PROVEN})
          ORDER BY e.n LIMIT ?5"
    ))?;
    let given = params![core, l, witnessed, after, i64::try_from(limit)?];
    let found = stmt.query_map(given, |r| Ok((r.get(0)?, code(r, 1)?)))?;
    Ok(found.collect::<rusqlite::Result<_>>()?)
}

/// A proof of entry `e.n` on list `?2`, by witnesses when `?3`.
const PROVEN: &str = "SELECT 1 FROM record_proofs r JOIN list_proofs p ON p.p = r.p
                       WHERE r.n = e.n AND p.log = ?2 AND p.witnesses >= ?3";

/// How many entries of a core the server has and nothing here proves on list `l`.
pub fn count_unproven(conn: &Connection, core: i64, l: i64, witnessed: bool) -> Result<usize> {
    let sql = format!(
        "SELECT COUNT(*) FROM record_entries e
          WHERE e.core = ?1 AND e.on_server != 0 AND NOT EXISTS ({PROVEN})"
    );
    let given = params![core, l, witnessed];
    Ok(conn.query_row(&sql, given, |r| r.get(0))?)
}

/// The code of an entry, from its id and, in the next column, its signature.
fn code(r: &rusqlite::Row, at: usize) -> rusqlite::Result<[u8; 32]> {
    Ok(leaf(&Id(r.get(at)?), &r.get(at + 1)?))
}

/// The proof of some entries at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proof<'a> {
    /// The list, by its number here.
    pub log: i64,
    pub size: u64,
    pub time: u64,
    pub witnesses: usize,
    pub bundle: &'a str,
}

/// Keeps the proof of these entries, each with its number on the list.
pub fn prove(conn: &Connection, proof: &Proof, entries: &[(i64, u64)]) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO list_proofs (log, size, time, witnesses, bundle) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?
    .execute(params![
        proof.log,
        proof.size,
        proof.time,
        i64::try_from(proof.witnesses)?,
        proof.bundle
    ])?;
    let p = conn.last_insert_rowid();
    let mut add =
        conn.prepare_cached("INSERT INTO record_proofs (n, p, leaf) VALUES (?1, ?2, ?3)")?;
    for (n, leaf) in entries {
        add.execute(params![n, p, leaf])?;
    }
    Ok(())
}

/// The entry note `id` is in this ledger, by its number.
pub fn entry_of_note(conn: &Connection, id: i64) -> Result<Option<i64>> {
    let sql = "SELECT entry FROM note_origin WHERE note_id = ?1";
    let entry: Option<Option<i64>> = conn.query_row(sql, [id], |r| r.get(0)).optional()?;
    Ok(entry.flatten())
}

/// A proof as it is kept, with everything it takes to check it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub list: List,
    pub time: u64,
    pub witnesses: usize,
    pub bundle: String,
    /// The entries it is about, by their numbers on the list: each entry's number
    /// here, its number there, and its code as it is now.
    pub entries: Vec<(i64, u64, [u8; 32])>,
}

/// Every proof of the entries of a core, the earliest first. `give` gets one at a time:
/// all of them together can be as long as the core.
pub fn proofs(
    conn: &Connection,
    core: i64,
    mut give: impl FnMut(Kept) -> Result<()>,
) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT p FROM list_proofs p WHERE EXISTS
            (SELECT 1 FROM record_proofs r JOIN record_entries e ON e.n = r.n
              WHERE r.p = p.p AND e.core = ?1)
          ORDER BY p.time, p.p",
    )?;
    let numbers = stmt.query_map([core], |r| r.get(0))?;
    for p in numbers.collect::<rusqlite::Result<Vec<i64>>>()? {
        give(kept(conn, p)?)?;
    }
    Ok(())
}

/// The proofs of one entry, the earliest first: at most one that is the word of the
/// list's keeper and one that witnesses signed, of each list it was on.
pub fn proofs_of(conn: &Connection, n: i64) -> Result<Vec<Kept>> {
    let mut stmt = conn.prepare(
        "SELECT p.p FROM record_proofs r JOIN list_proofs p ON p.p = r.p
          WHERE r.n = ?1 ORDER BY p.time, p.p",
    )?;
    let numbers = stmt.query_map([n], |r| r.get(0))?;
    let numbers = numbers.collect::<rusqlite::Result<Vec<i64>>>()?;
    numbers.into_iter().map(|p| kept(conn, p)).collect()
}

fn kept(conn: &Connection, p: i64) -> Result<Kept> {
    let (log, time, witnesses, bundle): (i64, u64, i64, String) = conn
        .prepare_cached("SELECT log, time, witnesses, bundle FROM list_proofs WHERE p = ?1")?
        .query_row([p], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    let mut stmt = conn.prepare_cached(
        "SELECT r.n, r.leaf, e.id, e.signature
           FROM record_proofs r JOIN record_entries e ON e.n = r.n
          WHERE r.p = ?1 ORDER BY r.leaf",
    )?;
    let entries = stmt.query_map([p], |r| Ok((r.get(0)?, r.get(1)?, code(r, 2)?)))?;
    Ok(Kept {
        list: numbered(conn, log)?,
        time,
        witnesses: usize::try_from(witnesses)?,
        bundle,
        entries: entries.collect::<rusqlite::Result<_>>()?,
    })
}
