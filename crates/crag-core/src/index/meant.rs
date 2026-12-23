//! What each note means, as the network that finds pages reads it: one vector a
//! note, of 384 bytes, which a prompt is held against
//! ([`crag_find::unasked`]).
//!
//! It is worked out from the note like the rest of the index, and goes with it: whoever
//! indexes a note that was added, changed or deleted takes its vector out in
//! the same transaction ([`super::settle`]) and has it wait to be read again. Nobody signs it,
//! no core has it and no server is sent it: only the notes themselves leave this
//! computer.
//!
//! Reading one takes a tenth of a second, so nobody is made to wait for it. The
//! program without the network keeps the list of what waits, and reads nothing.

use super::notes::{self, overwriting, HAS_WORDS};
use super::together;
use crate::store::stamp;
use anyhow::Result;
#[cfg(feature = "vectors")]
use crag_find::vectors::{Question, Vector, Vectors, NOTE};
use rusqlite::{params, Connection};

/// `vector` is NULL while the note waits. An index says at once whether any does.
pub(crate) fn ensure(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS note_meant (
             note   INTEGER PRIMARY KEY,
             vector BLOB
         );
         CREATE INDEX IF NOT EXISTS idx_note_meant_waits ON note_meant (note)
          WHERE vector IS NULL;",
    )?;
    // In a new ledger there is nothing to list.
    conn.execute(
        "INSERT OR IGNORE INTO jobs_done (name, done_at)
         SELECT ?1, ?2 WHERE NOT EXISTS (SELECT 1 FROM insights)",
        [LISTED, &stamp::utcnow_iso()],
    )?;
    Ok(())
}

/// What `jobs_done` says once the notes that were there before the table wait in it.
/// Listing them reads every note, which is too much for the hook that makes the table.
const LISTED: &str = "every note is listed to be read for what it means";

/// Whether the notes from before the table are in it. Until then nothing is held against
/// what is kept here.
pub fn are_listed(conn: &Connection) -> Result<bool> {
    let listed = "SELECT 1 FROM jobs_done WHERE name = ?1";
    Ok(conn.prepare_cached(listed)?.exists([LISTED])?)
}

fn list(conn: &Connection) -> Result<()> {
    if are_listed(conn)? {
        return Ok(());
    }
    together(conn, |conn| {
        conn.execute(
            &format!(
                "INSERT OR IGNORE INTO note_meant (note) SELECT id FROM insights WHERE {HAS_WORDS}"
            ),
            [],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO jobs_done (name, done_at) VALUES (?1, ?2)",
            [LISTED, &stamp::utcnow_iso()],
        )?;
        Ok(())
    })
}

/// Whether the ledger has the table: the migration that brought the index itself runs
/// before the one that brings this.
fn is_there(conn: &Connection) -> Result<bool> {
    crate::store::schema::has_table(conn, "note_meant")
}

/// Takes the vectors of `notes` out, in the transaction the caller has open.
pub(super) fn forget(conn: &Connection, notes: &[i64]) -> Result<()> {
    if !is_there(conn)? {
        return Ok(());
    }
    let mut gone = conn.prepare_cached("DELETE FROM note_meant WHERE note = ?1")?;
    for note in notes {
        gone.execute([note])?;
    }
    Ok(())
}

/// Has `note` wait to be read. The caller took out what there was of it.
pub(super) fn wait_for(conn: &Connection, note: u32) -> Result<()> {
    if is_there(conn)? {
        conn.prepare_cached("INSERT OR IGNORE INTO note_meant (note) VALUES (?1)")?
            .execute([note])?;
    }
    Ok(())
}

/// Whether [`read_some`] has anything to do.
pub fn waits(conn: &Connection) -> Result<bool> {
    if !cfg!(feature = "vectors") {
        return Ok(false);
    }
    let waits = "SELECT 1 FROM note_meant WHERE vector IS NULL LIMIT 1";
    Ok(!are_listed(conn)? || conn.prepare_cached(waits)?.exists([])?)
}

/// How many notes are listed, and how many of them wait.
fn counts(conn: &Connection) -> Result<(usize, usize)> {
    let sql = "SELECT COUNT(*), COUNT(*) - COUNT(vector) FROM note_meant";
    let (all, wait): (i64, i64) = conn.query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok((all as usize, wait as usize))
}

/// How many notes have yet to be read for what they mean. None in a program that cannot.
pub fn left(conn: &Connection) -> Result<usize> {
    if !cfg!(feature = "vectors") {
        return Ok(0);
    }
    if are_listed(conn)? {
        return Ok(counts(conn)?.1);
    }
    let all = format!("SELECT COUNT(*) FROM insights WHERE {HAS_WORDS}");
    let all: i64 = conn.query_row(&all, [], |r| r.get(0))?;
    Ok(all as usize)
}

/// Whether so many of `all` are read that the others can be judged by them. A single
/// one that waits never decides it: every note does for a moment after it is saved.
fn is_enough(all: usize, wait: usize) -> bool {
    all > wait && (wait <= 1 || wait * 10 <= all)
}

/// Whether prompts are held against what the notes mean: this program has the network,
/// and it has read nine in ten of them.
pub fn is_ready(conn: &Connection) -> Result<bool> {
    if !cfg!(feature = "vectors") || !are_listed(conn)? {
        return Ok(false);
    }
    let (all, wait) = counts(conn)?;
    Ok(is_enough(all, wait))
}

/// Has the network read at most `most` of the notes that wait, the newest first, on
/// `hands` threads. Returns how many it looked at; 0 when none is left. The writer's
/// place is taken only to put down what is ready.
pub fn read_some(conn: &Connection, most: usize, hands: usize) -> Result<usize> {
    if !cfg!(feature = "vectors") {
        return Ok(0);
    }
    if notes::waits(conn)? {
        super::settle(conn)?;
    }
    list(conn)?;
    let waiting = waiting(conn, most)?;
    let count = waiting.len();
    let each = count.div_ceil(hands.max(1)).max(1);
    let read: Vec<Read> = std::thread::scope(|threads| {
        let hands: Vec<_> = waiting
            .chunks(each)
            .map(|some| threads.spawn(move || some.iter().map(Read::of).collect::<Vec<_>>()))
            .collect();
        let read = hands.into_iter().map(|h| h.join().expect("a reader ran"));
        read.flatten().collect()
    });
    keep(conn, read)?;
    Ok(count)
}

/// A note that waits, with what it says; nothing where it has no words any more.
type Waiting = (i64, Option<notes::Text>);

fn waiting(conn: &Connection, most: usize) -> Result<Vec<Waiting>> {
    super::at_one_moment(conn, |conn| {
        let mut stmt = conn.prepare_cached(
            "SELECT note FROM note_meant
              WHERE vector IS NULL AND note NOT IN (SELECT note FROM note_changed)
              ORDER BY note DESC LIMIT ?1",
        )?;
        let ids = stmt.query_map([most as i64], |r| r.get(0))?;
        let ids = ids.collect::<rusqlite::Result<Vec<i64>>>()?;
        let read = |id| Ok((id, notes::text(conn, id)?));
        ids.into_iter().map(read).collect()
    })
}

/// A note as the network read it, with what it said then.
struct Read {
    note: i64,
    text: Option<notes::Text>,
    vector: Vec<u8>,
}

impl Read {
    fn of((note, text): &Waiting) -> Read {
        Read {
            note: *note,
            vector: text
                .as_ref()
                .map(|t| vector_of(&t.whole()))
                .unwrap_or_default(),
            text: text.clone(),
        }
    }
}

/// What a note, or a reply, means, as the bytes that are kept of it. Empty in a program
/// without the network.
pub fn vector_of(text: &str) -> Vec<u8> {
    #[cfg(feature = "vectors")]
    return Vectors::open().of(text, NOTE).map(|x| x as u8).into();
    #[cfg(not(feature = "vectors"))]
    {
        let _ = text;
        Vec::new()
    }
}

/// Keeps what was read, each note only if it still says that.
fn keep(conn: &Connection, read: Vec<Read>) -> Result<()> {
    if read.is_empty() {
        return Ok(());
    }
    let put = |conn: &Connection| {
        for Read { note, text, vector } in read {
            if notes::text(conn, note)? != text {
                continue;
            }
            match text {
                None => forget(conn, &[note])?,
                Some(_) => {
                    conn.prepare_cached(
                        "UPDATE note_meant SET vector = ?2 WHERE note = ?1 AND vector IS NULL",
                    )?
                    .execute(params![note, vector])?;
                }
            }
        }
        Ok(())
    };
    together(conn, |conn| overwriting(conn, put))
}

/// A prompt, and the reply before it, as the network read them.
#[derive(Debug, Clone)]
pub struct Asked {
    #[cfg(feature = "vectors")]
    question: Question,
}

impl Asked {
    /// Of a prompt that was read, and what is kept of the reply ([`vector_of`]). Where
    /// there is none the prompt stands in for it. None in a program without the network.
    pub fn of(prompt: &crag_find::pages::Read, reply: Option<&[u8]>) -> Option<Asked> {
        #[cfg(feature = "vectors")]
        return Some(Asked {
            question: Question::of(*prompt.vector(), reply.and_then(vector)),
        });
        #[cfg(not(feature = "vectors"))]
        {
            let _ = (prompt, reply);
            None
        }
    }
}

#[cfg(feature = "vectors")]
fn vector(bytes: &[u8]) -> Option<Vector> {
    let bytes: &[u8; crag_find::vectors::SIZE] = bytes.try_into().ok()?;
    Some(bytes.map(|x| x as i8))
}

/// How near each note is to what is asked, in order of number.
#[derive(Debug, Default)]
pub struct Nearness(Vec<(u32, crag_find::Near)>);

impl Nearness {
    pub(super) fn of(&self, note: u32) -> Option<crag_find::Near> {
        let at = self.0.binary_search_by_key(&note, |n| n.0).ok()?;
        Some(self.0[at].1)
    }
}

/// How near the notes are to what is asked. None until enough of them were read
/// ([`is_ready`]).
pub fn nearness(conn: &Connection, asked: &Asked) -> Result<Option<Nearness>> {
    if !are_listed(conn)? {
        return Ok(None);
    }
    let mut stmt = conn.prepare_cached("SELECT note, vector FROM note_meant")?;
    let mut rows = stmt.query([])?;
    let (mut near, mut wait) = (Vec::new(), 0);
    while let Some(row) = rows.next()? {
        match row.get_ref(1)?.as_blob_or_null()? {
            Some(bytes) => near.extend(one(asked, row.get(0)?, bytes)),
            None => wait += 1,
        }
    }
    let is_enough = is_enough(near.len() + wait, wait);
    Ok(is_enough.then_some(Nearness(near)))
}

#[cfg(feature = "vectors")]
fn one(asked: &Asked, note: u32, bytes: &[u8]) -> Option<(u32, crag_find::Near)> {
    Some((note, asked.question.near(&vector(bytes)?)))
}

#[cfg(not(feature = "vectors"))]
fn one(_: &Asked, _: u32, _: &[u8]) -> Option<(u32, crag_find::Near)> {
    None
}

#[cfg(test)]
mod tests;
