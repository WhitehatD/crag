//! What was said, as passages recall can find by meaning.
//!
//! A note is what an agent chose to keep; what it did not think to keep is
//! lost to recall. The operator's prompts and the agent's replies are already
//! in the observation stream, so they are grouped here into passages of a few
//! consecutive turns of one session, each with a vector, and recall ranks
//! them beside the notes. Measured on LoCoMo (two conversations, 233
//! questions, Claude Haiku): notes alone answered 81.1%, notes with these
//! passages 88.0%, the same as pasting the whole conversation in (88.0%);
//! half the questions notes missed were facts no note had kept.
//!
//! Tool results are not passages: they are what was read, not what was said,
//! and the word search over the whole stream ([`super::search`]) still finds
//! them. Nothing here is ever pruned, and nothing calls a model to write it.

use super::{folder_key, Batch, Observation, Seen};
use crate::recall::embed::{decode, encode, Semantic};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;

/// A passage grows by whole turns until it would pass this many characters;
/// a turn longer than this alone is cut into pieces of about this size.
pub const PASSAGE_CHARS: usize = 600;

/// Candidates each list gives the ranking: word matches and nearest by meaning.
const POOL: usize = 200;

/// The ranking's weights: cosine to the query, the passage's word-match
/// score (BM25, scaled so the best candidate's is 1), its closeness to the
/// notes recall ranked first, age in days (log), and being in a project the
/// caller stands in. Age and project are recall's weights for notes
/// ([`crate::recall::embed`]); the first three were chosen on LoCoMo
/// (`study/evals/rank_lab.py`, evidence turns found among the passages, no
/// LLM): against a word hit counted as yes or no, the share of evidence in
/// the top 10 went from 70.8% to 81.8%, and of multi-hop evidence in the top
/// 30 from 70.5% to 75.7%. The notes carry what a question's words leave
/// out (a name, a date, the event a later turn refers to), so a passage
/// close to them is found when the question alone does not reach it.
const W_COSINE: f64 = 5.161;
const W_WORDS: f64 = 0.15 * W_COSINE;
const W_NOTES: f64 = 0.5 * W_COSINE;
const W_LOG_AGE_DAYS: f64 = -0.975;
const W_HERE: f64 = 1.728;

/// How many of the notes recall ranked first lead to passages.
pub const LEADING_NOTES: usize = 3;

/// Passages each leading note adds to the candidates, nearest first.
const PER_NOTE: usize = 50;

/// One passage as recall returns it.
#[derive(Debug, Clone, PartialEq)]
pub struct Passage {
    pub id: i64,
    pub session_id: Option<String>,
    pub folder: String,
    pub project: Option<String>,
    /// When its first and last turn were said.
    pub first_at: String,
    pub last_at: String,
    pub text: String,
    pub score: f64,
    /// Its cosine to the query, when recall ranked by meaning.
    pub similarity: Option<f32>,
}

/// The passage tables. Idempotent.
pub fn ensure(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS passages (
             id          INTEGER PRIMARY KEY AUTOINCREMENT,
             session_key TEXT    NOT NULL,
             session_id  TEXT,
             folder      TEXT    NOT NULL,
             project     TEXT,
             first_obs   INTEGER NOT NULL,
             last_obs    INTEGER NOT NULL,
             first_at    TEXT    NOT NULL,
             last_at     TEXT    NOT NULL,
             text        TEXT    NOT NULL,
             vector      BLOB
         );
         CREATE INDEX IF NOT EXISTS idx_passages_session ON passages (session_key, id);
         CREATE INDEX IF NOT EXISTS idx_passages_pending ON passages (id) WHERE vector IS NULL;
         CREATE VIRTUAL TABLE IF NOT EXISTS passages_fts
             USING fts5(text, content='passages', content_rowid='id');",
    )?;
    Ok(())
}

/// The line a turn adds to its passage: a message as it was said, the
/// agent's reply marked as a reply, and a turn its harness recorded as its
/// own marked with the harness's name for it (`task-notification: ...`).
fn line_of(seen: Seen, said_by: Option<&str>, text: &str) -> String {
    let t = text.trim();
    match (seen, said_by) {
        (Seen::Reply, _) => format!("reply: {t}"),
        (_, Some(by)) if by != super::OPERATOR => format!("{by}: {t}"),
        _ => t.to_string(),
    }
}

/// `text` cut at whitespace into pieces of at most about [`PASSAGE_CHARS`].
fn pieces(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_inclusive(char::is_whitespace) {
        if !cur.is_empty() && cur.chars().count() + word.chars().count() > PASSAGE_CHARS {
            out.push(cur.trim().to_string());
            cur.clear();
        }
        cur.push_str(word);
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// Add observation `obs_id` to its session's passages, when it is something
/// said (a prompt or a reply). Called inside the observation's transaction.
/// One of an import joins only the passages of its own `batch`, so the import
/// can be taken back without cutting into anything recorded live.
pub(crate) fn extend(
    conn: &Connection,
    obs_id: i64,
    o: &Observation,
    text: &str,
    seen_at: &str,
    batch: Option<Batch<'_>>,
) -> Result<()> {
    if !matches!(o.seen, Seen::Message | Seen::Reply) || text.trim().is_empty() {
        return Ok(());
    }
    // An imported task one agent gave another is found by its words. Months
    // of them would keep the model busy for hours, for prompts nobody wrote.
    if batch.is_some() && o.said_by.as_deref() == Some(crate::import::SUBAGENT) {
        return Ok(());
    }
    let folder = folder_key(&o.folder);
    let key = match batch {
        Some(b) => b.passages.to_string(),
        None => o.session_id.clone().unwrap_or_else(|| folder.clone()),
    };
    let add = |text: &str| -> Result<()> {
        let id = insert(conn, &key, o, &folder, obs_id, seen_at, text)?;
        if let Some(b) = batch {
            conn.prepare_cached("UPDATE passages SET import_id = ?1 WHERE id = ?2")?
                .execute(params![b.import, id])?;
        }
        Ok(())
    };
    let mut parts = pieces(&line_of(o.seen, o.said_by.as_deref(), text)).into_iter();
    // The first piece joins the session's last passage when it still has room.
    if let Some(first) = parts.next() {
        let last: Option<(i64, String)> = conn
            .query_row(
                "SELECT id, text FROM passages WHERE session_key = ?1 ORDER BY id DESC LIMIT 1",
                [&key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match last {
            Some((id, old)) if old.chars().count() + 1 + first.chars().count() <= PASSAGE_CHARS => {
                let joined = format!("{old}\n{first}");
                conn.execute(
                    "INSERT INTO passages_fts (passages_fts, rowid, text) VALUES ('delete', ?1, ?2)",
                    params![id, old],
                )?;
                conn.execute(
                    "UPDATE passages SET text = ?1, last_obs = ?2, last_at = ?3, vector = NULL WHERE id = ?4",
                    params![joined, obs_id, seen_at, id],
                )?;
                conn.execute(
                    "INSERT INTO passages_fts (rowid, text) VALUES (?1, ?2)",
                    params![id, joined],
                )?;
            }
            _ => add(&first)?,
        }
    }
    for p in parts {
        add(&p)?;
    }
    Ok(())
}

fn insert(
    conn: &Connection,
    key: &str,
    o: &Observation,
    folder: &str,
    obs_id: i64,
    at: &str,
    text: &str,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO passages (session_key, session_id, folder, project, first_obs, last_obs, first_at, last_at, text)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?6, ?7)",
        params![key, o.session_id, folder, o.project, obs_id, at, text],
    )?;
    let id = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO passages_fts (rowid, text) VALUES (?1, ?2)",
        params![id, text],
    )?;
    Ok(id)
}

/// One message or reply: id, seen_at, folder, project, session, seen, text.
type ObservedRow = (
    i64,
    String,
    String,
    Option<String>,
    Option<String>,
    String,
    String,
    Option<String>,
);
/// Every observation already said, grouped into passages, each turn marked
/// by who its harness recorded as saying it.
pub fn rebuild(conn: &Connection) -> Result<usize> {
    rebuild_reading(conn, "said_by")
}

/// [`rebuild`] as migration 53 shipped it, before any author was recorded:
/// how a ledger recorded before passages existed gets them. A ledger at that
/// migration has no `said_by` column yet.
pub fn rebuild_without_authors(conn: &Connection) -> Result<usize> {
    rebuild_reading(conn, "NULL")
}

/// The passages of `sessions` rebuilt from their observations, as
/// [`rebuild`] builds them: what a backfill of authors changes. Their
/// vectors are made again when the daemon next embeds.
pub fn rebuild_sessions(conn: &Connection, sessions: &[String]) -> Result<usize> {
    let mut n = 0;
    for session in sessions {
        type Old = (i64, String, Option<Vec<u8>>);
        let old: Vec<Old> = conn
            .prepare("SELECT id, text, vector FROM passages WHERE session_key = ?1")?
            .query_map([session], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut vectors: HashMap<String, Vec<u8>> = HashMap::new();
        for (id, text, vector) in old {
            conn.execute(
                "INSERT INTO passages_fts (passages_fts, rowid, text) VALUES ('delete', ?1, ?2)",
                params![id, text],
            )?;
            conn.execute("DELETE FROM passages WHERE id = ?1", [id])?;
            if let Some(v) = vector {
                vectors.insert(text, v);
            }
        }
        n += extend_all(
            conn,
            "said_by",
            "AND session_id = ?1 AND import_id IS NULL",
            &[session],
        )?;
        // A passage whose words did not change keeps the vector it had.
        let rebuilt: Vec<(i64, String)> = conn
            .prepare("SELECT id, text FROM passages WHERE session_key = ?1")?
            .query_map([session], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, text) in rebuilt {
            if let Some(v) = vectors.get(&text) {
                conn.execute(
                    "UPDATE passages SET vector = ?1 WHERE id = ?2",
                    params![v, id],
                )?;
            }
        }
    }
    Ok(n)
}

/// [`rebuild`], with `said_by` read from the expression `said_by`.
fn rebuild_reading(conn: &Connection, said_by: &str) -> Result<usize> {
    conn.execute_batch(
        "DELETE FROM passages; INSERT INTO passages_fts (passages_fts) VALUES ('delete-all');",
    )?;
    extend_all(conn, said_by, "", &[])
}

/// Every message and reply matching `filter` (with `args`) added to its
/// session's passages, oldest first; how many there were.
fn extend_all(conn: &Connection, said_by: &str, filter: &str, args: &[&String]) -> Result<usize> {
    let mut stmt = conn.prepare(&format!(
        "SELECT id, seen_at, folder, project, session_id, seen, text, {said_by} FROM observations
              WHERE seen IN ('message', 'reply') {filter} ORDER BY id"
    ))?;
    let rows: Vec<ObservedRow> = stmt
        .query_map(rusqlite::params_from_iter(args), |r| {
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
        })?
        .collect::<rusqlite::Result<_>>()?;
    let n = rows.len();
    for (id, at, folder, project, session_id, seen, text, said_by) in rows {
        let o = Observation {
            folder,
            project,
            harness: None,
            session_id,
            seen: if seen == "reply" {
                Seen::Reply
            } else {
                Seen::Message
            },
            tool: None,
            subject: None,
            text: String::new(),
            said_by,
        };
        extend(conn, id, &o, &text, &at, None)?;
    }
    Ok(n)
}

/// Passages recorded live with no vector yet (new, or grown since), oldest
/// first: an answer may need them next.
pub fn pending(conn: &Connection, n: usize) -> Result<Vec<(i64, String)>> {
    pending_where(conn, "import_id IS NULL ORDER BY id", n)
}

/// Imported passages with no vector yet, newest first: found by their words
/// from the start, and by meaning as the daemon gets to them.
pub fn pending_imported(conn: &Connection, n: usize) -> Result<Vec<(i64, String)>> {
    pending_where(conn, "import_id IS NOT NULL ORDER BY id DESC", n)
}

fn pending_where(conn: &Connection, which: &str, n: usize) -> Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT id, text FROM passages WHERE vector IS NULL AND {which} LIMIT ?1"
    ))?;
    let rows = stmt
        .query_map([n as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// How many passages wait for a vector.
pub fn pending_count(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM passages WHERE vector IS NULL",
        [],
        |r| r.get(0),
    )?)
}

/// Store vectors for passages, each only if its text is still the text that
/// was embedded: a passage that grew meanwhile waits for its next turn. In
/// one transaction: each row alone would hold the writer for a disk sync.
pub fn store(conn: &Connection, sem: &Semantic, rows: &[(i64, String, Vec<f32>)]) -> Result<usize> {
    let mut kept = 0;
    let tx = conn.unchecked_transaction()?;
    for (id, text, v) in rows {
        kept += tx.execute(
            "UPDATE passages SET vector = ?1 WHERE id = ?2 AND text = ?3",
            params![encode(v), id, text],
        )?;
    }
    tx.commit()?;
    for (id, _, v) in rows {
        sem.put_passage(*id, v.clone());
    }
    Ok(kept)
}

/// Every stored passage vector, into `sem`. Returns how many.
pub fn load(conn: &Connection, sem: &Semantic) -> Result<usize> {
    let mut stmt = conn.prepare("SELECT id, vector FROM passages WHERE vector IS NOT NULL")?;
    let rows: Vec<(i64, Vec<u8>)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let n = rows.len();
    for (id, blob) in rows {
        sem.put_passage(id, decode(&blob));
    }
    Ok(n)
}

/// The passages that best answer `query`, best first: word matches, the
/// nearest by meaning, and the nearest to `notes` (the vectors of the notes
/// recall ranked first for it), a passage of one of `here` (the caller's
/// projects) ranked up, never only those.
pub fn recall(
    conn: &Connection,
    meaning: Option<(&Semantic, &[f32])>,
    notes: &[Vec<f32>],
    query: &str,
    here: &[String],
    limit: usize,
) -> Result<Vec<Passage>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let terms: Vec<String> = crate::recall::query_terms(query)
        .into_iter()
        .filter(|w| w.chars().count() >= 3)
        .map(|w| format!("\"{}\"", w.replace('"', "")))
        .collect();
    // Word-match score by passage, BM25 (SQLite gives it negated), scaled
    // so the best is 1.
    let mut in_words: HashMap<i64, f64> = HashMap::new();
    if !terms.is_empty() {
        let mut stmt = conn.prepare(
            "SELECT rowid, -bm25(passages_fts) FROM passages_fts WHERE passages_fts MATCH ?1 ORDER BY bm25(passages_fts) LIMIT ?2",
        )?;
        for row in stmt.query_map(params![terms.join(" OR "), POOL as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
        })? {
            let (id, s) = row?;
            in_words.insert(id, s);
        }
        let best = in_words.values().copied().fold(0.0_f64, f64::max);
        if best > 0.0 {
            in_words
                .values_mut()
                .for_each(|s| *s = (*s / best).max(0.0));
        }
    }
    let mut ids: Vec<i64> = in_words.keys().copied().collect();
    if let Some((sem, qv)) = meaning {
        ids.extend(sem.nearest_passages(qv, POOL).into_iter().map(|(id, _)| id));
        for v in notes {
            ids.extend(
                sem.nearest_passages(v, PER_NOTE)
                    .into_iter()
                    .map(|(id, _)| id),
            );
        }
    }
    ids.sort_unstable();
    ids.dedup();
    // A passage of the caller's projects is a candidate whatever the global
    // nearest list held, so a large stream elsewhere cannot crowd it out.
    if let (Some((sem, qv)), false) = (meaning, here.is_empty()) {
        let marks = vec!["?"; here.len()].join(",");
        let mut stmt = conn.prepare(&format!(
            "SELECT id FROM passages WHERE project IN ({marks}) ORDER BY id"
        ))?;
        let mine: Vec<i64> = stmt
            .query_map(rusqlite::params_from_iter(here), |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut scored: Vec<(i64, f32)> = mine
            .iter()
            .filter_map(|id| sem.passage_similarity(qv, *id).map(|s| (*id, s)))
            .collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (id, _) in scored.into_iter().take(POOL / 2) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    let now = crate::store::stamp::now().as_secs() as i64;
    let mut out: Vec<Passage> = Vec::with_capacity(ids.len());
    let mut stmt = conn.prepare_cached(
        "SELECT session_id, folder, project, first_at, last_at, text FROM passages WHERE id = ?1",
    )?;
    for id in ids {
        let Some((session_id, folder, project, first_at, last_at, text)) = stmt
            .query_row([id], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })
            .optional()?
        else {
            continue;
        };
        let cosine = meaning
            .and_then(|(sem, qv)| sem.passage_similarity(qv, id))
            .unwrap_or(0.0);
        let by_notes = meaning
            .map(|(sem, _)| {
                notes
                    .iter()
                    .filter_map(|v| sem.passage_similarity(v, id))
                    .fold(0.0_f32, f32::max)
            })
            .unwrap_or(0.0);
        let days = crate::clock::unix_seconds(&last_at)
            .map_or(365.0, |t| ((now - t).max(0) as f64) / 86_400.0);
        let p = project.as_deref().unwrap_or("");
        let score = W_WORDS * in_words.get(&id).copied().unwrap_or(0.0)
            + W_NOTES * f64::from(by_notes)
            + W_COSINE * f64::from(cosine)
            + W_LOG_AGE_DAYS * days.ln_1p()
            + W_HERE * f64::from(u8::from(!p.is_empty() && here.iter().any(|h| h == p)));
        out.push(Passage {
            id,
            session_id,
            folder,
            project,
            first_at,
            last_at,
            text,
            score,
            similarity: meaning.map(|_| cosine),
        });
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score).then(b.id.cmp(&a.id)));
    out.truncate(limit);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(folder: &str, session: &str, seen: Seen, text: &str) -> Observation {
        Observation {
            folder: folder.into(),
            project: Some("p".into()),
            harness: None,
            session_id: Some(session.into()),
            seen,
            tool: None,
            subject: None,
            text: text.into(),
            said_by: None,
        }
    }

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    #[test]
    fn a_turn_its_harness_wrote_is_marked_as_the_harnesss_in_the_passage() {
        let conn = ledger();
        let mut notice = said(
            "D:/w",
            "s1",
            Seen::Message,
            "<task-notification>done</task-notification>",
        );
        notice.said_by = Some("task-notification".into());
        let mut typed = said("D:/w", "s1", Seen::Message, "keep going");
        typed.said_by = Some(crate::observe::OPERATOR.into());
        super::super::record(&conn, &typed).unwrap();
        super::super::record(&conn, &notice).unwrap();
        let text = || -> String {
            conn.query_row("SELECT group_concat(text, '|') FROM passages", [], |r| {
                r.get(0)
            })
            .unwrap()
        };
        let before = text();
        assert!(
            before.contains(
                "keep going
task-notification: <task-notification>"
            ),
            "{before}"
        );
        rebuild(&conn).unwrap();
        assert_eq!(text(), before, "a rebuild marks it the same way");
    }

    #[test]
    fn turns_of_a_session_join_one_passage_until_it_is_full() {
        let conn = ledger();
        for t in [
            "the launch moved to 12 March",
            "and the venue is the old mill",
        ] {
            super::super::record(&conn, &said("D:/w", "s1", Seen::Message, t)).unwrap();
        }
        super::super::record(&conn, &said("D:/w", "s1", Seen::Reply, "noted, both")).unwrap();
        let texts: Vec<String> = conn
            .prepare("SELECT text FROM passages")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            texts,
            vec!["the launch moved to 12 March\nand the venue is the old mill\nreply: noted, both"]
        );
        let long = "word ".repeat(400);
        super::super::record(&conn, &said("D:/w", "s1", Seen::Message, &long)).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM passages", [], |r| r.get(0))
            .unwrap();
        assert!(n >= 4, "{n}");
    }

    #[test]
    fn tool_results_are_not_passages_and_words_find_what_was_said() {
        let conn = ledger();
        let mut tool = said("D:/w", "s1", Seen::Tool, "cargo build output");
        tool.tool = Some("Bash".into());
        super::super::record(&conn, &tool).unwrap();
        super::super::record(
            &conn,
            &said("D:/w", "s1", Seen::Message, "the venue is the old mill"),
        )
        .unwrap();
        let found = recall(&conn, None, &[], "where is the venue", &[], 5).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].text.contains("old mill"));
    }
}
