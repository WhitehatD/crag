//! The ledger's side of bringing history in, under the daemon's writer.
//!
//! One import is one row, open until it is finished. Entries come in small
//! batches, each its own transaction, so an import stopped anywhere keeps
//! what it had and the next one carries on under the same number. Three
//! things keep an event from being recorded twice: its key, held for good in
//! `import_keys`; what crag itself saw of the session live; and, for a second
//! record of a session, whether the first was brought in.
//!
//! Taking an import back deletes everything that carries its number and
//! forgets its keys, so the same history can be brought in again.

use super::Entry;
use crate::observe::{insert, Batch};
use crate::store::stamp::{iso_from_micros, parse_iso_micros, utcnow_iso};
use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;

/// Around what crag saw of a session live, events this close belong to it:
/// an agent stamps a turn a moment before or after its hook runs.
const AROUND_LIVE: u64 = 15_000_000;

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
    #[serde(default)]
    pub session: Option<String>,
}

impl Done {
    /// The mark of `source`, which gave `entries`. One that gave none (a
    /// session opened and closed) is no record of its session: the prompts
    /// a second record has of it still count.
    pub fn of(agent: &str, source: &super::Source, entries: usize) -> Self {
        Done {
            agent: agent.into(),
            source: source.id.clone(),
            stamp: source.stamp.clone(),
            session: source.session.clone().filter(|_| entries > 0),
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
    /// Of a second record of a session already brought in.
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
        .prepare("SELECT harness, source, stamp, session_id FROM import_sources")?
        .query_map([], |r| {
            Ok(Done {
                agent: r.get(0)?,
                source: r.get(1)?,
                stamp: r.get(2)?,
                session: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok((id, done))
}

/// Record `entries` of the source `source` under import `id`, each once,
/// and with `done` that the source was read to its end. One transaction.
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
    let state: Option<String> = conn
        .query_row("SELECT state FROM imports WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    if state.as_deref() != Some("open") {
        bail!("import {id} is not open: it was finished or taken back meanwhile");
    }
    let tx = conn.unchecked_transaction()?;
    let mut out = Added::default();
    let mut live: HashMap<(String, String), Option<(u64, u64)>> = HashMap::new();
    let mut first: HashMap<(String, String), bool> = HashMap::new();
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
        if known {
            out.known += 1;
            continue;
        }
        if e.fallback {
            let taken = match first.get(&who) {
                Some(t) => *t,
                None => {
                    let t: bool = tx
                        .prepare_cached(
                            "SELECT EXISTS(SELECT 1 FROM import_sources
                              WHERE harness = ?1 AND session_id = ?2 AND source != ?3)",
                        )?
                        .query_row(params![who.0, who.1, source], |r| r.get(0))?;
                    first.insert(who.clone(), t);
                    t
                }
            };
            if taken {
                out.second += 1;
                continue;
            }
        }
        let Some(at) = parse_iso_micros(&e.at) else {
            continue;
        };
        let seen_live = match live.get(&who) {
            Some(w) => *w,
            None => {
                let w = live_window(&tx, &who.0, &who.1)?;
                live.insert(who.clone(), w);
                w
            }
        };
        if seen_live.is_some_and(|(a, b)| {
            (a.saturating_sub(AROUND_LIVE)..=b.saturating_add(AROUND_LIVE)).contains(&at)
        }) {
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
        if insert(&tx, &o, &iso_from_micros(at), Some(batch))?.is_some() {
            tx.prepare_cached("INSERT INTO import_keys (key, import_id) VALUES (?1, ?2)")?
                .execute(params![&key[..], id])?;
            out.added += 1;
        }
    }
    if let Some(d) = done {
        tx.execute(
            "INSERT INTO import_sources (harness, source, stamp, session_id, import_id)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (harness, source) DO UPDATE
                SET stamp = excluded.stamp, session_id = excluded.session_id,
                    import_id = excluded.import_id",
            params![d.agent, d.source, d.stamp, d.session, id],
        )?;
    }
    tx.commit()?;
    Ok(out)
}

/// An event's key as it is kept: 16 bytes of its digest.
fn digest(agent: &str, key: &str) -> [u8; 16] {
    let full = crate::identity::author::sha256(format!("{agent}\0{key}").as_bytes());
    let mut out = [0; 16];
    out.copy_from_slice(&full[..16]);
    out
}

/// When crag first and last saw `session` of `agent` itself.
fn live_window(conn: &Connection, agent: &str, session: &str) -> Result<Option<(u64, u64)>> {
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
    let tx = conn.unchecked_transaction()?;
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
    tx.commit()?;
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

/// Take back up to `n` rows of import `id`, one transaction. Asked again
/// until it is done; an import half taken back takes no more entries, and
/// the next call goes on where this one stopped.
pub fn undo(conn: &Connection, id: i64, n: usize) -> Result<Removed> {
    let tx = conn.unchecked_transaction()?;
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
            tx.execute("DELETE FROM imports WHERE id = ?1", [id])?;
            out.done = true;
        }
    }
    tx.commit()?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observe::{record_at, Observation, Seen, OPERATOR};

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
            fallback: false,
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
        assert_eq!(sources, [done]);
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
        copies.iter_mut().for_each(|e| e.fallback = true);
        let got = put(&conn, id, &copies);
        assert_eq!((got.added, got.second), (1, 1));
        assert_eq!(texts(&conn), ["all there is"]);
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
