//! What sessions saw and said, in the index.
//!
//! A row of `observations` waits as it is until enough have gathered. Then they
//! are folded: their text packed into a block, and for each word the list of
//! the rows it is in. Rows that were said (a prompt, a reply) also get the word
//! pieces the encoder gives them, as notes do, so that past talk is found by
//! more than its own words. Nothing is ever dropped.
//!
//! Only this module and [`crate::observe`] name these tables, or `observations`:
//! a row may be in either place, and nobody else has to know.

use anyhow::Result;
use crag_find::Encoder;
use rusqlite::Connection;

/// Migration 66. Every table named `seen_...` belongs to this module.
pub fn ensure(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS seen_block (
             first INTEGER PRIMARY KEY,
             rows  INTEGER NOT NULL,
             data  BLOB    NOT NULL
         );
         CREATE TABLE IF NOT EXISTS seen_part (
             id    INTEGER PRIMARY KEY,
             first INTEGER NOT NULL,
             rows  INTEGER NOT NULL,
             words INTEGER NOT NULL,
             facts BLOB    NOT NULL
         );
         CREATE TABLE IF NOT EXISTS seen_list (
             part INTEGER NOT NULL,
             term INTEGER NOT NULL,
             rows BLOB    NOT NULL,
             PRIMARY KEY (part, term)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS seen_new (
             row  INTEGER PRIMARY KEY,
             read INTEGER NOT NULL,
             doc  BLOB    NOT NULL
         );
         CREATE TABLE IF NOT EXISTS seen_folder (
             id   INTEGER PRIMARY KEY,
             name TEXT NOT NULL UNIQUE
         );",
    )?;
    Ok(())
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
}

/// A row a search found.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub row: Row,
    /// The part of its text that has the most of the query, on one line.
    pub part: String,
    pub score: f32,
    /// When else the very same was seen.
    pub also: Vec<String>,
}

/// The best `most` rows of all that was seen.
pub fn search(_conn: &Connection, _ask: &Ask, _most: usize) -> Result<Vec<Found>> {
    Err(crate::not_built(3, "what was seen, by the new index"))
}

/// The best `most` rows of what was said: prompts and replies, by their words
/// and by the pieces the encoder gave them. There is no floor on the score.
pub fn said(_conn: &Connection, _ask: &Ask, _most: usize) -> Result<Vec<Found>> {
    Err(crate::not_built(3, "what was said, by the new index"))
}

/// How many passages of what was said there are, and how many have each word of
/// `question`, in the order [`crag_find::words::query`] gives them.
pub fn held(conn: &Connection, question: &str) -> Result<(u64, Vec<u64>)> {
    let (mut met, mut words) = (Vec::new(), Vec::new());
    for term in crag_find::words::terms(question) {
        crag_find::words::each(term, |word, from, to| {
            if !met.contains(&word) {
                met.push(word);
                words.push(format!("\"{}\"", &term[from..to]));
            }
        });
    }
    let all = conn.query_row("SELECT COUNT(*) FROM passages", [], |r| r.get(0))?;
    let mut has =
        conn.prepare_cached("SELECT COUNT(*) FROM passages_fts WHERE passages_fts MATCH ?1")?;
    let has = words.iter().map(|w| has.query_row([w], |r| r.get(0)));
    Ok((all, has.collect::<rusqlite::Result<_>>()?))
}

/// Have the encoder read at most `most` of the rows that were said and that it
/// has not read, newest first. Returns how many it read; 0 when none is left.
/// The writer's place is taken only to put down what is ready.
pub fn read_some(_conn: &Connection, _encoder: &Encoder, _most: usize) -> Result<usize> {
    Err(crate::not_built(
        3,
        "the encoder's reading of what was said",
    ))
}

/// Fold the oldest rows that wait, once `waiting` of them do: at most one
/// block's worth, unpacked again and compared before the rows leave
/// `observations`, in one transaction. Whether any were folded. `crag tidy`
/// calls it with [`WAITING`]; moving an old ledger over calls it with 1 until
/// it says no.
pub fn fold(_conn: &Connection, _waiting: usize) -> Result<bool> {
    Err(crate::not_built(3, "packing what was seen"))
}

/// Every row there is after number `after`, in order, wherever it is kept:
/// what `crag unpack` writes out again. Stops at the first error of `f`.
pub fn each(conn: &Connection, after: i64, mut f: impl FnMut(Row) -> Result<()>) -> Result<()> {
    let packed: i64 = conn.query_row("SELECT COUNT(*) FROM seen_block", [], |r| r.get(0))?;
    if packed > 0 {
        return Err(crate::not_built(3, "reading what is packed"));
    }
    let mut stmt = conn.prepare(
        "SELECT id, seen_at, folder, project, harness, session_id, seen, tool, subject, text, said_by
           FROM observations WHERE id > ?1 ORDER BY id",
    )?;
    let mut rows = stmt.query([after])?;
    while let Some(r) = rows.next()? {
        f(Row {
            id: r.get(0)?,
            seen_at: r.get(1)?,
            folder: r.get(2)?,
            project: r.get(3)?,
            harness: r.get(4)?,
            session_id: r.get(5)?,
            seen: r.get(6)?,
            tool: r.get(7)?,
            subject: r.get(8)?,
            text: r.get(9)?,
            said_by: r.get(10)?,
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observe::{record_at, Observation, Seen};

    #[test]
    fn every_row_comes_back_whole_and_in_order() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        for (i, seen) in [Seen::Message, Seen::Tool, Seen::Reply]
            .into_iter()
            .enumerate()
        {
            let o = Observation {
                folder: "/w".into(),
                project: Some("p".into()),
                harness: Some("codex".into()),
                session_id: Some("s".into()),
                seen,
                tool: (seen == Seen::Tool).then(|| "Bash".into()),
                subject: None,
                text: format!("text {i}"),
                said_by: None,
            };
            record_at(&conn, &o, "2026-01-01T00:00:00Z").unwrap();
        }
        let mut got = Vec::new();
        each(&conn, 1, |r| {
            got.push(r);
            Ok(())
        })
        .unwrap();
        let texts: Vec<&str> = got.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["text 1", "text 2"]);
        let r = &got[0];
        let kept = (r.harness.as_deref(), r.tool.as_deref(), r.seen.as_str());
        assert_eq!(kept, (Some("codex"), Some("Bash"), "tool"));
    }
}
