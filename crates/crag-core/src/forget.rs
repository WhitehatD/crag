//! Erasing what crag recorded: one session, or everything about a folder.
//!
//! Of a folder goes what [`crate::keep`] would have left out if crag had been kept
//! out of it from the start. The same function decides both, so what a person
//! erases and what they keep out are the same things: what was seen in the folder,
//! a call from elsewhere that went into it with the rest of its turn, and what a
//! session did after something was typed there.
//!
//! The words have to leave the file, and a deleted row does not do that by itself.
//! SQLite leaves it in unused parts of the file, a full-text index only marks its
//! words as deleted, and the write-ahead log holds the pages as they were. So the
//! change overwrites what it deletes ([`forget`]). Then the indexes are made anew
//! from what is left, the whole file is written anew, and the log is emptied
//! ([`finish`]). Only writing the file anew reaches the copies an earlier version
//! left behind when it moved a row. It takes about three seconds for 100 MB and for
//! that time up to three times the disk space of the ledger, and nobody else can write
//! while the file is written. What could not be done is written down, and the next
//! call does it ([`is_owed`]).
//!
//! Notes stay unless they are asked for: somebody chose to keep them. One that is
//! signed goes through [`record::delete`], like any other deletion.

use crate::keep::{self, Folder, Moment, Past, Rules, Said};
use crate::observe::{passages, Seen as Kind};
use crate::read::tool_log::conversation;
use crate::record::{self, Deleted, Install};
use crate::store::schema::has_table;
use crate::store::{self, stamp};
use anyhow::{bail, Result};
use rusqlite::{params, Connection};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

/// What to erase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    /// The session with this id, and those that continue it or that it continues.
    Session(String),
    Folder(Folder),
}

/// What the record holds of one session, or what is erased of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    /// `None` when the agent gave none.
    pub id: Option<String>,
    pub agent: Option<String>,
    /// Where it was last.
    pub folder: String,
    pub first: String,
    pub last: String,
    pub count: usize,
}

/// A note that was saved in what is erased.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub id: i64,
    /// Its headline, or how it begins.
    pub says: String,
    /// The core it is in, when others can have that.
    pub shared: Option<String>,
}

/// What [`forget`] would erase.
#[derive(Debug, Default)]
pub struct Found {
    /// The newest first.
    pub sessions: Vec<Seen>,
    pub typed: usize,
    pub answers: usize,
    pub calls: usize,
    /// How many of them all were seen outside the folder.
    pub elsewhere: usize,
    pub notes: Vec<Note>,
    observations: Vec<i64>,
    /// The sessions nothing is left of.
    whole: BTreeSet<String>,
    /// Every session that loses something, and for what came without one its
    /// folder.
    touched: BTreeSet<String>,
    /// Those of them that lose something that was said.
    spoke: BTreeSet<String>,
    /// The folders a session was in, from when to when.
    stays: BTreeMap<String, (u64, u64)>,
    /// The projects that are nowhere but in the folder.
    projects: Vec<String>,
}

impl Found {
    pub fn is_empty(&self) -> bool {
        self.observations.is_empty() && self.whole.is_empty() && self.notes.is_empty()
    }
}

/// What came of it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Done {
    /// The notes whose words were erased.
    pub notes: Vec<(i64, Deleted)>,
    /// Why the files of the ledger can still hold the words. `None` when they do
    /// not.
    pub left: Option<String>,
}

// --- Looking

/// The sessions on record, the one that was used last first.
pub fn sessions(conn: &Connection, limit: usize) -> Result<Vec<Seen>> {
    let mut stmt = conn.prepare(
        "WITH s AS (SELECT session_id, MIN(id) AS first, MAX(id) AS last, COUNT(*) AS n
                      FROM observations WHERE session_id IS NOT NULL GROUP BY session_id)
         SELECT s.session_id, z.harness, z.folder, a.seen_at, z.seen_at, s.n
           FROM s JOIN observations a ON a.id = s.first JOIN observations z ON z.id = s.last
          ORDER BY z.seen_at DESC, z.id DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit as i64], |r| {
        Ok(Seen {
            id: r.get(0)?,
            agent: r.get(1)?,
            folder: r.get(2)?,
            first: r.get(3)?,
            last: r.get(4)?,
            count: r.get::<_, i64>(5)? as usize,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// How much the record has from a folder, which it can keep when crag is kept out
/// from now on.
pub fn held(conn: &Connection, crag_home: &Path, folder: &Folder) -> Result<usize> {
    if !has_table(conn, "observations")? {
        return Ok(0);
    }
    let rules = Rules::only(folder, crag_home);
    let within = Within::of(&rules);
    let mut stmt = conn.prepare("SELECT folder, COUNT(*) FROM observations GROUP BY folder")?;
    let mut held = 0;
    for row in stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))? {
        let (place, count): (String, i64) = row?;
        if within.has(&place) {
            held += count as usize;
        }
    }
    Ok(held)
}

/// The tables that say in which session something happened, and how they call it.
/// Every row of a session that is erased goes from all of them.
const BY_SESSION: [(&str, &str); 9] = [
    ("tool_calls", "session_id"),
    ("working_set", "session_id"),
    ("session_meta", "session_uuid"),
    ("notes_shown", "session_id"),
    ("note_edits", "session_id"),
    ("check_results", "session_id"),
    ("fact_deliveries", "session_id"),
    ("sessions_answered", "session_id"),
    ("post_tool_shown", "session_id"),
];

/// Those of [`BY_SESSION`] that hold what a session did. They have no folder, so
/// they go also for a session that only loses a part.
const WHAT_IT_DID: [&str; 2] = ["tool_calls", "working_set"];

/// The session a person names by its id or by how that begins.
pub fn session_named(conn: &Connection, word: &str) -> Result<String> {
    let mut found = BTreeSet::new();
    let tables = std::iter::once(("observations", "session_id")).chain(BY_SESSION);
    for (table, column) in tables {
        if !has_table(conn, table)? {
            continue;
        }
        let sql = format!(
            "SELECT DISTINCT {column} FROM {table}
              WHERE {column} IS NOT NULL AND substr({column}, 1, length(?1)) = ?1 LIMIT 3"
        );
        for id in conn.prepare(&sql)?.query_map([word], |r| r.get(0))? {
            found.insert(id?);
        }
    }
    if found.contains(word) {
        return Ok(word.into());
    }
    let mut found = found.into_iter();
    match (found.next(), found.next()) {
        (Some(id), None) if !word.is_empty() => Ok(id),
        (Some(first), Some(second)) => {
            bail!("more than one session begins with {word:?}: {first}, {second}. Give more of it")
        }
        _ => bail!("there is no session {word:?} on record"),
    }
}

/// One row of the record.
struct Row {
    id: i64,
    folder: String,
    agent: Option<String>,
    kind: String,
    subject: String,
    text: String,
    at: String,
}

fn rows(conn: &Connection, session: Option<&str>, mut each: impl FnMut(Row)) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, folder, harness, seen, COALESCE(subject, ''), text, seen_at
           FROM observations WHERE session_id IS ?1 ORDER BY id",
    )?;
    let mut rows = stmt.query([session])?;
    while let Some(r) = rows.next()? {
        each(Row {
            id: r.get(0)?,
            folder: r.get(1)?,
            agent: r.get(2)?,
            kind: r.get(3)?,
            subject: r.get(4)?,
            text: r.get(5)?,
            at: r.get(6)?,
        });
    }
    Ok(())
}

fn strings(conn: &Connection, sql: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(sql)?;
    let all = stmt.query_map([], |r| r.get(0))?;
    Ok(all.collect::<rusqlite::Result<_>>()?)
}

/// The strings in the arguments of a call that were recorded as JSON. Else the
/// record has a command or a path.
fn arguments(subject: &str) -> Option<Vec<String>> {
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::String(s) => out.push(s.clone()),
            serde_json::Value::Array(all) => all.iter().for_each(|v| walk(v, out)),
            serde_json::Value::Object(all) => all.values().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let object = serde_json::from_str(subject).ok().filter(|v| {
        let v: &serde_json::Value = v;
        v.is_object()
    })?;
    let mut out = Vec::new();
    walk(&object, &mut out);
    Some(out)
}

/// The folder that is erased, as the record can be asked about it.
struct Within<'r> {
    past: Past<'r>,
}

impl<'r> Within<'r> {
    fn of(rules: &'r Rules) -> Within<'r> {
        Within {
            past: Past::of_record(rules),
        }
    }

    fn has(&self, folder: &str) -> bool {
        let places = [PathBuf::from(folder)];
        let m = Moment {
            places: &places,
            ..Moment::default()
        };
        self.past.may_alone(&m).is_err()
    }

    fn is_named_in(&self, command: &str) -> bool {
        let said = Said {
            command,
            ..Said::default()
        };
        let m = Moment {
            said,
            ..Moment::default()
        };
        self.past.may_alone(&m).is_err()
    }

    /// Whether a row goes, by itself or by what came before it in its session.
    fn takes(&mut self, session: Option<&str>, row: &Row) -> bool {
        let places = [PathBuf::from(&row.folder)];
        let values = arguments(&row.subject);
        let m = Moment {
            session,
            places: &places,
            typed: row.kind == Kind::Message.as_str(),
            said: Said {
                command: if values.is_some() { "" } else { &row.subject },
                values: values.as_deref().unwrap_or_default(),
                text: &row.text,
            },
            ..Moment::default()
        };
        self.past.may(&m).is_err()
    }
}

/// What [`forget`] would erase, as the ledger is now.
pub fn look(conn: &Connection, crag_home: &Path, what: &What) -> Result<Found> {
    let mut found = Found::default();
    match what {
        What::Session(id) => {
            let ids = conversation(conn, id)?;
            for id in &ids {
                take(conn, &mut found, Some(id), |_| true, |_| false)?;
            }
            found.whole.extend(ids);
        }
        What::Folder(folder) => {
            let rules = Rules::only(folder, crag_home);
            let mut within = Within::of(&rules);
            let here = Within::of(&rules);
            let sql = "SELECT DISTINCT session_id FROM observations WHERE session_id IS NOT NULL";
            let mut sessions: Vec<Option<String>> =
                strings(conn, sql)?.into_iter().map(Some).collect();
            sessions.push(None);
            for id in &sessions {
                let id = id.as_deref();
                take(
                    conn,
                    &mut found,
                    id,
                    |row| within.takes(id, row),
                    |f| !here.has(f),
                )?;
            }
            // Sessions of which only the beginning is known.
            let mut stmt = conn.prepare(
                "SELECT session_uuid, cwd FROM session_meta m WHERE cwd IS NOT NULL AND NOT EXISTS
                     (SELECT 1 FROM observations o WHERE o.session_id = m.session_uuid)",
            )?;
            let known = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            for known in known.collect::<rusqlite::Result<Vec<(String, String)>>>()? {
                if within.has(&known.1) {
                    found.whole.insert(known.0);
                }
            }
            found.projects = projects(conn, &within)?;
        }
    }
    found.sessions.sort_by(|a, b| b.last.cmp(&a.last));
    found.notes = notes(conn, what, crag_home, &found)?;
    Ok(found)
}

/// Adds the rows of one session that go.
fn take(
    conn: &Connection,
    found: &mut Found,
    session: Option<&str>,
    mut goes: impl FnMut(&Row) -> bool,
    is_elsewhere: impl Fn(&str) -> bool,
) -> Result<()> {
    let mut stays = false;
    let mut seen: BTreeMap<String, Seen> = BTreeMap::new();
    let mut elsewhere: BTreeMap<String, bool> = BTreeMap::new();
    rows(conn, session, |row| {
        if !goes(&row) {
            stays = true;
            return;
        }
        match row.kind.as_str() {
            "message" => found.typed += 1,
            "reply" => found.answers += 1,
            _ => found.calls += 1,
        }
        found.observations.push(row.id);
        let is_elsewhere = *elsewhere
            .entry(row.folder.clone())
            .or_insert_with(|| is_elsewhere(&row.folder));
        found.elsewhere += usize::from(is_elsewhere);
        if let Some(at) = stamp::parse_iso_micros(&row.at) {
            let (from, to) = found.stays.entry(row.folder.clone()).or_insert((at, at));
            (*from, *to) = ((*from).min(at), (*to).max(at));
        }
        // What came without a session is told apart by its folder.
        let whose = session.unwrap_or(&row.folder).to_string();
        if row.kind != Kind::Tool.as_str() {
            found.spoke.insert(whose.clone());
        }
        let one = seen.entry(whose).or_insert_with(|| Seen {
            id: session.map(String::from),
            agent: row.agent.clone(),
            folder: String::new(),
            first: row.at.clone(),
            last: String::new(),
            count: 0,
        });
        one.folder = row.folder;
        one.last = row.at;
        one.count += 1;
    })?;
    if let (Some(id), false, false) = (session, stays, seen.is_empty()) {
        found.whole.insert(id.into());
    }
    found.touched.extend(seen.keys().cloned());
    found.sessions.extend(seen.into_values());
    Ok(())
}

/// The projects crag saw only in the folder. A name that is also used elsewhere
/// says nothing about where something was.
fn projects(conn: &Connection, within: &Within) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT project, folder FROM observations WHERE project IS NOT NULL
          UNION SELECT DISTINCT project, cwd FROM session_meta WHERE cwd IS NOT NULL",
    )?;
    let mut only_here: BTreeMap<String, bool> = BTreeMap::new();
    let known = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    for known in known {
        let (project, folder): (String, String) = known?;
        if !project.is_empty() {
            let is_here = within.has(&folder);
            *only_here.entry(project).or_insert(true) &= is_here;
        }
    }
    let here = only_here.into_iter().filter(|(_, is_here)| *is_here);
    Ok(here.map(|(project, _)| project).collect())
}

/// The notes this ledger saved in what is erased. A note somebody else wrote is
/// never one of them.
fn notes(conn: &Connection, what: &What, crag_home: &Path, found: &Found) -> Result<Vec<Note>> {
    let mut ids: BTreeSet<i64> = BTreeSet::new();
    let mut add = |sql: &str, given: &str| -> Result<()> {
        for id in conn.prepare_cached(sql)?.query_map([given], |r| r.get(0))? {
            ids.insert(id?);
        }
        Ok(())
    };
    for session in &found.whole {
        for sql in [
            "SELECT note_id FROM note_edits WHERE session_id = ?1",
            "SELECT note_id FROM note_origin WHERE session_id = ?1",
            // What was signed names the session among the words of its entry.
            "SELECT o.note_id FROM note_origin o JOIN record_entries e ON e.n = o.entry
              WHERE e.payload IS NOT NULL AND instr(e.payload, CAST(?1 AS BLOB)) > 0",
        ] {
            add(sql, session)?;
        }
    }
    for project in &found.projects {
        add("SELECT id FROM insights WHERE project = ?1", project)?;
    }
    if let What::Folder(folder) = what {
        let rules = Rules::only(folder, crag_home);
        let within = Within::of(&rules);
        let sql = "SELECT DISTINCT folder FROM save_attempts
                    WHERE folder IS NOT NULL AND note_id IS NOT NULL";
        for folder in strings(conn, sql)? {
            if within.has(&folder) {
                let sql = "SELECT note_id FROM save_attempts
                            WHERE folder = ?1 AND note_id IS NOT NULL";
                add(sql, &folder)?;
            }
        }
    }
    // The key of an entry this ledger wrote is one of its own.
    let mut stmt = conn.prepare(
        "SELECT i.headline, i.content, c.name, c.shared FROM insights i
           LEFT JOIN note_origin o ON o.note_id = i.id
           LEFT JOIN cores c ON c.n = o.core
           LEFT JOIN record_entries e ON e.n = o.entry
           LEFT JOIN record_writers w ON w.w = e.writer
          WHERE i.id = ?1 AND i.origin = 'ledger' AND i.status IS NOT 'deleted'
            AND (o.entry IS NULL OR w.tip IS NOT NULL)",
    )?;
    let mut notes = Vec::new();
    for id in ids {
        type Said = (Option<String>, String, Option<String>, Option<bool>);
        let read = |r: &rusqlite::Row| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?));
        for said in stmt.query_map([id], read)? {
            let (headline, story, core, is_shared): Said = said?;
            let says = headline.filter(|line| !line.trim().is_empty());
            notes.push(Note {
                id,
                says: crate::words::clip(&says.unwrap_or(story), 100),
                shared: core.filter(|_| is_shared == Some(true)),
            });
        }
    }
    Ok(notes)
}

// --- Erasing

/// Erases it, and with `with_notes` the words of the notes that were saved in it.
///
/// Before anything goes it is written down that it was forgotten
/// ([`keep::change`]). A session records nothing more from then on, also while its
/// agent is open, and what a hook is just writing down is either refused or erased
/// here. No import brings any of it back.
pub fn forget(
    conn: &Connection,
    install: &Install,
    crag_home: &Path,
    what: &What,
    with_notes: bool,
) -> Result<Done> {
    match what {
        What::Session(id) => {
            let ids = conversation(conn, id)?;
            keep::change(crag_home, |kept| kept.forget_sessions(&ids))?;
        }
        What::Folder(folder) => {
            let now = stamp::now_micros();
            keep::change(crag_home, |kept| kept.forget_folder(folder, now))?;
        }
    }
    // Without a write-ahead log SQLite copies what it is about to overwrite into
    // another file first. Whoever else has the ledger open can keep it from having
    // one, and then it goes without.
    let _ = conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()));
    // Large changes are kept apart until they are done, else in a file as well.
    conn.execute_batch("PRAGMA temp_store = MEMORY")?;
    let mut done = Done::default();
    let change = record::begin(conn)?;
    let found = look(&change, crag_home, what)?;
    erase(&change, crag_home, what, &found)?;
    if with_notes {
        for note in &found.notes {
            let deleted = record::delete(&change, install, note.id)?;
            done.notes.push((note.id, deleted));
        }
    }
    owe(&change)?;
    change.commit()?;
    conn.execute_batch("PRAGMA temp_store = DEFAULT")?;
    done.left = finish(conn)?;
    Ok(done)
}

fn erase(conn: &Connection, crag_home: &Path, what: &What, found: &Found) -> Result<()> {
    let mut words = conn.prepare(
        "INSERT INTO observations_fts (observations_fts, rowid, subject, text)
         SELECT 'delete', id, COALESCE(subject, ''), text FROM observations WHERE id = ?1",
    )?;
    let mut row = conn.prepare("DELETE FROM observations WHERE id = ?1")?;
    for id in &found.observations {
        words.execute([id])?;
        row.execute([id])?;
    }
    let spoke: Vec<String> = found.spoke.iter().cloned().collect();
    passages::rebuild_sessions(conn, &spoke)?;
    for session in &spoke {
        // A daemon has the vectors in memory by the number of their passage, and
        // makes these anew.
        let sql = "UPDATE passages SET vector = NULL WHERE session_key = ?1";
        conn.execute(sql, [session])?;
    }

    for session in &found.whole {
        for (table, column) in BY_SESSION {
            if has_table(conn, table)? {
                conn.execute(
                    &format!("DELETE FROM {table} WHERE {column} = ?1"),
                    [session],
                )?;
            }
        }
        for sql in [
            "UPDATE session_meta SET continues = NULL WHERE continues = ?1",
            "UPDATE note_origin SET session_id = NULL WHERE session_id = ?1",
            "UPDATE harness_sightings SET last_session = NULL, last_cwd = NULL
              WHERE last_session = ?1",
        ] {
            conn.execute(sql, [session])?;
        }
    }
    for session in &found.touched {
        for table in WHAT_IT_DID {
            conn.execute(
                &format!("DELETE FROM {table} WHERE session_id = ?1"),
                [session],
            )?;
        }
    }
    match what {
        What::Session(_) => by_time(conn, found)?,
        What::Folder(folder) => by_folder(conn, crag_home, folder, found)?,
    }
    Ok(())
}

/// How long before and after what was seen of a session something is still taken
/// for its own, in microseconds: a search or a save leaves nothing in the record.
const AROUND: u64 = 120_000_000;

/// Tables that know a folder and a time, and no session: what was there while the
/// session was.
fn by_time(conn: &Connection, found: &Found) -> Result<()> {
    for (folder, (from, to)) in &found.stays {
        let from = stamp::iso_of_micros(from.saturating_sub(AROUND));
        let to = stamp::iso_of_micros(to + AROUND);
        for sql in [
            "DELETE FROM notes_shown_in WHERE folder = ?1 AND shown_at BETWEEN ?2 AND ?3",
            "DELETE FROM git_watermarks WHERE repo_path = ?1 AND updated_at BETWEEN ?2 AND ?3",
            "UPDATE save_attempts SET folder = NULL WHERE folder = ?1 AND at BETWEEN ?2 AND ?3",
        ] {
            conn.execute(sql, params![folder, from, to])?;
        }
    }
    Ok(())
}

/// Tables that know a folder: whatever is about it.
fn by_folder(conn: &Connection, crag_home: &Path, folder: &Folder, found: &Found) -> Result<()> {
    let rules = Rules::only(folder, crag_home);
    let within = Within::of(&rules);
    for (table, column, change) in [
        ("notes_shown_in", "folder", "DELETE FROM notes_shown_in"),
        ("git_watermarks", "repo_path", "DELETE FROM git_watermarks"),
        (
            "save_attempts",
            "folder",
            "UPDATE save_attempts SET folder = NULL",
        ),
        (
            "harness_sightings",
            "last_cwd",
            "UPDATE harness_sightings SET last_cwd = NULL, last_session = NULL",
        ),
        // The session goes on in what it did elsewhere.
        (
            "session_meta",
            "cwd",
            "UPDATE session_meta SET cwd = NULL, project = ''",
        ),
    ] {
        let sql = format!("SELECT DISTINCT {column} FROM {table} WHERE {column} IS NOT NULL");
        for here in strings(conn, &sql)?.iter().filter(|here| within.has(here)) {
            conn.execute(&format!("{change} WHERE {column} = ?1"), [here])?;
        }
    }
    let mut calls = conn.prepare("SELECT id, subject FROM tool_calls WHERE subject IS NOT NULL")?;
    let calls = calls.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    for call in calls.collect::<rusqlite::Result<Vec<(i64, String)>>>()? {
        if within.is_named_in(&call.1) {
            conn.execute("DELETE FROM tool_calls WHERE id = ?1", [call.0])?;
        }
    }
    for project in &found.projects {
        for table in ["tool_calls", "working_set", "note_edits"] {
            conn.execute(
                &format!("DELETE FROM {table} WHERE project = ?1"),
                [project],
            )?;
        }
        instruction_files(conn, project)?;
    }
    Ok(())
}

/// What versions before 1.0 kept of the instruction files of a project: where they
/// are, what they state, and what was answered about that.
fn instruction_files(conn: &Connection, project: &str) -> Result<()> {
    const FILES: &str = "SELECT id FROM insights WHERE origin = 'repo' AND project = ?1";
    let checks = format!("SELECT id FROM checks WHERE insight_id IN ({FILES})");
    let lanes = format!("SELECT id FROM check_lanes WHERE check_id IN ({checks})");
    for (table, column, of) in [
        ("check_results", "check_lane_id", lanes.as_str()),
        ("check_lanes", "check_id", &checks),
        ("check_sites", "check_id", &checks),
        ("corroborations", "check_id", &checks),
        ("fact_cache", "check_id", &checks),
        ("fact_deliveries", "check_id", &checks),
        ("checks", "insight_id", FILES),
        ("extractions", "note_id", FILES),
        ("line_reasons", "source_id", FILES),
        ("source_embeddings", "source_id", FILES),
        ("insights", "id", FILES),
    ] {
        if has_table(conn, table)? {
            let sql = format!("DELETE FROM {table} WHERE {column} IN ({of})");
            conn.execute(&sql, [project])?;
        }
    }
    Ok(())
}

// --- Out of the files

/// What `jobs_done` says while the file has still to be written anew.
const OWED: &str = "the ledger is written anew after a forget";

/// The full-text indexes. Each is made anew from its table, which is the only way
/// that leaves no word behind: merging one can keep a deleted word, marked as such.
const INDEXES: [&str; 3] = ["observations_fts", "passages_fts", "insights_fts"];

/// How long [`finish`] waits for others to let go of the log.
const LOG_WAIT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 20 });

fn owe(conn: &Connection) -> Result<()> {
    let sql = "INSERT OR REPLACE INTO jobs_done (name, done_at) VALUES (?1, ?2)";
    conn.execute(sql, [OWED, &stamp::utcnow_iso()])?;
    record::may_be_in_log(conn)
}

/// Whether erased words can still be in the files of the ledger.
pub fn is_owed(conn: &Connection) -> Result<bool> {
    let sql = "SELECT 1 FROM jobs_done WHERE name = ?1";
    Ok(conn.prepare(sql)?.exists([OWED])? || record::has_erased_in_log(conn)?)
}

/// Writes the ledger anew without what was erased, and empties its log, if that is
/// owed. Says why it could not, and then the next call tries again. Nothing that is
/// kept depends on it.
pub fn finish(conn: &Connection) -> Result<Option<String>> {
    let owed = conn
        .prepare("SELECT 1 FROM jobs_done WHERE name = ?1")?
        .exists([OWED])?;
    if owed {
        let anew = INDEXES.map(|index| format!("INSERT INTO {index} ({index}) VALUES ('rebuild')"));
        // Each for itself, so that others get their turn to write between them, and
        // with the log emptied after each, so that it does not hold all of them.
        for step in anew.iter().map(String::as_str).chain(["VACUUM"]) {
            if let Err(e) = conn.execute_batch(step) {
                return Ok(Some(why_not(&e)));
            }
            store::empty_log(conn, LOG_WAIT / 10)?;
        }
        // The new pages are in the log now, and the old ones still in the file.
        store::together(conn, |conn| {
            conn.execute("DELETE FROM jobs_done WHERE name = ?1", [OWED])?;
            record::may_be_in_log(conn)
        })?;
    }
    if !record::has_erased_in_log(conn)? {
        return Ok(None);
    }
    // Each try writes what it can of the log into the file, so the next has less to
    // do and needs the others to stand still for a shorter time.
    let until = Instant::now() + LOG_WAIT;
    while !store::empty_log(conn, LOG_WAIT / 10)? {
        if Instant::now() >= until {
            return Ok(Some("another program is reading the ledger".into()));
        }
    }
    // This finds it empty, and takes the note of it away.
    record::empty_log(conn)?;
    Ok(None)
}

fn why_not(e: &rusqlite::Error) -> String {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked, DiskFull};
    match e.sqlite_error_code() {
        Some(DiskFull) => "there is not enough room on the disk to write the ledger anew".into(),
        Some(DatabaseBusy | DatabaseLocked) => "another program is writing to the ledger".into(),
        _ => format!("writing the ledger anew failed: {e}"),
    }
}
