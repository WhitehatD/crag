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
