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

use crate::reply::{derive_state, Outcome, PreviousResult};
use crate::spec::Kind;
use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use std::collections::{BTreeMap, BTreeSet};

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
    (
        6,
        "drop_host_scope_and_witnessed",
        drop_host_scope_and_witnessed,
    ),
    (7, "lane_is_check_x_device", lane_is_check_x_device),
    (8, "sightings_errored", sightings_errored),
    (9, "vocabulary", vocabulary),
    (10, "line_reasons", line_reasons),
    // 11 is reserved for a concurrent change; 12 lands first and keeps its number.
    (12, "one_judged_kind", one_judged_kind),
    (13, "sweep_shown", sweep_shown),
    (
        14,
        "conversations_and_subjectless",
        conversations_and_subjectless,
    ),
    // 15 is reserved for a concurrent change; 16 keeps its number.
    (16, "no_acceptance", no_acceptance),
    (17, "statements", statements),
    (
        18,
        "whereabouts_and_post_tool_shown",
        whereabouts_and_post_tool_shown,
    ),
    (19, "retired_reason", retired_reason),
    (20, "sessions_answered", sessions_answered),
    (21, "sightings_elapsed", sightings_elapsed),
    (22, "answer_reads_fp", answer_reads_fp),
    (23, "session_delivered", session_delivered),
    (24, "fact_deliveries", fact_deliveries),
    (25, "tool_call_outcome", tool_call_outcome),
    (26, "reading_stamp", reading_stamp),
    (27, "ground_note_checks", ground_note_checks),
    (28, "one_delivery_log", one_delivery_log),
    (29, "fact_cache", fact_cache),
    (30, "coverage_by_names", coverage_by_names),
    (31, "typed_statement_text", typed_statement_text),
    (32, "statement_identity", statement_identity),
    (33, "gaps_name_only_names", coverage_by_names),
    (34, "observations", observations),
    (35, "evidence", evidence),
    (36, "notes_shown", notes_shown),
    (37, "observations_by_time", observations_by_time),
    (38, "note_names", note_names),
    (39, "note_refs", note_refs),
    (40, "notes_shown_in", notes_shown_in),
    (41, "citation_edges", citation_edges),
    (42, "rebuild_edges", rebuild_edges),
    (43, "save_attempts", save_attempts),
    (
        44,
        "checks_stay_with_their_note",
        checks_stay_with_their_note,
    ),
    (45, "nothing_read_from_words", nothing_read_from_words),
    (46, "notes_carry_no_checks", notes_carry_no_checks),
    (47, "edges_are_records", edges_are_records),
    (48, "open_pairs", open_pairs),
];

/// Notes found close by meaning at save with no relation declared: shown
/// together at read time until an agent declares one ([`crate::later::close`]).
fn open_pairs(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS note_near (
             note_id INTEGER NOT NULL,
             near_id INTEGER NOT NULL,
             similarity REAL NOT NULL,
             PRIMARY KEY (note_id, near_id)
         );
         CREATE INDEX IF NOT EXISTS idx_note_near_near ON note_near (near_id, note_id);",
    )?;
    Ok(())
}

/// An edge declared at save carries when it was declared, so it is told
/// apart from one derived from a note's text and is never derived away.
fn edges_are_records(conn: &Connection) -> Result<()> {
    if has_table(conn, "note_refs")? && !has_column(conn, "note_refs", "declared_at")? {
        conn.execute_batch("ALTER TABLE note_refs ADD COLUMN declared_at TEXT;")?;
    }
    Ok(())
}

/// The observation stream ([`crate::observe`]): every prompt and tool result,
/// keyed by the folder it was seen from and never pruned, with a full-text
/// index over its subject and text.
fn observations(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS observations (
             id         INTEGER PRIMARY KEY AUTOINCREMENT,
             seen_at    TEXT    NOT NULL,
             folder     TEXT    NOT NULL,
             project    TEXT,
             harness    TEXT,
             session_id TEXT,
             seen       TEXT    NOT NULL,
             tool       TEXT,
             subject    TEXT,
             text       TEXT    NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_observations_folder ON observations (folder, id);
         CREATE INDEX IF NOT EXISTS idx_observations_project ON observations (project, id);
         CREATE INDEX IF NOT EXISTS idx_observations_session ON observations (session_id, id);
         CREATE VIRTUAL TABLE IF NOT EXISTS observations_fts
             USING fts5(subject, text, content='observations', content_rowid='id');",
    )?;
    Ok(())
}

/// The specific names each note states ([`crate::later`]), indexed both ways,
/// and every existing note's names recorded.
fn note_names(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS note_names (
             note_id INTEGER NOT NULL,
             name    TEXT    NOT NULL,
             PRIMARY KEY (note_id, name)
         );
         CREATE INDEX IF NOT EXISTS idx_note_names_name ON note_names (name, note_id);",
    )?;
    // The names were once indexed here to relate notes by shared words;
    // crag no longer reads them, and migration 45 drops the table.
    Ok(())
}

/// The edges each note's refs line declares ([`crate::refs`]): which
/// earlier note it supersedes, builds on or points to, indexed both ways.
fn note_refs(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS note_refs (
             note_id  INTEGER NOT NULL,
             ref_id   INTEGER NOT NULL,
             relation TEXT    NOT NULL,
             declared_at TEXT,
             PRIMARY KEY (note_id, ref_id)
         );
         CREATE INDEX IF NOT EXISTS idx_note_refs_ref ON note_refs (ref_id, note_id);",
    )?;
    Ok(())
}

/// Every `#id` a note saved before refs lines names, recorded as a `cites`
/// edge ([`crate::later::backfill_citations`]), so a later note is found by
/// its edges alone.
fn citation_edges(conn: &Connection) -> Result<()> {
    // Once read `#id`s out of prose; now only what is declared (45 again).
    crate::later::rebuild_edges(conn)?;
    Ok(())
}

/// Every edge recorded again from what each note says: its refs line, or
/// for a note saved before refs lines its citations. A ledger that ran 41
/// under an early build skipped every refs line and read ids in code spans
/// as citations; each edge is derivable from its note, so none is lost.
fn rebuild_edges(conn: &Connection) -> Result<()> {
    crate::later::rebuild_edges(conn)?;
    Ok(())
}

/// A note carries no checks: what crag says of it comes from its declared
/// links and files ([`crate::files`]). Every live check on a note, each a
/// pattern an agent once chose to grep for, is retired, its readings kept as
/// history. Checks on instruction files stay: those are read line by line
/// and gate CI.
fn notes_carry_no_checks(conn: &Connection) -> Result<()> {
    if !has_column(conn, "checks", "retired_reason")? || !has_column(conn, "insights", "origin")? {
        return Ok(());
    }
    conn.execute(
        "UPDATE checks SET retired_at = ?1, updated_at = ?1, retired_reason = ?2
          WHERE retired_at IS NULL
            AND insight_id IN (SELECT id FROM insights WHERE origin = 'ledger')",
        params![
            crate::store::record::utcnow_iso(),
            "a note carries no checks: its declared files say what changed"
        ],
    )?;
    Ok(())
}

/// crag infers nothing from the words of a note. Gone: the names indexed to
/// relate notes by shared words (`note_names`), the links from a note's
/// words to observations (`evidence`), every edge read out of prose (the
/// edges are recorded again from refs lines and recorded replacements
/// only), and every check derived by matching a note's words against files
/// read lately (retired, history kept). Added: `note_files`, the files a
/// refs line declares, each with its bytes' hash and the commit at save, so
/// what changed since is computed from git at delivery ([`crate::files`]).
fn nothing_read_from_words(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "DROP TABLE IF EXISTS note_names;
         DROP TABLE IF EXISTS evidence;
         CREATE TABLE IF NOT EXISTS note_files (
             note_id  INTEGER NOT NULL,
             path     TEXT    NOT NULL,
             repo     TEXT,
             rel      TEXT,
             sha256   TEXT,
             commit_at TEXT,
             PRIMARY KEY (note_id, path)
         );
         CREATE INDEX IF NOT EXISTS idx_note_files_path ON note_files (path, note_id);",
    )?;
    if has_table(conn, "note_refs")? && has_column(conn, "insights", "origin")? {
        crate::later::rebuild_edges(conn)?;
    }
    if has_column(conn, "checks", "authored_by")? && has_column(conn, "checks", "retired_reason")? {
        conn.execute(
            "UPDATE checks SET retired_at = ?1, updated_at = ?1, retired_reason = ?2
              WHERE authored_by = 'derived' AND retired_at IS NULL",
            params![
                crate::store::record::utcnow_iso(),
                "derived by matching the note's words to files read; crag no longer guesses"
            ],
        )?;
    }
    Ok(())
}

/// Every check a superseding note inherited goes back to the note it was
/// written for, retired with it ([`crate::source::supersede`] no longer
/// moves them). A check older than the note it sits on came from the chain
/// of notes that note replaced: the oldest replaced note in that chain
/// created after the check, else the newest one, is where it is returned.
/// Its readings stay where they are, under the check.
fn checks_stay_with_their_note(conn: &Connection) -> Result<()> {
    // A ledger from before notes were dated has no chain to walk.
    if !has_column(conn, "insights", "created_at")? || !has_column(conn, "insights", "origin")? {
        return Ok(());
    }
    let moved: Vec<(i64, i64, String)> = {
        let mut stmt = conn.prepare(
            "SELECT c.id, c.insight_id, c.created_at FROM checks c
               JOIN insights i ON i.id = c.insight_id
              WHERE c.retired_at IS NULL AND i.origin = 'ledger'
                AND i.created_at IS NOT NULL AND c.created_at < i.created_at",
        )?;
        let r = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        r.collect::<rusqlite::Result<_>>()?
    };
    let now = crate::store::record::utcnow_iso();
    for (check, holder, born) in moved {
        // Walk back the replaced chain: holder -> what it superseded -> ...
        let mut owner = holder;
        let mut at = holder;
        for _ in 0..64 {
            let prev: Option<(i64, Option<String>)> = conn
                .query_row(
                    "SELECT id, created_at FROM insights WHERE superseded_by = ?1
                      ORDER BY id DESC LIMIT 1",
                    [at],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok();
            let Some((prev, created)) = prev else { break };
            owner = prev;
            at = prev;
            if created.as_deref().is_some_and(|c| c <= born.as_str()) {
                break;
            }
        }
        let reason = if owner == holder {
            "carried onto a note it was not written for".to_string()
        } else {
            crate::source::replaced_reason(holder)
        };
        conn.execute(
            "UPDATE checks SET insight_id = ?1, retired_at = ?2, updated_at = ?2,
                               retired_reason = ?3
              WHERE id = ?4",
            params![owner, now, reason, check],
        )?;
    }
    Ok(())
}

/// Every attempt to save a new note and how its refs line fared
/// ([`crate::refs::log_attempt`]): what measures whether agents state the
/// relations they were shown, refusals included, which leave no note.
fn save_attempts(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS save_attempts (
             id           INTEGER PRIMARY KEY AUTOINCREMENT,
             at           TEXT    NOT NULL,
             folder       TEXT,
             harness      TEXT,
             outcome      TEXT    NOT NULL,
             note_id      INTEGER,
             refs         INTEGER NOT NULL DEFAULT 0,
             unshown      INTEGER NOT NULL DEFAULT 0,
             unreferenced INTEGER NOT NULL DEFAULT 0
         );",
    )?;
    Ok(())
}

/// Which notes were put in front of an agent from each folder, and when:
/// by the prompt block, a recall or a note opened whole. A saved note's refs
/// are checked against it ([`crate::refs::shown_in`]). Keyed by folder, not
/// session: the MCP bridge a save arrives through names no session.
fn notes_shown_in(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS notes_shown_in (
             folder   TEXT    NOT NULL,
             note_id  INTEGER NOT NULL,
             shown_at TEXT    NOT NULL,
             PRIMARY KEY (folder, note_id)
         );
         CREATE INDEX IF NOT EXISTS idx_notes_shown_in_at ON notes_shown_in (folder, shown_at);",
    )?;
    Ok(())
}

/// Evidence is looked for in a window of days before a save: an index on
/// when each observation was seen keeps that a range, not a scan of
/// everything ever seen.
fn observations_by_time(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_observations_seen_at ON observations (seen_at, tool);",
    )?;
    Ok(())
}

/// Which notes a prompt already put in front of a session, so the next
/// prompt does not say them again.
fn notes_shown(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS notes_shown (
             session_id TEXT    NOT NULL,
             note_id    INTEGER NOT NULL,
             shown_at   TEXT    NOT NULL,
             PRIMARY KEY (session_id, note_id)
         );",
    )?;
    Ok(())
}

/// Which observation showed each name a note states ([`crate::observe::link_evidence`]).
fn evidence(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS evidence (
             note_id        INTEGER NOT NULL,
             name           TEXT    NOT NULL,
             observation_id INTEGER NOT NULL,
             PRIMARY KEY (note_id, name)
         );
         CREATE INDEX IF NOT EXISTS idx_evidence_observation ON evidence (observation_id);",
    )?;
    Ok(())
}

/// A section is identified by the statements it splits into, not by its
/// bytes alone, so an answer's statement index can never come to name
/// another statement when splitting improves. Each extraction keeps the
/// hash of its text beside it, and every answer held under an identity
/// taken before is moved onto the statements its text splits into now
/// ([`crate::instruction::site::carry`]): a section every statement of
/// which gets an answer stays extracted; any other is asked again.
fn statement_identity(conn: &Connection) -> Result<()> {
    add_column_if_missing(conn, "extractions", "content_hash", "TEXT")?;
    carry_answers(conn)?;
    Ok(())
}

/// Carry every answer held under a section identity that no longer exists
/// onto the statements its text splits into now
/// ([`crate::instruction::site::carry`]), each source read as it stands on
/// this device. Run at every daemon start: a build that splits text
/// differently leaves old identities behind, and they are carried before
/// anything is listed or delivered. A ledger with nothing to carry costs one
/// split per answered source.
pub fn carry_answers(conn: &Connection) -> Result<crate::instruction::site::Carried> {
    let roots = crate::store::DeviceRoots::load(roots_file(conn).as_deref());
    crate::instruction::site::carry_all(conn, &|id| current_text(conn, &roots, id))
}

/// A typed statement keeps its text beside its type, so what a decision
/// names can be read without splitting its note again. Filled for every
/// stored type from its note's current story.
fn typed_statement_text(conn: &Connection) -> Result<()> {
    add_column_if_missing(conn, "statement_reasons", "statement_text", "TEXT")?;
    let rows: Vec<(i64, String)> = conn
        .prepare(
            "SELECT DISTINCT r.source_id, i.content FROM statement_reasons r
               JOIN insights i ON i.id = r.source_id WHERE i.origin = 'ledger'",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (source, text) in rows {
        for section in crate::instruction::section::split(&text) {
            for st in &section.statements {
                conn.execute(
                    "UPDATE statement_reasons SET statement_text = ?1
                      WHERE source_id = ?2 AND section_hash = ?3 AND statement_index = ?4",
                    params![st.text, source, section.hash, st.index as i64],
                )?;
            }
        }
    }
    Ok(())
}

/// What each placed statement's checks cover is worked out again, now that
/// only an unread name is a gap ([`crate::ground::Coverage::gap`]): prose
/// around a name never made a statement partly covered.
fn coverage_by_names(conn: &Connection) -> Result<()> {
    let placed: Vec<(String, i64)> = conn
        .prepare(
            "SELECT DISTINCT section_hash, statement_index FROM check_sites
              WHERE statement_index IS NOT NULL",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (hash, index) in placed {
        crate::instruction::site::cover(conn, &hash, index as usize)?;
    }
    Ok(())
}

/// Each live check's current fact, kept beside a signature of everything it
/// is worked out from (its latest reading, its trust and update time, the
/// statement it is placed on). A reader works out again only the checks whose
/// signature moved ([`crate::store::acted::facts_now`]), so what asks for
/// action is found without working out every check again.
fn fact_cache(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS fact_cache (
             check_id  INTEGER PRIMARY KEY,
             sig       TEXT    NOT NULL,
             fact      TEXT    NOT NULL,
             claim     TEXT    NOT NULL
         );",
    )?;
    Ok(())
}

/// One log of what reached a session: `fact_deliveries`, every fact through
/// every surface. `session_delivered` (what the prompt block showed, with its
/// fact) and `post_tool_shown` (which checks a post-tool line named) said the
/// same thing twice more; their rows move into the log and they are dropped.
fn one_delivery_log(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_fact_deliveries_session
             ON fact_deliveries (session_id, check_id, surface);",
    )?;
    if has_table(conn, "session_delivered")? {
        conn.execute_batch(
            "INSERT INTO fact_deliveries (session_id, check_id, fact, surface, delivered_at)
             SELECT s.session_id, s.check_id, s.fact, 'prompt', s.delivered_at
               FROM session_delivered s
              WHERE NOT EXISTS (SELECT 1 FROM fact_deliveries f
                                 WHERE f.session_id = s.session_id AND f.check_id = s.check_id
                                   AND f.surface = 'prompt' AND f.fact = s.fact);
             DROP TABLE session_delivered;",
        )?;
    }
    if has_table(conn, "post_tool_shown")? {
        conn.execute_batch(
            "INSERT INTO fact_deliveries (session_id, check_id, fact, surface, delivered_at)
             SELECT p.session_id, p.check_id, 'unknown', 'post-tool', p.shown_at
               FROM post_tool_shown p
              WHERE NOT EXISTS (SELECT 1 FROM fact_deliveries f
                                 WHERE f.session_id = p.session_id AND f.check_id = p.check_id
                                   AND f.surface = 'post-tool');
             DROP TABLE post_tool_shown;",
        )?;
    }
    Ok(())
}

/// Every live check of a note that was never placed on a statement is placed
/// on the sentence of the note's story that names what it reads
/// ([`crate::instruction::site::naming_statement`]), and what that
/// sentence's checks cover of it is worked out. A check no sentence names
/// stays unplaced: its claim was the agent's own words, so it is never
/// anchored by them ([`crate::store::Check::anchored`]) and shows UNKNOWN
/// until it is replaced, or its note says what it reads.
fn ground_note_checks(conn: &Connection) -> Result<()> {
    ground_unplaced(conn).map(|_| ())
}

/// [`ground_note_checks`], run at every daemon start beside
/// [`carry_answers`]: a live check that lost its statement (a split that
/// moved, a section answered again) is placed back on the sentence of its
/// note that names what it reads, so a check its note names is never left
/// unanchored. Returns how many were placed.
pub fn ground_unplaced(conn: &Connection) -> Result<usize> {
    let mut stmt = conn.prepare(
        "SELECT c.id, c.kind, c.spec_json, i.content
           FROM checks c JOIN insights i ON i.id = c.insight_id
          WHERE c.retired_at IS NULL AND i.origin = 'ledger'
            AND c.kind NOT IN ('session', 'judged')
            AND NOT EXISTS (SELECT 1 FROM check_sites s WHERE s.check_id = c.id)",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    let mut placed = BTreeSet::new();
    let mut n = 0;
    for (id, kind, spec, story) in rows {
        let (Some(kind), Ok(spec)) = (Kind::parse(&kind), crate::spec::Spec::parse(&spec)) else {
            continue;
        };
        if let Some(site) = crate::instruction::site::naming_statement(&story, kind, &spec) {
            crate::instruction::site::place(conn, id, &site)?;
            placed.insert((site.0, site.1));
            n += 1;
        }
    }
    for (hash, index) in placed {
        crate::instruction::site::cover(conn, &hash, index)?;
    }
    Ok(n)
}

/// What a file reading's target held when it was taken: its absolute path
/// and a hash of its bytes (`missing`, `directory`). A delivery whose target
/// still holds exactly that shows the reading as current without reading
/// again, across restarts. NULL for every reading of anything else.
fn reading_stamp(conn: &Connection) -> Result<()> {
    add_column_if_missing(conn, "check_results", "stamp", "TEXT")
}

/// Whether each logged call succeeded: 1, 0, or NULL where the harness did
/// not say. A `session` rule asking for a call that succeeded never counts a
/// NULL as one.
fn tool_call_outcome(conn: &Connection) -> Result<()> {
    add_column_if_missing(conn, "tool_calls", "ok", "INTEGER")
}

/// Every fact that asked for action, each time it reached a session, and
/// through which surface: the log [`crate::store::acted`] measures the loop
/// against. Append-only; whether anything followed is derived, never stored.
fn fact_deliveries(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS fact_deliveries (
             id           INTEGER PRIMARY KEY,
             session_id   TEXT    NOT NULL,
             check_id     INTEGER NOT NULL,
             fact         TEXT    NOT NULL,
             surface      TEXT    NOT NULL,
             delivered_at TEXT    NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_fact_deliveries_check
             ON fact_deliveries (check_id, delivered_at);",
    )?;
    Ok(())
}

/// What the prompt block has already put in front of each session: a
/// statement (by its check) with the fact it was shown as. It is not shown
/// to that session again until its fact changes.
fn session_delivered(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_delivered (
             session_id   TEXT    NOT NULL,
             check_id     INTEGER NOT NULL,
             fact         TEXT    NOT NULL,
             delivered_at TEXT    NOT NULL,
             PRIMARY KEY (session_id, check_id)
         );",
    )?;
    Ok(())
}

/// What a `judged` answer was taken against: `check_results.reads_fp`, the
/// fingerprint of the content under the check's declared `reads` when the
/// agent answered ([`crate::read::reads_fp`]). NULL for every reading crag
/// took, and for answers given before this column existed, which come due
/// by age alone.
fn answer_reads_fp(conn: &Connection) -> Result<()> {
    add_column_if_missing(conn, "check_results", "reads_fp", "TEXT")
}

/// How long hook runs take: `harness_sightings.elapsed_ms` is the sum over
/// every timed run and `elapsed_max_ms` the longest, so the mean and the
/// worst case a harness waited on crag can be read off the tally without a
/// log. `elapsed_runs` counts the runs that were timed, which is every run
/// since this column exists.
fn sightings_elapsed(conn: &Connection) -> Result<()> {
    add_column_if_missing(
        conn,
        "harness_sightings",
        "elapsed_ms",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    add_column_if_missing(
        conn,
        "harness_sightings",
        "elapsed_max_ms",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    add_column_if_missing(
        conn,
        "harness_sightings",
        "elapsed_runs",
        "INTEGER NOT NULL DEFAULT 0",
    )
}

/// Why crag retired a check itself, when it did: `checks.retired_reason`,
/// NULL for a check an agent retired or one still asked. The daemon's
/// auto-retire ([`crate::store::retire`]) is its only writer.
fn retired_reason(conn: &Connection) -> Result<()> {
    add_column_if_missing(conn, "checks", "retired_reason", "TEXT")
}

/// Which sessions' `session` checks are answered, and how many calls of each
/// project's log the answer read: one row per (session, project), replaced
/// when a session that grew is answered again. The session start hook that
/// answered them is gone; the daemon answers a session once it is quiet, or
/// at the next session's first prompt.
///
/// Every session already in the tool log is marked answered through what it
/// logged: the hooks that ran then answered it. `sweep_shown` is dropped:
/// the session start's housekeeping list was its one reader.
fn sessions_answered(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sessions_answered (
             session_id  TEXT    NOT NULL,
             project     TEXT    NOT NULL,
             calls       INTEGER NOT NULL,
             answered_at TEXT    NOT NULL,
             PRIMARY KEY (session_id, project)
         );
         DROP TABLE IF EXISTS sweep_shown;",
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO sessions_answered (session_id, project, calls, answered_at)
         SELECT session_id, project, COUNT(*), MAX(at) FROM tool_calls
          WHERE project IS NOT NULL AND project != ''
          GROUP BY session_id, project",
        [],
    )?;
    Ok(())
}

/// Sites and reasons are keyed by statement, and a check says how much of
/// its statement it reads.
///
/// `check_sites` becomes (check, section hash, statement index, statement
/// text) and `line_reasons` becomes `statement_reasons` (source, section
/// hash, statement index, reason, why). Every existing row is re-sited by
/// reading its source as it stands now: a repo file at its path under the
/// project's root on this device, a note's story from the ledger. The
/// statement whose lines include the row's resolved line is the site's; else
/// the statement whose text contains the row's line text; else the index is
/// NULL and the line text, normalised, is kept as the statement text, so the
/// check is still found by what it said. A source that cannot be read here
/// leaves its rows in that last state. A reason on a line no statement
/// includes is dropped.
///
/// `checks.covers` and `checks.gap` are NULL for every check born before
/// verdicts said how much of their statement they read.
fn statements(conn: &Connection) -> Result<()> {
    add_column_if_missing(conn, "checks", "covers", "TEXT")?;
    add_column_if_missing(conn, "checks", "gap", "TEXT")?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS statement_reasons (
             source_id       INTEGER NOT NULL,
             section_hash    TEXT    NOT NULL,
             statement_index INTEGER NOT NULL,
             reason          TEXT    NOT NULL,
             why             TEXT,
             PRIMARY KEY (source_id, section_hash, statement_index)
         );",
    )?;
    let legacy_sites = has_column(conn, "check_sites", "line_offset")?;
    let legacy_reasons = has_table(conn, "line_reasons")?;
    if !legacy_sites && !legacy_reasons {
        return Ok(());
    }

    let mut sources: Vec<i64> = Vec::new();
    if legacy_sites {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT c.insight_id FROM check_sites s JOIN checks c ON c.id = s.check_id",
        )?;
        sources.extend(
            stmt.query_map([], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?,
        );
    }
    if legacy_reasons {
        let mut stmt = conn.prepare("SELECT DISTINCT source_id FROM line_reasons")?;
        sources.extend(
            stmt.query_map([], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?,
        );
    }
    let roots = crate::store::DeviceRoots::load(roots_file(conn).as_deref());
    let sections: BTreeMap<i64, Vec<crate::instruction::section::Section>> = sources
        .into_iter()
        .filter_map(|id| {
            let text = current_text(conn, &roots, id)?;
            Some((id, crate::instruction::section::split(&text)))
        })
        .collect();
    let of = |source: i64| sections.get(&source).map(Vec::as_slice);

    if legacy_sites {
        type Row = (i64, Option<i64>, String, usize, String);
        let rows: Vec<Row> = {
            let mut stmt = conn.prepare(
                "SELECT s.check_id, c.insight_id, s.section_hash, s.line_offset, s.line_text
                   FROM check_sites s LEFT JOIN checks c ON c.id = s.check_id
                  ORDER BY s.check_id, s.section_hash, s.line_offset",
            )?;
            let mapped = stmt.query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get::<_, i64>(3)? as usize,
                    r.get(4)?,
                ))
            })?;
            mapped.collect::<rusqlite::Result<_>>()?
        };
        conn.execute_batch(
            "CREATE TABLE check_sites_statements (
                 check_id        INTEGER NOT NULL,
                 section_hash    TEXT    NOT NULL,
                 statement_index INTEGER,
                 statement_text  TEXT    NOT NULL,
                 UNIQUE (check_id, section_hash, statement_index, statement_text)
             );",
        )?;
        for (check, source, hash, offset, line_text) in &rows {
            let found = source.and_then(of).and_then(|secs| {
                crate::instruction::site::resite_legacy(secs, hash, *offset, line_text)
            });
            let (index, text) = match found {
                Some((i, t)) => (Some(i as i64), t),
                None => (
                    None,
                    crate::instruction::statement::normalise_line(line_text),
                ),
            };
            conn.execute(
                "INSERT OR IGNORE INTO check_sites_statements
                   (check_id, section_hash, statement_index, statement_text)
                 VALUES (?1, ?2, ?3, ?4)",
                params![check, hash, index, text],
            )?;
        }
        conn.execute_batch(
            "DROP TABLE check_sites;
             ALTER TABLE check_sites_statements RENAME TO check_sites;
             CREATE INDEX IF NOT EXISTS idx_check_sites_section ON check_sites (section_hash);",
        )?;
    }

    if legacy_reasons {
        type Row = (i64, String, usize, String, Option<String>);
        let rows: Vec<Row> = {
            // `uncheckable` sorts last, so it wins a statement spanning
            // lines that were answered differently.
            let mut stmt = conn.prepare(
                "SELECT source_id, section_hash, line_offset, reason, why FROM line_reasons
                  ORDER BY source_id, section_hash, reason = 'uncheckable', line_offset",
            )?;
            let mapped = stmt.query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, i64>(2)? as usize,
                    r.get(3)?,
                    r.get(4)?,
                ))
            })?;
            mapped.collect::<rusqlite::Result<_>>()?
        };
        for (source, hash, offset, reason, why) in rows {
            let Some(index) = of(source).and_then(|secs| {
                crate::instruction::site::resite_legacy_reason(secs, &hash, offset)
            }) else {
                continue;
            };
            conn.execute(
                "INSERT OR REPLACE INTO statement_reasons
                   (source_id, section_hash, statement_index, reason, why)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![source, hash, index as i64, reason, why],
            )?;
        }
        conn.execute_batch("DROP TABLE line_reasons;")?;
    }
    Ok(())
}

/// The device-roots override file beside the ledger `conn` is open on, as
/// the daemon reads it; `None` for an in-memory ledger or when there is none.
pub(crate) fn roots_file(conn: &Connection) -> Option<std::path::PathBuf> {
    let db: String = conn
        .query_row("PRAGMA database_list", [], |r| r.get(2))
        .ok()?;
    let file = std::path::Path::new(&db)
        .parent()?
        .join(".project-roots.toml");
    file.exists().then_some(file)
}

/// A source's text as it stands on this device: a note's story, or a repo
/// file read from under its project's root. `None` when it cannot be read.
pub(crate) fn current_text(
    conn: &Connection,
    roots: &crate::store::DeviceRoots,
    source: i64,
) -> Option<String> {
    let src = crate::source::head(conn, source).ok()??;
    match src.origin {
        crate::source::Origin::Ledger => Some(src.text),
        crate::source::Origin::Repo => {
            let root = roots.resolve_on(conn, src.project.as_deref()?)?;
            std::fs::read_to_string(root.join(src.path?)).ok()
        }
    }
}

pub fn has_table(conn: &Connection, table: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |r| r.get::<_, i64>(0),
    )? > 0)
}

/// Where a failing reading's target went, on its result row
/// ([`crate::read::whereabouts`]), and which checks a post-tool hook has
/// already put in front of one session.
///
/// `whereabouts` is JSON, written once when the failing reading is recorded,
/// `NULL` for every other row. `post_tool_shown` is keyed by session: a check
/// is named after a tool call at most once per session.
fn whereabouts_and_post_tool_shown(conn: &Connection) -> Result<()> {
    add_column_if_missing(conn, "check_results", "whereabouts", "TEXT")?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS post_tool_shown (
             session_id TEXT    NOT NULL,
             check_id   INTEGER NOT NULL,
             shown_at   TEXT    NOT NULL,
             PRIMARY KEY (session_id, check_id)
         );",
    )?;
    Ok(())
}

/// No acceptance survives, and no judged check reads `unproven`.
///
/// `crag accept` once wrote a `corroborations` row with outcome `accepted`
/// and set trust directly; both the command and the outcome are gone, so
/// those rows are deleted. Trust is otherwise left as it is: a check that
/// held in a measured reading is trusted by that reading, and one trusted
/// only by acceptance keeps the trust it was given.
///
/// Every `judged` check is set `trusted`, the value it is now born with
/// ([`crate::store::record::trust_at_birth`]): crag never reads one, so
/// `unproven` said nothing true about it.
fn no_acceptance(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "DELETE FROM corroborations WHERE outcome = 'accepted';
         UPDATE checks SET trust = 'trusted' WHERE kind = 'judged' AND trust != 'trusted';",
    )?;
    Ok(())
}

/// One kind the agent answers, and `reads_json` stored only for it.
///
/// Every `command_output` check becomes `judged`. Its spec already names the
/// `command` the agent runs and stays as it is; a row whose spec names none is
/// a judged question like any other.
///
/// `reads_json` is cleared to `[]` for every kind crag reads: what those
/// depend on is derived from the spec whenever it is needed
/// ([`crate::store::Check::reads`]), so the stored copy only restated it. A
/// `judged` check keeps what its author declared — nothing else says it.
fn one_judged_kind(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "UPDATE checks SET kind = 'judged' WHERE kind = 'command_output';
         UPDATE checks SET reads_json = '[]'
          WHERE reads_json != '[]'
            AND kind IN ('path', 'file_contains', 'config_key', 'git_history',
                         'port', 'http', 'session');",
    )?;
    Ok(())
}

/// When a session start last listed a check to prove or kill (the hook's
/// sweep), so the same check is not listed again within a week. One row per
/// check, replaced each time it is listed. A table of its own because most
/// of what the sweep lists has no `check_results` row to stamp — a judged
/// question nobody answered, a remote read never taken — and a reading taken
/// after it was listed must not reset the week.
fn sweep_shown(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sweep_shown (
             check_id INTEGER PRIMARY KEY,
             shown_at TEXT    NOT NULL
         );",
    )?;
    Ok(())
}

/// Two columns for what a hook observes about a session.
///
/// `session_meta.continues`: the id of the conversation this session id is a
/// continuation of. A harness can change a conversation's id mid-flight — on a
/// resume, Claude Code has been measured handing one id to some moments and
/// another to the rest — so the session-start hook links the two, and every
/// reader of "this session" ([`crate::read::tool_log::conversation`]) follows
/// the link in both directions.
///
/// `harness_sightings.subjectless`: post-tool runs whose payload was read
/// (it named its tool) and carried no command, no path and no project — a
/// Grep or a TodoWrite, a call with nothing for the working set. Counted
/// apart from `understood` so "a field moved" and "the tool had nothing to
/// log" stay two different numbers.
fn conversations_and_subjectless(conn: &Connection) -> Result<()> {
    add_column_if_missing(conn, "session_meta", "continues", "TEXT")?;
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_session_meta_continues ON session_meta (continues);",
    )?;
    add_column_if_missing(
        conn,
        "harness_sightings",
        "subjectless",
        "INTEGER NOT NULL DEFAULT 0",
    )
}

/// Why each check-less line of an extracted section yields no check
/// (Extract), keyed like a site: by the section's hash and the
/// line's offset among its lines. A section's rows are replaced each time it
/// is proposed.
///
/// `extractions.heading` is the heading the section had when it was
/// extracted — `''` for a section with none, NULL for a row written before
/// this migration — so a section whose text has changed since can be
/// recognised as that section edited rather than a new one.
fn line_reasons(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS line_reasons (
             source_id    INTEGER NOT NULL,
             section_hash TEXT    NOT NULL,
             line_offset  INTEGER NOT NULL,
             reason       TEXT    NOT NULL,
             why          TEXT,
             PRIMARY KEY (source_id, section_hash, line_offset)
         );",
    )?;
    add_column_if_missing(conn, "extractions", "heading", "TEXT")
}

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

/// One vocabulary for what a reading was ([`Outcome`]) and how it compares
/// with the one before it ([`crate::reply::State`]).
///
/// `outcome`: `REPLY` → `found`, `ABSENT` → `missing`, `UNREACHABLE` →
/// `unreachable`.
///
/// `state` is derived again for every row whose outcome parses, lane by lane
/// in `seq` order, through the same [`derive_state`] a live append uses — so
/// `first_look` becomes `first`, and the old `gone` and `not_here`, which
/// restated the outcome, become `changed` or `same` against the row before.
/// No row was ever written as `unanswered` (that word named a check with no
/// row); one that says so is derived like any other. A row whose outcome does
/// not parse keeps a translated state (`first_look`/`baseline` → `first`,
/// `different`/`gone`/`not_here`/`unanswered` → `changed`) and is never the
/// predecessor of the row after it.
fn vocabulary(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "UPDATE check_results SET outcome = CASE outcome
             WHEN 'REPLY' THEN 'found'
             WHEN 'ABSENT' THEN 'missing'
             ELSE 'unreachable' END
          WHERE outcome IN ('REPLY', 'ABSENT', 'UNREACHABLE');",
    )?;
    let rows: Vec<(i64, i64, String, Option<String>, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, check_lane_id, outcome, reply, state FROM check_results
              ORDER BY check_lane_id, seq",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut set = conn.prepare("UPDATE check_results SET state = ?1 WHERE id = ?2")?;
    let mut lane = None;
    let mut previous: Option<PreviousResult> = None;
    for (id, lane_id, outcome, reply, stored) in rows {
        if lane != Some(lane_id) {
            lane = Some(lane_id);
            previous = None;
        }
        let state = match Outcome::parse(&outcome) {
            Some(outcome) => {
                let state = derive_state(outcome, reply.as_deref(), previous.as_ref());
                previous = Some(PreviousResult {
                    outcome,
                    reply,
                    holds: None,
                });
                state.as_str()
            }
            None => match stored.as_str() {
                "first" | "first_look" | "baseline" => "first",
                "same" => "same",
                _ => "changed",
            },
        };
        if state != stored {
            set.execute(params![state, id])?;
        }
    }
    Ok(())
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
/// the index makes that a search however many lanes the ledger holds. v7
/// drops it again: its `UNIQUE(check_id, device_id)` index serves the same
/// lookup.
fn lane_device_index(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_check_lanes_check_device
             ON check_lanes (check_id, device_id);",
    )?;
    Ok(())
}

/// Two things no code reads any more. `checks.host_scope` is dropped, and a
/// result graded `witnessed` — a grade no caller can set now — becomes
/// `measured`, so a grade is `measured` (crag read it) or `reported` (the
/// agent answered).
///
/// `DROP COLUMN` needs SQLite 3.35; the bundled library is newer
/// (`the_bundled_sqlite_can_drop_a_column` holds that).
fn drop_host_scope_and_witnessed(conn: &Connection) -> Result<()> {
    if has_column(conn, "checks", "host_scope")? {
        conn.execute_batch("ALTER TABLE checks DROP COLUMN host_scope")?;
    }
    conn.execute(
        "UPDATE check_results SET grade = 'measured' WHERE grade = 'witnessed'",
        [],
    )?;
    Ok(())
}

/// A lane is a check's history on one device: `UNIQUE(check_id, device_id)`.
///
/// A ledger written while a lane was also keyed by a binding description can
/// hold several lanes for one (check, device), each a slice of one history.
/// They are merged into the lowest lane id ([`merge_lanes`]) and the
/// description column is dropped by rebuilding the table. The two indexes the
/// new constraint's own index makes redundant are dropped too.
fn lane_is_check_x_device(conn: &Connection) -> Result<()> {
    if has_column(conn, "check_lanes", "binding_desc")? {
        merge_lanes(conn)?;
        // AUTOINCREMENT's high-water mark, carried over so a new lane never
        // takes the id of one merged away.
        let high: Option<i64> = conn
            .query_row(
                "SELECT seq FROM sqlite_sequence WHERE name = 'check_lanes'",
                [],
                |r| r.get(0),
            )
            .ok();
        conn.execute_batch(
            "CREATE TABLE check_lanes_merged (
                 id         INTEGER PRIMARY KEY AUTOINCREMENT,
                 check_id   INTEGER NOT NULL,
                 device_id  TEXT    NOT NULL,
                 created_at TEXT    NOT NULL,
                 UNIQUE(check_id, device_id)
             );
             INSERT INTO check_lanes_merged (id, check_id, device_id, created_at)
                  SELECT id, check_id, device_id, created_at FROM check_lanes ORDER BY id;
             DROP TABLE check_lanes;
             ALTER TABLE check_lanes_merged RENAME TO check_lanes;",
        )?;
        if let Some(high) = high {
            conn.execute(
                "UPDATE sqlite_sequence SET seq = MAX(seq, ?1) WHERE name = 'check_lanes'",
                [high],
            )?;
        }
    }
    conn.execute_batch(
        "DROP INDEX IF EXISTS idx_check_lanes_check;
         DROP INDEX IF EXISTS idx_check_lanes_check_device;",
    )?;
    Ok(())
}

/// What [`merge_lanes`] did.
#[derive(Debug, Default, PartialEq, Eq)]
struct Merged {
    /// (check, device) pairs that had more than one lane.
    pub groups: usize,
    /// Lanes folded into a survivor and deleted.
    pub lanes_removed: usize,
    /// Results moved into a survivor and renumbered.
    pub results_renumbered: usize,
}

/// Fold every (check, device) that has several lanes into its lowest lane id.
///
/// LOSSLESS. Every result row survives with its reply, receipt, grade and
/// timestamp untouched; only two columns change, and both are corrections.
/// `seq` is renumbered into true chronological order (`ran_at`, then row id,
/// so two answers recorded in one instant keep the order they were written
/// in), and `state` is re-derived against the predecessor that now precedes
/// each row, through the same [`derive_state`] a live append uses.
///
/// TWO PASSES, because `seq` is UNIQUE per lane and every lane numbers its own
/// history from 1: moving rows one at a time collides the moment an incoming
/// seq lands on one the survivor already has. The first pass parks every row
/// of the group on a NEGATIVE seq, which no real result holds, so the space is
/// free; the second lays down the true order.
///
/// A row whose outcome does not parse is renumbered like any other and keeps
/// its stored state; it is never the predecessor of the row after it.
fn merge_lanes(conn: &Connection) -> Result<Merged> {
    let mut lanes: BTreeMap<(i64, String), Vec<i64>> = BTreeMap::new();
    {
        let mut stmt =
            conn.prepare("SELECT id, check_id, device_id FROM check_lanes ORDER BY id")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (lane, check, device) = row?;
            lanes.entry((check, device)).or_default().push(lane);
        }
    }

    let mut merged = Merged::default();
    for group in lanes.values().filter(|g| g.len() > 1) {
        let keep = group[0];
        let ids = group
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let history: Vec<(i64, String, Option<String>, String)> = {
            let mut stmt = conn.prepare(&format!(
                "SELECT id, outcome, reply, state FROM check_results
                  WHERE check_lane_id IN ({ids}) ORDER BY ran_at, id"
            ))?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };

        let mut previous: Option<PreviousResult> = None;
        let mut plan: Vec<(i64, i64, String)> = Vec::with_capacity(history.len());
        for (n, (row, outcome, reply, stored_state)) in history.into_iter().enumerate() {
            let state = match Outcome::parse(&outcome) {
                Some(outcome) => {
                    let state = derive_state(outcome, reply.as_deref(), previous.as_ref());
                    previous = Some(PreviousResult {
                        outcome,
                        reply,
                        holds: None,
                    });
                    state.as_str().to_string()
                }
                None => stored_state,
            };
            plan.push((row, n as i64 + 1, state));
        }

        for (row, seq, _) in &plan {
            conn.execute(
                "UPDATE check_results SET check_lane_id = ?1, seq = ?2 WHERE id = ?3",
                params![keep, -seq, row],
            )?;
        }
        for (row, seq, state) in &plan {
            conn.execute(
                "UPDATE check_results SET seq = ?1, state = ?2 WHERE id = ?3",
                params![seq, state, row],
            )?;
        }
        conn.execute(
            &format!("DELETE FROM check_lanes WHERE id IN ({ids}) AND id != ?1"),
            [keep],
        )?;

        merged.groups += 1;
        merged.lanes_removed += group.len() - 1;
        merged.results_renumbered += plan.len();
    }
    Ok(merged)
}

/// Whether `table` has a column called `column`.
fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let present: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
        [table, column],
        |r| r.get(0),
    )?;
    Ok(present > 0)
}

/// `checks.trust` recomputed under the one trust rule
/// ([`crate::store::record::raise_trust_if_held`]) from every result already
/// recorded: a live check is `trusted` when any MEASURED result in any of its
/// lanes gives the verdict HOLDS, when it is a prohibition, or when it was
/// already trusted (a corroboration that held). Every other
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
    if !has_column(conn, table, column)? {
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
    -- What a `judged` check's answer depends on, as its author declared it;
    -- '[]' for every kind crag reads, whose surface is derived from the spec.
    reads_json        TEXT    NOT NULL,
    -- The git-trigger index key: what the check reads, derived at admission
    -- from its kind, spec and note's project (`file:<repo anchor>:<relative
    -- path>` for a file read). Never supplied by the agent, never shown to it.
    substrate_fp      TEXT,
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
-- statement among that section's statements (its index, and its text for
-- finding it again once the section changes), never to a line number:
-- editing one section shifts every line below it without changing what the
-- sections beneath say, and those sites must keep resolving. One check can
-- be stated in several places; it stays live while any of them remains.
-- `statement_index` is NULL only for a site carried over from line-based
-- sites whose statement could not be placed.
CREATE TABLE IF NOT EXISTS check_sites (
    check_id        INTEGER NOT NULL,
    section_hash    TEXT    NOT NULL,
    statement_index INTEGER,
    statement_text  TEXT    NOT NULL,
    UNIQUE (check_id, section_hash, statement_index, statement_text)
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

-- One question, on one device. The UNIQUE is the whole mechanism: a lane is
-- minted the first time a device answers a check and FOUND every time after,
-- so a device's answers to a check are one sequence, each compared against the
-- one before it. The constraint's own index serves lookups by check and by
-- check and device.
CREATE TABLE IF NOT EXISTS check_lanes (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    check_id   INTEGER NOT NULL,
    device_id  TEXT    NOT NULL,
    created_at TEXT    NOT NULL,
    UNIQUE(check_id, device_id)
);

-- What came back, every time. Append-only: nothing here is ever updated to a
-- newer truth, because the diff between consecutive rows IS the signal. The
-- one column ever set after the insert is `delivered_at`, below.
--
-- `delivered_at`: when a `session` check's answer was reported to an agent
-- at a session's first prompt. Only `session` rows carry it, and only
-- read/tool_log.rs touches it:
--   written by `mark_delivered`, from `answer_due` at a FIRST PROMPT: on the
--     row it records (reported in the same breath), and on a row a quiet
--     session's answer recorded, the first time a first prompt reports it;
--   read by `latest`, for `answer_due`: a quiet-recorded answer whose
--     `delivered_at` is NULL is reported by the next first prompt, once.
-- Nothing else writes it: the prompt hook's recall stamps nothing on a
-- result. No other kind's row can become a session check's latest, so no
-- other delivery can defeat the once-only report. `idx_check_results_undelivered` is read
-- by no query today.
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

-- Where one checkout last looked. Keyed by the checkout's own token, not by
-- path, because the same directory on two machines is two vantages onto one
-- repository.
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

-- Every tool call a session made, in order: what a `session` check is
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
-- One row per (harness, event) forever: a tally, not a log, so it costs a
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
            .filter(|n| {
                !n.starts_with("sqlite_")
                    && !n.starts_with("insights_fts_")
                    && !n.starts_with("observations_fts_")
            })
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
                "fact_cache",
                "fact_deliveries",
                "git_watermarks",
                "harness_sightings",
                "insights",
                "insights_fts",
                "note_files",
                "note_refs",
                "notes_shown",
                "notes_shown_in",
                "observations",
                "observations_fts",
                "save_attempts",
                "session_meta",
                "sessions_answered",
                "source_embeddings",
                "statement_reasons",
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
    fn a_check_that_lost_its_statement_is_placed_back_on_the_one_naming_it() {
        let conn = Connection::open_in_memory().unwrap();
        ensure(&conn).unwrap();
        let note = crate::recall::save_note(
            &conn,
            "The profile comes from docs/personal-story.md. Nothing else is said.",
            Some("p"),
            "decision",
            None,
            None,
        )
        .unwrap();
        let draft = crate::recall::CheckDraft {
            claim: "the story file exists".into(),
            kind: Kind::Path,
            spec: crate::spec::Spec::parse(r#"{"path":"docs/personal-story.md"}"#).unwrap(),
            label: None,
            reads: Vec::new(),
        };
        let check = crate::recall::attach(&conn, note, &draft, &|_| None, None).unwrap();
        let sited = |c: &Connection| -> i64 {
            c.query_row(
                "SELECT COUNT(*) FROM check_sites WHERE check_id = ?1",
                [check],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(sited(&conn), 1);
        // What a re-split of the story did on 2026-10-19: the site is gone.
        conn.execute("DELETE FROM check_sites WHERE check_id = ?1", [check])
            .unwrap();
        assert_eq!(ground_unplaced(&conn).unwrap(), 1);
        assert_eq!(sited(&conn), 1);
        let text: String = conn
            .query_row(
                "SELECT statement_text FROM check_sites WHERE check_id = ?1",
                [check],
                |r| r.get(0),
            )
            .unwrap();
        assert!(text.contains("docs/personal-story.md"), "{text}");
        assert_eq!(
            ground_unplaced(&conn).unwrap(),
            0,
            "a placed check is left as it is"
        );
    }

    #[test]
    fn an_empty_file_is_not_an_established_corpus() {
        let conn = Connection::open_in_memory().unwrap();
        assert!(!is_established(&conn));
        ensure(&conn).unwrap();
        assert!(is_established(&conn));
    }

    /// `checks` and `check_lanes` as every ledger before v6 held them:
    /// `checks.host_scope`, and a lane keyed by a binding description too;
    /// `check_sites` as every ledger before v17 held it, keyed by line.
    const PRE_V6_CHECKS_AND_LANES: &str = "
        CREATE TABLE checks (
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
            replaces_check_id INTEGER,
            retired_at        TEXT,
            created_at        TEXT    NOT NULL,
            updated_at        TEXT    NOT NULL
        );
        CREATE TABLE check_lanes (
            id           INTEGER PRIMARY KEY AUTOINCREMENT,
            check_id     INTEGER NOT NULL,
            device_id    TEXT    NOT NULL,
            binding_desc TEXT,
            created_at   TEXT    NOT NULL,
            UNIQUE(check_id, device_id, binding_desc)
        );
        CREATE INDEX idx_check_lanes_check ON check_lanes (check_id);
        CREATE TABLE check_sites (
            check_id     INTEGER NOT NULL,
            section_hash TEXT    NOT NULL,
            line_offset  INTEGER NOT NULL,
            line_text    TEXT    NOT NULL,
            PRIMARY KEY (check_id, section_hash, line_offset)
        );";

    /// A ledger as the base batch alone made it, before any migration: what
    /// every installed ledger looked like at version 0, `checks` and
    /// `check_lanes` in the shape they had then.
    fn version_zero_ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(PRE_V6_CHECKS_AND_LANES).unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        assert_eq!(user_version(&conn).unwrap(), 0);
        conn
    }

    /// A version-0 ledger brought up to v5: the shape v6 and v7 start from.
    fn version_five_ledger() -> Connection {
        let conn = version_zero_ledger();
        let before: Vec<Migration> = MIGRATIONS.iter().copied().filter(|m| m.0 < 6).collect();
        migrate(&conn, &before).unwrap();
        conn
    }

    #[test]
    fn a_fresh_file_lands_at_the_latest_version() {
        let conn = Connection::open_in_memory().unwrap();
        ensure(&conn).unwrap();
        assert_eq!(user_version(&conn).unwrap(), latest());
    }

    #[test]
    fn migration_22_stamps_what_an_answer_was_taken_against() {
        let conn = version_zero_ledger();
        ensure(&conn).unwrap();
        assert!(has_column(&conn, "check_results", "reads_fp").unwrap());
    }

    #[test]
    fn migration_21_adds_the_elapsed_tally_to_sightings() {
        let conn = version_zero_ledger();
        ensure(&conn).unwrap();
        for col in ["elapsed_ms", "elapsed_max_ms", "elapsed_runs"] {
            assert!(
                has_column(&conn, "harness_sightings", col).unwrap(),
                "{col}"
            );
        }
        conn.execute(
            "INSERT INTO harness_sightings (harness, event, first_seen_at, last_seen_at)
             VALUES ('h', 'e', 't', 't')",
            [],
        )
        .unwrap();
        let (sum, max, runs): (i64, i64, i64) = conn
            .query_row(
                "SELECT elapsed_ms, elapsed_max_ms, elapsed_runs FROM harness_sightings",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((sum, max, runs), (0, 0, 0));
    }

    #[test]
    fn migration_14_adds_a_conversation_link_and_a_subjectless_tally() {
        let conn = version_zero_ledger();
        ensure(&conn).unwrap();
        assert!(has_column(&conn, "session_meta", "continues").unwrap());
        assert!(has_column(&conn, "harness_sightings", "subjectless").unwrap());
        conn.execute(
            "INSERT INTO harness_sightings (harness, event, first_seen_at, last_seen_at)
             VALUES ('h', 'e', 't', 't')",
            [],
        )
        .unwrap();
        let subjectless: i64 = conn
            .query_row("SELECT subjectless FROM harness_sightings", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(subjectless, 0);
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
                .any(|d| d.contains("SEARCH") && d.contains("sqlite_autoindex_check_lanes_1")),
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
        let hits = crate::recall::recall(
            &conn,
            "loopback",
            &crate::recall::Scope::project(Some("crag")),
            8,
        )
        .unwrap();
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
        let lanes = [
            "SELECT COUNT(*) FROM check_lanes",
            "SELECT COUNT(*) FROM (SELECT 1 FROM check_lanes
                                    GROUP BY check_id, device_id HAVING COUNT(*) > 1)",
            "SELECT COUNT(*) FROM check_results WHERE grade = 'witnessed'",
        ];
        let vocabulary = |conn: &Connection| {
            let mut stmt = conn
                .prepare(
                    "SELECT outcome, state, COUNT(*) FROM check_results
                      GROUP BY outcome, state ORDER BY outcome, state",
                )
                .unwrap();
            stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
        };
        eprintln!("outcome × state before: {:?}", vocabulary(&conn));
        let lanes_before = lanes.map(|q| count(&conn, q));
        for (q, n) in lanes.iter().zip(lanes_before) {
            eprintln!("before  {n:>8}  {q}");
        }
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
        eprintln!("outcome × state after:  {:?}", vocabulary(&conn));
        let lanes_after = lanes.map(|q| count(&conn, q));
        for (q, n) in lanes.iter().zip(lanes_after) {
            eprintln!("after   {n:>8}  {q}");
        }
        assert_eq!(
            lanes_after[1], 0,
            "no (check, device) holds more than one lane"
        );
        assert_eq!(lanes_after[2], 0, "no result is graded witnessed");
        assert!(!columns(&conn, "checks").contains(&"host_scope".to_string()));
        assert!(!columns(&conn, "check_lanes").contains(&"binding_desc".to_string()));
        let orphaned = count(
            &conn,
            "SELECT COUNT(*) FROM check_results r
              WHERE NOT EXISTS (SELECT 1 FROM check_lanes l WHERE l.id = r.check_lane_id)",
        );
        eprintln!("results outside any lane: {orphaned}");
        assert_eq!(orphaned, 0);
        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        eprintln!("integrity_check: {integrity}");
        assert_eq!(integrity, "ok");
        let after = queries.map(|q| count(&conn, q));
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
                "repo source {id}: {}/{}: {live} live checks",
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

    #[test]
    fn a_witnessed_result_becomes_measured_and_nothing_else_moves() {
        let conn = version_zero_corpus();
        conn.execute_batch(
            "INSERT INTO check_results (check_lane_id, seq, outcome, reply, state, grade, ran_at)
             VALUES (100, 2, 'REPLY', 'x', 'same', 'witnessed', 't2'),
                    (100, 3, 'REPLY', 'x', 'same', 'reported', 't3');",
        )
        .unwrap();
        ensure(&conn).unwrap();
        let grades: Vec<String> = conn
            .prepare("SELECT grade FROM check_results ORDER BY seq")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(grades, vec!["measured", "measured", "reported"]);
    }

    #[test]
    fn the_bundled_sqlite_can_drop_a_column() {
        let conn = Connection::open_in_memory().unwrap();
        let version: String = conn
            .query_row("SELECT sqlite_version()", [], |r| r.get(0))
            .unwrap();
        let parts: Vec<u32> = version.split('.').map(|p| p.parse().unwrap()).collect();
        assert!(
            (parts[0], parts[1]) >= (3, 35),
            "ALTER TABLE DROP COLUMN needs SQLite 3.35, bundled is {version}"
        );
    }

    #[test]
    fn host_scope_is_dropped_and_every_check_survives_with_its_columns() {
        let conn = version_zero_corpus();
        let before = count(&conn, "SELECT COUNT(*) FROM checks");
        ensure(&conn).unwrap();
        assert!(!columns(&conn, "checks").contains(&"host_scope".to_string()));
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM checks"), before);
        let (label, kind): (String, String) = conn
            .query_row("SELECT label, kind FROM checks WHERE id = 10", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(
            (label.as_str(), kind.as_str()),
            ("note check", "file_contains")
        );
        // A fresh ledger never had the column, and ensuring it is a no-op.
        let fresh = Connection::open_in_memory().unwrap();
        ensure(&fresh).unwrap();
        assert!(!columns(&fresh, "checks").contains(&"host_scope".to_string()));
    }

    /// Two lanes for one (check, device) — the old `local` and a checkout
    /// token — with answers interleaved in time between them, and a third lane
    /// on another device.
    fn split_lanes_ledger() -> Connection {
        let conn = version_five_ledger();
        conn.execute_batch(
            "INSERT INTO insights (id, project, type, content, status, created_at, updated_at)
             VALUES (1, 'crag', 'decision', 'a note', 'active', 't', 't');
             INSERT INTO checks (id, insight_id, label, asks, proposition_fp, kind, spec_json,
                                 reads_json, created_at, updated_at)
             VALUES (10, 1, 'c', 'does it say x', 'fp', 'file_contains',
                     '{\"path\":\"x.txt\",\"pattern\":\"x\"}', '[]', 't', 't');
             INSERT INTO check_lanes (id, check_id, device_id, binding_desc, created_at)
             VALUES (100, 10, 'dev', 'local', 't'),
                    (101, 10, 'other', 'local', 't'),
                    (102, 10, 'dev', '225202b9ff0b4e7887c6eadf834e9642', 't');
             INSERT INTO check_results (id, check_lane_id, seq, outcome, reply, state, grade, ran_at)
             VALUES (1, 100, 1, 'REPLY', 'A', 'first_look', 'measured', '2026-08-24T20:50:58Z'),
                    (2, 102, 1, 'REPLY', 'A', 'first_look', 'measured', '2026-08-25T00:30:46Z'),
                    (3, 102, 2, 'REPLY', 'A', 'same',       'measured', '2026-08-26T00:56:43Z'),
                    (4, 100, 2, 'REPLY', 'B', 'changed',    'measured', '2026-09-05T20:30:53Z'),
                    (5, 102, 3, 'REPLY', 'B', 'changed',    'measured', '2026-09-06T00:00:00Z'),
                    (6, 101, 1, 'REPLY', 'A', 'first_look', 'measured', '2026-08-25T00:00:00Z');",
        )
        .unwrap();
        conn
    }

    fn lane_rows(conn: &Connection, lane: i64) -> Vec<(i64, i64, String, String)> {
        let mut stmt = conn
            .prepare(
                "SELECT id, seq, reply, state FROM check_results
                  WHERE check_lane_id = ?1 ORDER BY seq",
            )
            .unwrap();
        stmt.query_map([lane], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn split_lanes_become_one_lane_per_check_and_device_in_true_time_order() {
        let conn = split_lanes_ledger();
        let results = count(&conn, "SELECT COUNT(*) FROM check_results");
        ensure(&conn).unwrap();

        let lanes: Vec<(i64, String)> = conn
            .prepare("SELECT id, device_id FROM check_lanes WHERE check_id = 10 ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            lanes,
            vec![(100, "dev".to_string()), (101, "other".to_string())],
            "the lowest lane id survives; the other device keeps its own"
        );
        assert_eq!(
            count(&conn, "SELECT COUNT(*) FROM check_results"),
            results,
            "no row lost"
        );
        assert_eq!(
            lane_rows(&conn, 100),
            vec![
                (1, 1, "A".into(), "first".into()),
                (2, 2, "A".into(), "same".into()),
                (3, 3, "A".into(), "same".into()),
                // Compared against row 3, its true predecessor.
                (4, 4, "B".into(), "changed".into()),
                (5, 5, "B".into(), "same".into()),
            ],
            "seq contiguous and chronological, each state against its true predecessor"
        );
        assert_eq!(
            lane_rows(&conn, 101),
            vec![(6, 1, "A".into(), "first".into())]
        );
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM check_results r
                  WHERE NOT EXISTS (SELECT 1 FROM check_lanes l WHERE l.id = r.check_lane_id)"
            ),
            0
        );

        // The description is gone and a second lane for one (check, device)
        // cannot be written.
        assert!(!columns(&conn, "check_lanes").contains(&"binding_desc".to_string()));
        assert!(conn
            .execute(
                "INSERT INTO check_lanes (check_id, device_id, created_at) VALUES (10, 'dev', 't')",
                [],
            )
            .is_err());
        // A new lane does not reuse the id of one that was merged away.
        conn.execute(
            "INSERT INTO check_lanes (check_id, device_id, created_at) VALUES (10, 'third', 't')",
            [],
        )
        .unwrap();
        assert!(conn.last_insert_rowid() > 102);
    }

    #[test]
    fn a_row_whose_outcome_does_not_parse_is_renumbered_and_kept() {
        let conn = split_lanes_ledger();
        conn.execute(
            "UPDATE check_results SET outcome = 'present' WHERE id = 2",
            [],
        )
        .unwrap();
        ensure(&conn).unwrap();
        let rows = lane_rows(&conn, 100);
        assert_eq!(rows.len(), 5);
        assert_eq!(
            rows[1],
            (2, 2, "A".into(), "first".into()),
            "stored state kept, in the current word"
        );
        assert_eq!(
            rows[2].3, "same",
            "compared against row 1, the last parsed one"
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
        let before: Vec<Migration> = MIGRATIONS.iter().copied().filter(|m| m.0 < 16).collect();
        migrate(&conn, &before).unwrap();

        assert_eq!(trust(&conn, 1), "trusted", "held once, gone since");
        assert_eq!(trust(&conn, 2), "unproven", "never held");
        assert_eq!(
            trust(&conn, 3),
            "unproven",
            "a reported answer raises nothing"
        );
        ensure(&conn).unwrap();
        assert_eq!(user_version(&conn).unwrap(), latest());
        assert_eq!(trust(&conn, 3), "trusted", "v16: a judged check is trusted");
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

    fn outcome_state(conn: &Connection, lane: i64) -> Vec<(String, String)> {
        conn.prepare(
            "SELECT outcome, state FROM check_results WHERE check_lane_id = ?1 ORDER BY seq",
        )
        .unwrap()
        .query_map([lane], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
    }

    #[test]
    fn the_vocabulary_migration_rewrites_outcomes_and_derives_every_state_again() {
        let conn = version_zero_ledger();
        let before: Vec<Migration> = MIGRATIONS.iter().copied().filter(|m| m.0 < 9).collect();
        migrate(&conn, &before).unwrap();
        conn.execute_batch(
            "INSERT INTO check_results (check_lane_id, seq, outcome, reply, state, grade, ran_at)
             VALUES (1, 1, 'REPLY', 'a', 'first_look', 'measured', 't1'),
                    (1, 2, 'ABSENT', NULL, 'gone', 'measured', 't2'),
                    (1, 3, 'ABSENT', NULL, 'gone', 'measured', 't3'),
                    (1, 4, 'UNREACHABLE', NULL, 'not_here', 'measured', 't4'),
                    (1, 5, 'REPLY', 'a', 'first_look', 'measured', 't5'),
                    (1, 6, 'REPLY', 'b', 'changed', 'measured', 't6'),
                    (2, 1, 'UNREACHABLE', NULL, 'not_here', 'measured', 't1'),
                    (2, 2, 'REPLY', 'x', 'unanswered', 'reported', 't2'),
                    (2, 3, 'REPLY', 'x', 'same', 'reported', 't3'),
                    (3, 1, 'present', 'p', 'gone', 'measured', 't1');",
        )
        .unwrap();
        ensure(&conn).unwrap();
        assert_eq!(user_version(&conn).unwrap(), latest());
        let pairs = |v: &[(&str, &str)]| -> Vec<(String, String)> {
            v.iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect()
        };
        assert_eq!(
            outcome_state(&conn, 1),
            pairs(&[
                ("found", "first"),
                ("missing", "changed"),
                ("missing", "same"),
                ("unreachable", "changed"),
                ("found", "first"),
                ("found", "changed"),
            ])
        );
        assert_eq!(
            outcome_state(&conn, 2),
            pairs(&[
                ("unreachable", "first"),
                ("found", "first"),
                ("found", "same")
            ])
        );
        assert_eq!(
            outcome_state(&conn, 3),
            pairs(&[("present", "changed")]),
            "an outcome that does not parse keeps a translated state"
        );
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM check_results
                  WHERE outcome IN ('REPLY', 'ABSENT', 'UNREACHABLE')
                     OR state NOT IN ('first', 'same', 'changed')"
            ),
            0
        );
    }

    #[test]
    fn the_one_judged_kind_migration_rewrites_command_output_and_clears_derived_reads() {
        let conn = version_zero_ledger();
        let before: Vec<Migration> = MIGRATIONS.iter().copied().filter(|m| m.0 < 12).collect();
        migrate(&conn, &before).unwrap();
        conn.execute_batch(
            r#"INSERT INTO insights (id, project, type, content, status, created_at, updated_at)
             VALUES (1, 'crag', 'decision', 'a note', 'active', 't', 't');
             INSERT INTO checks (id, insight_id, label, asks, proposition_fp, kind, spec_json,
                                 reads_json, trust, retired_at, created_at, updated_at)
             VALUES
               (1, 1, 'ran', 'the suite passes', 'f1', 'command_output',
                '{"command":"cargo test"}', '["crates/"]', 'unproven', NULL, 't', 't'),
               (2, 1, 'ran, no command', 'it builds', 'f2', 'command_output',
                '{}', '["src/"]', 'unproven', NULL, 't', 't'),
               (3, 1, 'retired run', 'old', 'f3', 'command_output',
                '{"command":"ls"}', '["."]', 'unproven', 't', 't', 't'),
               (4, 1, 'judged', 'copy is friendly', 'f4', 'judged',
                '{"every_days":3}', '["src/errors/"]', 'unproven', NULL, 't', 't'),
               (5, 1, 'read', 'a', 'f5', 'file_contains',
                '{"path":"a.rs","pattern":"x"}', '["a.rs"]', 'trusted', NULL, 't', 't');"#,
        )
        .unwrap();
        let spec_before = count(
            &conn,
            "SELECT COUNT(*) FROM checks WHERE spec_json LIKE '%cargo test%'",
        );
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM checks WHERE kind = 'command_output'"
            ),
            3
        );

        ensure(&conn).unwrap();
        assert_eq!(user_version(&conn).unwrap(), latest());

        let kinds = |k: &str| {
            count(
                &conn,
                &format!("SELECT COUNT(*) FROM checks WHERE kind = '{k}'"),
            )
        };
        assert_eq!(kinds("command_output"), 0);
        assert_eq!(kinds("judged"), 4, "3 rewritten + 1 already judged");
        assert_eq!(kinds("file_contains"), 1);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM checks"), 5);
        let spec_of = |id: i64| -> String {
            conn.query_row("SELECT spec_json FROM checks WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert_eq!(spec_of(1), r#"{"command":"cargo test"}"#, "spec untouched");
        assert_eq!(spec_of(2), "{}", "a row with no command is just judged");
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM checks WHERE spec_json LIKE '%cargo test%'"
            ),
            spec_before
        );
        let reads_of = |id: i64| -> String {
            conn.query_row("SELECT reads_json FROM checks WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert_eq!(
            reads_of(1),
            r#"["crates/"]"#,
            "a judged check keeps its reads"
        );
        assert_eq!(reads_of(4), r#"["src/errors/"]"#);
        assert_eq!(
            reads_of(5),
            "[]",
            "a readable kind's reads come from its spec"
        );
    }

    #[test]
    fn the_no_acceptance_migration_deletes_acceptances_and_trusts_every_judged_check() {
        let conn = version_zero_ledger();
        let before: Vec<Migration> = MIGRATIONS.iter().copied().filter(|m| m.0 < 16).collect();
        migrate(&conn, &before).unwrap();
        conn.execute_batch(
            r#"INSERT INTO checks (id, insight_id, label, asks, proposition_fp, kind, spec_json,
                                 reads_json, trust, created_at, updated_at)
             VALUES (1, 1, 'l', 'a', 'f1', 'path', '{"path":"a"}', '[]', 'trusted', 't', 't'),
                    (2, 1, 'l', 'b', 'f2', 'path', '{"path":"b"}', '[]', 'trusted', 't', 't'),
                    (3, 1, 'l', 'c', 'f3', 'judged', '{}', '["src/"]', 'unproven', 't', 't'),
                    (4, 1, 'l', 'd', 'f4', 'path', '{"path":"d"}', '[]', 'unproven', 't', 't');
             INSERT INTO corroborations (check_id, outcome, commit_sha, found, at)
             VALUES (1, 'accepted', NULL, NULL, 't'),
                    (2, 'held_then', 'abc', NULL, 't');"#,
        )
        .unwrap();
        ensure(&conn).unwrap();
        assert_eq!(user_version(&conn).unwrap(), latest());
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM corroborations WHERE outcome = 'accepted'"
            ),
            0
        );
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM corroborations"), 1);
        let trust_of = |id: i64| -> String {
            conn.query_row("SELECT trust FROM checks WHERE id = ?1", [id], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(trust_of(1), "trusted", "an accepted check keeps its trust");
        assert_eq!(trust_of(3), "trusted", "a judged check is never unproven");
        assert_eq!(trust_of(4), "unproven", "a readable check is untouched");
    }

    /// A v26 ledger with a note whose story names one check's file and not
    /// the other's.
    #[test]
    fn migration_27_places_a_notes_check_on_the_sentence_that_names_it_and_no_other() {
        let conn = version_zero_ledger();
        let to_26: Vec<Migration> = MIGRATIONS.iter().copied().filter(|m| m.0 <= 26).collect();
        migrate(&conn, &to_26).unwrap();
        conn.execute_batch(
            r#"INSERT INTO insights (id, origin, type, content, status, created_at, updated_at)
               VALUES (1, 'ledger', 'decision',
                       'Retries are idempotent. Config lives in settings.toml.', 'active', 't', 't');
               INSERT INTO checks (id, insight_id, label, asks, proposition_fp, kind, spec_json,
                                   reads_json, trust, created_at, updated_at)
               VALUES (1, 1, 'l', 'settings.toml exists', 'f1', 'path',
                       '{"path":"settings.toml"}', '[]', 'trusted', 't', 't'),
                      (2, 1, 'l', 'daemon.rs has retry', 'f2', 'file_contains',
                       '{"path":"daemon.rs","pattern":"retry_loop"}', '[]', 'trusted', 't', 't'),
                      (3, 1, 'l', 'reviewed', 'f3', 'judged', '{}', '["src/"]', 'trusted', 't', 't');"#,
        )
        .unwrap();
        ensure(&conn).unwrap();
        assert_eq!(user_version(&conn).unwrap(), latest());
        let site = |id: i64| -> Option<String> {
            conn.query_row(
                "SELECT statement_text FROM check_sites WHERE check_id = ?1",
                [id],
                |r| r.get(0),
            )
            .ok()
        };
        assert_eq!(site(1).as_deref(), Some("Config lives in settings.toml."));
        assert_eq!(
            site(2),
            None,
            "the story never names daemon.rs or retry_loop"
        );
        assert_eq!(site(3), None, "a judged check is not placed");
        let (covers, gap): (Option<String>, Option<String>) = conn
            .query_row("SELECT covers, gap FROM checks WHERE id = 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        // Its one name is read; "Config lives in" is prose, not a gap.
        assert_eq!(covers.as_deref(), Some("full"));
        assert_eq!(gap, None);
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

    /// A v16 ledger with a note whose story has line-based sites and reasons:
    /// one on a line inside a wrapped item, one whose section changed since
    /// but whose text is still in the story, one whose text is gone.
    #[test]
    fn migration_17_resites_every_line_on_the_statement_that_holds_it() {
        let conn = version_zero_ledger();
        let to_16: Vec<Migration> = MIGRATIONS.iter().copied().filter(|m| m.0 <= 16).collect();
        migrate(&conn, &to_16).unwrap();
        let story = "# Rules\n- the cap is\n  three retries\n- b.rs is gone\n\n## Other\nNew text. Keep x.rs small.\n";
        conn.execute(
            "INSERT INTO insights (id, project, type, content, status, created_at, updated_at)
             VALUES (1, 'crag', 'decision', ?1, 'active', 't', 't')",
            [story],
        )
        .unwrap();
        for id in [10, 11, 12] {
            conn.execute(
                "INSERT INTO checks (id, insight_id, label, asks, proposition_fp, kind,
                                     spec_json, reads_json, created_at, updated_at)
                 VALUES (?1, 1, 'l', 'a', 'fp', 'path', '{\"path\":\"x\"}', '[]', 't', 't')",
                [id],
            )
            .unwrap();
        }
        let sections = crate::instruction::section::split(story);
        let rules = &sections[0].hash;
        conn.execute_batch(&format!(
            "INSERT INTO check_sites (check_id, section_hash, line_offset, line_text) VALUES
               (10, '{rules}', 2, '  three retries'),
               (11, 'gone-hash', 4, 'Keep x.rs small.'),
               (12, 'gone-hash', 9, '- nothing says this');
             INSERT INTO line_reasons (source_id, section_hash, line_offset, reason, why) VALUES
               (1, '{rules}', 0, 'structural', NULL),
               (1, '{rules}', 3, 'uncheckable', 'taste');"
        ))
        .unwrap();

        ensure(&conn).unwrap();
        assert_eq!(user_version(&conn).unwrap(), latest());
        assert!(columns(&conn, "checks").contains(&"covers".to_string()));
        assert!(columns(&conn, "checks").contains(&"gap".to_string()));
        assert!(!has_table(&conn, "line_reasons").unwrap());
        let sites: Vec<(i64, String, Option<i64>, String)> = conn
            .prepare(
                "SELECT check_id, section_hash, statement_index, statement_text
                   FROM check_sites ORDER BY check_id",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            sites,
            vec![
                (
                    10,
                    rules.clone(),
                    Some(0),
                    "the cap is three retries".into()
                ),
                (11, "gone-hash".into(), Some(1), "Keep x.rs small.".into()),
                (12, "gone-hash".into(), None, "nothing says this".into()),
            ]
        );
        let reasons: Vec<(i64, String, Option<String>)> = conn
            .prepare("SELECT statement_index, reason, why FROM statement_reasons")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            reasons,
            vec![(1, "uncheckable".into(), Some("taste".into()))],
            "a reason on the heading names no statement and is dropped"
        );
        ensure(&conn).unwrap();
        assert_eq!(user_version(&conn).unwrap(), latest(), "twice is a no-op");
    }
}
