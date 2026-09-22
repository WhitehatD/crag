//! Schema a ledger carries that no part of crag reads.
//!
//! The KEEP set is never written down here. It is whatever [`schema::ensure`]
//! builds into an empty ledger, read back out of that ledger's own
//! `sqlite_master` and `PRAGMA table_info`. A table, column, index, trigger or
//! view the target carries and a fresh ledger does not is dead. Adding a
//! column to `schema.rs` therefore moves it into the keep set with no second
//! edit, and there is no list here that can fall behind it.
//!
//! Two things in a target are never candidates:
//!
//! * `sqlite_*` internals, which SQLite owns;
//! * shadow tables of a virtual table (`insights_fts_data` and its siblings),
//!   which belong to their owner — kept when it is kept, dropped by SQLite
//!   when it is dropped, and never dropped on their own.
//!
//! A kept table the target holds FEWER columns of than a fresh ledger is not
//! pruned at all: it is reported as incomplete and left exactly as it is.
//! Filling it in is `ensure`'s job, and narrowing a table that is already
//! short of what crag reads would be acting on a shape nobody vouched for.

use crate::schema;
use anyhow::{bail, Context, Result};
use rusqlite::{Connection, TransactionBehavior};
use std::collections::{BTreeMap, HashSet};

/// A whole table no part of crag reads, with the rows that go with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadTable {
    pub name: String,
    /// `None` when the table cannot be counted, e.g. a virtual table whose
    /// module this build does not carry.
    pub rows: Option<i64>,
}

/// A column no part of crag reads, on a table crag does read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadColumn {
    pub table: String,
    pub column: String,
    /// Rows holding a non-NULL value in it.
    pub filled: Option<i64>,
}

/// An index, trigger or view no part of crag reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadObject {
    pub name: String,
    pub table: String,
}

/// A kept table the target holds fewer columns of than crag reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incomplete {
    pub table: String,
    pub missing: Vec<String>,
}

/// Everything in a target ledger absent from a fresh one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeadSchema {
    pub tables: Vec<DeadTable>,
    pub columns: Vec<DeadColumn>,
    pub indexes: Vec<DeadObject>,
    pub triggers: Vec<DeadObject>,
    pub views: Vec<DeadObject>,
    /// Withheld from pruning; see the module docs.
    pub incomplete: Vec<Incomplete>,
}

impl DeadSchema {
    /// True when there is nothing to drop. An incomplete table is not
    /// something to drop, so it does not count.
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
            && self.columns.is_empty()
            && self.indexes.is_empty()
            && self.triggers.is_empty()
            && self.views.is_empty()
    }
}

/// The dead schema of `target`, measured against a ledger `ensure` builds
/// in memory for the purpose. Reads `target`; writes nothing to it.
pub fn find(target: &Connection) -> Result<DeadSchema> {
    let fresh = Connection::open_in_memory()?;
    schema::ensure(&fresh)?;
    dead_between(&fresh, target)
}

/// Everything `target` carries that `fresh` does not. Reads both; writes
/// neither.
pub fn dead_between(fresh: &Connection, target: &Connection) -> Result<DeadSchema> {
    let keep_tables: HashSet<String> = tables(fresh)?.into_keys().collect();
    let keep_objects: HashSet<(String, String)> = objects(fresh)?
        .into_iter()
        .map(|o| (o.kind, o.name))
        .collect();

    let mut dead = DeadSchema::default();
    let mut withheld: HashSet<String> = HashSet::new();

    for (name, virtual_table) in tables(target)? {
        if !keep_tables.contains(&name) {
            let rows = target
                .query_row(&format!("SELECT COUNT(*) FROM {}", ident(&name)), [], |r| {
                    r.get(0)
                })
                .ok();
            dead.tables.push(DeadTable { name, rows });
            continue;
        }
        // A virtual table's columns are its module's business; there is no
        // ALTER for them.
        if virtual_table {
            continue;
        }
        let wanted = columns(fresh, &name)?;
        let present = columns(target, &name)?;
        let missing: Vec<String> = wanted
            .iter()
            .filter(|c| !present.contains(c))
            .cloned()
            .collect();
        if !missing.is_empty() {
            withheld.insert(name.clone());
            dead.incomplete.push(Incomplete {
                table: name,
                missing,
            });
            continue;
        }
        for column in present.into_iter().filter(|c| !wanted.contains(c)) {
            let filled = target
                .query_row(
                    &format!(
                        "SELECT COUNT(*) FROM {} WHERE {} IS NOT NULL",
                        ident(&name),
                        ident(&column)
                    ),
                    [],
                    |r| r.get(0),
                )
                .ok();
            dead.columns.push(DeadColumn {
                table: name.clone(),
                column,
                filled,
            });
        }
    }

    for o in objects(target)? {
        if keep_objects.contains(&(o.kind.clone(), o.name.clone())) || withheld.contains(&o.table) {
            continue;
        }
        let entry = DeadObject {
            name: o.name,
            table: o.table,
        };
        match o.kind.as_str() {
            "index" => dead.indexes.push(entry),
            "trigger" => dead.triggers.push(entry),
            "view" => dead.views.push(entry),
            _ => {}
        }
    }
    Ok(dead)
}

/// Drop everything in `dead`, all or nothing.
///
/// Order is forced by SQLite, not chosen: a trigger or view naming a column
/// makes that column undroppable, and so does an index on it; a column can
/// only be dropped from a table that still exists. One IMMEDIATE transaction
/// covers every statement, so a refusal anywhere leaves the ledger exactly
/// as it was.
///
/// Dead tables may reference each other, and a `DROP TABLE` under enforced
/// foreign keys deletes row by row and refuses a parent whose child still
/// holds rows. Every dead table goes in the same transaction, so enforcement
/// is off for its span and restored to what it was afterwards, whatever the
/// outcome. That is only sound because no table that survives may reference
/// one that does not: such a reference is refused before anything is dropped.
pub fn apply(conn: &Connection, dead: &DeadSchema) -> Result<()> {
    refuse_dangling_references(conn, dead)?;
    // Cannot be changed inside a transaction, so it brackets it.
    let enforced: bool = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
    if enforced {
        conn.execute_batch("PRAGMA foreign_keys = OFF")?;
    }
    let dropped = drop_all(conn, dead);
    if enforced {
        conn.execute_batch("PRAGMA foreign_keys = ON")?;
    }
    dropped
}

/// A surviving table whose surviving column references a dead table would
/// point at nothing once it is gone.
fn refuse_dangling_references(conn: &Connection, dead: &DeadSchema) -> Result<()> {
    let dying: HashSet<&str> = dead.tables.iter().map(|t| t.name.as_str()).collect();
    let dying_columns: HashSet<(&str, &str)> = dead
        .columns
        .iter()
        .map(|c| (c.table.as_str(), c.column.as_str()))
        .collect();
    for table in tables(conn)?.into_keys() {
        if dying.contains(table.as_str()) {
            continue;
        }
        let mut stmt =
            conn.prepare(r#"SELECT "table", "from" FROM pragma_foreign_key_list(?1)"#)?;
        let refs = stmt
            .query_map([&table], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (parent, column) in refs {
            if dying.contains(parent.as_str())
                && !dying_columns.contains(&(table.as_str(), column.as_str()))
            {
                bail!(
                    "{table}.{column} references {parent}, which would be dropped; \
                     nothing was changed"
                );
            }
        }
    }
    Ok(())
}

fn drop_all(conn: &Connection, dead: &DeadSchema) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    for t in &dead.triggers {
        tx.execute_batch(&format!("DROP TRIGGER {}", ident(&t.name)))
            .with_context(|| format!("dropping trigger {}", t.name))?;
    }
    for v in &dead.views {
        tx.execute_batch(&format!("DROP VIEW {}", ident(&v.name)))
            .with_context(|| format!("dropping view {}", v.name))?;
    }
    for i in &dead.indexes {
        tx.execute_batch(&format!("DROP INDEX {}", ident(&i.name)))
            .with_context(|| format!("dropping index {}", i.name))?;
    }
    for c in &dead.columns {
        tx.execute_batch(&format!(
            "ALTER TABLE {} DROP COLUMN {}",
            ident(&c.table),
            ident(&c.column)
        ))
        .with_context(|| format!("dropping column {}.{}", c.table, c.column))?;
    }
    for t in &dead.tables {
        tx.execute_batch(&format!("DROP TABLE {}", ident(&t.name)))
            .with_context(|| format!("dropping table {}", t.name))?;
    }
    tx.commit()?;
    Ok(())
}

/// Give the space back and say whether the file is sound.
///
/// `VACUUM` rebuilds the file without the dropped pages; the TRUNCATE
/// checkpoint folds the rebuild out of the WAL so the main file's size is the
/// real one. Returns `PRAGMA integrity_check`'s rows joined, which read
/// exactly `ok` for a sound file. Must run outside any transaction.
pub fn compact(conn: &Connection) -> Result<String> {
    conn.execute_batch("VACUUM")?;
    // Answers a row even on an in-memory or rollback-journal ledger, where
    // there is nothing to fold.
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    let mut stmt = conn.prepare("PRAGMA integrity_check")?;
    let rows: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows.join("; "))
}

/// Every ordinary and virtual table, mapped to whether it is virtual.
/// `sqlite_*` internals and virtual-table shadows are not listed: neither is
/// ever a candidate on its own.
fn tables(conn: &Connection) -> Result<BTreeMap<String, bool>> {
    let mut stmt = conn.prepare(
        "SELECT name, type FROM pragma_table_list
          WHERE schema = 'main' AND type IN ('table', 'virtual')
            AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)? == "virtual"))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn columns(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let rows = stmt.query_map([table], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

struct Object {
    kind: String,
    name: String,
    table: String,
}

/// Indexes, triggers and views that were written as SQL. An index SQLite
/// built itself for a UNIQUE or PRIMARY KEY has no SQL and lives or dies
/// with its constraint.
fn objects(conn: &Connection) -> Result<Vec<Object>> {
    let mut stmt = conn.prepare(
        "SELECT type, name, tbl_name FROM sqlite_master
          WHERE type IN ('index', 'trigger', 'view') AND sql IS NOT NULL
          ORDER BY type, tbl_name, name",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Object {
            kind: r.get(0)?,
            name: r.get(1)?,
            table: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        schema::ensure(&conn).unwrap();
        conn
    }

    fn note(conn: &Connection, content: &str) {
        conn.execute(
            "INSERT INTO insights (project, type, content, status, created_at, updated_at)
             VALUES ('p', 'decision', ?1, 'active', 'now', 'now')",
            [content],
        )
        .unwrap();
    }

    fn names<T>(items: &[T], f: impl Fn(&T) -> String) -> Vec<String> {
        items.iter().map(f).collect()
    }

    fn matches(conn: &Connection, term: &str) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM insights_fts WHERE insights_fts MATCH ?1",
            [term],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn a_fresh_ledger_has_nothing_dead() {
        let dead = find(&ledger()).unwrap();
        assert_eq!(dead, DeadSchema::default());
        assert!(dead.is_empty());
    }

    #[test]
    fn exactly_the_extras_are_reported() {
        let conn = ledger();
        conn.execute_batch(
            "CREATE TABLE recall_events (id INTEGER PRIMARY KEY, q TEXT);
             INSERT INTO recall_events (q) VALUES ('a'), ('b'), ('c');
             ALTER TABLE insights ADD COLUMN embedding BLOB;
             CREATE INDEX idx_insights_type ON insights (type);
             CREATE TRIGGER stamp AFTER INSERT ON checks BEGIN SELECT 1; END;
             CREATE VIEW recent AS SELECT id FROM insights;",
        )
        .unwrap();
        note(&conn, "one");

        let dead = find(&conn).unwrap();
        assert_eq!(
            dead.tables,
            vec![DeadTable {
                name: "recall_events".into(),
                rows: Some(3)
            }]
        );
        assert_eq!(
            dead.columns,
            vec![DeadColumn {
                table: "insights".into(),
                column: "embedding".into(),
                filled: Some(0)
            }]
        );
        assert_eq!(
            names(&dead.indexes, |o| o.name.clone()),
            ["idx_insights_type"]
        );
        assert_eq!(names(&dead.triggers, |o| o.name.clone()), ["stamp"]);
        assert_eq!(names(&dead.views, |o| o.name.clone()), ["recent"]);
        assert!(dead.incomplete.is_empty());
    }

    #[test]
    fn applying_drops_the_dead_and_keeps_every_kept_value() {
        let conn = ledger();
        conn.execute_batch(
            "CREATE TABLE recall_events (id INTEGER PRIMARY KEY AUTOINCREMENT, q TEXT);
             INSERT INTO recall_events (q) VALUES ('a');
             ALTER TABLE insights ADD COLUMN volatility_class TEXT;
             CREATE TRIGGER stamp AFTER INSERT ON checks BEGIN SELECT 1; END;
             CREATE VIEW recent AS SELECT id FROM insights;",
        )
        .unwrap();
        note(&conn, "the daemon binds loopback only");
        conn.execute("UPDATE insights SET volatility_class = 'slow'", [])
            .unwrap();

        apply(&conn, &find(&conn).unwrap()).unwrap();

        assert!(
            find(&conn).unwrap().is_empty(),
            "a second pass finds nothing"
        );
        let (id, content, project): (i64, String, String) = conn
            .query_row("SELECT id, content, project FROM insights", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!(
            (id, content.as_str(), project.as_str()),
            (1, "the daemon binds loopback only", "p")
        );
        assert!(conn
            .prepare("SELECT volatility_class FROM insights")
            .is_err());
        let seq: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_sequence WHERE name = 'recall_events'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(seq, 0, "a dropped table leaves no autoincrement residue");
    }

    #[test]
    fn an_indexed_dead_column_loses_its_index_first() {
        // SQLite refuses DROP COLUMN on an indexed column, partial-index
        // predicates included. Getting the order wrong fails the whole
        // transaction, which is what this would catch.
        let conn = ledger();
        conn.execute_batch(
            "ALTER TABLE insights ADD COLUMN grounding_due INTEGER DEFAULT 0;
             CREATE INDEX idx_insights_grounding_due ON insights (grounding_due);
             CREATE INDEX idx_insights_embedded ON insights (id) WHERE grounding_due > 0;",
        )
        .unwrap();
        note(&conn, "one");

        let dead = find(&conn).unwrap();
        assert_eq!(dead.columns.len(), 1);
        assert_eq!(dead.indexes.len(), 2);
        apply(&conn, &dead).unwrap();
        assert!(find(&conn).unwrap().is_empty());
    }

    #[test]
    fn search_still_finds_notes_after_the_notes_table_is_narrowed() {
        // DROP COLUMN rewrites every row of `insights`. The external-content
        // index keys on rowid, so the rewrite must keep ids where they were,
        // and the kept triggers must still compile against the narrower table.
        let conn = ledger();
        conn.execute_batch(
            "ALTER TABLE insights ADD COLUMN embedding BLOB;
             ALTER TABLE insights ADD COLUMN sync_status TEXT;",
        )
        .unwrap();
        note(&conn, "the daemon binds loopback only");
        note(&conn, "the ledger is sqlite in wal mode");
        conn.execute("UPDATE insights SET sync_status = 'x'", [])
            .unwrap();
        assert_eq!(matches(&conn, "loopback"), 1);

        apply(&conn, &find(&conn).unwrap()).unwrap();

        assert_eq!(matches(&conn, "loopback"), 1);
        assert_eq!(matches(&conn, "wal"), 1);
        note(&conn, "written after the prune, loopback again");
        assert_eq!(
            matches(&conn, "loopback"),
            2,
            "the insert trigger still fires"
        );
        assert_eq!(compact(&conn).unwrap(), "ok");
    }

    #[test]
    fn a_table_short_of_what_crag_reads_is_reported_and_left_alone() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE checks (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, insight_id INTEGER NOT NULL,
                 label TEXT NOT NULL, asks TEXT NOT NULL, proposition_fp TEXT NOT NULL,
                 kind TEXT NOT NULL, spec_json TEXT NOT NULL, reads_json TEXT NOT NULL,
                 substrate_fp TEXT, host_scope TEXT NOT NULL DEFAULT 'portable',
                 authored_by TEXT NOT NULL DEFAULT 'agent', trust TEXT NOT NULL DEFAULT 'local',
                 replaces_check_id INTEGER, retired_at TEXT,
                 created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
                 legacy_verdict TEXT);
             CREATE INDEX idx_checks_legacy ON checks (legacy_verdict);",
        )
        .unwrap();
        let fresh = ledger();

        let dead = dead_between(&fresh, &conn).unwrap();
        assert_eq!(
            dead.incomplete,
            vec![Incomplete {
                table: "checks".into(),
                missing: vec!["site_line".into()]
            }]
        );
        assert!(
            dead.columns.is_empty(),
            "no column dropped from a short table"
        );
        assert!(dead.indexes.is_empty(), "nor any index on it");
        assert!(dead.is_empty());
    }

    #[test]
    fn dead_tables_that_reference_each_other_go_together_under_enforced_keys() {
        // An older engine's parent/child pairs, both dead, with rows in the
        // child. Under enforcement a parent dropped first is refused; the
        // whole prune must not hinge on which one sorts first.
        let conn = ledger();
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE entity_canonical (id INTEGER PRIMARY KEY, name TEXT);
             CREATE TABLE entity_links (
                 id INTEGER PRIMARY KEY,
                 canonical_entity_id INTEGER REFERENCES entity_canonical(id),
                 insight_id INTEGER REFERENCES insights(id));",
        )
        .unwrap();
        note(&conn, "one");
        conn.execute_batch(
            "INSERT INTO entity_canonical VALUES (1, 'x');
             INSERT INTO entity_links VALUES (1, 1, 1);",
        )
        .unwrap();

        apply(&conn, &find(&conn).unwrap()).unwrap();

        assert!(find(&conn).unwrap().is_empty());
        let enforced: bool = conn
            .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
            .unwrap();
        assert!(enforced, "enforcement is restored after the drop");
        let notes: i64 = conn
            .query_row("SELECT COUNT(*) FROM insights", [], |r| r.get(0))
            .unwrap();
        assert_eq!(notes, 1, "a referenced kept table loses nothing");
    }

    #[test]
    fn a_kept_table_referencing_a_dead_one_refuses_the_whole_prune() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (session_uuid TEXT PRIMARY KEY);
             CREATE TABLE working_set (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 session_id TEXT NOT NULL REFERENCES sessions(session_uuid),
                 project TEXT, path TEXT NOT NULL, tool TEXT NOT NULL,
                 touched_at TEXT NOT NULL, legacy TEXT);",
        )
        .unwrap();
        schema::ensure(&conn).unwrap();

        let dead = find(&conn).unwrap();
        assert_eq!(dead.tables.len(), 1);
        assert_eq!(dead.columns.len(), 1);
        let err = apply(&conn, &dead).unwrap_err().to_string();
        assert!(
            err.contains("working_set.session_id references sessions"),
            "{err}"
        );
        assert_eq!(find(&conn).unwrap(), dead, "nothing was dropped");
    }

    #[test]
    fn a_dead_virtual_table_goes_whole_and_kept_shadows_are_never_listed() {
        let conn = ledger();
        conn.execute_batch(
            "CREATE VIRTUAL TABLE sessions_fts USING fts5(summary);
             INSERT INTO sessions_fts (summary) VALUES ('old');",
        )
        .unwrap();
        note(&conn, "the daemon binds loopback only");

        let dead = find(&conn).unwrap();
        assert_eq!(
            dead.tables,
            vec![DeadTable {
                name: "sessions_fts".into(),
                rows: Some(1)
            }],
            "neither its shadows nor insights_fts's are listed"
        );
        apply(&conn, &dead).unwrap();
        let left: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'sessions_fts%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0, "shadows went with their owner");
        assert_eq!(matches(&conn, "loopback"), 1);
    }
}
