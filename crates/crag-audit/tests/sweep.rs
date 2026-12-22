//! Retention on a real database, with crag-keys destroying the keys: what is
//! destroyed and what a hold keeps, a server that stops in the middle, and a
//! member who pushes a destroyed entry again.

#[path = "../../crag-keys/tests/store/mod.rs"]
mod store;

use crag_audit::{page, Action, Actor, Cursor, Entry, Event, Hold, Policy, Reader, Scope, Verdict};
use crag_crypto::ed25519::SigningKey;
use crag_crypto::PublicKey;
use crag_keys::{EntryKeys, Error, LocalKek, Place};
use rusqlite::{params, Connection, TransactionBehavior::Immediate};
use serde_json::Value;
use std::num::NonZeroU32;
use std::time::{Duration, SystemTime};
use store::{Folder, Store};

/// In 2028: an entry has to be a year old.
const NOW: u64 = 1_850_000_000_000;
const DAY: u64 = 86_400_000;
/// The core's id, which no other core gets later.
const CORE: &str = "77c1e0";

const TABLES: &str = "
    CREATE TABLE IF NOT EXISTS facts (         -- of an entry, whoever sealed it
        core TEXT NOT NULL, entry TEXT NOT NULL,
        received_at INTEGER, subject TEXT,
        writer_key BLOB, writer_label TEXT, person TEXT,
        PRIMARY KEY (core, entry));
    CREATE TABLE IF NOT EXISTS holds (
        core TEXT NOT NULL, scope TEXT NOT NULL,
        reason TEXT NOT NULL, placed_by TEXT NOT NULL, at INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS audit (
        id INTEGER PRIMARY KEY AUTOINCREMENT, core_id TEXT, event TEXT NOT NULL);
";

/// Which entries `facts` reads.
const KEPT: &str = "NOT IN (SELECT entry FROM destroyed WHERE core = ?1)";
const UNFINISHED: &str = "IN (SELECT entry FROM destroyed WHERE core = ?1 AND NOT finished)";

fn emily() -> PublicKey {
    PublicKey::from_bytes(&[0x4f; 32]).unwrap()
}

fn josh() -> PublicKey {
    PublicKey::from_bytes(&[0x1c; 32]).unwrap()
}

struct Facts {
    entry: String,
    received_at: Option<u64>,
    subject: Option<String>,
    writer_key: Option<PublicKey>,
    writer_label: Option<String>,
    person: Option<String>,
}

impl Facts {
    fn of(&self) -> Entry<'_> {
        Entry {
            received_at: self.received_at,
            subject: self.subject.as_deref(),
            writer_key: self.writer_key,
            writer_label: self.writer_label.as_deref(),
            person: self.person.as_deref(),
        }
    }
}

fn facts(db: &Connection, which: &str) -> Vec<Facts> {
    let query = format!(
        "SELECT entry, received_at, subject, writer_key, writer_label, person
           FROM facts WHERE core = ?1 AND entry {which} ORDER BY rowid"
    );
    let mut rows = db.prepare(&query).unwrap();
    let rows = rows.query_map([CORE], |row| {
        let received_at: Option<i64> = row.get(1)?;
        let writer_key: Option<Vec<u8>> = row.get(3)?;
        Ok(Facts {
            entry: row.get(0)?,
            received_at: received_at.and_then(|at| at.try_into().ok()),
            subject: row.get(2)?,
            writer_key: writer_key.map(|key| PublicKey::from_bytes(&key).unwrap()),
            writer_label: row.get(4)?,
            person: row.get(5)?,
        })
    });
    rows.unwrap().map(Result::unwrap).collect()
}

fn holds(db: &Connection) -> Vec<Hold> {
    let query = "SELECT scope, reason, placed_by, at FROM holds WHERE core = ?1";
    let mut rows = db.prepare(query).unwrap();
    let rows = rows.query_map([CORE], |row| {
        let (scope, reason): (String, String) = (row.get(0)?, row.get(1)?);
        let (by, at): (String, u64) = (row.get(2)?, row.get(3)?);
        let scope = serde_json::from_str(&scope).expect("this server wrote it");
        Ok(Hold::new(scope, &reason, &by, at).unwrap())
    });
    rows.unwrap().map(Result::unwrap).collect()
}

fn write(db: &Connection, by: Actor, what: Action) {
    let event = Event {
        at: NOW,
        core: Some("acme/notes".into()),
        by,
        from: None,
        what,
        policies: vec![],
        refused: None,
    };
    db.execute(
        "INSERT INTO audit (core_id, event) VALUES (?1, ?2)",
        params![CORE, serde_json::to_string(&event).unwrap()],
    )
    .unwrap();
}

struct Server {
    store: Store,
    keys: EntryKeys,
    key: SigningKey,
}

impl Server {
    fn start(folder: &Folder) -> Server {
        let store = Store::open(&folder.file("serve.db")).unwrap();
        store.0.execute_batch(TABLES).unwrap();
        let kek = LocalKek::open_or_create(&folder.file("kek")).unwrap();
        Server {
            store,
            keys: EntryKeys::new(kek, Duration::from_secs(60)),
            key: SigningKey::from_seed(&[9; 32]).unwrap(),
        }
    }

    /// Takes an entry, and gives its wrapped key when it did.
    fn push(&mut self, name: &str, sealer: &str, known: Entry<'_>) -> Option<Vec<u8>> {
        let place = Place {
            core: CORE,
            entry: name,
            sealer,
            version: 1,
        };
        let now = SystemTime::now();
        let sealed = self.keys.seal(&place, b"the entry", now).unwrap();
        if !self.store.save(&place, &sealed).unwrap() {
            return None;
        }
        self.store
            .0
            .execute(
                "INSERT OR IGNORE INTO facts VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    CORE,
                    name,
                    known.received_at,
                    known.subject,
                    known.writer_key.as_ref().map(PublicKey::as_bytes),
                    known.writer_label,
                    known.person
                ],
            )
            .unwrap();
        Some(sealed.wrapped_key)
    }

    /// Refuses a hold on what is being destroyed at the moment.
    fn place(&mut self, on: Scope) -> Result<(), &'static str> {
        let tx = self.store.0.transaction_with_behavior(Immediate).unwrap();
        let hold = Hold::new(on, "Acme v. Initech", "Sarah Lopez", NOW).unwrap();
        let mut alone = Policy {
            keep_days: None,
            holds: vec![hold],
        };
        let going = facts(&tx, UNFINISHED);
        if going.iter().any(|f| !alone.holding(&f.of()).is_empty()) {
            return Err("some of it is being destroyed: try again");
        }
        let Hold {
            on, reason, by, at, ..
        } = alone.holds.remove(0);
        let scope = serde_json::to_string(&on).unwrap();
        tx.execute(
            "INSERT INTO holds VALUES (?1, ?2, ?3, ?4, ?5)",
            params![CORE, scope, reason, by, at],
        )
        .unwrap();
        write(&tx, Actor::Admin, Action::HoldPlace { on, reason });
        tx.commit().unwrap();
        Ok(())
    }

    /// Decides what to destroy, in one transaction: a hold comes before all of
    /// it or after.
    fn decide(&mut self) {
        let tx = self.store.0.transaction_with_behavior(Immediate).unwrap();
        let policy = Policy {
            keep_days: NonZeroU32::new(365),
            holds: holds(&tx),
        };
        for known in facts(&tx, KEPT) {
            if let Verdict::MayShred { .. } = policy.evaluate(&known.of(), NOW) {
                tx.execute(
                    "INSERT INTO destroyed (core, entry) VALUES (?1, ?2)",
                    [CORE, &known.entry],
                )
                .unwrap();
            }
        }
        tx.commit().unwrap();
    }

    fn destroy_keys(&mut self, entry: &str) -> Result<(), Error> {
        let (by, now) = ("retention", SystemTime::now());
        let entry = (CORE, entry);
        let done = self
            .store
            .destroy_keys(&self.keys, entry, by, &self.key, now);
        done.map(drop)
    }

    /// Destroys what was decided on, after `decide` and when the server starts.
    /// No transaction is open while the keys go.
    fn carry_out(&mut self) -> Vec<String> {
        let going = facts(&self.store.0, UNFINISHED);
        let mut gone: Vec<String> = going.into_iter().map(|f| f.entry).collect();
        // What fails stays decided on, for the next time.
        gone.retain(|entry| self.destroy_keys(entry).is_ok());
        if gone.is_empty() {
            return gone;
        }
        let tx = self.store.0.transaction_with_behavior(Immediate).unwrap();
        for entry in &gone {
            for change in [
                "UPDATE entries SET text = NULL WHERE core = ?1 AND entry = ?2",
                "UPDATE destroyed SET finished = 1 WHERE core = ?1 AND entry = ?2",
            ] {
                tx.execute(change, [CORE, entry]).unwrap();
            }
        }
        let entries = gone.len() as u64;
        let by = Actor::Service("crag serve".into());
        write(&tx, by, Action::EntriesDelete { entries });
        tx.commit().unwrap();
        gone
    }

    fn sweep(&mut self) -> Vec<String> {
        self.decide();
        self.carry_out()
    }

    /// How many entries each event says were destroyed, and by whom.
    fn told(&self) -> Vec<(u64, String)> {
        let mut rows = self.store.0.prepare("SELECT id, event FROM audit").unwrap();
        let rows = rows.query_map([], |row| Ok((row.get(0)?, row.get(1)?)));
        let rows = rows.unwrap().map(Result::unwrap);
        let page = page(Cursor::default(), rows, Reader::Admin).unwrap();
        let events = page.lines.lines().map(|l| serde_json::from_str(l).unwrap());
        let deleted = events.filter(|e: &Value| e["activity_name"] == "Delete");
        let told = deleted.map(|e| {
            let by = e["actor"]["user"]["name"].as_str().unwrap().to_string();
            (e["unmapped"]["entries"].as_u64().unwrap(), by)
        });
        told.collect()
    }
}

/// A year and a day old, and Josh's.
fn old() -> Entry<'static> {
    Entry {
        received_at: Some(NOW - 366 * DAY),
        subject: Some("deploy.database"),
        writer_key: Some(josh()),
        writer_label: Some("josh-laptop"),
        person: Some("Josh Miller"),
    }
}

#[test]
fn a_sweep_destroys_what_is_old_and_not_held_and_says_so() {
    let folder = Folder::new("audit-sweep");
    let mut server = Server::start(&folder);
    let entries = [
        (
            "held-by-subject",
            Entry {
                subject: Some("payroll"),
                ..old()
            },
        ),
        (
            "held-by-key",
            Entry {
                writer_key: Some(emily()),
                ..old()
            },
        ),
        (
            "held-by-person",
            Entry {
                person: Some("Sarah Lopez"),
                ..old()
            },
        ),
        // The server knows the key and the label, and the hold is on a person.
        (
            "may-be-sarahs",
            Entry {
                person: None,
                ..old()
            },
        ),
        (
            "of-unknown-age",
            Entry {
                received_at: Some(0),
                ..old()
            },
        ),
        ("old", old()),
        (
            "new",
            Entry {
                received_at: Some(NOW - 364 * DAY),
                ..old()
            },
        ),
    ];
    let keys = entries.map(|(name, known)| server.push(name, "josh", known).unwrap());
    for on in [
        Scope::Subject("payroll".into()),
        Scope::WriterKey(emily()),
        Scope::Person("Sarah Lopez".into()),
    ] {
        server.place(on).unwrap();
    }

    assert_eq!(server.sweep(), ["old"]);
    let kept = keys.iter().map(|key| folder.holds(key));
    let kept: Vec<bool> = kept.collect();
    assert_eq!(kept, [true, true, true, true, true, false, true]);
    assert_eq!(server.told(), [(1, "crag serve".to_string())]);
    // Once more, and there is nothing to do or to say.
    assert!(server.sweep().is_empty());
    assert_eq!(server.told().len(), 1);

    // The matter is over.
    server.store.0.execute("DELETE FROM holds", []).unwrap();
    let rest = [
        "held-by-subject",
        "held-by-key",
        "held-by-person",
        "may-be-sarahs",
    ];
    assert_eq!(server.sweep(), rest);
}

#[test]
fn a_server_that_stopped_in_the_middle_goes_on_when_it_starts() {
    let folder = Folder::new("audit-stopped");
    let mut server = Server::start(&folder);
    let keys = [("one", "emily"), ("one", "josh"), ("two", "josh")]
        .map(|(name, sealer)| server.push(name, sealer, old()).unwrap());

    server.decide();
    server.destroy_keys("one").unwrap();
    drop(server);

    let mut server = Server::start(&folder);
    assert!(server.told().is_empty());
    // A hold would promise to keep what is going, so it has to wait. One on
    // something else does not.
    let josh = || Scope::Person("Josh Miller".into());
    assert!(server.place(josh()).is_err());
    assert!(server.place(Scope::WriterKey(emily())).is_ok());
    assert!(server.push("two", "sarah", old()).is_none());

    assert_eq!(server.carry_out(), ["one", "two"]);
    assert_eq!(server.told(), [(2, "crag serve".to_string())]);
    assert!(keys.iter().all(|key| !folder.holds(key)));
    assert!(server.carry_out().is_empty());

    server.place(josh()).unwrap();
    server.push("three", "josh", old()).unwrap();
    assert!(server.sweep().is_empty());
}

#[test]
fn what_retention_destroyed_does_not_come_back_for_another_term() {
    let folder = Folder::new("audit-again");
    let mut server = Server::start(&folder);
    server.push("one", "josh", old()).unwrap();
    assert_eq!(server.sweep(), ["one"]);

    let again = Entry {
        received_at: Some(NOW),
        ..old()
    };
    for sealer in ["josh", "emily"] {
        assert!(server.push("one", sealer, again).is_none(), "{sealer}");
    }
    let texts = "SELECT count(*) FROM entries WHERE text IS NOT NULL";
    let texts: i64 = server
        .store
        .0
        .query_row(texts, [], |row| row.get(0))
        .unwrap();
    assert_eq!(texts, 0);
}
