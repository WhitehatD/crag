//! What sessions saw and said, in the index.
//!
//! A row of `observations` waits as it is until enough have gathered. Then they
//! are folded: their text packed into a block, and for each word the list of
//! the rows it is in. What was said (a prompt, a reply) is also kept as passages
//! ([`talk`]), with the word pieces the encoder gives them, as notes have, so that
//! past talk is found by more than its own words. Nothing is ever dropped.
//!
//! Only this module and [`crate::observe`] name these tables, or `observations`:
//! a row may be in either place, and nobody else has to know.

mod gone;
mod imported;
mod parts;
mod rows;
mod search;
mod talk;
#[cfg(test)]
mod tests;

pub use gone::take_out;
#[cfg(test)]
pub(crate) use gone::PACKED_LATE;
pub(crate) use gone::{take_out_these, Ahead};
pub(crate) use imported::{came_with, has_imported, import_of, Imported};
pub use imported::{entries, forget_import, imported_rows, spans};
pub(crate) use rows::{by_id, by_ids, last_in_folders, newest, sign, span, Which};

use super::{asked_for, at_one_moment};
use crate::observe::Seen;
use crate::store::together;
use anyhow::Result;
use crag_find::{words, Encoder};
use rusqlite::{params, Connection};
use std::collections::{BTreeSet, HashSet};

/// Every table named `seen_...` belongs to this module.
/// A part with no rows is one that is being made.
pub fn ensure(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS seen_block (
             first INTEGER PRIMARY KEY,
             rows  INTEGER NOT NULL,
             data  BLOB    NOT NULL
         );
         CREATE TABLE IF NOT EXISTS seen_part (
             id    INTEGER PRIMARY KEY,
             said  INTEGER NOT NULL,
             first INTEGER NOT NULL,
             rows  INTEGER NOT NULL,
             words INTEGER NOT NULL,
             facts BLOB    NOT NULL,
             who   BLOB    NOT NULL
         );
         CREATE TABLE IF NOT EXISTS seen_list (
             part INTEGER NOT NULL,
             term INTEGER NOT NULL,
             rows BLOB    NOT NULL,
             PRIMARY KEY (part, term)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS seen_new (
             row     INTEGER PRIMARY KEY,
             read    INTEGER NOT NULL,
             session INTEGER NOT NULL DEFAULT 0,
             turns   BLOB    NOT NULL DEFAULT x'',
             doc     BLOB    NOT NULL DEFAULT x''
         );
         CREATE INDEX IF NOT EXISTS idx_seen_new_read ON seen_new (read, row);
         CREATE INDEX IF NOT EXISTS idx_seen_new_session ON seen_new (session, row);
         CREATE TABLE IF NOT EXISTS seen_folder (
             id      INTEGER PRIMARY KEY,
             name    TEXT NOT NULL,
             project TEXT NOT NULL,
             harness TEXT NOT NULL,
             UNIQUE (name, project, harness)
         );",
    )?;
    imported::table(conn)?;
    talk::watch(conn)
}

/// How many rows wait before they are folded.
pub const WAITING: usize = 128;

/// Whether [`WAITING`] rows wait to be folded: one look at each end of the table.
pub fn gathered(conn: &Connection) -> Result<bool> {
    let any = conn.query_row(
        "SELECT COALESCE((SELECT MAX(id) FROM observations)
                       - (SELECT MIN(id) FROM observations), 0) >= ?1",
        [WAITING as i64],
        |r| r.get(0),
    )?;
    Ok(any)
}

/// One row of what was seen, whole: the columns of `observations`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Row {
    pub id: i64,
    pub seen_at: String,
    pub folder: String,
    pub project: Option<String>,
    pub harness: Option<String>,
    pub session_id: Option<String>,
    pub seen: String,
    pub tool: Option<String>,
    pub subject: Option<String>,
    pub text: String,
    pub said_by: Option<String>,
}

/// A search over what was seen, and where it is asked from.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ask<'a> {
    pub query: &'a str,
    /// The folder asked from: what was seen there ranks higher.
    pub folder: Option<&'a str>,
    /// The projects asked from, likewise.
    pub here: &'a [String],
    /// A session whose own rows are passed over: it has them already.
    pub but: Option<&'a str>,
    /// The one session whose rows are wanted.
    pub only: Option<&'a str>,
    /// The times the question names ([`crate::clock::during`]): what was seen and
    /// said then comes up.
    pub during: &'a [(u32, u32)],
    /// Of what was said, give the words whole, and more of a long turn than the
    /// passage of it that was found.
    pub whole: bool,
}

impl Ask<'_> {
    /// Whether what `session` saw may be an answer.
    fn takes(&self, session: Option<&str>) -> bool {
        self.but.is_none_or(|but| session != Some(but))
            && self.only.is_none_or(|only| session == Some(only))
    }

    /// The same, by the number a session goes by: two may share one.
    fn may_take(&self) -> impl Fn(u32) -> bool {
        let (but, only) = (self.but.map(rows::number), self.only.map(rows::number));
        move |session| but != Some(session) && only.is_none_or(|only| only == session)
    }
}

/// A row a search found; of what was said, a passage: the row of its first turn,
/// with the text of all its turns.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub row: Row,
    /// The part of its text that has the most of the query, on one line.
    pub part: String,
    pub score: f32,
    /// When else the very same was seen.
    pub also: Vec<String>,
    /// When the last turn of a passage was said; for a row, when it was seen.
    pub until: String,
}

/// The most times said of one thing that was seen again and again.
const ALSO: usize = 3;

/// `f` was seen at `at` too.
fn again(f: &mut Found, at: String) {
    if f.also.len() < ALSO {
        f.also.push(at);
    }
}

/// The best `most` of all that was seen: rows by their words, and by turns with
/// them passages of what was said ([`said`]), which are found by more than that.
/// Where they are wanted whole, more of what the operator said follows.
pub fn search(conn: &Connection, ask: &Ask, most: usize) -> Result<Vec<Found>> {
    at_one_moment(conn, |conn| {
        let rows = search::search(conn, ask, most)?;
        let talk = talk::said(conn, ask, most, talk::TOLD)?;
        Ok(by_turns(rows, talk, most, ask.whole))
    })
}

/// Rows and passages by turns, a row first. Nothing is given twice: a passage with
/// a turn that was given as a row is passed over, and so is a row that a passage
/// has given. Of a long turn one passage is enough, unless its words are wanted
/// `whole`: then no turn is among the rows, the passages repeat nothing, and the
/// operator's messages that are over come after the `most`.
fn by_turns(rows: Vec<Found>, talk: Vec<talk::Talk>, most: usize, whole: bool) -> Vec<Found> {
    let mut given = HashSet::new();
    let (mut rows, mut talk) = (rows.into_iter(), talk.into_iter());
    let mut out = Vec::new();
    loop {
        let before = out.len();
        if let Some(r) = rows.find(|r| !given.contains(&r.row.id)) {
            given.insert(r.row.id);
            out.push(r);
        }
        let new = |t: &talk::Talk| whole || !given.contains(&t.0.row.id) && given.is_disjoint(&t.1);
        if let Some((passage, turns)) = talk.find(new) {
            given.insert(passage.row.id);
            given.extend(turns);
            out.push(passage);
        }
        if out.len() >= most || out.len() == before {
            if whole {
                let messages = talk.filter(|t| t.0.row.seen == Seen::Message.as_str());
                out.extend(messages.map(|t| t.0));
            } else {
                out.truncate(most);
            }
            return out;
        }
    }
}

/// The best `most` passages of what was said, prompts and replies, by their words
/// and by the pieces the encoder gave them. There is no floor on the score.
pub fn said(conn: &Connection, ask: &Ask, most: usize) -> Result<Vec<Found>> {
    let talk = talk::said(conn, ask, most, talk::QUOTED)?;
    Ok(talk.into_iter().map(|t| t.0).collect())
}

/// How many passages of what was said there are, and how many have each word of
/// `question`, in the order [`crag_find::words::query`] gives them. Those of an
/// older ledger count once the encoder has read them.
pub fn held(conn: &Connection, question: &str) -> Result<(u64, Vec<u64>)> {
    at_one_moment(conn, |conn| talk::held(conn, question))
}

/// Whether anything was said in the session of `row` after it, packed or not.
pub fn said_after(conn: &Connection, row: &Row) -> Result<bool> {
    let end = Row {
        id: i64::MAX,
        folder: row.folder.clone(),
        session_id: row.session_id.clone(),
        ..Default::default()
    };
    at_one_moment(conn, |conn| rows::said_between(conn, row.id, &end))
}

/// Row `id`, with the few rows before and after it in its session, in order; or
/// nothing when there is no such row.
pub fn moment(conn: &Connection, id: i64) -> Result<Vec<Row>> {
    /// How many rows to each side are looked at. Other sessions write among them.
    const BESIDE: i64 = 4;
    at_one_moment(conn, |conn| {
        let mut rows = rows::Rows::new(conn);
        let Some(asked) = rows.get(id)? else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for beside in id - BESIDE..=id + BESIDE {
            if let Some(r) = rows.get(beside)? {
                let same = r.session_id.is_some() && r.session_id == asked.session_id;
                if beside == id || same {
                    out.push(r);
                }
            }
        }
        Ok(out)
    })
}

/// The rows that recall shows together with one of `ids`, under the number of the
/// first of them: the turns of one passage.
pub(crate) fn told_with(conn: &Connection, ids: &BTreeSet<i64>) -> Result<BTreeSet<i64>> {
    at_one_moment(conn, |conn| talk::told_with(conn, ids))
}

/// Every folder something was seen in.
pub(crate) fn folders(conn: &Connection) -> Result<HashSet<String>> {
    let mut stmt =
        conn.prepare_cached("SELECT folder FROM observations UNION SELECT name FROM seen_folder")?;
    let folders = stmt.query_map([], |r| r.get(0))?;
    Ok(folders.collect::<rusqlite::Result<_>>()?)
}

/// Make what was just recorded findable, in the transaction that recorded it:
/// `now`, or, of the thousands an import brings, once the encoder has read it.
pub(crate) fn heard(conn: &Connection, now: bool) -> Result<()> {
    talk::cut(conn, now)
}

/// How many passages of what was said the encoder has yet to read.
pub fn unread_count(conn: &Connection) -> Result<i64> {
    talk::unread_count(conn)
}

/// Have the encoder read at most `most` of the passages of what was said that it
/// has not read, newest first. Returns how many it read; 0 when none is left.
/// The writer's place is taken only to put down what is ready.
pub fn read_some(conn: &Connection, encoder: &Encoder, most: usize) -> Result<usize> {
    talk::read_some(conn, encoder, most)
}

/// Fold the oldest rows that wait, once `waiting` of them do: at most one
/// block's worth, unpacked again and compared before the rows leave
/// `observations`, in one transaction. Whether any were folded. `crag tidy`
/// calls it with [`WAITING`]; moving an old ledger over calls it with 1 until
/// it says no.
pub fn fold(conn: &Connection, waiting: usize) -> Result<bool> {
    fold_with(conn, waiting, rows::to_block)
}

/// [`fold`], packed by `pack`: a test packs badly.
fn fold_with(
    conn: &Connection,
    waiting: usize,
    pack: impl Fn(&[Row]) -> Result<Vec<u8>>,
) -> Result<bool> {
    let some = at_one_moment(conn, |conn| {
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM observations", [], |r| r.get(0))?;
        match count as usize >= waiting.max(1) {
            true => oldest(conn, i64::MAX),
            false => Ok(Vec::new()),
        }
    })?;
    if let (Some(first), Some(last)) = (some.first(), some.last()) {
        let block = pack(&some)?;
        anyhow::ensure!(
            rows::from_block(&block)? == some,
            "rows {} to {} do not come back from a block as they are, so they stay",
            first.id,
            last.id
        );
        let words = Words::of(&some)?;
        together(conn, |conn| put(conn, &some, &block, words))?;
    }
    parts::gather(conn, parts::Of::Rows)?;
    Ok(!some.is_empty())
}

/// The oldest rows that wait, up to number `last`, one block's worth.
fn oldest(conn: &Connection, last: i64) -> Result<Vec<Row>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {} FROM observations WHERE id <= ?1 ORDER BY id",
        rows::COLUMNS
    ))?;
    let mut found = stmt.query([last])?;
    let (mut out, mut size) = (Vec::new(), 0);
    while let Some(r) = found.next()? {
        let r = rows::row(r)?;
        size += r.size();
        if size > rows::BLOCK && !out.is_empty() {
            break;
        }
        out.push(r);
    }
    Ok(out)
}

/// The words of some rows: what is known of each, and for each word the list of
/// the rows it is in.
struct Words {
    facts: Vec<rows::Fact>,
    lists: Vec<(u32, Vec<u8>)>,
    count: u64,
}

impl Words {
    fn of(some: &[Row]) -> Result<Words> {
        let (mut facts, mut lists) = (Vec::with_capacity(some.len()), Vec::new());
        let (mut all, mut count) = (Vec::new(), 0);
        for (at, r) in some.iter().enumerate() {
            let mut n = 0u64;
            for text in [r.subject.as_deref().unwrap_or_default(), &r.text] {
                words::each(text, |w, _, _| {
                    all.push((w, at as u64));
                    n += 1;
                });
            }
            count += n;
            let seen_at = crate::clock::unix_seconds(&r.seen_at).unwrap_or(0);
            facts.push(rows::Fact {
                id: u32::try_from(r.id)?,
                at: seen_at.clamp(0, i64::from(u32::MAX)) as u32,
                session: r.session_id.as_deref().map_or(0, rows::number),
                place: 0,
                words: n.min(u64::from(u16::MAX)) as u16,
                seen: rows::kind(r),
            });
        }
        all.sort_unstable();
        all.dedup();
        for same in all.chunk_by(|a, b| a.0 == b.0) {
            let (mut list, mut before) = (Vec::with_capacity(same.len()), 0);
            for (_, at) in same {
                rows::put(&mut list, at - before);
                before = *at;
            }
            lists.push((same[0].0, list));
        }
        Ok(Words {
            facts,
            lists,
            count,
        })
    }
}

/// Put `block` in the place of the rows it was made from. If they are no longer
/// what it holds (one was signed meanwhile, or another folded them) nothing is
/// done, and they are folded another time.
fn put(conn: &Connection, some: &[Row], block: &[u8], words: Words) -> Result<()> {
    let (first, last) = (some[0].id, some[some.len() - 1].id);
    if oldest(conn, last)? != some {
        return Ok(());
    }
    let mut part = parts::Part {
        first,
        rows: some.len(),
        words: words.count,
        lists: words.lists,
        ..Default::default()
    };
    for (mut fact, row) in words.facts.into_iter().zip(some) {
        fact.place = rows::place(conn, row)?;
        fact.put(&mut part.facts);
    }
    part.put(conn, parts::Of::Rows)?;
    conn.prepare_cached("INSERT INTO seen_block (first, rows, data) VALUES (?1, ?2, ?3)")?
        .execute(params![first, some.len() as i64, block])?;
    let left = conn
        .prepare_cached("DELETE FROM observations WHERE id <= ?1")?
        .execute([last])?;
    anyhow::ensure!(left == some.len(), "a row would leave that is in no block");
    Ok(())
}

/// Every row there is after number `after`, in order, wherever it is kept:
/// what `crag unpack` writes out again. Stops at the first error of `f`.
pub fn each(conn: &Connection, after: i64, mut f: impl FnMut(Row) -> Result<()>) -> Result<()> {
    at_one_moment(conn, |conn| {
        let mut stmt = conn.prepare(
            "SELECT data FROM seen_block WHERE first >=
               COALESCE((SELECT MAX(first) FROM seen_block WHERE first <= ?1), 0) ORDER BY first",
        )?;
        let mut blocks = stmt.query([after])?;
        while let Some(b) = blocks.next()? {
            let rows = rows::from_block(b.get_ref(0)?.as_blob()?)?;
            rows.into_iter()
                .filter(|r| r.id > after)
                .try_for_each(&mut f)?;
        }
        let mut stmt = conn.prepare(&format!(
            "SELECT {} FROM observations WHERE id > ?1 ORDER BY id",
            rows::COLUMNS
        ))?;
        let mut waiting = stmt.query([after])?;
        while let Some(r) = waiting.next()? {
            f(rows::row(r)?)?;
        }
        Ok(())
    })
}
