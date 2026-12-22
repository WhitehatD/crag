//! An audit log in SQLite, as a server would have it: a collector that pulls it
//! while events come in, the rows crag serve wrote before, and a sweep that
//! destroys what is old and not held.

use crag_audit::{page, Action, Actor, Cursor, Entry, Event, Hold, Page, Policy, Scope, Verdict};
use rusqlite::{params, Connection};
use serde_json::Value;
use std::num::NonZeroU32;

const NOW: u64 = 1_797_926_400_000;
const DAY: u64 = 86_400_000;

const TABLES: &str = "
    CREATE TABLE audit (
        id    INTEGER PRIMARY KEY AUTOINCREMENT,
        core  TEXT,
        event TEXT NOT NULL);
    CREATE INDEX idx_audit_core ON audit (core, id);
    CREATE TABLE holds (
        core TEXT NOT NULL, scope TEXT NOT NULL,
        reason TEXT NOT NULL, placed_by TEXT NOT NULL, at INTEGER NOT NULL);
    CREATE TABLE entries (
        id TEXT PRIMARY KEY, core TEXT NOT NULL, received_at INTEGER NOT NULL,
        subject TEXT, writer TEXT, payload BLOB);
";

struct Log(Connection);

impl Log {
    fn new() -> Log {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(TABLES).unwrap();
        Log(db)
    }

    fn write(&self, event: &Event) {
        let text = serde_json::to_string(event).unwrap();
        self.0
            .execute(
                "INSERT INTO audit (core, event) VALUES (?1, ?2)",
                params![event.core, text],
            )
            .unwrap();
    }

    /// The feed of one core, or of the whole server.
    fn read(&self, core: Option<&str>, after: Cursor, limit: u32) -> Page {
        let mut rows = self
            .0
            .prepare(
                "SELECT id, event FROM audit
                  WHERE id > ?1 AND (?2 IS NULL OR core = ?2) ORDER BY id LIMIT ?3",
            )
            .unwrap();
        let events: Vec<(i64, Event)> = rows
            .query_map(params![after.after(), core, limit], |row| {
                Ok((row.get(0)?, row.get::<_, String>(1)?))
            })
            .unwrap()
            .map(|row| row.unwrap())
            .map(|(id, text)| (id, serde_json::from_str(&text).unwrap()))
            .collect();
        page(after, events)
    }
}

fn event(core: &str, what: Action) -> Event {
    Event {
        at: NOW,
        core: Some(core.into()),
        by: Actor::Admin,
        from: None,
        what,
        refused: None,
    }
}

fn pull(core: &str, entries: u64) -> Event {
    event(core, Action::Pull { entries })
}

fn lines(page: &Page) -> Vec<Value> {
    let lines = page.lines.lines();
    lines.map(|l| serde_json::from_str(l).unwrap()).collect()
}

#[test]
fn a_collector_gets_every_event_once_while_more_come_in() {
    let log = Log::new();
    (0..5).for_each(|n| log.write(&pull("acme/notes", n)));

    // It keeps nothing but the text of the cursor from one answer to the next.
    let mut cursor = Cursor::default().to_string();
    let mut seen = vec![];
    let mut written = 5;
    loop {
        let page = log.read(None, cursor.parse().unwrap(), 2);
        // An answer that got lost is asked for again and is the same.
        assert_eq!(log.read(None, cursor.parse().unwrap(), 2), page);
        if page.lines.is_empty() {
            break;
        }
        seen.extend(lines(&page));
        cursor = page.next.to_string();
        if written < 8 {
            log.write(&pull("acme/notes", written));
            written += 1;
        }
    }
    let entries: Vec<_> = seen.iter().map(|e| &e["unmapped"]["entries"]).collect();
    assert_eq!(entries, [0, 1, 2, 3, 4, 5, 6, 7]);

    // The log is emptied. What comes next has a new id, so it is not missed.
    log.0.execute("DELETE FROM audit", []).unwrap();
    log.write(&pull("acme/notes", 8));
    let page = log.read(None, cursor.parse().unwrap(), 2);
    assert_eq!(lines(&page)[0]["unmapped"]["entries"], 8);
}

#[test]
fn an_owner_gets_the_events_of_one_core() {
    let log = Log::new();
    for core in ["acme/notes", "other/notes", "acme/notes", "other/notes"] {
        log.write(&pull(core, 1));
    }
    let page = log.read(Some("acme/notes"), Cursor::default(), 100);
    let of: Vec<_> = lines(&page)
        .iter()
        .map(|e| e["unmapped"]["core"].clone())
        .collect();
    assert_eq!(of, ["acme/notes", "acme/notes"]);
    assert_eq!(page.next.after(), 3);
}

/// The table and the times are those of crag serve 1.0.8.
#[test]
fn the_rows_from_before_go_on_in_the_same_log() {
    let log = Log::new();
    log.0
        .execute_batch(
            "CREATE TABLE events (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, core TEXT NOT NULL, at TEXT NOT NULL,
                 actor TEXT NOT NULL, action TEXT NOT NULL, detail TEXT);
             INSERT INTO events (core, at, actor, action, detail) VALUES
                 ('acme/notes', '2026-12-21T19:33:25.123456+00:00', 'emily', 'created', NULL),
                 ('acme/notes', '2026-12-21T19:34:00.999999+00:00', 'emily', 'invited', 'josh');",
        )
        .unwrap();
    let mut rows = log
        .0
        .prepare(
            "SELECT core, 1000 * unixepoch(substr(at, 1, 19)) + substr(at, 21, 3), actor, action, detail
               FROM events ORDER BY id",
        )
        .unwrap();
    let before: Vec<Event> = rows
        .query_map([], |row| {
            let (core, at): (String, i64) = (row.get(0)?, row.get(1)?);
            let (actor, action): (String, String) = (row.get(2)?, row.get(3)?);
            let detail: Option<String> = row.get(4)?;
            let at = at.unsigned_abs();
            Ok(Event::from_v1(
                &core,
                at,
                &actor,
                &action,
                detail.as_deref(),
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    before.iter().for_each(|event| log.write(event));
    log.write(&pull("acme/notes", 1));

    let seen = lines(&log.read(None, Cursor::default(), 100));
    let told: Vec<_> = seen
        .iter()
        .map(|e| (e["time"].as_u64().unwrap(), &e["metadata"]["event_code"]))
        .collect();
    assert_eq!(told[0], (1_797_881_605_123, &"core.create".into()));
    assert_eq!(told[1], (1_797_881_640_999, &"core.member.add".into()));
    assert_eq!(told[2], (NOW, &"core.pull".into()));
    assert_eq!(seen[1]["entity"]["name"], "josh");
}

#[test]
fn a_sweep_destroys_what_is_old_and_not_held_and_says_so() {
    let log = Log::new();
    let db = &log.0;
    for (id, days_old, subject, writer) in [
        ("held-by-subject", 400, Some("payroll"), Some("josh")),
        ("held-by-writer", 400, Some("deploy.key"), Some("Emily")),
        ("sealed", 400, None, None),
        ("old", 400, Some("deploy.key"), Some("josh")),
        ("new", 20, Some("deploy.key"), Some("josh")),
    ] {
        db.execute(
            "INSERT INTO entries VALUES (?1, 'acme/notes', ?2, ?3, ?4, x'00')",
            params![id, NOW - days_old * DAY, subject, writer],
        )
        .unwrap();
    }
    for scope in [
        Scope::Subject("payroll".into()),
        Scope::Writer("emily".into()),
    ] {
        let hold = Hold::new(scope, "Acme v. Initech", "sarah", NOW).unwrap();
        db.execute(
            "INSERT INTO holds VALUES ('acme/notes', ?1, ?2, ?3, ?4)",
            params![
                serde_json::to_string(&hold.on).unwrap(),
                hold.reason,
                hold.by,
                hold.at
            ],
        )
        .unwrap();
    }

    assert_eq!(sweep(&log, NOW), ["old"]);
    let last = lines(&log.read(None, Cursor::default(), 100))
        .pop()
        .unwrap();
    assert_eq!(last["metadata"]["event_code"], "core.entries.delete");
    assert_eq!(last["unmapped"]["entries"], 1);
    assert_eq!(last["actor"]["user"]["name"], "crag serve");
    // Once more, and there is nothing to do or to say.
    assert!(sweep(&log, NOW).is_empty());
    assert_eq!(lines(&log.read(None, Cursor::default(), 100)).len(), 1);

    // The matter is over.
    db.execute("DELETE FROM holds", []).unwrap();
    let rest = sweep(&log, NOW);
    assert_eq!(rest, ["held-by-subject", "held-by-writer", "sealed"]);
}

/// Everything in one transaction: a hold that is placed meanwhile comes either
/// before all of it or after.
fn sweep(log: &Log, now: u64) -> Vec<String> {
    let tx = log.0.unchecked_transaction().unwrap();
    let holds = tx
        .prepare("SELECT scope, reason, placed_by, at FROM holds WHERE core = 'acme/notes'")
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get(3)?,
            ))
        })
        .unwrap()
        .map(|row| row.unwrap())
        .map(|(on, reason, by, at)| {
            let on = serde_json::from_str(&on).unwrap();
            Hold::new(on, &reason, &by, at).unwrap()
        })
        .collect();
    let policy = Policy {
        keep_days: NonZeroU32::new(365),
        holds,
    };

    let entries: Vec<(String, u64, Option<String>, Option<String>)> = tx
        .prepare(
            "SELECT id, received_at, subject, writer FROM entries
              WHERE core = 'acme/notes' AND payload IS NOT NULL ORDER BY rowid",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut gone = vec![];
    for (id, received_at, subject, writer) in entries {
        let writer = writer.as_deref();
        let entry = Entry {
            received_at,
            subject: subject.as_deref(),
            writer: writer.as_slice(),
        };
        if let Verdict::MayShred { .. } = policy.evaluate(&entry, now) {
            tx.execute("UPDATE entries SET payload = NULL WHERE id = ?1", [&id])
                .unwrap();
            gone.push(id);
        }
    }
    if !gone.is_empty() {
        let entries = gone.len() as u64;
        log.write(&Event {
            by: Actor::Service("crag serve".into()),
            ..event("acme/notes", Action::EntriesDelete { entries })
        });
    }
    tx.commit().unwrap();
    gone
}
