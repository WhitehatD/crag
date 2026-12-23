//! A fresh ledger for one test, and its calls as a hook and a bridge make them.

use super::{moments, recall, save, Caller, Ledger};
use anyhow::Result;
use crag_core::record::Install;
use crag_core::store::open::{open, Who};
use crag_core::store::DeviceRoots;
use crag_core::Deadline;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub(crate) struct Bed {
    pub(crate) dir: PathBuf,
    pub(crate) db: PathBuf,
    pub(crate) conn: Connection,
    pub(crate) install: Install,
    roots: DeviceRoots,
}

/// Who signs in a test's ledger, with a key beside it.
pub(crate) fn own_key(db: &Path) -> Install {
    Install {
        key_file: Some(crag_core::record::file_of(db)),
        given: None,
        person: None,
        machine: Some("test".into()),
    }
}

/// Takes the tables of older versions away, as every ledger loses them soon after it is
/// made. What asks for one of them fails in a test too then.
pub(crate) fn pack(conn: &Connection) {
    while crag_core::moving::step(conn, Deadline::never()).unwrap() {}
}

/// An agent that works in `folder`, as the bridge says it: no session.
pub(crate) fn in_folder(folder: impl AsRef<Path>) -> Caller {
    Caller::new(None, None, Some(&folder.as_ref().to_string_lossy()))
}

pub(crate) fn in_session(session: &str) -> Caller {
    Caller::new(None, Some(session), None)
}

/// `git <args>` in `dir`, which must succeed.
pub(crate) fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=crag", "-c", "user.email=crag@test"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
}

/// The numbers of the notes a recall answered with, best first.
pub(crate) fn ids(reply: &Value) -> Vec<i64> {
    let hits = reply["hits"].as_array().unwrap();
    hits.iter().map(|h| h["id"].as_i64().unwrap()).collect()
}

/// What the caller is told: the answer, or why there is none.
fn told(answer: Result<Value>) -> Value {
    answer.unwrap_or_else(|e| json!({ "ok": false, "error": format!("{e:#}") }))
}

impl Bed {
    pub(crate) fn new(tag: &str) -> Bed {
        let dir = std::env::temp_dir().join(format!("crag-calls-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        let conn = open(&db, Who::Bridge).unwrap().conn;
        pack(&conn);
        let roots = DeviceRoots::load(None);
        Bed {
            dir,
            install: own_key(&db),
            db,
            conn,
            roots,
        }
    }

    pub(crate) fn on(&self) -> Ledger<'_> {
        Ledger {
            conn: &self.conn,
            roots: &self.roots,
        }
    }

    pub(crate) fn save_by(&self, by: &Caller, ask: Value) -> Value {
        let ask: save::Save = serde_json::from_value(ask).unwrap();
        told(save::save(
            self.on(),
            &self.install,
            by,
            &ask,
            Deadline::never(),
        ))
    }

    pub(crate) fn save(&self, ask: Value) -> Value {
        self.save_by(&Caller::default(), ask)
    }

    /// A note that says `story` and relates to none: its number.
    pub(crate) fn note(&self, story: &str) -> i64 {
        self.note_in(None, story)
    }

    /// The same, as a crag from before the record saved it: signed by nobody.
    pub(crate) fn older_note(&self, story: &str) -> i64 {
        let note = crag_core::record::NewNote {
            story,
            note_type: "decision",
            ..Default::default()
        };
        crag_core::save_note(&self.conn, &note).unwrap()
    }

    pub(crate) fn note_in(&self, project: Option<&str>, story: &str) -> i64 {
        let story = format!("{story}\nrefs: none");
        let saved = self.save(json!({ "story": story, "project": project }));
        let id = saved["source_id"].as_i64();
        id.unwrap_or_else(|| panic!("{saved}"))
    }

    /// A recall, and what it showed recorded after it, as every caller does.
    pub(crate) fn recall_by(&self, by: &Caller, ask: Value) -> Value {
        let ask: recall::Recall = serde_json::from_value(ask).unwrap();
        let answer = recall::recall(self.on(), by, &ask, Deadline::never());
        told(answer.map(|a| {
            moments::shown(&self.conn, by, &a.shown).unwrap();
            a.reply
        }))
    }

    pub(crate) fn recall(&self, ask: Value) -> Value {
        self.recall_by(&Caller::default(), ask)
    }

    /// The one number `sql` asks the ledger for.
    pub(crate) fn count(&self, sql: &str) -> i64 {
        self.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }
}

/// A computer with a home folder and a repository that has three pages: what a test of
/// pages goes through as a person's own would, hooks, `crag tidy` and all.
pub(crate) struct Shop {
    pub(crate) home: PathBuf,
    pub(crate) top: PathBuf,
    pub(crate) db: PathBuf,
}

pub(crate) const ASKS_PORT: &str = "on which port does the kettle listen?";
pub(crate) const ASKS_HOLD: &str = "how long is a seat on the ferry held while the passenger pays?";

impl Shop {
    pub(crate) fn new(tag: &str) -> Shop {
        let dir = std::env::temp_dir().join(format!("crag-shop-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        std::fs::create_dir_all(home.join(".crag")).unwrap();
        let db = home.join(".crag").join("engine.db");
        drop(open(&db, Who::Bridge).unwrap());
        let mut shop = Shop {
            top: PathBuf::new(),
            home,
            db,
        };
        shop.top = shop.project("shop");
        shop
    }

    pub(crate) fn crag_home(&self) -> PathBuf {
        self.home.join(".crag")
    }

    pub(crate) fn conn(&self) -> Connection {
        open(&self.db, Who::Bridge).unwrap().conn
    }

    /// Another repository beside the first, with the same pages.
    pub(crate) fn project(&self, name: &str) -> PathBuf {
        let top = self.home.parent().unwrap().join("work").join(name);
        std::fs::create_dir_all(top.join("docs")).unwrap();
        for (page, text) in [
            (
                "kettle",
                "# The kettle\n\nIt boils water for the team.\n\n## Ports\n\nThe kettle listens on \
                 port 5433, and on no other.\n",
            ),
            (
                "hold",
                "# Seat hold\n\nA seat on the ferry is held for ten minutes while the passenger \
                 pays with a card.\n",
            ),
            (
                "backups",
                "# Backups\n\nThe database is copied to the second disk at 03:00 each night, and \
                 each copy is kept for 90 days.\n",
            ),
        ] {
            std::fs::write(top.join("docs").join(format!("{page}.md")), text).unwrap();
        }
        git(&top, &["init", "-q"]);
        git(&top, &["add", "-A"]);
        git(&top, &["commit", "-q", "-m", "first"]);
        top
    }

    /// A note about the first repository.
    pub(crate) fn note(&self, headline: &str) {
        let note = crag_core::record::NewNote {
            story: headline,
            headline: Some(headline),
            project: Some("shop"),
            note_type: "decision",
            ..Default::default()
        };
        crag_core::save_note(&self.conn(), &note).unwrap();
    }

    /// `crag tidy`, to its end.
    pub(crate) fn tidy(&self) {
        let install = own_key(&self.db);
        let failed = crate::tidy::run(
            &self.conn(),
            &self.db,
            &install,
            &self.home,
            Deadline::never(),
        );
        assert_eq!(failed, 0);
    }
}
