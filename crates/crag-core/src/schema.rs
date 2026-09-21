//! The ledger's shape, owned by the binary that reads it.
//!
//! crag is one product that attaches to a device, so a fresh install must be
//! able to open a path that does not exist yet and have a working ledger a
//! moment later. Nothing else is allowed to be a prerequisite: not a daemon
//! restart, not a migration runner, not a second language's tooling.
//!
//! Every statement here is `IF NOT EXISTS`, so running it against a ledger that
//! already carries these tables — including one grown far wider by an older
//! engine — changes nothing. SQLite compares by NAME, not by shape: a column
//! this file does not mention is simply not this file's business. That is what
//! makes `ensure` safe to call on every hook event and at the top of every
//! daemon boot, which in turn is what makes "the schema exists" stop being a
//! thing anyone has to remember.

use anyhow::Result;
use rusqlite::Connection;

/// Bring a connection's ledger up to the shape crag reads. Idempotent.
pub fn ensure(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    add_column_if_missing(conn, "checks", "site_line", "INTEGER")?;
    Ok(())
}

/// `CREATE TABLE IF NOT EXISTS` only ever runs the CREATE — a ledger that
/// already has `checks` from before a new column existed gets nothing from
/// the statement above, forever. A column added to a live table needs its
/// own step, run every time `ensure` is, checked first so it costs one
/// `PRAGMA` read on the overwhelmingly common case where it already ran.
fn add_column_if_missing(conn: &Connection, table: &str, column: &str, decl: &str) -> Result<()> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let exists = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(std::result::Result::ok)
        .any(|c| c == column);
    if !exists {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"),
            [],
        )?;
    }
    Ok(())
}

/// True when this ledger already carries the notes table — i.e. it is an
/// existing corpus rather than an empty file crag is about to create.
///
/// The distinction matters exactly once, at `init`: a caller deserves to be
/// told whether it just adopted a ledger or started one.
pub fn is_established(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'insights'",
        [],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .unwrap_or(false)
}

/// The tables crag reads and writes, and only those.
///
/// Column sets are the ones crag actually names in SQL. An older engine's
/// ledger has many more on `insights`; those columns keep working and crag
/// keeps ignoring them, because a superset is still a match.
const SCHEMA: &str = r#"
-- Notes. `content` is the story; `context` exists because the FTS triggers
-- below index it, and a trigger that references a missing column is a
-- syntax error at write time rather than at create time.
CREATE TABLE IF NOT EXISTS insights (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    project       TEXT,
    type          TEXT    NOT NULL DEFAULT 'decision',
    content       TEXT    NOT NULL,
    context       TEXT,
    tags          TEXT,
    status        TEXT    DEFAULT 'active',
    source_file   TEXT,
    supersedes    INTEGER,
    superseded_by INTEGER,
    superseded_at TEXT,
    created_at    TEXT,
    updated_at    TEXT
);
CREATE INDEX IF NOT EXISTS idx_insights_project ON insights (project);
CREATE INDEX IF NOT EXISTS idx_insights_not_superseded
    ON insights (id) WHERE superseded_by IS NULL;

-- Search. `content=` makes this an external-content index: the text lives in
-- `insights` and the triggers keep the index in step, which is why recall can
-- rank without the ledger storing every note twice.
CREATE VIRTUAL TABLE IF NOT EXISTS insights_fts USING fts5(
    content, tags, context, type,
    content='insights',
    content_rowid='id'
);
CREATE TRIGGER IF NOT EXISTS insights_ai AFTER INSERT ON insights BEGIN
  INSERT INTO insights_fts(rowid, content, tags, context, type)
    VALUES (new.id, new.content, COALESCE(new.tags,''), COALESCE(new.context,''), new.type);
END;
CREATE TRIGGER IF NOT EXISTS insights_au AFTER UPDATE ON insights BEGIN
  INSERT INTO insights_fts(insights_fts, rowid, content, tags, context, type)
    VALUES ('delete', old.id, old.content, COALESCE(old.tags,''), COALESCE(old.context,''), old.type);
  INSERT INTO insights_fts(rowid, content, tags, context, type)
    VALUES (new.id, new.content, COALESCE(new.tags,''), COALESCE(new.context,''), new.type);
END;
CREATE TRIGGER IF NOT EXISTS insights_ad AFTER DELETE ON insights BEGIN
  INSERT INTO insights_fts(insights_fts, rowid, content, tags, context, type)
    VALUES ('delete', old.id, old.content, COALESCE(old.tags,''), COALESCE(old.context,''), old.type);
END;

-- Questions. `proposition_fp` is what the question ASKS, `substrate_fp` is
-- what it reads; the two are indexed separately because the change feed
-- selects on the second and duplicate-detection on the first.
CREATE TABLE IF NOT EXISTS checks (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    insight_id        INTEGER NOT NULL,
    label             TEXT    NOT NULL,
    asks              TEXT    NOT NULL,
    proposition_fp    TEXT    NOT NULL,
    kind              TEXT    NOT NULL,
    spec_json         TEXT    NOT NULL,
    reads_json        TEXT    NOT NULL,
    substrate_fp      TEXT,
    host_scope        TEXT    NOT NULL DEFAULT 'portable',
    authored_by       TEXT    NOT NULL DEFAULT 'agent',
    trust             TEXT    NOT NULL DEFAULT 'local',
    -- Where this check last read its claim, for display only. THE-LOOP
    -- treats `site` as a pointer re-resolved on every extraction, never as
    -- identity — this column is exactly that: overwritten every time
    -- `propose` reconciles the check, absent for one nothing has proposed
    -- yet, and never consulted to decide whether two checks are the same.
    site_line         INTEGER,
    replaces_check_id INTEGER,
    retired_at        TEXT,
    created_at        TEXT    NOT NULL,
    updated_at        TEXT    NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_checks_insight ON checks (insight_id);
CREATE INDEX IF NOT EXISTS idx_checks_substrate
    ON checks (substrate_fp) WHERE substrate_fp IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_checks_proposition ON checks (proposition_fp);
CREATE INDEX IF NOT EXISTS idx_checks_live
    ON checks (insight_id) WHERE retired_at IS NULL;

-- One question, asked from one place. The UNIQUE is the whole mechanism: a
-- lane is minted once for a binding and FOUND every time after, which is what
-- keeps two checkouts of the same repository from diverging into two histories.
CREATE TABLE IF NOT EXISTS check_lanes (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    check_id     INTEGER NOT NULL,
    device_id    TEXT    NOT NULL,
    binding_desc TEXT,
    created_at   TEXT    NOT NULL,
    UNIQUE(check_id, device_id, binding_desc)
);
CREATE INDEX IF NOT EXISTS idx_check_lanes_check ON check_lanes (check_id);

-- What came back, every time. Append-only: nothing here is ever updated to a
-- newer truth, because the diff between consecutive rows IS the signal.
CREATE TABLE IF NOT EXISTS check_results (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    check_lane_id   INTEGER NOT NULL,
    seq             INTEGER NOT NULL,
    outcome         TEXT    NOT NULL,
    reply           TEXT,
    state           TEXT    NOT NULL,
    grade           TEXT    NOT NULL,
    receipt_json    TEXT,
    world_commit    TEXT,
    world_dirty     INTEGER,
    session_id      TEXT,
    harness         TEXT,
    answering_model TEXT,
    ran_at          TEXT    NOT NULL,
    duration_ms     INTEGER,
    delivered_at    TEXT,
    locations_json  TEXT,
    UNIQUE(check_lane_id, seq)
);
CREATE INDEX IF NOT EXISTS idx_check_results_lane
    ON check_results (check_lane_id, seq DESC);
CREATE INDEX IF NOT EXISTS idx_check_results_ran_at ON check_results (ran_at);
CREATE INDEX IF NOT EXISTS idx_check_results_undelivered
    ON check_results (ran_at) WHERE delivered_at IS NULL;

-- Where one checkout last looked. Keyed by lane, not by path, because the
-- same directory on two machines is two vantages onto one repository.
CREATE TABLE IF NOT EXISTS git_watermarks (
    lane_id    TEXT PRIMARY KEY,
    repo_path  TEXT,
    commit_sha TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- Sessions, as observed. `cwd` is how a project slug gets a directory on THIS
-- device without anyone configuring one.
CREATE TABLE IF NOT EXISTS session_meta (
    session_uuid TEXT PRIMARY KEY,
    project      TEXT NOT NULL,
    cwd          TEXT,
    started_at   TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    source       TEXT NOT NULL DEFAULT 'unknown'
);
CREATE INDEX IF NOT EXISTS idx_session_meta_project ON session_meta (project);
CREATE INDEX IF NOT EXISTS idx_session_meta_last_seen
    ON session_meta (last_seen_at DESC);

-- What this session actually put its hands on. Paths are repo-relative and
-- forward-slash so an intersection with a substrate fingerprint is an exact
-- match rather than a guess.
CREATE TABLE IF NOT EXISTS working_set (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    project    TEXT,
    path       TEXT NOT NULL,
    tool       TEXT NOT NULL,
    touched_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_working_set_session
    ON working_set (session_id, touched_at);
CREATE INDEX IF NOT EXISTS idx_working_set_path ON working_set (project, path);

-- Which harness actually spoke, and whether crag understood it.
--
-- One row per (harness, event) forever — a tally, not a log, so it costs a
-- bounded handful of rows no matter how many sessions run. This is not
-- watching the world; it is crag watching its own attachment.
--
-- `understood` is the column that earns the table. A harness update that
-- renames an event drops `seen` to zero, and a harness update that MOVES a
-- payload field leaves `seen` climbing while `understood` stays put. Those are
-- different failures with different fixes, and neither is visible from a
-- config file, which still holds a perfectly valid-looking entry in both cases.
CREATE TABLE IF NOT EXISTS harness_sightings (
    harness       TEXT NOT NULL,
    event         TEXT NOT NULL,
    seen          INTEGER NOT NULL DEFAULT 0,
    understood    INTEGER NOT NULL DEFAULT 0,
    first_seen_at TEXT NOT NULL,
    last_seen_at  TEXT NOT NULL,
    last_cwd      TEXT,
    last_session  TEXT,
    PRIMARY KEY (harness, event)
);
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn tables(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
            .unwrap();
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
        rows.map(std::result::Result::unwrap)
            .filter(|n| !n.starts_with("sqlite_") && !n.starts_with("insights_fts_"))
            .collect()
    }

    #[test]
    fn a_fresh_file_becomes_a_working_ledger() {
        let conn = Connection::open_in_memory().unwrap();
        ensure(&conn).unwrap();
        assert_eq!(
            tables(&conn),
            vec![
                "check_lanes",
                "check_results",
                "checks",
                "git_watermarks",
                "harness_sightings",
                "insights",
                "insights_fts",
                "session_meta",
                "working_set",
            ]
        );
    }

    #[test]
    fn ensuring_twice_changes_nothing() {
        let conn = Connection::open_in_memory().unwrap();
        ensure(&conn).unwrap();
        let before = tables(&conn);
        ensure(&conn).unwrap();
        ensure(&conn).unwrap();
        assert_eq!(tables(&conn), before);
    }

    #[test]
    fn a_wider_existing_insights_table_is_left_exactly_as_it_was() {
        // An older engine's ledger carries dozens of columns crag never names.
        // `IF NOT EXISTS` must adopt it untouched — not widen it, not narrow
        // it, and above all not fail and take the whole batch down with it.
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE insights (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, project TEXT, type TEXT NOT NULL,
                 content TEXT NOT NULL, context TEXT, tags TEXT, status TEXT,
                 superseded_by INTEGER, embedding BLOB, volatility_class TEXT,
                 sync_content_hash TEXT);",
        )
        .unwrap();
        ensure(&conn).unwrap();
        let sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name = 'insights'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(sql.contains("embedding BLOB"), "adopted, not replaced");
        assert!(sql.contains("sync_content_hash"));
    }

    #[test]
    fn a_checks_table_from_before_site_line_gets_it_added() {
        // The exact shape `CREATE TABLE IF NOT EXISTS` cannot help: a real
        // ledger that already has `checks` gets NOTHING from a new column
        // named in that statement, forever, because the CREATE never runs
        // again. This is the live case the migration step exists for.
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE checks (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, insight_id INTEGER NOT NULL,
                 label TEXT NOT NULL, asks TEXT NOT NULL, proposition_fp TEXT NOT NULL,
                 kind TEXT NOT NULL, spec_json TEXT NOT NULL, reads_json TEXT NOT NULL,
                 substrate_fp TEXT, host_scope TEXT NOT NULL DEFAULT 'portable',
                 authored_by TEXT NOT NULL DEFAULT 'agent', trust TEXT NOT NULL DEFAULT 'local',
                 replaces_check_id INTEGER, retired_at TEXT,
                 created_at TEXT NOT NULL, updated_at TEXT NOT NULL);",
        )
        .unwrap();
        ensure(&conn).unwrap();
        conn.execute("UPDATE checks SET site_line = 42 WHERE id = 0", [])
            .expect("site_line exists and accepts a value after ensure() runs");
    }

    #[test]
    fn running_the_migration_twice_is_a_no_op_not_a_duplicate_column_error() {
        let conn = Connection::open_in_memory().unwrap();
        ensure(&conn).unwrap();
        ensure(&conn).unwrap();
    }

    #[test]
    fn a_note_written_into_a_fresh_ledger_is_findable() {
        // The end-to-end proof that the triggers and the external-content
        // index were created in the right order: search works on a file that
        // did not exist a moment ago.
        let conn = Connection::open_in_memory().unwrap();
        ensure(&conn).unwrap();
        conn.execute(
            "INSERT INTO insights (project, type, content, status, created_at, updated_at)
             VALUES ('p', 'decision', 'the daemon binds loopback only', 'active', 'now', 'now')",
            [],
        )
        .unwrap();
        let found: i64 = conn
            .query_row(
                "SELECT i.id FROM insights_fts f JOIN insights i ON i.id = f.rowid
                  WHERE insights_fts MATCH 'loopback'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(found, 1);
    }

    #[test]
    fn an_empty_file_is_not_an_established_corpus() {
        let conn = Connection::open_in_memory().unwrap();
        assert!(!is_established(&conn));
        ensure(&conn).unwrap();
        assert!(is_established(&conn));
    }
}
