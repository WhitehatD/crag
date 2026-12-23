//! An audit log in SQLite, as a server would have it: a collector that pulls it
//! while events come in, a backup that is restored under it, a core whose name
//! is used again, and the rows crag serve wrote before.

use crag_audit::{page, Action, Actor, Cursor, Error, Event, Page, Reader, Scope};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use std::cell::Cell;

const NOW: u64 = 1_797_926_400_000;

const TABLES: &str = "
    CREATE TABLE cores (
        core TEXT PRIMARY KEY,
        id   TEXT NOT NULL DEFAULT (lower(hex(randomblob(16)))));
    CREATE TABLE audit (
        id      INTEGER PRIMARY KEY AUTOINCREMENT,
        core_id TEXT,
        event   TEXT NOT NULL);
    CREATE INDEX idx_audit_core ON audit (core_id, id);
";

struct Server {
    db: Connection,
    clock: Cell<u64>,
}

impl Server {
    fn new() -> Server {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(TABLES).unwrap();
        Server {
            db,
            clock: Cell::new(NOW),
        }
    }

    /// A server that was restored from a backup made now.
    fn restored(&self) -> Server {
        let restored = Server::new();
        for (id, event) in self.rows("SELECT id, event FROM audit", &[]) {
            let insert = "INSERT INTO audit (id, event) VALUES (?1, ?2)";
            restored.db.execute(insert, params![id, event]).unwrap();
        }
        restored.clock.set(self.clock.get() + 60_000);
        restored
    }

    fn id(&self, core: &str) -> Option<String> {
        self.db
            .query_row("SELECT id FROM cores WHERE core = ?1", [core], |row| {
                row.get(0)
            })
            .optional()
            .unwrap()
    }

    fn write(&self, core_id: Option<&str>, event: &Event) {
        let text = serde_json::to_string(event).unwrap();
        self.db
            .execute(
                "INSERT INTO audit (core_id, event) VALUES (?1, ?2)",
                params![core_id, text],
            )
            .unwrap();
    }

    fn log(&self, by: &str, core: &str, what: Action) {
        self.clock.set(self.clock.get() + 1);
        let event = Event {
            at: self.clock.get(),
            core: Some(core.into()),
            by: Actor::Member {
                label: by.into(),
                key: None,
                account: None,
                login: None,
            },
            from: None,
            what,
            policies: vec![],
            refused: None,
        };
        self.write(self.id(core).as_deref(), &event);
    }

    fn create(&self, by: &str, core: &str) {
        self.db
            .execute("INSERT INTO cores (core) VALUES (?1)", [core])
            .unwrap();
        self.log(by, core, Action::CoreCreate { account: None });
    }

    fn delete(&self, by: &str, core: &str) {
        self.log(by, core, Action::CoreDelete);
        self.db
            .execute("DELETE FROM cores WHERE core = ?1", [core])
            .unwrap();
    }

    /// The feed of the whole server.
    fn admin(&self, cursor: &str, limit: u32) -> Result<Page, Error> {
        let after: Cursor = cursor.parse()?;
        let query = "SELECT id, event FROM audit WHERE id >= ?1 ORDER BY id LIMIT ?2 + 1";
        let rows = self.rows(query, params![after.id(), limit]);
        page(after, rows, Reader::Admin)
    }

    /// The feed of one core, for its owner.
    fn owner(&self, core: &str, cursor: &str) -> Result<Page, Error> {
        let after: Cursor = cursor.parse()?;
        let query = "SELECT id, event FROM audit WHERE id >= ?1 AND core_id = ?2 ORDER BY id";
        let rows = self.rows(query, params![after.id(), self.id(core)]);
        page(after, rows, Reader::Owner)
    }

    fn rows(&self, query: &str, with: &[&dyn rusqlite::ToSql]) -> Vec<(i64, String)> {
        let mut rows = self.db.prepare(query).unwrap();
        let rows = rows.query_map(with, |row| Ok((row.get(0)?, row.get(1)?)));
        rows.unwrap().collect::<Result<_, _>>().unwrap()
    }
}

fn start() -> String {
    Cursor::default().to_string()
}

fn lines(page: &Page) -> Vec<Value> {
    let lines = page.lines.lines();
    lines.map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn entries(page: &Page) -> Vec<u64> {
    let of = |event: &Value| event["unmapped"]["entries"].as_u64().unwrap();
    lines(page).iter().map(of).collect()
}

fn pull(entries: u64) -> Action {
    Action::Pull { entries }
}

#[test]
fn a_collector_gets_every_event_once_while_more_come_in() {
    let server = Server::new();
    (0..5).for_each(|n| server.log("emily", "acme/notes", pull(n)));

    // It keeps nothing but the text of the cursor from one answer to the next.
    let mut cursor = start();
    let mut seen = vec![];
    let mut written = 5;
    loop {
        let page = server.admin(&cursor, 2).unwrap();
        // An answer that got lost is asked for again and is the same.
        assert_eq!(server.admin(&cursor, 2).unwrap(), page);
        if page.lines.is_empty() {
            break;
        }
        seen.extend(entries(&page));
        cursor = page.next.to_string();
        if written < 8 {
            server.log("emily", "acme/notes", pull(written));
            written += 1;
        }
    }
    assert_eq!(seen, [0, 1, 2, 3, 4, 5, 6, 7]);

    // What was read can be deleted, up to the last event.
    let old = "DELETE FROM audit WHERE id < (SELECT max(id) FROM audit)";
    server.db.execute(old, []).unwrap();
    server.log("emily", "acme/notes", pull(8));
    assert_eq!(entries(&server.admin(&cursor, 2).unwrap()), [8]);
}

#[test]
fn a_collector_is_told_when_a_backup_was_restored() {
    let server = Server::new();
    (1..=8).for_each(|n| server.log("emily", "acme/notes", pull(n)));
    let restored = server.restored();
    let at = |server: &Server, limit| server.admin(&start(), limit).unwrap().next.to_string();
    let before = at(&server, 8);
    (9..=10).for_each(|n| server.log("emily", "acme/notes", pull(n)));
    let after = at(&server, 10);

    // The log it has read ends at 10, and the restored one at 8, at 10 or later.
    for n in 1009..=1012 {
        assert_eq!(restored.admin(&after, 100), Err(Error::Cursor));
        restored.log("emily", "acme/notes", pull(n));
    }
    assert_eq!(restored.admin(&after, 100), Err(Error::Cursor));
    // One that had read no further than the backup goes on.
    let page = restored.admin(&before, 100).unwrap();
    assert_eq!(entries(&page), [1009, 1010, 1011, 1012]);

    // Whoever starts over tells the new events 9 and 10 from the old ones.
    let uids = |server: &Server| {
        let all = lines(&server.admin(&start(), 100).unwrap());
        let uids = all.iter().map(|e| e["metadata"]["uid"].to_string());
        uids.collect::<Vec<_>>()
    };
    let (old, new) = (uids(&server), uids(&restored));
    assert_eq!(old[..8], new[..8]);
    assert!(old[8..].iter().all(|uid| !new.contains(uid)));

    // Every server has an event 10.
    let other = Server::new();
    other.clock.set(NOW + 500);
    (1..=20).for_each(|n| other.log("josh", "initech/notes", pull(n)));
    assert_eq!(other.admin(&after, 100), Err(Error::Cursor));
}

#[test]
fn an_owner_gets_the_events_of_one_core() {
    let server = Server::new();
    server.create("emily", "acme/notes");
    server.create("josh", "other/notes");
    server.log("emily", "acme/notes", pull(1));
    server.log("josh", "other/notes", pull(2));
    let page = server.owner("acme/notes", &start()).unwrap();
    let of = |event: &Value| event["unmapped"]["core"].clone();
    let of: Vec<_> = lines(&page).iter().map(of).collect();
    assert_eq!(of, ["acme/notes", "acme/notes"]);

    let next = page.next.to_string();
    assert_eq!(server.owner("acme/notes", &next).unwrap().lines, "");
    server.log("emily", "acme/notes", pull(3));
    let page = server.owner("acme/notes", &next).unwrap();
    assert_eq!(entries(&page), [3]);
}

#[test]
fn who_uses_a_name_again_reads_nothing_of_the_core_before() {
    let server = Server::new();
    server.create("emily", "acme/notes");
    let place = Action::HoldPlace {
        on: Scope::Person("Emily Carter".into()),
        reason: "Acme v. Initech".into(),
    };
    server.log("sarah", "acme/notes", place);
    let member = "sarah-laptop".into();
    server.log(
        "emily",
        "acme/notes",
        Action::MemberAdd {
            member,
            reads: false,
        },
    );
    let page = server.owner("acme/notes", &start()).unwrap();
    assert_eq!(lines(&page).len(), 3);
    let emilys = page.next.to_string();

    server.delete("emily", "acme/notes");
    let gone = server.owner("acme/notes", &start()).unwrap();
    assert_eq!(gone.lines, "", "nobody owns it");
    server.create("josh", "acme/notes");
    server.log("josh", "acme/notes", pull(1));

    let page = server.owner("acme/notes", &start()).unwrap();
    let told = lines(&page);
    assert_eq!(told.len(), 2);
    assert_eq!(told[0]["metadata"]["event_code"], "core.create");
    assert!(!page.lines.contains("emily") && !page.lines.contains("sarah"));
    // Nor with what Emily's collector kept.
    let read_on = server.owner("acme/notes", &emilys);
    assert_eq!(read_on, Err(Error::Cursor));

    // The admin still has all of it.
    let all = lines(&server.admin(&start(), 100).unwrap());
    let codes = all.iter().map(|e| e["metadata"]["event_code"].as_str());
    let codes: Vec<_> = codes.map(Option::unwrap).collect();
    assert_eq!(
        codes,
        [
            "core.create",
            "core.hold.place",
            "core.member.add",
            "core.delete",
            "core.create",
            "core.pull"
        ]
    );
}

/// The table and the times are those of crag serve 1.0.8.
#[test]
fn the_rows_from_before_go_on_in_the_same_log() {
    let server = Server::new();
    // Emily deleted a core, and Josh has the name now.
    server
        .db
        .execute_batch(
            "CREATE TABLE events (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, core TEXT NOT NULL, at TEXT NOT NULL,
                 actor TEXT NOT NULL, action TEXT NOT NULL, detail TEXT);
             INSERT INTO events (core, at, actor, action, detail) VALUES
                 ('acme/notes', '2026-12-21T19:33:25.123456+00:00', 'emily', 'deleted the core', NULL),
                 ('acme/notes', '2026-12-21T19:34:00.999999+00:00', 'josh', 'created', NULL),
                 ('acme/notes', '2026-12-21T19:35:00.000001+00:00', 'josh', 'invited', 'sarah');
             INSERT INTO cores (core) VALUES ('acme/notes');",
        )
        .unwrap();
    // What was before the last deletion is of another core with that name.
    let mut rows = server
        .db
        .prepare(
            "SELECT (SELECT c.id FROM cores c WHERE c.core = e.core AND NOT EXISTS (
                         SELECT 1 FROM events d
                          WHERE d.core = e.core AND d.id >= e.id AND d.action = 'deleted the core')),
                    core, 1000 * unixepoch(substr(at, 1, 19)) + substr(at, 21, 3), actor, action, detail
               FROM events e ORDER BY id",
        )
        .unwrap();
    let before: Vec<(Option<String>, Event)> = rows
        .query_map([], |row| {
            let (core, at): (String, i64) = (row.get(1)?, row.get(2)?);
            let (actor, action): (String, String) = (row.get(3)?, row.get(4)?);
            let detail: Option<String> = row.get(5)?;
            let detail = detail.as_deref();
            let event = Event::from_v1(&core, at.unsigned_abs(), &actor, &action, detail);
            Ok((row.get(0)?, event))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for (core_id, event) in &before {
        server.write(core_id.as_deref(), event);
    }
    server.log("josh", "acme/notes", pull(1));

    let seen = lines(&server.admin(&start(), 100).unwrap());
    let told: Vec<_> = seen
        .iter()
        .map(|e| (e["time"].as_u64().unwrap(), &e["metadata"]["event_code"]))
        .collect();
    assert_eq!(told[0], (1_797_881_605_123, &"core.delete".into()));
    assert_eq!(told[1], (1_797_881_640_999, &"core.create".into()));
    assert_eq!(told[2], (1_797_881_700_000, &"core.member.add".into()));
    assert_eq!(told[3], (NOW + 1, &"core.pull".into()));
    assert_eq!(seen[2]["entity"]["name"], "sarah");

    let joshs = server.owner("acme/notes", &start()).unwrap();
    assert_eq!(lines(&joshs).len(), 3);
    assert!(!joshs.lines.contains("emily"));
}
