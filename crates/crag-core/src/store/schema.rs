//! The ledger's shape, owned by the binary that reads it.
//!
//! crag is one product that attaches to a device, so a fresh install must be
//! able to open a path that does not exist yet and have a working ledger a
//! moment later. Nothing else is allowed to be a prerequisite: not a daemon
//! restart, not a migration runner, not a second language's tooling.
//!
//! Every statement in the base batch is `IF NOT EXISTS`, so running it against
//! a ledger that already carries these tables — including one grown far wider
//! by an older engine — changes nothing. SQLite compares by NAME, not by
//! shape: a column this file does not mention is simply not this file's
//! business. That is what makes `ensure` safe to call on every hook event and
//! at the top of every daemon boot, which in turn is what makes "the schema
//! exists" stop being a thing anyone has to remember.
//!
//! A change the batch cannot express — a column added to a table that already
//! exists, a rewrite of rows — is a numbered migration in [`MIGRATIONS`].
//! `PRAGMA user_version` records the last one applied; `ensure` runs every
//! migration above it, each in its own transaction, after the batch.

use anyhow::{Context, Result};
use rusqlite::Connection;

/// Bring a connection's ledger up to the shape crag reads. Idempotent.
pub fn ensure(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    migrate(conn, MIGRATIONS)
}

/// One migration: its version, its name, and what it does.
pub type Migration = (u32, &'static str, fn(&Connection) -> Result<()>);

/// Every migration ever shipped, in order, each applied once above the
/// ledger's recorded version. A number is never reused and an entry is never
/// edited after it ships: a ledger at version N has run exactly entries 1..=N
/// as they were when it ran them.
const MIGRATIONS: &[Migration] = &[
    (1, "sources", sources),
    (2, "holds", holds),
    (3, "embeddings", embeddings),
    (4, "lane_device_index", lane_device_index),
    (5, "trust_from_history", trust_from_history),
    // v6 and v7 (host_scope/witnessed, lane = check x device) go above this line.
    (8, "sightings_errored", sightings_errored),
];

/// How often a hook of each (harness, event) printed `crag: <event> hook
/// failed — <reason>` instead of doing its job: the third counter beside
/// `seen` and `understood` ([`crate::harness`]).
fn sightings_errored(conn: &Connection) -> Result<()> {
    add_column_if_missing(
        conn,
        "harness_sightings",
        "errored",
        "INTEGER NOT NULL DEFAULT 0",
    )
}

/// Every row of `insights` is a source with an origin. A note is a `ledger`
/// source; the rows that stood for instruction files become `repo` sources
/// whose `path` is what their story used to hold.
fn sources(conn: &Connection) -> Result<()> {
    add_column_if_missing(conn, "insights", "origin", "TEXT NOT NULL DEFAULT 'ledger'")?;
    add_column_if_missing(conn, "insights", "path", "TEXT")?;
    conn.execute_batch(
        "UPDATE insights
            SET origin = 'repo', path = REPLACE(content, '\\', '/'), content = '', type = 'file'
          WHERE type = 'instruction_file';
         CREATE INDEX IF NOT EXISTS idx_sources_repo
             ON insights (project, path) WHERE origin = 'repo';",
    )?;
    Ok(())
}

/// What the agent concluded about the claim, beside what it answered: 1 for
/// "what I found satisfies the claim", 0 for "it does not", NULL for an answer
/// that stated no conclusion (every row written before this, and every reading
/// crag took itself).
fn holds(conn: &Connection) -> Result<()> {
    add_column_if_missing(conn, "check_results", "holds", "INTEGER")
}

/// Delivery finds a check's lane on this device by `(check_id, device_id)`;
/// the index makes that a search however many lanes the ledger holds.
fn lane_device_index(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_check_lanes_check_device
             ON check_lanes (check_id, device_id);",
    )?;
    Ok(())
}

/// `checks.trust` recomputed under the one trust rule
/// ([`crate::store::record::raise_trust_if_held`]) from every result already
/// recorded: a live check is `trusted` when any MEASURED result in any of its
/// lanes gives the verdict HOLDS, when it is a prohibition, or when it was
/// already trusted (a corroboration that held, or an acceptance). Every other
/// check — and every value an older engine wrote, `local` among them — is
/// `unproven`. Reported answers raise nothing.
fn trust_from_history(conn: &Connection) -> Result<()> {
    use crate::reply::{Outcome, PreviousResult, State};
    use crate::spec::{Expect, Kind, Spec};
    use crate::store::record::{TRUSTED, UNPROVEN};
    use crate::verdict::{verdict, Verdict};

    conn.execute(
        "UPDATE checks SET trust = ?1 WHERE trust != ?2",
        [UNPROVEN, TRUSTED],
    )?;

    let mut live: std::collections::HashMap<i64, (Kind, Spec)> = Default::default();
    {
        let mut stmt = conn.prepare(
            "SELECT id, kind, spec_json FROM checks
              WHERE retired_at IS NULL AND trust != ?1",
        )?;
        let rows = stmt.query_map([TRUSTED], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (id, kind, spec) = row?;
            if let (Some(kind), Ok(spec)) = (Kind::parse(&kind), Spec::parse(&spec)) {
                live.insert(id, (kind, spec));
            }
        }
    }

    let mut trusted: std::collections::BTreeSet<i64> = live
        .iter()
        .filter(|(_, (_, spec))| spec.expect() == Expect::Absent)
        .map(|(id, _)| *id)
        .collect();
    {
        let mut stmt = conn.prepare(
            "SELECT l.check_id, r.outcome, r.reply, r.state, r.holds
               FROM check_results r JOIN check_lanes l ON l.id = r.check_lane_id
              WHERE r.grade = 'measured'",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<bool>>(4)?,
            ))
        })?;
        for row in rows {
            let (check_id, outcome, reply, state, holds) = row?;
            if trusted.contains(&check_id) {
                continue;
            }
            let (Some((kind, spec)), Some(outcome)) =
                (live.get(&check_id), Outcome::parse(&outcome))
            else {
                continue;
            };
            let reading = PreviousResult {
                outcome,
                reply,
                holds,
            };
            if verdict(*kind, spec, Some(&reading), State::parse(&state)) == Verdict::Holds {
                trusted.insert(check_id);
            }
        }
    }

    let mut raise = conn.prepare("UPDATE checks SET trust = ?1 WHERE id = ?2")?;
    for id in trusted {
        raise.execute(rusqlite::params![TRUSTED, id])?;
    }
    Ok(())
}

/// One vector per ledger source, from one named model, for recall by meaning
/// ([`crate::recall::embed`]). `vector` is `dims` little-endian `f32`s. Rows from a
/// model other than the one a build reads are ignored and embedded again.
fn embeddings(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS source_embeddings (
             source_id INTEGER PRIMARY KEY,
             model     TEXT    NOT NULL,
             dims      INTEGER NOT NULL,
             vector    BLOB    NOT NULL,
             at        TEXT    NOT NULL
         );",
    )?;
    Ok(())
}

/// The schema version this binary brings a ledger to.
pub fn latest() -> u32 {
    MIGRATIONS.last().map_or(0, |m| m.0)
}

/// `PRAGMA user_version`: the last migration applied, 0 for a ledger that has
/// only ever seen the base batch.
pub fn user_version(conn: &Connection) -> Result<u32> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as u32)
}

/// Apply every migration in `migrations` above the ledger's version, each in
/// its own transaction with the version bump inside it, so a migration that
/// fails leaves the ledger exactly at the version before it.
fn migrate(conn: &Connection, migrations: &[Migration]) -> Result<()> {
    let current = user_version(conn)?;
    for (version, name, apply) in migrations {
        if *version <= current {
            continue;
        }
        let tx = conn.unchecked_transaction()?;
        apply(&tx).with_context(|| format!("migration {version} ({name})"))?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(())
}

/// `ALTER TABLE ... ADD COLUMN` only when the column is not there, so a
/// migration that adds one is safe on a ledger an older engine already widened
/// with the same name.
pub fn add_column_if_missing(
    conn: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<()> {
    let present: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
        [table, column],
        |r| r.get(0),
    )?;
    if present == 0 {
        conn.execute_batch(&format!(
            "ALTER TABLE {table} ADD COLUMN {column} {definition}"
        ))?;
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
    trust             TEXT    NOT NULL DEFAULT 'unproven',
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

-- Where an instruction file states a check's claim. A site is anchored to the
-- CONTENT of the section it was extracted from (its hash) and the claim's
-- position among that section's lines, never to an absolute line number:
-- editing one section shifts every line below it without changing what the
-- sections beneath say, and those sites must keep resolving. One check can
-- be stated in several places; it stays live while any of them remains.
CREATE TABLE IF NOT EXISTS check_sites (
    check_id     INTEGER NOT NULL,
    section_hash TEXT    NOT NULL,
    line_offset  INTEGER NOT NULL,
    line_text    TEXT    NOT NULL,
    PRIMARY KEY (check_id, section_hash, line_offset)
);
CREATE INDEX IF NOT EXISTS idx_check_sites_section ON check_sites (section_hash);

-- Which sections of an instruction file have been extracted, by content. A
-- section whose hash is absent here needs extraction.
CREATE TABLE IF NOT EXISTS extractions (
    note_id      INTEGER NOT NULL,
    section_hash TEXT    NOT NULL,
    extracted_at TEXT    NOT NULL,
    PRIMARY KEY (note_id, section_hash)
);

-- What Corroborate found for a check: whether it held at the commit its rule
-- was written in. One row per check, replaced each time it is corroborated.
CREATE TABLE IF NOT EXISTS corroborations (
    check_id   INTEGER PRIMARY KEY,
    outcome    TEXT    NOT NULL,
    commit_sha TEXT,
    found      TEXT,
    at         TEXT    NOT NULL
);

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

-- Every tool call a session made, in order — what a `session` check is
-- answered against at the next session's start. `seq` counts within one
-- session; `subject` is the command, the file path, or the call's compact
-- arguments, scrubbed. Rows older than the retention window are deleted when
-- a new session writes its first call.
CREATE TABLE IF NOT EXISTS tool_calls (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT    NOT NULL,
    project    TEXT,
    seq        INTEGER NOT NULL,
    tool       TEXT    NOT NULL,
    subject    TEXT,
    at         TEXT    NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_tool_calls_project
    ON tool_calls (project, session_id, seq);
CREATE INDEX IF NOT EXISTS idx_tool_calls_session ON tool_calls (session_id, seq);
CREATE INDEX IF NOT EXISTS idx_tool_calls_at ON tool_calls (at);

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
-- `errored` (migration 8) counts the runs that printed a failure line.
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
                "check_sites",
                "checks",
                "corroborations",
                "extractions",
                "git_watermarks",
                "harness_sightings",
                "insights",
                "insights_fts",
                "session_meta",
                "source_embeddings",
                "tool_calls",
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

    /// A ledger as the base batch alone made it, before any migration: what
    /// every installed ledger looked like at version 0.
    fn version_zero_ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        assert_eq!(user_version(&conn).unwrap(), 0);
        conn
    }

    #[test]
    fn a_fresh_file_lands_at_the_latest_version() {
        let conn = Connection::open_in_memory().unwrap();
        ensure(&conn).unwrap();
        assert_eq!(user_version(&conn).unwrap(), latest());
    }

    #[test]
    fn a_version_zero_ledger_is_brought_to_the_latest_version() {
        let conn = version_zero_ledger();
        ensure(&conn).unwrap();
        assert_eq!(user_version(&conn).unwrap(), latest());
        ensure(&conn).unwrap();
        assert_eq!(user_version(&conn).unwrap(), latest(), "twice is a no-op");
    }

    fn add_marker(conn: &Connection) -> Result<()> {
        add_column_if_missing(conn, "insights", "marker", "TEXT")
    }

    fn add_second_marker(conn: &Connection) -> Result<()> {
        add_column_if_missing(conn, "insights", "second_marker", "TEXT")
    }

    fn fails(_: &Connection) -> Result<()> {
        anyhow::bail!("this migration does not apply")
    }

    fn columns(conn: &Connection, table: &str) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT name FROM pragma_table_info(?1)")
            .unwrap();
        stmt.query_map([table], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn only_the_migrations_above_the_recorded_version_run_and_each_is_recorded() {
        let conn = version_zero_ledger();
        let list: &[Migration] = &[(1, "marker", add_marker), (2, "second", add_second_marker)];
        migrate(&conn, list).unwrap();
        assert_eq!(user_version(&conn).unwrap(), 2);
        let cols = columns(&conn, "insights");
        assert!(cols.contains(&"marker".to_string()));
        assert!(cols.contains(&"second_marker".to_string()));

        // Running the same list again applies nothing: the version says so.
        migrate(&conn, list).unwrap();
        assert_eq!(user_version(&conn).unwrap(), 2);
        assert_eq!(columns(&conn, "insights").len(), cols.len());
    }

    #[test]
    fn a_lane_lookup_by_check_and_device_is_a_search_of_its_index() {
        let conn = Connection::open_in_memory().unwrap();
        ensure(&conn).unwrap();
        let plan: Vec<String> = conn
            .prepare(
                "EXPLAIN QUERY PLAN SELECT MIN(id) FROM check_lanes
                  WHERE check_id = 1 AND device_id = 'd'",
            )
            .unwrap()
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            plan.iter()
                .any(|d| d.contains("idx_check_lanes_check_device")),
            "{plan:?}"
        );
    }

    #[test]
    fn a_failing_migration_leaves_the_version_where_it_was() {
        let conn = version_zero_ledger();
        let list: &[Migration] = &[(1, "marker", add_marker), (2, "broken", fails)];
        let err = migrate(&conn, list).unwrap_err().to_string();
        assert!(err.contains("migration 2 (broken)"), "{err}");
        assert_eq!(
            user_version(&conn).unwrap(),
            1,
            "the one that applied is recorded; the one that failed is not"
        );
        assert!(columns(&conn, "insights").contains(&"marker".to_string()));
    }

    /// A version-0 ledger as the old engine left it: one note, one
    /// instruction-file note whose story is its path (a backslash spelling,
    /// as a Windows hook once wrote it), checks on both, and the file's
    /// check with a site, an extraction and a recorded result.
    fn version_zero_corpus() -> Connection {
        let conn = version_zero_ledger();
        conn.execute_batch(
            "INSERT INTO insights (id, project, type, content, status, created_at, updated_at)
             VALUES (1, 'crag', 'decision', 'the daemon binds loopback', 'active', 't', 't'),
                    (2, 'crag', 'instruction_file', 'docs\\AGENTS.md', 'active', 't', 't');
             INSERT INTO checks (id, insight_id, label, asks, proposition_fp, kind, spec_json,
                                 reads_json, created_at, updated_at)
             VALUES (10, 1, 'note check', 'is it loopback', 'fp1', 'file_contains',
                     '{\"path\":\"d.rs\",\"pattern\":\"127\"}', '[]', 't', 't'),
                    (11, 2, 'file check', 'bin exists', 'fp2', 'path',
                     '{\"path\":\"bin/\"}', '[]', 't', 't'),
                    (12, 2, 'retired file check', 'old', 'fp3', 'path',
                     '{\"path\":\"old/\"}', '[]', 't', 't');
             UPDATE checks SET retired_at = 't' WHERE id = 12;
             INSERT INTO check_sites (check_id, section_hash, line_offset, line_text)
             VALUES (11, 'h1', 1, 'the bin dir exists');
             INSERT INTO extractions (note_id, section_hash, extracted_at)
             VALUES (2, 'h1', 't');
             INSERT INTO check_lanes (id, check_id, device_id, binding_desc, created_at)
             VALUES (100, 11, 'dev', 'b', 't');
             INSERT INTO check_results (check_lane_id, seq, outcome, state, grade, ran_at)
             VALUES (100, 1, 'present', 'baseline', 'measured', 't');",
        )
        .unwrap();
        conn
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn migrating_a_version_zero_corpus_turns_file_notes_into_repo_sources_and_orphans_nothing() {
        let conn = version_zero_corpus();
        let before = [
            "SELECT COUNT(*) FROM insights",
            "SELECT COUNT(*) FROM checks",
            "SELECT COUNT(*) FROM check_results",
            "SELECT COUNT(*) FROM check_sites",
            "SELECT COUNT(*) FROM extractions",
        ]
        .map(|q| count(&conn, q));

        ensure(&conn).unwrap();
        assert_eq!(user_version(&conn).unwrap(), latest());

        let after = [
            "SELECT COUNT(*) FROM insights",
            "SELECT COUNT(*) FROM checks",
            "SELECT COUNT(*) FROM check_results",
            "SELECT COUNT(*) FROM check_sites",
            "SELECT COUNT(*) FROM extractions",
        ]
        .map(|q| count(&conn, q));
        assert_eq!(before, after, "rows are moved, never lost or duplicated");
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM insights WHERE type = 'instruction_file'"
            ),
            0
        );

        let (origin, path, content, kind): (String, Option<String>, String, String) = conn
            .query_row(
                "SELECT origin, path, content, type FROM insights WHERE id = 2",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(origin, "repo");
        assert_eq!(
            path.as_deref(),
            Some("docs/AGENTS.md"),
            "slashes normalised"
        );
        assert_eq!(content, "");
        assert_eq!(kind, "file");

        let (origin, path, content): (String, Option<String>, String) = conn
            .query_row(
                "SELECT origin, path, content FROM insights WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(origin, "ledger");
        assert_eq!(path, None);
        assert_eq!(content, "the daemon binds loopback", "a note is untouched");

        // The file's source is found by what it now is, and its checks and
        // everything hanging off them still resolve to it.
        assert_eq!(
            crate::source::find_repo(&conn, "crag", r"docs\AGENTS.md"),
            Some(2)
        );
        for orphans in [
            "SELECT COUNT(*) FROM checks c
              WHERE NOT EXISTS (SELECT 1 FROM insights i WHERE i.id = c.insight_id)",
            "SELECT COUNT(*) FROM check_sites s
              WHERE NOT EXISTS (SELECT 1 FROM checks c WHERE c.id = s.check_id)",
            "SELECT COUNT(*) FROM extractions e
              WHERE NOT EXISTS (SELECT 1 FROM insights i WHERE i.id = e.note_id)",
            "SELECT COUNT(*) FROM check_results r
              WHERE NOT EXISTS (SELECT 1 FROM check_lanes l WHERE l.id = r.check_lane_id)",
            "SELECT COUNT(*) FROM check_lanes l
              WHERE NOT EXISTS (SELECT 1 FROM checks c WHERE c.id = l.check_id)",
        ] {
            assert_eq!(count(&conn, orphans), 0, "{orphans}");
        }
        let store_live = {
            let mut stmt = conn
                .prepare("SELECT id FROM checks WHERE insight_id = 2 AND retired_at IS NULL")
                .unwrap();
            stmt.query_map([], |r| r.get::<_, i64>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        assert_eq!(store_live, vec![11]);

        // The ledger searches as before: the note is found, the file's old
        // story (its path) is not a note any more.
        let hits = crate::recall::recall(&conn, "loopback", Some("crag"), 8).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, 1);
    }

    /// Dry run against a COPY of a real ledger: `CRAG_DRY_RUN_DB` names the
    /// copy (never the live file). Prints the counts before and after, and
    /// asserts nothing was lost.
    #[test]
    #[ignore]
    fn dry_run_migrates_a_copy_of_a_real_ledger() {
        let Ok(path) = std::env::var("CRAG_DRY_RUN_DB") else {
            eprintln!("CRAG_DRY_RUN_DB not set; nothing to dry-run");
            return;
        };
        let conn = Connection::open(&path).unwrap();
        let queries = [
            "SELECT COUNT(*) FROM insights",
            "SELECT COUNT(*) FROM checks",
            "SELECT COUNT(*) FROM check_results",
            "SELECT COUNT(*) FROM check_sites",
            "SELECT COUNT(*) FROM extractions",
            "SELECT COUNT(*) FROM checks WHERE retired_at IS NULL",
            "SELECT COUNT(*) FROM insights WHERE type = 'instruction_file'",
        ];
        let before = queries.map(|q| count(&conn, q));
        let trust_counts = |conn: &Connection| {
            let mut stmt = conn
                .prepare(
                    "SELECT trust, COUNT(*) FROM checks WHERE retired_at IS NULL
                      GROUP BY trust ORDER BY trust",
                )
                .unwrap();
            stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        eprintln!("live checks by trust before: {:?}", trust_counts(&conn));
        eprintln!("user_version before: {}", user_version(&conn).unwrap());
        for (q, n) in queries.iter().zip(before) {
            eprintln!("before  {n:>8}  {q}");
        }
        ensure(&conn).unwrap();
        let after = queries.map(|q| count(&conn, q));
        eprintln!("live checks by trust after:  {:?}", trust_counts(&conn));
        eprintln!("user_version after:  {}", user_version(&conn).unwrap());
        for (q, n) in queries.iter().zip(after) {
            eprintln!("after   {n:>8}  {q}");
        }
        assert_eq!(before[..6], after[..6]);
        assert_eq!(after[6], 0, "no instruction_file rows remain");
        let repo = count(&conn, "SELECT COUNT(*) FROM insights WHERE origin = 'repo'");
        eprintln!("repo sources after: {repo}");
        assert_eq!(repo, before[6]);
        let orphans = count(
            &conn,
            "SELECT COUNT(*) FROM checks c
              WHERE NOT EXISTS (SELECT 1 FROM insights i WHERE i.id = c.insight_id)",
        );
        eprintln!("orphan checks: {orphans}");
        let mut stmt = conn
            .prepare(
                "SELECT i.id, i.project, i.path,
                        (SELECT COUNT(*) FROM checks c WHERE c.insight_id = i.id AND c.retired_at IS NULL)
                   FROM insights i WHERE i.origin = 'repo' ORDER BY i.id",
            )
            .unwrap();
        for row in stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })
            .unwrap()
        {
            let (id, project, path, live) = row.unwrap();
            eprintln!(
                "repo source {id}: {}/{} — {live} live checks",
                project.unwrap_or_default(),
                path.unwrap_or_default()
            );
        }
    }

    #[test]
    fn the_holds_migration_keeps_every_existing_result_and_leaves_it_unstated() {
        let conn = version_zero_corpus();
        conn.execute_batch(
            "INSERT INTO check_results (check_lane_id, seq, outcome, reply, state, grade, ran_at)
             VALUES (100, 2, 'REPLY', 'x', 'same', 'reported', 't2');",
        )
        .unwrap();
        ensure(&conn).unwrap();
        assert!(columns(&conn, "check_results").contains(&"holds".to_string()));
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM check_results"), 2);
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM check_results WHERE holds IS NULL"
            ),
            2,
            "an answer given before the column existed stated no conclusion"
        );
        // A second ensure is a no-op and keeps the column once.
        ensure(&conn).unwrap();
        assert_eq!(
            columns(&conn, "check_results")
                .iter()
                .filter(|c| *c == "holds")
                .count(),
            1
        );
    }

    /// A ledger at version 4 whose checks carry the trust an older engine
    /// wrote, each with the history the trust migration reads.
    fn version_four_with_history() -> Connection {
        let conn = version_zero_ledger();
        migrate(&conn, &MIGRATIONS[..4]).unwrap();
        assert_eq!(user_version(&conn).unwrap(), 4);
        conn.execute_batch(
            r#"INSERT INTO insights (id, project, type, content, status, created_at, updated_at)
             VALUES (1, 'crag', 'decision', 'a note', 'active', 't', 't');
             INSERT INTO checks (id, insight_id, label, asks, proposition_fp, kind, spec_json,
                                 reads_json, trust, retired_at, created_at, updated_at)
             VALUES
               (1, 1, 'held then gone', 'a', 'f1', 'file_contains',
                '{"path":"a.rs","pattern":"x"}', '[]', 'local', NULL, 't', 't'),
               (2, 1, 'never held', 'b', 'f2', 'path',
                '{"path":"b/"}', '[]', 'local', NULL, 't', 't'),
               (3, 1, 'reported only', 'c', 'f3', 'judged',
                '{}', '["src/"]', 'local', NULL, 't', 't'),
               (4, 1, 'prohibition never read', 'd', 'f4', 'path',
                '{"path":"pages/api/","expect":"absent"}', '[]', 'local', NULL, 't', 't'),
               (5, 1, 'corroborated, no results', 'e', 'f5', 'path',
                '{"path":"e/"}', '[]', 'trusted', NULL, 't', 't'),
               (6, 1, 'retired, held once', 'f', 'f6', 'path',
                '{"path":"f/"}', '[]', 'local', 't', 't', 't'),
               (7, 1, 'held on a second lane', 'g', 'f7', 'path',
                '{"path":"g/"}', '[]', 'local', NULL, 't', 't');
             INSERT INTO check_lanes (id, check_id, device_id, binding_desc, created_at)
             VALUES (11, 1, 'dev', 'b', 't'), (12, 2, 'dev', 'b', 't'),
                    (13, 3, 'dev', 'b', 't'), (16, 6, 'dev', 'b', 't'),
                    (17, 7, 'dev', 'b', 't'), (27, 7, 'other', 'b', 't');
             INSERT INTO check_results (check_lane_id, seq, outcome, reply, state, grade, holds, ran_at)
             VALUES (11, 1, 'REPLY', 'x here', 'first_look', 'measured', NULL, 't1'),
                    (11, 2, 'ABSENT', NULL, 'gone', 'measured', NULL, 't2'),
                    (12, 1, 'ABSENT', NULL, 'gone', 'measured', NULL, 't1'),
                    (13, 1, 'REPLY', 'yes', 'first_look', 'reported', 1, 't1'),
                    (16, 1, 'REPLY', 'directory', 'first_look', 'measured', NULL, 't1'),
                    (17, 1, 'ABSENT', NULL, 'gone', 'measured', NULL, 't1'),
                    (27, 1, 'REPLY', 'directory', 'first_look', 'measured', NULL, 't1');"#,
        )
        .unwrap();
        conn
    }

    fn trust(conn: &Connection, id: i64) -> String {
        conn.query_row("SELECT trust FROM checks WHERE id = ?1", [id], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn the_trust_migration_trusts_what_a_measured_reading_ever_saw_hold() {
        let conn = version_four_with_history();
        let results = count(&conn, "SELECT COUNT(*) FROM check_results");
        ensure(&conn).unwrap();
        assert_eq!(user_version(&conn).unwrap(), latest());

        assert_eq!(trust(&conn, 1), "trusted", "held once, gone since");
        assert_eq!(trust(&conn, 2), "unproven", "never held");
        assert_eq!(
            trust(&conn, 3),
            "unproven",
            "a reported answer raises nothing"
        );
        assert_eq!(
            trust(&conn, 4),
            "trusted",
            "a prohibition is trusted at birth"
        );
        assert_eq!(trust(&conn, 5), "trusted", "trust already granted stays");
        assert_eq!(
            trust(&conn, 6),
            "unproven",
            "a retired check is only renamed"
        );
        assert_eq!(trust(&conn, 7), "trusted", "a hold in any lane counts");
        assert_eq!(
            count(&conn, "SELECT COUNT(*) FROM checks WHERE trust = 'local'"),
            0
        );
        assert_eq!(
            count(&conn, "SELECT COUNT(*) FROM check_results"),
            results,
            "results are read, never written"
        );
    }

    #[test]
    fn adding_a_column_an_older_engine_already_has_changes_nothing() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t (id INTEGER, embedding BLOB)")
            .unwrap();
        add_column_if_missing(&conn, "t", "embedding", "BLOB").unwrap();
        add_column_if_missing(&conn, "t", "embedding", "BLOB").unwrap();
        assert_eq!(columns(&conn, "t"), vec!["id", "embedding"]);
        add_column_if_missing(&conn, "t", "origin", "TEXT NOT NULL DEFAULT 'ledger'").unwrap();
        assert_eq!(columns(&conn, "t"), vec!["id", "embedding", "origin"]);
    }
}
