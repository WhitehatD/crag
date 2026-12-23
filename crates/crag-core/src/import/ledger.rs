//! The ledger's side of bringing history in, under the daemon's writer.
//!
//! One import is one row, open until it is finished. Entries come in small
//! batches, each its own transaction, so an import stopped anywhere keeps
//! what it had and the next one carries on under the same number. Three
//! things keep an event from being recorded twice: its key, held for good in
//! `import_keys`; what crag itself saw of the session live; and, for a second
//! record of a session ([`super::Record`]), which stretch of it another
//! record gave (`import_records`).
//!
//! Taking an import back deletes everything that carries its number and
//! forgets its keys, so the same history can be brought in again.

use super::claude_code::COMMAND;
use super::{Entry, Record, Source};
use crate::observe::{insert, Batch, Seen, OPERATOR};
use crate::store::atomically;
use crate::store::stamp::{iso_of_micros, parse_iso_micros, utcnow_iso};
use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;

/// Two records of one session put the same event at times this close. An
/// agent stamps a turn a moment before or after its hook runs, and a copy
/// keeps a turn's time to the second.
const AROUND: u64 = 15_000_000;

/// How new an entry can be for the hook that records it live to be still to come. An agent
/// writes an answer down a moment before it says that its turn has ended. What the hook does
/// not bring by then a later import does.
const COMING: u64 = 60_000_000;

/// A stretch of time in a session, in microseconds since the epoch.
type Stretch = (u64, u64);

fn within((from, until): Stretch, at: u64) -> bool {
    (from.saturating_sub(AROUND)..=until.saturating_add(AROUND)).contains(&at)
}

/// What another source gave of a session.
#[derive(Clone, Copy)]
struct Given {
    record: Record,
    /// `None` for all of it.
    stretch: Option<Stretch>,
}

impl Given {
    /// Whether it holds `e`, which happened at `at`. A log holds only what
    /// the person typed: a copy still has the answers and calls to add.
    fn holds(&self, e: &Entry, at: u64) -> bool {
        self.stretch.is_none_or(|s| within(s, at)) && (self.record != Record::Log || typed(e))
    }
}

/// Something the person typed, a command among it.
fn typed(e: &Entry) -> bool {
    e.seen.seen == Seen::Message && matches!(e.seen.said_by.as_deref(), Some(OPERATOR | COMMAND))
}

/// What sources other than `source` gave of `session`.
fn given(conn: &Connection, agent: &str, session: &str, source: &str) -> Result<Vec<Given>> {
    let rows = conn
        .prepare_cached(
            "SELECT record, since, until FROM import_records
              WHERE harness = ?1 AND session_id = ?2 AND source != ?3",
        )?
        .query_map(params![agent, session, source], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, Option<i64>>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(record, since, until)| {
            Ok(Given {
                record: serde_json::from_value(record.into())?,
                stretch: since.zip(until).map(|(a, b)| (a as u64, b as u64)),
            })
        })
        .collect()
}

/// One import, as listed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Import {
    pub id: i64,
    pub started_at: String,
    /// `None` while it is open: running, or stopped before its end.
    pub finished_at: Option<String>,
    /// Being taken back, and stopped before that was done.
    pub leaving: bool,
    pub entries: i64,
    pub sessions: i64,
}

/// A source read to its end, and what it looked like.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Done {
    pub agent: String,
    pub source: String,
    pub stamp: String,
    /// The session it holds all of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

impl Done {
    /// The mark of `source`, which gave `entries`. One that gave none (a
    /// session opened and closed) is no record of its session, and neither is
    /// a subagent's file: the prompts a second record has of it still count.
    pub fn of(agent: &str, source: &Source, entries: usize) -> Self {
        let whole = source.counted && entries > 0;
        Done {
            agent: agent.into(),
            source: source.id.clone(),
            stamp: source.stamp.clone(),
            session: source.session.clone().filter(|_| whole),
        }
    }
}

/// What one batch came to.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Added {
    pub added: usize,
    /// Brought in before.
    pub known: usize,
    /// Of a stretch crag recorded live.
    pub live: usize,
    /// Of a second record, where another one had it.
    pub second: usize,
}

impl std::ops::AddAssign for Added {
    fn add_assign(&mut self, o: Self) {
        self.added += o.added;
        self.known += o.known;
        self.live += o.live;
        self.second += o.second;
    }
}

/// The open import, or a new one when none is, and every source already
/// read to its end.
pub fn begin(conn: &Connection) -> Result<(i64, Vec<Done>)> {
    let leaving: Option<i64> = conn
        .query_row(
            "SELECT id FROM imports WHERE state = 'leaving' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = leaving {
        bail!("import {id} is being taken back: finish that first with `crag import --undo {id}`");
    }
    let open: Option<i64> = conn
        .query_row(
            "SELECT id FROM imports WHERE state = 'open' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let id = match open {
        Some(id) => id,
        None => {
            conn.execute(
                "INSERT INTO imports (started_at, state) VALUES (?1, 'open')",
                [utcnow_iso()],
            )?;
            conn.last_insert_rowid()
        }
    };
    let done = conn
        .prepare("SELECT harness, source, stamp FROM import_sources")?
        .query_map([], |r| {
            Ok(Done {
                agent: r.get(0)?,
                source: r.get(1)?,
                stamp: r.get(2)?,
                session: None,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok((id, done))
}

/// Record `entries` of the source `source` under import `id`, each once,
/// and with `done` that the source was read to its end. One transaction, or part
/// of the caller's.
///
/// `project` says which project a folder is, as live recording asks it.
pub fn add(
    conn: &Connection,
    id: i64,
    source: &str,
    entries: &[Entry],
    done: Option<&Done>,
    project: &dyn Fn(&str) -> Option<String>,
) -> Result<Added> {
    atomically(conn, |tx| added(tx, id, source, entries, done, project))
}

fn added(
    tx: &Connection,
    id: i64,
    source: &str,
    entries: &[Entry],
    done: Option<&Done>,
    project: &dyn Fn(&str) -> Option<String>,
) -> Result<Added> {
    let state: Option<String> = tx
        .query_row("SELECT state FROM imports WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    if state.as_deref() != Some("open") {
        bail!("import {id} is not open: it was finished or taken back meanwhile");
    }
    let mut out = Added::default();
    let mut live: HashMap<(String, String), Option<Stretch>> = HashMap::new();
    let mut others: HashMap<(String, String), Vec<Given>> = HashMap::new();
    let mut gave: HashMap<(String, String), (Record, Stretch)> = HashMap::new();
    for e in entries {
        let agent = e.seen.harness.clone().unwrap_or_default();
        let session = e.seen.session_id.clone().unwrap_or_default();
        let who = (agent, session);
        // The key first: most of a second run is known, and nothing else
        // needs asking about it.
        let key = digest(&who.0, &e.key);
        let known: bool = tx
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM import_keys WHERE key = ?1)")?
            .query_row([&key[..]], |r| r.get(0))?;
        let at = parse_iso_micros(&e.at);
        // Only a whole record says of itself, when it is done, what it gave.
        let mut had = |who: &(String, String), at: u64| {
            if !e.record.is_own() {
                let g = gave.entry(who.clone()).or_insert((e.record, (at, at)));
                g.1 = (g.1 .0.min(at), g.1 .1.max(at));
            }
        };
        if known {
            if let Some(at) = at {
                had(&who, at);
            }
            out.known += 1;
            continue;
        }
        let Some(at) = at else {
            continue;
        };
        if e.record.is_second() {
            if !others.contains_key(&who) {
                let all = given(tx, &who.0, &who.1, source)?;
                others.insert(who.clone(), all);
            }
            if others[&who].iter().any(|g| g.holds(e, at)) {
                out.second += 1;
                continue;
            }
        }
        let seen_live = match live.get(&who) {
            Some(w) => *w,
            None => {
                let w = live_window(tx, &who.0, &who.1)?;
                live.insert(who.clone(), w);
                w
            }
        };
        let is_coming = at > crate::store::stamp::now_micros().saturating_sub(COMING);
        if seen_live.is_some_and(|w| within(w, at) || is_coming) {
            out.live += 1;
            continue;
        }
        let mut o = e.seen.clone();
        o.project = project(&o.folder);
        let passages = format!("import:{id}:{source}:{}", who.1);
        let batch = Batch {
            import: id,
            passages: &passages,
        };
        if insert(tx, &o, &iso_of_micros(at), Some(batch))?.is_some() {
            tx.prepare_cached("INSERT INTO import_keys (key, import_id) VALUES (?1, ?2)")?
                .execute(params![&key[..], id])?;
            had(&who, at);
            out.added += 1;
        }
    }
    let gave = gave
        .iter()
        .map(|((agent, session), (record, s))| (agent, session, *record, Some(*s)));
    let whole = done
        .and_then(|d| Some((&d.agent, d.session.as_ref()?)))
        .map(|(agent, session)| (agent, session, Record::Own, None));
    for (agent, session, record, stretch) in gave.chain(whole) {
        let record = serde_json::to_value(record)?;
        // A whole record's row has no times, and MIN and MAX keep it so.
        tx.prepare_cached(
            "INSERT INTO import_records (harness, session_id, source, import_id, record, since, until)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (harness, session_id, source, import_id) DO UPDATE
                SET record = excluded.record,
                    since = MIN(since, excluded.since), until = MAX(until, excluded.until)",
        )?
        .execute(params![
            agent,
            session,
            source,
            id,
            record.as_str(),
            stretch.map(|s| s.0 as i64),
            stretch.map(|s| s.1 as i64),
        ])?;
    }
    // Of a session that is running now there is more to come, and some of it was left out.
    let is_running = |d: &Done| {
        let since = crate::store::stamp::now_micros().saturating_sub(2 * COMING);
        let sql = "SELECT 1 FROM observations
                    WHERE harness = ?1 AND seen_at > ?2 AND import_id IS NULL
                      AND (?3 IS NULL OR session_id = ?3)";
        let given = params![d.agent, iso_of_micros(since), d.session];
        tx.prepare_cached(sql)?.exists(given)
    };
    if let Some(d) = done.filter(|d| !is_running(d).unwrap_or(false)) {
        tx.execute(
            "INSERT INTO import_sources (harness, source, stamp, import_id)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (harness, source) DO UPDATE
                SET stamp = excluded.stamp, import_id = excluded.import_id",
            params![d.agent, d.source, d.stamp, id],
        )?;
    }
    Ok(out)
}

/// An event's key as it is kept: 16 bytes of its digest.
fn digest(agent: &str, key: &str) -> [u8; 16] {
    let named = format!("{agent}\0{key}");
    let full = crag_crypto::sha256(crag_crypto::Message::external(named.as_bytes()));
    let mut out = [0; 16];
    out.copy_from_slice(&full[..16]);
    out
}

/// When crag first and last saw `session` of `agent` itself.
fn live_window(conn: &Connection, agent: &str, session: &str) -> Result<Option<Stretch>> {
    let (a, b): (Option<String>, Option<String>) = conn
        .prepare_cached(
            "SELECT MIN(seen_at), MAX(seen_at) FROM observations
              WHERE session_id = ?2 AND harness = ?1 AND import_id IS NULL",
        )?
        .query_row(params![agent, session], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let at = |s: Option<String>| s.as_deref().and_then(parse_iso_micros);
    Ok(at(a).zip(at(b)))
}

/// The import read everything there was. One that added nothing leaves no
/// row behind.
pub fn finish(conn: &Connection, id: i64) -> Result<()> {
    atomically(conn, |tx| finished(tx, id))
}

fn finished(tx: &Connection, id: i64) -> Result<()> {
    let used: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM import_keys WHERE import_id = ?1)
             OR EXISTS(SELECT 1 FROM import_sources WHERE import_id = ?1)",
        [id],
        |r| r.get(0),
    )?;
    if used {
        tx.execute(
            "UPDATE imports SET state = 'done', finished_at = ?2 WHERE id = ?1 AND state = 'open'",
            params![id, utcnow_iso()],
        )?;
    } else {
        tx.execute("DELETE FROM imports WHERE id = ?1 AND state = 'open'", [id])?;
    }
    Ok(())
}

/// Every import still in the ledger, newest first.
pub fn list(conn: &Connection) -> Result<Vec<Import>> {
    let rows = conn
        .prepare(
            "SELECT i.id, i.started_at, i.finished_at, i.state,
                    (SELECT COUNT(*) FROM observations o WHERE o.import_id = i.id),
                    (SELECT COUNT(DISTINCT o.session_id) FROM observations o WHERE o.import_id = i.id)
               FROM imports i ORDER BY i.id DESC",
        )?
        .query_map([], |r| {
            Ok(Import {
                id: r.get(0)?,
                started_at: r.get(1)?,
                finished_at: r.get(2)?,
                leaving: r.get::<_, String>(3)? == "leaving",
                entries: r.get(4)?,
                sessions: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// What one step of taking an import back removed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Removed {
    /// Observations and passages.
    pub rows: usize,
    /// Passages, whose vectors the daemon still holds in memory.
    pub passages: Vec<i64>,
    /// Nothing of the import is left.
    pub done: bool,
}

/// Take back up to `n` rows of import `id`, in one transaction, or as part of the
/// caller's. Asked again
/// until it is done; an import half taken back takes no more entries, and
/// the next call goes on where this one stopped.
pub fn undo(conn: &Connection, id: i64, n: usize) -> Result<Removed> {
    atomically(conn, |tx| undone(tx, id, n))
}

fn undone(tx: &Connection, id: i64, n: usize) -> Result<Removed> {
    if tx.execute("UPDATE imports SET state = 'leaving' WHERE id = ?1", [id])? == 0 {
        bail!("there is no import {id}");
    }
    let mut out = Removed::default();
    let old: Vec<(i64, String)> = tx
        .prepare_cached("SELECT id, text FROM passages WHERE import_id = ?1 LIMIT ?2")?
        .query_map(params![id, n as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (row, text) in old {
        tx.prepare_cached(
            "INSERT INTO passages_fts (passages_fts, rowid, text) VALUES ('delete', ?1, ?2)",
        )?
        .execute(params![row, text])?;
        tx.prepare_cached("DELETE FROM passages WHERE id = ?1")?
            .execute([row])?;
        out.passages.push(row);
    }
    let left = n - out.passages.len();
    let old: Vec<(i64, Option<String>, String)> = tx
        .prepare_cached("SELECT id, subject, text FROM observations WHERE import_id = ?1 LIMIT ?2")?
        .query_map(params![id, left as i64], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    out.rows = out.passages.len() + old.len();
    for (row, subject, text) in old {
        tx.prepare_cached(
            "INSERT INTO observations_fts (observations_fts, rowid, subject, text)
             VALUES ('delete', ?1, ?2, ?3)",
        )?
        .execute(params![row, subject.unwrap_or_default(), text])?;
        tx.prepare_cached("DELETE FROM observations WHERE id = ?1")?
            .execute([row])?;
    }
    if out.rows < n {
        // The keys and the sources last: while any row of the import is
        // left, what it brought in is still known.
        let keys = tx.execute(
            "DELETE FROM import_keys WHERE key IN
                 (SELECT key FROM import_keys WHERE import_id = ?1 LIMIT ?2)",
            params![id, (n * 10) as i64],
        )?;
        if keys < n * 10 {
            // A source this import read first may have grown and been read
            // again by a later one: that mark goes too, or what is taken
            // back here would never be brought in again. Reading a source
            // once more costs time and adds nothing twice.
            tx.execute("DELETE FROM import_sources WHERE import_id >= ?1", [id])?;
            tx.execute("DELETE FROM import_records WHERE import_id = ?1", [id])?;
            tx.execute("DELETE FROM imports WHERE id = ?1", [id])?;
            out.done = true;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observe::{record_at, Observation};

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    fn said(session: &str, text: &str) -> Observation {
        Observation {
            folder: "D:/w/shop".into(),
            project: None,
            harness: Some("codex".into()),
            session_id: Some(session.into()),
            seen: Seen::Message,
            tool: None,
            subject: None,
            text: text.into(),
            said_by: Some(OPERATOR.into()),
        }
    }

    fn entry(key: &str, session: &str, at: &str, text: &str) -> Entry {
        Entry {
            key: key.into(),
            at: at.into(),
            record: Record::Own,
            seen: said(session, text),
        }
    }

    fn put(conn: &Connection, id: i64, entries: &[Entry]) -> Added {
        add(conn, id, "f", entries, None, &|_| None).unwrap()
    }

    fn texts(conn: &Connection) -> Vec<String> {
        conn.prepare("SELECT text FROM observations ORDER BY seen_at")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn an_event_is_recorded_once_at_its_own_time_whatever_run_brings_it() {
        let conn = ledger();
        let (id, _) = begin(&conn).unwrap();
        let e = [entry("a", "s", "2026-03-01T10:00:00Z", "in March")];
        assert_eq!(put(&conn, id, &e).added, 1);
        assert_eq!(put(&conn, id, &e).known, 1, "the same batch sent twice");
        finish(&conn, id).unwrap();
        let (next, _) = begin(&conn).unwrap();
        assert_ne!(next, id);
        assert_eq!(put(&conn, next, &e).known, 1);
        finish(&conn, next).unwrap();
        assert_eq!(list(&conn).unwrap().len(), 1, "an empty import leaves none");
        let at: String = conn
            .query_row("SELECT seen_at FROM observations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(at, "2026-03-01T10:00:00.000000+00:00");
    }

    #[test]
    fn a_stopped_import_is_carried_on_under_its_number() {
        let conn = ledger();
        let (id, _) = begin(&conn).unwrap();
        let done = Done {
            agent: "codex".into(),
            source: "one".into(),
            stamp: "1:1".into(),
            session: Some("s".into()),
        };
        add(
            &conn,
            id,
            "one",
            &[entry("a", "s", "2026-03-01T10:00:00Z", "one")],
            Some(&done),
            &|_| None,
        )
        .unwrap();
        let (again, sources) = begin(&conn).unwrap();
        assert_eq!(again, id);
        assert_eq!(
            (&sources[0].source, &sources[0].stamp),
            (&done.source, &done.stamp)
        );
    }

    #[test]
    fn what_crag_saw_live_is_not_brought_in_again_and_what_came_before_it_is() {
        let conn = ledger();
        for (at, t) in [("11:00:00", "live one"), ("11:30:00", "live two")] {
            record_at(
                &conn,
                &said("s", t),
                &format!("2026-03-01T{at}.000000+00:00"),
            )
            .unwrap();
        }
        let (id, _) = begin(&conn).unwrap();
        let got = put(
            &conn,
            id,
            &[
                entry("1", "s", "2026-03-01T10:00:00Z", "before crag"),
                entry("2", "s", "2026-03-01T10:59:58Z", "live one"),
                entry("3", "s", "2026-03-01T11:15:00Z", "between"),
                entry("4", "s", "2026-03-01T12:00:00Z", "after crag"),
                entry("5", "other", "2026-03-01T11:15:00Z", "another session"),
            ],
        );
        assert_eq!((got.added, got.live), (3, 2));
        assert_eq!(
            texts(&conn),
            [
                "before crag",
                "live one",
                "another session",
                "live two",
                "after crag"
            ]
        );
    }

    /// The hook that brings an answer of a session that is running comes a moment after the
    /// agent wrote it down. An import in between leaves it to the hook, and reads the file
    /// again another time.
    #[test]
    fn an_import_while_a_session_runs_leaves_its_last_words_to_the_hook() {
        let conn = ledger();
        let ago =
            |seconds: u64| iso_of_micros(crate::store::stamp::now_micros() - seconds * 1_000_000);
        record_at(&conn, &said("s", "the question"), &ago(30)).unwrap();
        let (id, _) = begin(&conn).unwrap();
        let entries = [
            entry("1", "s", &ago(5000), "before crag"),
            entry("2", "s", &ago(30), "the question"),
            entry("3", "s", &ago(2), "the answer"),
            entry("4", "another", &ago(2), "of a session crag did not see"),
        ];
        let done = |session: &str| Done {
            agent: "codex".into(),
            source: session.into(),
            stamp: "1:1".into(),
            session: Some(session.into()),
        };
        let add = |entries: &[Entry], session: &str| {
            add(&conn, id, session, entries, Some(&done(session)), &|_| None).unwrap()
        };
        assert_eq!(add(&entries[..3], "s").added, 1);
        assert_eq!(add(&entries[3..], "another").added, 1);
        // The hook brings it. The next import has nothing twice, and finds the file unread.
        record_at(&conn, &said("s", "the answer"), &ago(1)).unwrap();
        let (_, sources) = begin(&conn).unwrap();
        let read: Vec<&str> = sources.iter().map(|s| s.source.as_str()).collect();
        assert_eq!(read, ["another"]);
        assert_eq!(add(&entries[..3], "s").added, 0);
        let answers = "SELECT COUNT(*) FROM observations WHERE text = 'the answer'";
        let answers: i64 = conn.query_row(answers, [], |r| r.get(0)).unwrap();
        assert_eq!(answers, 1);
    }

    #[test]
    fn a_second_record_counts_only_where_the_first_is_gone() {
        let conn = ledger();
        let (id, _) = begin(&conn).unwrap();
        let first = Done {
            agent: "codex".into(),
            source: "transcript".into(),
            stamp: "1".into(),
            session: Some("kept".into()),
        };
        add(&conn, id, "transcript", &[], Some(&first), &|_| None).unwrap();
        let mut copies = [
            entry("log:1", "kept", "2026-03-01T10:00:00Z", "a copy"),
            entry("log:2", "gone", "2026-03-01T10:00:00Z", "all there is"),
        ];
        copies.iter_mut().for_each(|e| e.record = Record::Log);
        let got = put(&conn, id, &copies);
        assert_eq!((got.added, got.second), (1, 1));
        assert_eq!(texts(&conn), ["all there is"]);
    }

    /// `entry` as another record of its session holds it.
    fn from(record: Record, mut e: Entry) -> Entry {
        e.record = record;
        e
    }

    fn put_from(conn: &Connection, id: i64, source: &str, entries: &[Entry]) -> Added {
        add(conn, id, source, entries, None, &|_| None).unwrap()
    }

    #[test]
    fn two_second_records_of_one_session_give_each_event_once_whichever_is_first() {
        // As the two are kept: the log to the millisecond, from before the
        // copy was made until after it; the copy to the second.
        let log: Vec<Entry> = [
            ("09:00:00.500", "before the copy begins"),
            ("10:00:00.900", "first"),
            ("10:05:00.900", "second"),
            ("11:00:00.900", "after the copy was made"),
        ]
        .iter()
        .map(|(at, t)| {
            let e = entry(&format!("log:{at}"), "s", &format!("2026-03-01T{at}Z"), t);
            from(Record::Log, e)
        })
        .collect();
        let mut copy = vec![
            entry("copy:0", "s", "2026-03-01T10:00:00.001Z", "first"),
            entry("copy:1", "s", "2026-03-01T10:00:00.002Z", "its answer"),
            entry("copy:2", "s", "2026-03-01T10:05:00.001Z", "second"),
            entry("copy:3", "s", "2026-03-01T10:05:00.002Z", "its answer too"),
        ];
        for (i, e) in copy.iter_mut().enumerate() {
            e.record = Record::Copy;
            if i % 2 == 1 {
                e.seen.seen = Seen::Reply;
                e.seen.said_by = None;
            }
        }
        for copy_first in [true, false] {
            let conn = ledger();
            let (id, _) = begin(&conn).unwrap();
            // In two batches each, as the command sends them.
            let two = |source: &str, all: &[Entry]| {
                let (a, b) = all.split_at(2);
                put_from(&conn, id, source, a);
                put_from(&conn, id, source, b);
            };
            if copy_first {
                two("copy", &copy);
                two("log", &log);
            } else {
                two("log", &log);
                two("copy", &copy);
            }
            let mut got = texts(&conn);
            got.sort();
            assert_eq!(
                got,
                [
                    "after the copy was made",
                    "before the copy begins",
                    "first",
                    "its answer",
                    "its answer too",
                    "second"
                ],
                "copy first: {copy_first}"
            );
            // And again, in either order, nothing more.
            two("log", &log);
            two("copy", &copy);
            assert_eq!(texts(&conn).len(), 6);
        }
    }

    #[test]
    fn a_stretch_of_the_agents_own_leaves_the_rest_to_the_log() {
        let conn = ledger();
        let (id, _) = begin(&conn).unwrap();
        let kept = [
            entry("u1", "s", "2026-03-01T10:00:00Z", "asked"),
            entry("u2", "s", "2026-03-01T10:30:00Z", "asked again"),
        ]
        .map(|e| from(Record::Stretch, e));
        put_from(&conn, id, "compaction", &kept);
        let log = [
            entry("log:1", "s", "2026-03-01T10:00:00.4Z", "asked"),
            entry(
                "log:2",
                "s",
                "2026-03-01T12:00:00Z",
                "asked after the compaction",
            ),
        ]
        .map(|e| from(Record::Log, e));
        let got = put_from(&conn, id, "log", &log);
        assert_eq!((got.added, got.second), (1, 1));
        // The agent's own file, found later, is never held back by any of it.
        let own = [entry("u3", "s", "2026-03-01T10:10:00Z", "in between")];
        assert_eq!(put_from(&conn, id, "own", &own).added, 1);
    }

    #[test]
    fn an_import_taken_back_no_longer_holds_back_another_record() {
        let conn = ledger();
        let (one, _) = begin(&conn).unwrap();
        let at = "2026-03-01T10:00:00Z";
        let copy = [from(Record::Copy, entry("copy:0", "s", at, "asked"))];
        let log = [from(Record::Log, entry("log:0", "s", at, "asked"))];
        put_from(&conn, one, "copy", &copy);
        finish(&conn, one).unwrap();
        while !undo(&conn, one, 10).unwrap().done {}
        let (two, _) = begin(&conn).unwrap();
        assert_eq!(put_from(&conn, two, "log", &log).added, 1);
        assert_eq!(put_from(&conn, two, "copy", &copy).second, 1);
    }

    #[test]
    fn a_subagents_file_is_no_record_of_what_the_person_typed() {
        let source = |counted: bool| Source {
            id: "f".into(),
            stamp: "1".into(),
            session: Some("s".into()),
            counted,
            from: None,
            folder: None,
        };
        assert_eq!(Done::of("a", &source(false), 3).session, None);
        assert_eq!(Done::of("a", &source(true), 0).session, None);
        assert_eq!(
            Done::of("a", &source(true), 3).session.as_deref(),
            Some("s")
        );
    }

    #[test]
    fn an_import_is_taken_back_whole_and_nothing_else_with_it() {
        let conn = ledger();
        record_at(
            &conn,
            &said("s", "said live"),
            "2026-03-02T10:00:00.000000+00:00",
        )
        .unwrap();
        let many = |from: usize| -> Vec<Entry> {
            (from..from + 25)
                .map(|i| {
                    entry(
                        &format!("k{i}"),
                        "s",
                        &format!("2026-03-01T10:00:{:02}Z", i % 60),
                        &format!("imported number {i}"),
                    )
                })
                .collect()
        };
        let (one, _) = begin(&conn).unwrap();
        put(&conn, one, &many(0));
        finish(&conn, one).unwrap();
        let (two, _) = begin(&conn).unwrap();
        put(&conn, two, &many(25));
        finish(&conn, two).unwrap();

        // Taken back in steps; stopped between two, it takes no entries.
        assert!(!undo(&conn, one, 10).unwrap().done);
        assert!(begin(&conn).is_err());
        while !undo(&conn, one, 10).unwrap().done {}
        assert!(undo(&conn, one, 10).is_err(), "it is gone");
        let left = texts(&conn);
        assert_eq!(left.len(), 26, "{left:?}");
        assert!(left.contains(&"said live".to_string()));
        assert!(!left.contains(&"imported number 3".to_string()));
        for fts in ["observations_fts", "passages_fts"] {
            conn.execute(
                &format!("INSERT INTO {fts} ({fts}) VALUES ('integrity-check')"),
                [],
            )
            .unwrap();
        }
        let found = crate::observe::search(&conn, "imported number", None, 100).unwrap();
        assert!(found
            .iter()
            .all(|f| f.observation.text != "imported number 3"));
        // The same history can be brought in again.
        let (three, _) = begin(&conn).unwrap();
        assert_eq!(put(&conn, three, &many(0)).added, 25);
    }

    #[test]
    fn what_is_said_live_is_embedded_before_any_history_and_never_joined_to_it() {
        use crate::observe::passages::{pending, pending_imported};
        let conn = ledger();
        let (id, _) = begin(&conn).unwrap();
        let mut task = entry("b", "s", "2026-03-01T10:01:00Z", "a subagent's task");
        task.seen.said_by = Some(crate::import::SUBAGENT.into());
        let asked = entry("a", "s", "2026-03-01T10:00:00Z", "asked in March");
        assert_eq!(put(&conn, id, &[asked, task]).added, 2);
        assert!(pending(&conn, 9).unwrap().is_empty());
        let texts = |rows: Vec<(i64, String)>| -> Vec<String> {
            rows.into_iter().map(|(_, t)| t).collect()
        };
        assert_eq!(
            texts(pending_imported(&conn, 9).unwrap()),
            ["asked in March"]
        );
        // The same session goes on, now with crag attached.
        record_at(
            &conn,
            &said("s", "asked today"),
            "2026-12-22T10:00:00.000000+00:00",
        )
        .unwrap();
        assert_eq!(texts(pending(&conn, 9).unwrap()), ["asked today"]);
        while !undo(&conn, id, 10).unwrap().done {}
        assert_eq!(texts(pending(&conn, 9).unwrap()), ["asked today"]);
    }

    #[test]
    fn a_long_text_says_how_much_was_cut_and_a_credential_is_replaced() {
        let conn = ledger();
        let (id, _) = begin(&conn).unwrap();
        let mut long = entry("a", "s", "2026-03-01T10:00:00Z", "");
        long.seen.text = format!("password = 'hunter22'\n{}", "x".repeat(20_000));
        put(&conn, id, &[long.clone().trimmed()]);
        let kept = &texts(&conn)[0];
        assert!(kept.starts_with("[redacted: generic_password_assign]\n"));
        assert_eq!(
            *kept,
            crate::observe::scrub_lines(&long.seen.text, crate::observe::TEXT_CAP),
            "as live recording keeps it"
        );
        // One that skipped the reader's scrub is scrubbed all the same.
        let mut raw = long;
        raw.key = "b".into();
        raw.at = "2026-03-01T11:00:00Z".into();
        put(&conn, id, &[raw]);
        assert_eq!(&texts(&conn)[1], kept);
    }

    #[test]
    fn an_old_session_brought_in_today_is_not_where_work_stopped() {
        let conn = ledger();
        record_at(
            &conn,
            &said("new", "yesterday's work"),
            "2026-12-20T10:00:00.000000+00:00",
        )
        .unwrap();
        let (id, _) = begin(&conn).unwrap();
        put(
            &conn,
            id,
            &[entry(
                "a",
                "old",
                "2026-03-01T10:00:00Z",
                "the March launch plan",
            )],
        );
        let left = crate::observe::left_off(&conn, "D:/w/shop", Some("asking"))
            .unwrap()
            .unwrap();
        assert_eq!(left.session_id.as_deref(), Some("new"));
        assert!(crate::observe::session(&conn, "old").unwrap().is_some());
    }
}
