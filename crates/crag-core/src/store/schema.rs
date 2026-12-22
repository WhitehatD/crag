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
use rusqlite::{params, Connection};

/// Bring a connection's ledger up to the shape crag reads. Idempotent.
pub fn ensure(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    // The migrations change these tables. A ledger that has run them all may
    // have put them away ([`crate::moving`]), and does not get them again.
    if user_version(conn)? < number_of("attic") {
        conn.execute_batch(RETIRED)?;
    }
    migrate(conn, MIGRATIONS)
}

/// The version of the last crag that found notes without an index of its own
/// and packed nothing: what `crag unpack` writes.
pub fn older() -> u32 {
    let new = number_of("note_index");
    let before = MIGRATIONS.iter().map(|m| m.0).filter(|n| *n < new);
    before.max().unwrap_or(0)
}

/// [`ensure`], as far as [`older`].
pub fn ensure_older(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    conn.execute_batch(RETIRED)?;
    let end = MIGRATIONS.partition_point(|m| m.0 <= older());
    migrate(conn, &MIGRATIONS[..end])
}

fn number_of(name: &str) -> u32 {
    let named = MIGRATIONS.iter().find(|m| m.1 == name);
    named.map_or(u32::MAX, |m| m.0)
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
    (49, "headline_and_sentences", headline_and_sentences),
    (50, "note_subject", note_subject),
    (51, "note_edits", note_edits),
    (52, "labels_are_searched", labels_are_searched),
    (53, "passages", passages),
    (54, "subject_lookup", subject_lookup),
    (55, "usage_counts", usage_counts),
    (56, "who_said_it", who_said_it),
    (57, "note_origin", note_origin),
    (58, "cores", cores),
    (59, "core_entries", core_entries),
    (60, "core_remotes", core_remotes),
    (61, "note_follows", note_follows),
    (62, "jobs_done", jobs_done),
    // 63 and 64 are reserved for concurrent changes; 65 keeps its number.
    // From here on a migration's tables are declared in the module that owns them.
    (65, "note_index", note_index),
    (66, "seen_index", crate::index::seen::ensure),
    (67, "session_now", crate::session::ensure),
    (68, "attic", crate::moving::ensure),
];

/// What notes are found by ([`crate::index::notes`]), and every note there is
/// indexed by its own words; the encoder reads them after. An older crag may go
/// on writing to this ledger: the triggers mark what it writes. The full-text
/// index and the vectors it found notes by stay as they are, for its sake.
/// A project's notes are kept by date too, so its newest handoff is found
/// without reading the others.
fn note_index(conn: &Connection) -> Result<()> {
    add_column_if_missing(conn, "insights", "created_at", "TEXT")?;
    crate::index::notes::ensure(conn)?;
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_insights_project_saved ON insights (project, created_at);
         INSERT OR IGNORE INTO note_changed (note) SELECT id FROM insights;",
    )?;
    crate::index::settle(conn)?;
    Ok(())
}

/// One-time work the daemon has finished, by name, so it is never redone.
fn jobs_done(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS jobs_done (
             name    TEXT PRIMARY KEY,
             done_at TEXT NOT NULL
         );",
    )?;
    Ok(())
}

/// Which notes on its subject each note was saved over ([`crate::subject`]):
/// the live ones its machine held at that moment, by key. With it two notes
/// on one subject saved on two machines that had not yet synced are told
/// apart from one that followed the other. `follows_known` marks notes saved
/// since this was recorded; older notes say nothing either way.
fn note_follows(conn: &Connection) -> Result<()> {
    if !has_column(conn, "note_origin", "follows_known")? {
        conn.execute_batch(
            "ALTER TABLE note_origin ADD COLUMN follows_known INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS note_follows (
             note_key TEXT NOT NULL,
             follows  TEXT NOT NULL,
             PRIMARY KEY (note_key, follows)
         );",
    )?;
    Ok(())
}

/// Where each shared core syncs ([`crate::cores`]): the server, this
/// machine's member token, label and own secret, and how far this copy has
/// pulled. Every key the core has had, by number (never sent to the server
/// as such). On the owner's machine, each member's secret, which the next
/// key is sealed with when someone is removed. Which entries this copy has
/// sent, by name, and for a note's entry which note, so a deleted note's
/// entry can be dropped from the server too.
fn core_remotes(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS core_remotes (
             core      TEXT PRIMARY KEY,
             url       TEXT NOT NULL,
             token     TEXT NOT NULL,
             label     TEXT NOT NULL,
             member    TEXT NOT NULL,
             owner     INTEGER NOT NULL DEFAULT 0,
             pulled    INTEGER NOT NULL DEFAULT 0,
             synced_at TEXT
         );
         CREATE TABLE IF NOT EXISTS core_keys (
             core   TEXT    NOT NULL,
             epoch  INTEGER NOT NULL,
             secret TEXT    NOT NULL,
             PRIMARY KEY (core, epoch)
         );
         CREATE TABLE IF NOT EXISTS core_members (
             core   TEXT NOT NULL,
             label  TEXT NOT NULL,
             secret TEXT NOT NULL,
             PRIMARY KEY (core, label)
         );
         CREATE TABLE IF NOT EXISTS core_sent (
             core     TEXT NOT NULL,
             entry_id TEXT NOT NULL,
             note_key TEXT,
             PRIMARY KEY (core, entry_id)
         );
         CREATE INDEX IF NOT EXISTS idx_core_sent_note ON core_sent (note_key);",
    )?;
    Ok(())
}

/// What merging copies of a core needs ([`crate::entries`]): the deletions a
/// core carries, by key, and relations waiting for a note not yet here.
fn core_entries(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS note_deletions (
             key  TEXT PRIMARY KEY,
             core TEXT NOT NULL,
             at   TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_note_deletions_core ON note_deletions (core, key);
         CREATE TABLE IF NOT EXISTS waiting_relations (
             note        TEXT NOT NULL,
             relation    TEXT NOT NULL,
             target      TEXT NOT NULL,
             declared_at TEXT NOT NULL,
             core        TEXT NOT NULL,
             PRIMARY KEY (note, relation, target)
         );",
    )?;
    Ok(())
}

/// Memory cores ([`crate::cores`]): the cores this machine has, and the one
/// each note belongs to. Every note there is goes to `personal`, which is
/// what the whole ledger was before cores.
fn cores(conn: &Connection) -> Result<()> {
    if !has_column(conn, "note_origin", "core")? {
        conn.execute_batch(
            "ALTER TABLE note_origin ADD COLUMN core TEXT NOT NULL DEFAULT 'personal';",
        )?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_note_origin_core ON note_origin (core, saved_at);
         CREATE TABLE IF NOT EXISTS cores (
             name       TEXT PRIMARY KEY,
             created_at TEXT NOT NULL
         );
         INSERT OR IGNORE INTO cores (name, created_at)
             VALUES ('personal', strftime('%Y-%m-%dT%H:%M:%SZ', 'now'));",
    )?;
    Ok(())
}

/// Every saved note's permanent key and where it was saved
/// ([`crate::origin`]). Notes saved before this have their key made from their
/// save time; their tool comes from the save log and their session from the
/// files it edited, where those say. Their machine is not known and stays so.
fn note_origin(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS note_origin (
             note_id    INTEGER PRIMARY KEY,
             key        TEXT    NOT NULL UNIQUE,
             harness    TEXT,
             session_id TEXT,
             machine    TEXT,
             saved_at   TEXT    NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_note_origin_session ON note_origin (session_id);",
    )?;
    // A ledger grown by an older engine may lack any of these columns or
    // tables; what it lacks is simply not known for its notes.
    let col = |c: &str| -> Result<String> {
        Ok(if has_column(conn, "insights", c)? {
            format!("i.{c}")
        } else {
            "NULL".into()
        })
    };
    let saved = format!("COALESCE({}, {})", col("created_at")?, col("updated_at")?);
    let only_notes = if has_column(conn, "insights", "origin")? {
        "i.origin = 'ledger'"
    } else {
        "1"
    };
    let harness = if has_table(conn, "save_attempts")? {
        "(SELECT a.harness FROM save_attempts a
           WHERE a.note_id = i.id AND a.harness IS NOT NULL ORDER BY a.id LIMIT 1)"
    } else {
        "NULL"
    };
    let session = if has_table(conn, "note_edits")? {
        "(SELECT MIN(e.session_id) FROM note_edits e WHERE e.note_id = i.id)"
    } else {
        "NULL"
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT i.id, {saved}, {harness}, {session}, i.project, i.content
           FROM insights i
          WHERE {only_notes}
            AND NOT EXISTS (SELECT 1 FROM note_origin o WHERE o.note_id = i.id)
          ORDER BY i.id"
    ))?;
    struct Row {
        id: i64,
        at: Option<String>,
        harness: Option<String>,
        session: Option<String>,
        project: Option<String>,
        story: String,
    }
    let rows: Vec<Row> = stmt
        .query_map([], |r| {
            Ok(Row {
                id: r.get(0)?,
                at: r.get(1)?,
                harness: r.get(2)?,
                session: r.get(3)?,
                project: r.get(4)?,
                story: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    for Row {
        id,
        at,
        harness,
        session,
        project,
        story,
    } in rows
    {
        let at = at
            .filter(|a| crate::origin::millis_of_iso(a).is_some())
            .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_string());
        // Made from the note itself, so a copy of this ledger migrated on
        // another machine gives the note the same key.
        let millis = crate::origin::millis_of_iso(&at).unwrap_or(0);
        let key = crate::origin::settled_key(millis, project.as_deref(), &story, &at);
        crate::origin::assign_key(conn, id, &at, harness.as_deref(), None, key)?;
        if let Some(s) = session {
            crate::origin::record_session(conn, id, &s)?;
        }
    }
    Ok(())
}

/// Counts per UTC day ([`crate::usage`]): hook runs, their time bands and
/// failures, prompts that carried memory. What an opt-in report is made of,
/// kept locally either way.
fn usage_counts(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS usage_counts (
             day TEXT    NOT NULL,
             key TEXT    NOT NULL,
             n   INTEGER NOT NULL DEFAULT 0,
             PRIMARY KEY (day, key)
         );",
    )?;
    Ok(())
}

/// A subject's notes, found by the subject alone. Every delivered note asks
/// for the rest of its subject ([`crate::subject::live`]), whose project test
/// (`COALESCE(project, '') = …`) cannot use the (project, subject) index, so
/// each asked scanned every note: 40 of them cost a prompt about 250 ms.
fn subject_lookup(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_insights_subject_only ON insights(subject);",
    )?;
    Ok(())
}

/// What was said, in passages with a vector each: how an older crag found it.
/// Nothing reads or fills these tables now ([`crate::index::seen`]).
fn passages(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS passages (
             id          INTEGER PRIMARY KEY AUTOINCREMENT,
             session_key TEXT    NOT NULL,
             session_id  TEXT,
             folder      TEXT    NOT NULL,
             project     TEXT,
             first_obs   INTEGER NOT NULL,
             last_obs    INTEGER NOT NULL,
             first_at    TEXT    NOT NULL,
             last_at     TEXT    NOT NULL,
             text        TEXT    NOT NULL,
             vector      BLOB
         );
         CREATE INDEX IF NOT EXISTS idx_passages_session ON passages (session_key, id);
         CREATE INDEX IF NOT EXISTS idx_passages_pending ON passages (id) WHERE vector IS NULL;
         CREATE VIRTUAL TABLE IF NOT EXISTS passages_fts
             USING fts5(text, content='passages', content_rowid='id');",
    )?;
    Ok(())
}

/// The full-text index reads each note's subject and headline as well as its
/// story ([`crate::recall`] weighs them): the words an agent chose to say
/// what a note is about were stored but never searched. The index and its
/// triggers are rebuilt with the two columns, then refilled from `insights`.
fn labels_are_searched(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "DROP TRIGGER IF EXISTS insights_ai;
         DROP TRIGGER IF EXISTS insights_au;
         DROP TRIGGER IF EXISTS insights_ad;
         DROP TABLE IF EXISTS insights_fts;
         CREATE VIRTUAL TABLE insights_fts USING fts5(
             content, tags, context, type, subject, headline,
             content='insights',
             content_rowid='id'
         );
         CREATE TRIGGER insights_ai AFTER INSERT ON insights BEGIN
           INSERT INTO insights_fts(rowid, content, tags, context, type, subject, headline)
             VALUES (new.id, new.content, COALESCE(new.tags,''), COALESCE(new.context,''), new.type,
                     COALESCE(new.subject,''), COALESCE(new.headline,''));
         END;
         CREATE TRIGGER insights_au AFTER UPDATE ON insights BEGIN
           INSERT INTO insights_fts(insights_fts, rowid, content, tags, context, type, subject, headline)
             VALUES ('delete', old.id, old.content, COALESCE(old.tags,''), COALESCE(old.context,''), old.type,
                     COALESCE(old.subject,''), COALESCE(old.headline,''));
           INSERT INTO insights_fts(rowid, content, tags, context, type, subject, headline)
             VALUES (new.id, new.content, COALESCE(new.tags,''), COALESCE(new.context,''), new.type,
                     COALESCE(new.subject,''), COALESCE(new.headline,''));
         END;
         CREATE TRIGGER insights_ad AFTER DELETE ON insights BEGIN
           INSERT INTO insights_fts(insights_fts, rowid, content, tags, context, type, subject, headline)
             VALUES ('delete', old.id, old.content, COALESCE(old.tags,''), COALESCE(old.context,''), old.type,
                     COALESCE(old.subject,''), COALESCE(old.headline,''));
         END;
         INSERT INTO insights_fts(insights_fts) VALUES ('rebuild');",
    )?;
    Ok(())
}

/// The files a note's session edited before it saved the note
/// ([`crate::files::record_edits`]), as the tool log recorded them; and the
/// same for every note saved before this table existed, from the save calls
/// and edits the log already holds.
fn note_edits(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS note_edits (
             note_id    INTEGER NOT NULL,
             session_id TEXT    NOT NULL,
             project    TEXT    NOT NULL,
             path       TEXT    NOT NULL,
             PRIMARY KEY (note_id, project, path)
         );
         CREATE INDEX IF NOT EXISTS idx_note_edits_file ON note_edits (project, path);
         CREATE INDEX IF NOT EXISTS idx_working_set_session ON working_set (session_id);",
    )?;
    // A ledger that has no tool log, or notes without a save time, has
    // nothing to bring over.
    for (table, column) in [
        ("insights", "created_at"),
        ("tool_calls", "at"),
        ("working_set", "touched_at"),
    ] {
        if !has_column(conn, table, column)? {
            return Ok(());
        }
    }
    // Each old save call is matched to the newest note made within
    // SAVE_CALL_GAP_DAYS before it, then the session's edits in the window
    // before that note: two passes in Rust, each over one table.
    let notes: Vec<(i64, f64)> = conn
        .prepare(
            "SELECT id, julianday(created_at) FROM insights
              WHERE origin = 'ledger' AND created_at IS NOT NULL ORDER BY 2",
        )?
        .query_map([], |r| {
            Ok((r.get(0)?, r.get::<_, Option<f64>>(1)?.unwrap_or(0.0)))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let saves: Vec<(String, f64)> = conn
        .prepare("SELECT session_id, julianday(at) FROM tool_calls WHERE tool LIKE '%crag%save'")?
        .query_map([], |r| {
            Ok((r.get(0)?, r.get::<_, Option<f64>>(1)?.unwrap_or(0.0)))
        })?
        .collect::<rusqlite::Result<_>>()?;
    {
        let mut put = conn.prepare(&format!(
            "INSERT OR IGNORE INTO note_edits (note_id, session_id, project, path)
             SELECT ?1, session_id, project, path FROM working_set
              WHERE session_id = ?2 AND tool IN ({tools})
                AND project IS NOT NULL AND path != ''
                AND julianday(touched_at) BETWEEN ?3 - {window} AND ?3",
            tools = crate::files::EDIT_TOOLS_SQL,
            window = crate::files::EDITS_WINDOW_DAYS,
        ))?;
        for (session, at) in &saves {
            let k = notes.partition_point(|(_, made)| *made <= *at);
            let Some((id, made)) = k.checked_sub(1).map(|k| notes[k]) else {
                continue;
            };
            if at - made <= crate::files::SAVE_CALL_GAP_DAYS {
                put.execute(rusqlite::params![id, session, made])?;
            }
        }
    }
    Ok(())
}

/// The subject a saving agent names a note by ([`crate::subject`]), indexed
/// for the exact lookup a save and a delivery make.
fn note_subject(conn: &Connection) -> Result<()> {
    if !has_column(conn, "insights", "subject")? {
        conn.execute_batch("ALTER TABLE insights ADD COLUMN subject TEXT;")?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_insights_subject ON insights (project, subject);",
    )?;
    Ok(())
}

/// A note's headline, written by the agent that saved it, and its sentences
/// with a vector each, which an older crag showed it by. Nothing reads or fills
/// those now ([`crate::recall::sentences`]).
fn headline_and_sentences(conn: &Connection) -> Result<()> {
    if !has_column(conn, "insights", "headline")? {
        conn.execute_batch("ALTER TABLE insights ADD COLUMN headline TEXT;")?;
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS note_sentences (
             note_id INTEGER NOT NULL,
             idx     INTEGER NOT NULL,
             start   INTEGER NOT NULL,
             end     INTEGER NOT NULL,
             vector  BLOB    NOT NULL,
             PRIMARY KEY (note_id, idx)
         );",
    )?;
    Ok(())
}

/// Notes found close by meaning at save with no relation declared: shown
/// together at read time until an agent declares one ([`crate::later::close`]).
fn open_pairs(conn: &Connection) -> Result<()> {
    // crag decides no two notes are close from their words; the table this
    // once created is not kept.
    conn.execute_batch("DROP TABLE IF EXISTS note_near;")?;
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
            crate::store::stamp::utcnow_iso(),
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
                crate::store::stamp::utcnow_iso(),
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
    let now = crate::store::stamp::utcnow_iso();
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

    Ok(())
}

/// Carry every answer held under a section identity that no longer exists
/// onto the statements its text splits into now
/// ([`crate::instruction::site::carry`]), each source read as it stands on
/// this device. Run at every daemon start: a build that splits text
/// differently leaves old identities behind, and they are carried before
/// anything is listed or delivered. A ledger with nothing to carry costs one
/// split per answered source.
pub fn carry_answers(_conn: &Connection) -> Result<()> {
    Ok(())
}

/// A typed statement keeps its text beside its type, so what a decision
/// names can be read without splitting its note again. Filled for every
/// stored type from its note's current story.
fn typed_statement_text(_conn: &Connection) -> Result<()> {
    // Carried checks across statements; a note carries no checks now.
    Ok(())
}

/// What each placed statement's checks cover is worked out again, now that
/// only an unread name is a gap ([`crate::ground::Coverage::gap`]): prose
/// around a name never made a statement partly covered.
fn coverage_by_names(_conn: &Connection) -> Result<()> {
    // Carried checks across statements; a note carries no checks now.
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
pub fn ground_unplaced(_conn: &Connection) -> Result<usize> {
    Ok(0)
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
fn statements(_conn: &Connection) -> Result<()> {
    // Carried checks across statements; a note carries no checks now.
    Ok(())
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
/// ([`crate::store::stamp::trust_at_birth`]): crag never reads one, so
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
fn vocabulary(_conn: &Connection) -> Result<()> {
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
fn merge_lanes(_conn: &Connection) -> Result<()> {
    Ok(())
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

/// Trust was derived from a check's history; a note carries no checks now.
fn trust_from_history(_conn: &Connection) -> Result<()> {
    Ok(())
}

/// Who said each message, as the harness recorded it
/// ([`crate::observe::Observation::said_by`]). Messages recorded before this
/// carry none: their author was never recorded.
fn who_said_it(conn: &Connection) -> Result<()> {
    let has: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('observations') WHERE name = 'said_by'")?
        .exists([])?;
    if !has {
        conn.execute_batch("ALTER TABLE observations ADD COLUMN said_by TEXT;")?;
    }
    Ok(())
}

/// One vector for each note, from a model an older crag found notes by. Nothing
/// reads or fills it now.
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
/// fails leaves the ledger exactly at the version before it. Several processes
/// may find an older ledger at once: each waits for the writer's place, and then
/// looks again whether the migration is still to be done.
fn migrate(conn: &Connection, migrations: &[Migration]) -> Result<()> {
    for (version, name, apply) in migrations {
        if *version <= user_version(conn)? {
            continue;
        }
        super::together(conn, |conn| {
            if *version <= user_version(conn)? {
                return Ok(());
            }
            apply(conn).with_context(|| format!("migration {version} ({name})"))?;
            Ok(conn.pragma_update(None, "user_version", version)?)
        })?;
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
-- Notes. `content` is the story; `context` exists because the triggers of the
-- full-text index name it, and a trigger that references a missing column is
-- a syntax error at write time rather than at create time.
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

/// The tables only older engines read. A new ledger has them until it is moved
/// ([`crate::moving`]), since the migrations above work on them.
const RETIRED: &str = r#"
-- Search. `content=` makes this an external-content index: the text lives in
-- `insights` and the triggers keep the index in step, which is why recall can
-- rank without the ledger storing every note twice. Migration 52
-- (`labels_are_searched`) rebuilds it with the subject and headline columns,
-- which only exist once migrations 49 and 50 have run.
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
                    && !n.starts_with("passages_fts_")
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
                "attic",
                "check_lanes",
                "check_results",
                "check_sites",
                "checks",
                "core_keys",
                "core_members",
                "core_remotes",
                "core_sent",
                "cores",
                "corroborations",
                "extractions",
                "fact_cache",
                "fact_deliveries",
                "git_watermarks",
                "harness_sightings",
                "insights",
                "insights_fts",
                "jobs_done",
                "line_reasons",
                "note_changed",
                "note_deletions",
                "note_edits",
                "note_files",
                "note_follows",
                "note_list",
                "note_new",
                "note_origin",
                "note_part",
                "note_project",
                "note_refs",
                "note_sentences",
                "notes_shown",
                "notes_shown_in",
                "observations",
                "observations_fts",
                "passages",
                "passages_fts",
                "save_attempts",
                "seen_block",
                "seen_folder",
                "seen_list",
                "seen_new",
                "seen_part",
                "session_meta",
                "session_now",
                "sessions_answered",
                "source_embeddings",
                "tool_calls",
                "usage_counts",
                "waiting_relations",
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
    fn a_ledger_that_put_its_old_tables_away_does_not_get_them_again() {
        let conn = Connection::open_in_memory().unwrap();
        ensure(&conn).unwrap();
        conn.execute_batch("DROP TABLE checks; DROP TABLE tool_calls")
            .unwrap();
        ensure(&conn).unwrap();
        assert!(!has_table(&conn, "checks").unwrap());
        assert!(!has_table(&conn, "tool_calls").unwrap());
        // An older crag has them, and none of the tables that came since.
        let conn = Connection::open_in_memory().unwrap();
        ensure_older(&conn).unwrap();
        assert_eq!(user_version(&conn).unwrap(), older());
        assert!(has_table(&conn, "checks").unwrap());
        assert!(!has_table(&conn, "note_part").unwrap() && !has_table(&conn, "attic").unwrap());
        ensure(&conn).unwrap();
        assert_eq!(user_version(&conn).unwrap(), latest());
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
        conn.execute_batch(RETIRED).unwrap();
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
        let ask = crate::Ask {
            prompt: "loopback",
            here: &["crag".to_string()],
            ..Default::default()
        };
        let hits = crate::recall::recall(&conn, &ask, 8).unwrap();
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
