//! The ledger's side of bringing history in.
//!
//! One import is one row, open until it is finished. Entries come in small
//! batches, each its own transaction, so an import stopped anywhere keeps
//! what it had and the next one carries on under the same number. Three
//! things keep an event from being recorded twice: its key, held for good in
//! `import_keys`; what crag itself saw of the session live; and, for a second
//! record of a session ([`super::Record`]), which stretch of it another
//! record gave (`import_records`).
//!
//! Taking an import back deletes everything that carries its number and
//! forgets its keys, so the same history can be brought in again.
//!
//! What a person had crag erase one by one ([`crate::forget`]) is still in the agent's
//! own file. Each is kept from coming back by what [`never_again`] writes down of it,
//! under an import that is none and is never taken back.

use super::claude_code::COMMAND;
use super::{Entry, Record, Source};
use crate::index::seen::{self, Row, Which};
use crate::observe::{insert, Seen, OPERATOR};
use crate::session::{self, Did};
use crate::store::stamp::{iso_of_micros, parse_iso_micros, utcnow_iso};
use crate::store::together;
use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;

/// Two records of one session put the same event at times this close. An
/// agent stamps a turn a moment before or after its hook runs, and a copy
/// keeps a turn's time to the second.
const AROUND: u64 = 15_000_000;

/// How new an entry can be for the hook that records it live to be still to come. An agent
/// writes an answer down a moment before it says that its turn has ended. What the hook does
/// not bring by then a later import does.
const COMING: u64 = 60_000_000;

/// A stretch of time in a session, in microseconds since the epoch.
type Stretch = (u64, u64);

/// The import what was erased one by one is written down under. The first real one is 1.
const ERASED: i64 = 0;

/// The source in `import_records` that says from when to when crag saw something of a
/// session live which was erased since.
const SEEN_LIVE: &str = "(erased)";

fn within((from, until): Stretch, at: u64) -> bool {
    (from.saturating_sub(AROUND)..=until.saturating_add(AROUND)).contains(&at)
}

/// What another source gave of a session.
#[derive(Clone, Copy)]
struct Given {
    record: Record,
    /// `None` for all of it.
    stretch: Option<Stretch>,
}

impl Given {
    /// Whether it holds `e`, which happened at `at`. A log holds only what
    /// the person typed: a copy still has the answers and calls to add.
    fn holds(&self, e: &Entry, at: u64) -> bool {
        self.stretch.is_none_or(|s| within(s, at)) && (self.record != Record::Log || typed(e))
    }
}

/// Something the person typed, a command among it.
fn typed(e: &Entry) -> bool {
    e.seen.seen == Seen::Message && matches!(e.seen.said_by.as_deref(), Some(OPERATOR | COMMAND))
}

/// What sources other than `source` gave of `session`.
fn given(conn: &Connection, agent: &str, session: &str, source: &str) -> Result<Vec<Given>> {
    let rows = conn
        .prepare_cached(
            "SELECT record, since, until FROM import_records
              WHERE harness = ?1 AND session_id = ?2 AND source != ?3",
        )?
        .query_map(params![agent, session, source], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, Option<i64>>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(record, since, until)| {
            Ok(Given {
                record: serde_json::from_value(record.into())?,
                stretch: since.zip(until).map(|(a, b)| (a as u64, b as u64)),
            })
        })
        .collect()
}

/// One import, as listed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Import {
    pub id: i64,
    pub started_at: String,
    /// `None` while it is open: running, or stopped before its end.
    pub finished_at: Option<String>,
    /// Being taken back, and stopped before that was done.
    pub leaving: bool,
    pub entries: i64,
    pub sessions: i64,
}

/// A source read to its end, and what it looked like.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Done {
    pub agent: String,
    pub source: String,
    pub stamp: String,
    /// The session it holds all of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

impl Done {
    /// The mark of `source`, which gave `entries`. One that gave none (a
    /// session opened and closed) is no record of its session, and neither is
    /// a subagent's file: the prompts a second record has of it still count.
    pub fn of(agent: &str, source: &Source, entries: usize) -> Self {
        let whole = source.counted && entries > 0;
        Done {
            agent: agent.into(),
            source: source.id.clone(),
            stamp: source.stamp.clone(),
            session: source.session.clone().filter(|_| whole),
        }
    }
}

/// What one batch came to.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Added {
    pub added: usize,
    /// Brought in before.
    pub known: usize,
    /// Of a stretch crag recorded live.
    pub live: usize,
    /// Of a second record, where another one had it.
    pub second: usize,
}

impl std::ops::AddAssign for Added {
    fn add_assign(&mut self, o: Self) {
        self.added += o.added;
        self.known += o.known;
        self.live += o.live;
        self.second += o.second;
    }
}

/// The open import, or a new one when none is, and every source already
/// read to its end.
pub fn begin(conn: &Connection) -> Result<(i64, Vec<Done>)> {
    let leaving: Option<i64> = conn
        .query_row(
            "SELECT id FROM imports WHERE state = 'leaving' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = leaving {
        bail!("import {id} is being taken back: finish that first with `crag import --undo {id}`");
    }
    let open: Option<i64> = conn
        .query_row(
            "SELECT id FROM imports WHERE state = 'open' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let id = match open {
        Some(id) => id,
        None => {
            conn.execute(
                "INSERT INTO imports (started_at, state) VALUES (?1, 'open')",
                [utcnow_iso()],
            )?;
            conn.last_insert_rowid()
        }
    };
    let done = conn
        .prepare("SELECT harness, source, stamp FROM import_sources")?
        .query_map([], |r| {
            Ok(Done {
                agent: r.get(0)?,
                source: r.get(1)?,
                stamp: r.get(2)?,
                session: None,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok((id, done))
}

/// Record `entries` of the source `source` under import `id`, each once,
/// and with `done` that the source was read to its end. One transaction, or part
/// of the caller's.
///
/// `project` says which project a folder is, as live recording asks it.
pub fn add(
    conn: &Connection,
    id: i64,
    source: &str,
    entries: &[Entry],
    done: Option<&Done>,
    project: &dyn Fn(&str) -> Option<String>,
) -> Result<Added> {
    together(conn, |tx| added(tx, id, source, entries, done, project))
}

fn added(
    tx: &Connection,
    id: i64,
    source: &str,
    entries: &[Entry],
    done: Option<&Done>,
    project: &dyn Fn(&str) -> Option<String>,
) -> Result<Added> {
    let state: Option<String> = tx
        .query_row("SELECT state FROM imports WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    if state.as_deref() != Some("open") {
        bail!("import {id} is not open: it was finished or taken back meanwhile");
    }
    let mut out = Added::default();
    let any_erased = tx
        .prepare_cached("SELECT 1 FROM import_keys WHERE import_id = ?1")?
        .exists([ERASED])?;
    let mut live: HashMap<(String, String), Option<Stretch>> = HashMap::new();
    let mut others: HashMap<(String, String), Vec<Given>> = HashMap::new();
    let mut gave: HashMap<(String, String), (Record, Stretch)> = HashMap::new();
    let mut last: HashMap<String, Last> = HashMap::new();
    for e in entries {
        let agent = e.seen.harness.clone().unwrap_or_default();
        let session = e.seen.session_id.clone().unwrap_or_default();
        let who = (agent, session);
        // The key first: most of a second run is known, and nothing else
        // needs asking about it.
        let key = digest(&who.0, &e.key);
        let known: bool = tx
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM import_keys WHERE key = ?1)")?
            .query_row([&key[..]], |r| r.get(0))?;
        let at = parse_iso_micros(&e.at);
        // Only a whole record says of itself, when it is done, what it gave.
        let mut had = |who: &(String, String), at: u64| {
            if !e.record.is_own() {
                let g = gave.entry(who.clone()).or_insert((e.record, (at, at)));
                g.1 = (g.1 .0.min(at), g.1 .1.max(at));
            }
        };
        if known {
            if let Some(at) = at {
                had(&who, at);
            }
            out.known += 1;
            continue;
        }
        let Some(at) = at else {
            continue;
        };
        if any_erased && was_erased(tx, e, at)? {
            had(&who, at);
            out.known += 1;
            continue;
        }
        if e.record.is_second() {
            if !others.contains_key(&who) {
                let all = given(tx, &who.0, &who.1, source)?;
                others.insert(who.clone(), all);
            }
            if others[&who].iter().any(|g| g.holds(e, at)) {
                out.second += 1;
                continue;
            }
        }
        let seen_live = match live.get(&who) {
            Some(w) => *w,
            None => {
                let w = live_window(tx, &who.0, &who.1)?;
                live.insert(who.clone(), w);
                w
            }
        };
        let is_coming = at > crate::store::stamp::now_micros().saturating_sub(COMING);
        if seen_live.is_some_and(|w| within(w, at) || is_coming) {
            out.live += 1;
            continue;
        }
        let mut o = e.seen.clone();
        o.project = project(&o.folder);
        if insert(tx, &o, &iso_of_micros(at), Some(id))?.is_some() {
            if seen_live.is_none() && !who.1.is_empty() {
                last.entry(who.1.clone()).or_default().take(&o, at);
            }
            tx.prepare_cached("INSERT INTO import_keys (key, import_id) VALUES (?1, ?2)")?
                .execute(params![&key[..], id])?;
            had(&who, at);
            out.added += 1;
        }
    }
    for (session, last) in last {
        last.keep(tx, &session)?;
    }
    let gave = gave
        .iter()
        .map(|((agent, session), (record, s))| (agent, session, *record, Some(*s)));
    let whole = done
        .and_then(|d| Some((&d.agent, d.session.as_ref()?)))
        .map(|(agent, session)| (agent, session, Record::Own, None));
    for (agent, session, record, stretch) in gave.chain(whole) {
        let record = serde_json::to_value(record)?;
        // A whole record's row has no times, and MIN and MAX keep it so.
        tx.prepare_cached(
            "INSERT INTO import_records (harness, session_id, source, import_id, record, since, until)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (harness, session_id, source, import_id) DO UPDATE
                SET record = excluded.record,
                    since = MIN(since, excluded.since), until = MAX(until, excluded.until)",
        )?
        .execute(params![
            agent,
            session,
            source,
            id,
            record.as_str(),
            stretch.map(|s| s.0 as i64),
            stretch.map(|s| s.1 as i64),
        ])?;
    }
    // Of a session that is running now there is more to come, and some of it was left out.
    let is_running = |d: &Done| {
        let since = crate::store::stamp::now_micros().saturating_sub(2 * COMING);
        let since = iso_of_micros(since);
        let mut is = false;
        // The last one recorded live is the last one seen.
        seen::newest(tx, &of_live(&d.agent, d.session.as_deref()), |r| {
            is = r.seen_at > since;
            Ok(false)
        })?;
        Ok::<_, anyhow::Error>(is)
    };
    if let Some(d) = done.filter(|d| !is_running(d).unwrap_or(false)) {
        tx.execute(
            "INSERT INTO import_sources (harness, source, stamp, import_id)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (harness, source) DO UPDATE
                SET stamp = excluded.stamp, import_id = excluded.import_id",
            params![d.agent, d.source, d.stamp, id],
        )?;
    }
    Ok(out)
}

/// An event's key as it is kept: 16 bytes of its digest.
fn digest(agent: &str, key: &str) -> [u8; 16] {
    let named = format!("{agent}\0{key}");
    let full = crag_crypto::sha256(crag_crypto::Message::external(named.as_bytes()));
    let mut out = [0; 16];
    out.copy_from_slice(&full[..16]);
    out
}

/// What crag itself recorded of an agent, or of one session of it.
fn of_live<'a>(agent: &'a str, session: Option<&'a str>) -> Which<'a> {
    Which {
        harness: Some(agent),
        session,
        imported: Some(false),
        ..Default::default()
    }
}

/// When crag first and last saw `session` of `agent` itself, what was erased since
/// among it.
fn live_window(conn: &Connection, agent: &str, session: &str) -> Result<Option<Stretch>> {
    let erased = conn
        .prepare_cached(
            "SELECT since, until FROM import_records
              WHERE harness = ?1 AND session_id = ?2 AND source = ?3 AND import_id = ?4",
        )?
        .query_row(params![agent, session, SEEN_LIVE, ERASED], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64))
        })
        .optional()?;
    let mut window: Option<Stretch> = erased;
    seen::newest(conn, &of_live(agent, Some(session)), |r| {
        if let Some(at) = parse_iso_micros(&r.seen_at) {
            let w = window.get_or_insert((at, at));
            *w = (w.0.min(at), w.1.max(at));
        }
        Ok(true)
    })?;
    Ok(window)
}

// --- What was erased one by one

/// What an import finds an erased entry by: whose it was, what kind of thing, and when.
/// Never what it said: a digest of a few words tells whoever guesses them that they are
/// right.
struct Mark<'a> {
    agent: &'a str,
    /// Its session. A tool that names none has at least a folder.
    whose: (&'static str, &'a str),
    seen: &'a str,
    tool: &'a str,
    at: u64,
}

impl Mark<'_> {
    /// At the very time, as the same record of a session has it at every read.
    fn exact(&self) -> [u8; 16] {
        let (of, id) = self.whose;
        let (seen, tool, at) = (self.seen, self.tool, self.at);
        digest(
            self.agent,
            &format!("erased\0{of}\0{id}\0{seen}\0{tool}\0{at}"),
        )
    }

    /// At about that time, as another record of it has it: the stretch of [`AROUND`] it
    /// is in, moved on by `by` of them. `how` says for whom that is enough.
    fn about(&self, how: &str, by: i64) -> [u8; 16] {
        let (of, id) = self.whose;
        let (seen, stretch) = (self.seen, (self.at / AROUND) as i64 + by);
        digest(
            self.agent,
            &format!("erased {how}\0{of}\0{id}\0{seen}\0{stretch}"),
        )
    }
}

/// For whom the time of an erased entry is enough when it is about right: for a second
/// record of the session, or for any.
const SECOND: &str = "second";
const ANY: &str = "any";

/// Writes down of `gone`, which a person had crag erase, what keeps every later import
/// from bringing it back.
///
/// Of what crag saw live an import takes nothing anyway, from the first to the last of
/// it, and that stretch stays as long as it was. What an import brought in is known by
/// its key, but only until that import is taken back.
pub(crate) fn never_again(conn: &Connection, gone: &[Row]) -> Result<()> {
    for row in gone {
        let Some(at) = parse_iso_micros(&row.seen_at) else {
            continue;
        };
        let agent = row.harness.as_deref().unwrap_or_default();
        let session = row.session_id.as_deref().filter(|id| !id.is_empty());
        let import = seen::import_of(conn, row.id)?;
        let mark = Mark {
            agent,
            whose: match session {
                Some(id) => ("session", id),
                None => ("folder", &row.folder),
            },
            seen: &row.seen,
            tool: row.tool.as_deref().unwrap_or_default(),
            at,
        };
        let is_exact = match (import, session) {
            (None, Some(session)) => {
                conn.prepare_cached(
                    "INSERT INTO import_records
                         (harness, session_id, source, import_id, record, since, until)
                     VALUES (?1, ?2, ?3, ?4, 'own', ?5, ?5)
                     ON CONFLICT (harness, session_id, source, import_id) DO UPDATE
                        SET since = MIN(since, excluded.since),
                            until = MAX(until, excluded.until)",
                )?
                .execute(params![agent, session, SEEN_LIVE, ERASED, at as i64])?;
                continue;
            }
            (Some(import), Some(session)) => !only_a_copy(conn, agent, session, import)?,
            (_, None) => false,
        };
        let how = if is_exact { SECOND } else { ANY };
        let about = [-1, 0, 1].map(|by| mark.about(how, by));
        for key in about.into_iter().chain([mark.exact()]) {
            conn.prepare_cached(
                "INSERT OR IGNORE INTO import_keys (key, import_id) VALUES (?1, ?2)",
            )?
            .execute(params![&key[..], ERASED])?;
        }
    }
    Ok(())
}

/// Whether all `import` had of a session was a second record of it, which has other
/// times than the agent's own.
fn only_a_copy(conn: &Connection, agent: &str, session: &str, import: i64) -> Result<bool> {
    let mut stmt = conn.prepare_cached(
        "SELECT record FROM import_records
          WHERE harness = ?1 AND session_id = ?2 AND import_id = ?3",
    )?;
    let mut is = false;
    for record in stmt.query_map(params![agent, session, import], |r| r.get::<_, String>(0))? {
        let record: Record = serde_json::from_value(record?.into())?;
        if !record.is_second() {
            return Ok(false);
        }
        is = true;
    }
    Ok(is)
}

/// Whether `e`, which happened at `at`, is something a person had crag erase.
fn was_erased(conn: &Connection, e: &Entry, at: u64) -> Result<bool> {
    let o = &e.seen;
    let folder = crate::observe::folder_key(&o.folder);
    let of = |whose| Mark {
        agent: o.harness.as_deref().unwrap_or_default(),
        whose,
        seen: o.seen.as_str(),
        tool: o.tool.as_deref().unwrap_or_default(),
        at,
    };
    let session = of(("session", o.session_id.as_deref().unwrap_or_default()));
    let mut keys = vec![
        session.exact(),
        session.about(ANY, 0),
        of(("folder", &folder)).about(ANY, 0),
    ];
    if e.record.is_second() {
        keys.push(session.about(SECOND, 0));
    }
    let mut known = conn.prepare_cached("SELECT 1 FROM import_keys WHERE key = ?1")?;
    for key in keys {
        if known.exists([&key[..]])? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The last of a session that is brought in, so that the next one in its folder is
/// told where work stopped, as it is after a session crag saw itself.
#[derive(Default)]
struct Last {
    at: u64,
    folder: String,
    did: Did,
}

impl Last {
    fn take(&mut self, o: &crate::observe::Observation, at: u64) {
        if at < self.at {
            return;
        }
        self.at = at;
        self.folder = crate::observe::folder_key(&o.folder);
        match o.seen {
            Seen::Message if o.said_by.as_deref() == Some(OPERATOR) => {
                self.did.typed = Some(o.text.clone());
            }
            Seen::Reply => self.did.replied = Some(o.text.clone()),
            _ => {}
        }
    }

    fn keep(&self, conn: &Connection, session: &str) -> Result<()> {
        let at = (self.at / 1_000_000) as i64;
        // Another batch, or another record of it, may have come further.
        match session::read(conn, session)?.is_some_and(|now| now.at > at) {
            true => Ok(()),
            false => session::did(conn, session, &self.folder, at, &self.did),
        }
    }
}

/// The import read everything there was. One that added nothing leaves no
/// row behind.
pub fn finish(conn: &Connection, id: i64) -> Result<()> {
    together(conn, |tx| finished(tx, id))
}

fn finished(tx: &Connection, id: i64) -> Result<()> {
    let used: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM import_keys WHERE import_id = ?1)
             OR EXISTS(SELECT 1 FROM import_sources WHERE import_id = ?1)",
        [id],
        |r| r.get(0),
    )?;
    if used {
        tx.execute(
            "UPDATE imports SET state = 'done', finished_at = ?2 WHERE id = ?1 AND state = 'open'",
            params![id, utcnow_iso()],
        )?;
    } else {
        tx.execute("DELETE FROM imports WHERE id = ?1 AND state = 'open'", [id])?;
    }
    Ok(())
}

/// Every import still in the ledger, newest first.
pub fn list(conn: &Connection) -> Result<Vec<Import>> {
    let mut all: Vec<Import> = conn
        .prepare(
            "SELECT i.id, i.started_at, i.finished_at, i.state,
                    (SELECT COUNT(DISTINCT session_id) FROM import_records r
                      WHERE r.import_id = i.id)
               FROM imports i ORDER BY i.id DESC",
        )?
        .query_map([], |r| {
            Ok(Import {
                id: r.get(0)?,
                started_at: r.get(1)?,
                finished_at: r.get(2)?,
                leaving: r.get::<_, String>(3)? == "leaving",
                entries: 0,
                sessions: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    for import in &mut all {
        import.entries = seen::entries(conn, import.id)?;
    }
    Ok(all)
}

/// What one step of taking an import back removed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Removed {
    pub rows: usize,
    /// Nothing of the import is left.
    pub done: bool,
}

/// How many keys are taken back in one step.
const KEYS: usize = 10_000;

/// Take back at most `n` rows of import `id`, about, or once no row is left some
/// of its keys. Asked again until it is done; an import half taken back takes no
/// more entries, and the next call goes on where this one stopped.
pub fn undo(conn: &Connection, id: i64, n: usize) -> Result<Removed> {
    if conn.execute("UPDATE imports SET state = 'leaving' WHERE id = ?1", [id])? == 0 {
        bail!("there is no import {id}");
    }
    let mut out = Removed::default();
    for (first, last) in seen::spans(conn, id)? {
        // The run says whose the rows are until the last of them is gone.
        let gone = seen::take_out(conn, (first, last), |_| true)?;
        let sessions: std::collections::HashSet<&str> = gone
            .iter()
            .filter_map(|r| r.session_id.as_deref())
            .collect();
        together(conn, |tx| {
            seen::forget_import(tx, first)?;
            for session in sessions {
                forget_session(tx, session)?;
            }
            Ok(())
        })?;
        out.rows += gone.len();
        if out.rows >= n {
            return Ok(out);
        }
    }
    // The keys and the sources last: while any row of the import is
    // left, what it brought in is still known.
    together(conn, |tx| {
        let keys = tx.execute(
            "DELETE FROM import_keys WHERE key IN
                 (SELECT key FROM import_keys WHERE import_id = ?1 LIMIT ?2)",
            params![id, KEYS as i64],
        )?;
        if keys < KEYS {
            // A source this import read first may have grown and been read
            // again by a later one: that mark goes too, or what is taken
            // back here would never be brought in again. Reading a source
            // once more costs time and adds nothing twice.
            tx.execute("DELETE FROM import_sources WHERE import_id >= ?1", [id])?;
            tx.execute("DELETE FROM import_records WHERE import_id = ?1", [id])?;
            tx.execute("DELETE FROM imports WHERE id = ?1", [id])?;
            out.done = true;
        }
        Ok(())
    })?;
    Ok(out)
}

/// Where a session stopped goes with the last of its rows.
fn forget_session(conn: &Connection, session: &str) -> Result<()> {
    let mut any = false;
    let which = Which {
        session: Some(session),
        ..Default::default()
    };
    seen::newest(conn, &which, |_| {
        any = true;
        Ok(false)
    })?;
    if !any {
        conn.prepare_cached("DELETE FROM session_now WHERE session = ?1")?
            .execute([session])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observe::{record_at, Observation};

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    fn said(session: &str, text: &str) -> Observation {
        Observation {
            folder: "D:/w/shop".into(),
            project: None,
            harness: Some("codex".into()),
            session_id: Some(session.into()),
            seen: Seen::Message,
            tool: None,
            subject: None,
            text: text.into(),
            said_by: Some(OPERATOR.into()),
        }
    }

    fn entry(key: &str, session: &str, at: &str, text: &str) -> Entry {
        Entry {
            key: key.into(),
            at: at.into(),
            record: Record::Own,
            seen: said(session, text),
            arguments: Vec::new(),
        }
    }

    fn put(conn: &Connection, id: i64, entries: &[Entry]) -> Added {
        add(conn, id, "f", entries, None, &|_| None).unwrap()
    }

    fn texts(conn: &Connection) -> Vec<String> {
        conn.prepare("SELECT text FROM observations ORDER BY seen_at")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn an_event_is_recorded_once_at_its_own_time_whatever_run_brings_it() {
        let conn = ledger();
        let (id, _) = begin(&conn).unwrap();
        let e = [entry("a", "s", "2026-03-01T10:00:00Z", "in March")];
        assert_eq!(put(&conn, id, &e).added, 1);
        assert_eq!(put(&conn, id, &e).known, 1, "the same batch sent twice");
        finish(&conn, id).unwrap();
        let (next, _) = begin(&conn).unwrap();
        assert_ne!(next, id);
        assert_eq!(put(&conn, next, &e).known, 1);
        finish(&conn, next).unwrap();
        assert_eq!(list(&conn).unwrap().len(), 1, "an empty import leaves none");
        let at: String = conn
            .query_row("SELECT seen_at FROM observations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(at, "2026-03-01T10:00:00.000000+00:00");
    }

    #[test]
    fn a_stopped_import_is_carried_on_under_its_number() {
        let conn = ledger();
        let (id, _) = begin(&conn).unwrap();
        let done = Done {
            agent: "codex".into(),
            source: "one".into(),
            stamp: "1:1".into(),
            session: Some("s".into()),
        };
        add(
            &conn,
            id,
            "one",
            &[entry("a", "s", "2026-03-01T10:00:00Z", "one")],
            Some(&done),
            &|_| None,
        )
        .unwrap();
        let (again, sources) = begin(&conn).unwrap();
        assert_eq!(again, id);
        assert_eq!(
            (&sources[0].source, &sources[0].stamp),
            (&done.source, &done.stamp)
        );
    }

    #[test]
    fn what_crag_saw_live_is_not_brought_in_again_and_what_came_before_it_is() {
        let conn = ledger();
        for (at, t) in [("11:00:00", "live one"), ("11:30:00", "live two")] {
            record_at(
                &conn,
                &said("s", t),
                &format!("2026-03-01T{at}.000000+00:00"),
            )
            .unwrap();
        }
        let (id, _) = begin(&conn).unwrap();
        let got = put(
            &conn,
            id,
            &[
                entry("1", "s", "2026-03-01T10:00:00Z", "before crag"),
                entry("2", "s", "2026-03-01T10:59:58Z", "live one"),
                entry("3", "s", "2026-03-01T11:15:00Z", "between"),
                entry("4", "s", "2026-03-01T12:00:00Z", "after crag"),
                entry("5", "other", "2026-03-01T11:15:00Z", "another session"),
            ],
        );
        assert_eq!((got.added, got.live), (3, 2));
        assert_eq!(
            texts(&conn),
            [
                "before crag",
                "live one",
                "another session",
                "live two",
                "after crag"
            ]
        );
    }

    /// The hook that brings an answer of a session that is running comes a moment after the
    /// agent wrote it down. An import in between leaves it to the hook, and reads the file
    /// again another time.
    #[test]
    fn an_import_while_a_session_runs_leaves_its_last_words_to_the_hook() {
        let conn = ledger();
        let ago =
            |seconds: u64| iso_of_micros(crate::store::stamp::now_micros() - seconds * 1_000_000);
        record_at(&conn, &said("s", "the question"), &ago(30)).unwrap();
        let (id, _) = begin(&conn).unwrap();
        let entries = [
            entry("1", "s", &ago(5000), "before crag"),
            entry("2", "s", &ago(30), "the question"),
            entry("3", "s", &ago(2), "the answer"),
            entry("4", "another", &ago(2), "of a session crag did not see"),
        ];
        let done = |session: &str| Done {
            agent: "codex".into(),
            source: session.into(),
            stamp: "1:1".into(),
            session: Some(session.into()),
        };
        let add = |entries: &[Entry], session: &str| {
            add(&conn, id, session, entries, Some(&done(session)), &|_| None).unwrap()
        };
        assert_eq!(add(&entries[..3], "s").added, 1);
        assert_eq!(add(&entries[3..], "another").added, 1);
        // The hook brings it. The next import has nothing twice, and finds the file unread.
        record_at(&conn, &said("s", "the answer"), &ago(1)).unwrap();
        let (_, sources) = begin(&conn).unwrap();
        let read: Vec<&str> = sources.iter().map(|s| s.source.as_str()).collect();
        assert_eq!(read, ["another"]);
        assert_eq!(add(&entries[..3], "s").added, 0);
        let answers = "SELECT COUNT(*) FROM observations WHERE text = 'the answer'";
        let answers: i64 = conn.query_row(answers, [], |r| r.get(0)).unwrap();
        assert_eq!(answers, 1);
    }

    #[test]
    fn a_second_record_counts_only_where_the_first_is_gone() {
        let conn = ledger();
        let (id, _) = begin(&conn).unwrap();
        let first = Done {
            agent: "codex".into(),
            source: "transcript".into(),
            stamp: "1".into(),
            session: Some("kept".into()),
        };
        add(&conn, id, "transcript", &[], Some(&first), &|_| None).unwrap();
        let mut copies = [
            entry("log:1", "kept", "2026-03-01T10:00:00Z", "a copy"),
            entry("log:2", "gone", "2026-03-01T10:00:00Z", "all there is"),
        ];
        copies.iter_mut().for_each(|e| e.record = Record::Log);
        let got = put(&conn, id, &copies);
        assert_eq!((got.added, got.second), (1, 1));
        assert_eq!(texts(&conn), ["all there is"]);
    }

    /// `entry` as another record of its session holds it.
    fn from(record: Record, mut e: Entry) -> Entry {
        e.record = record;
        e
    }

    fn put_from(conn: &Connection, id: i64, source: &str, entries: &[Entry]) -> Added {
        add(conn, id, source, entries, None, &|_| None).unwrap()
    }

    #[test]
    fn two_second_records_of_one_session_give_each_event_once_whichever_is_first() {
        // As the two are kept: the log to the millisecond, from before the
        // copy was made until after it; the copy to the second.
        let log: Vec<Entry> = [
            ("09:00:00.500", "before the copy begins"),
            ("10:00:00.900", "first"),
            ("10:05:00.900", "second"),
            ("11:00:00.900", "after the copy was made"),
        ]
        .iter()
        .map(|(at, t)| {
            let e = entry(&format!("log:{at}"), "s", &format!("2026-03-01T{at}Z"), t);
            from(Record::Log, e)
        })
        .collect();
        let mut copy = vec![
            entry("copy:0", "s", "2026-03-01T10:00:00.001Z", "first"),
            entry("copy:1", "s", "2026-03-01T10:00:00.002Z", "its answer"),
            entry("copy:2", "s", "2026-03-01T10:05:00.001Z", "second"),
            entry("copy:3", "s", "2026-03-01T10:05:00.002Z", "its answer too"),
        ];
        for (i, e) in copy.iter_mut().enumerate() {
            e.record = Record::Copy;
            if i % 2 == 1 {
                e.seen.seen = Seen::Reply;
                e.seen.said_by = None;
            }
        }
        for copy_first in [true, false] {
            let conn = ledger();
            let (id, _) = begin(&conn).unwrap();
            // In two batches each, as the command sends them.
            let two = |source: &str, all: &[Entry]| {
                let (a, b) = all.split_at(2);
                put_from(&conn, id, source, a);
                put_from(&conn, id, source, b);
            };
            if copy_first {
                two("copy", &copy);
                two("log", &log);
            } else {
                two("log", &log);
                two("copy", &copy);
            }
            let mut got = texts(&conn);
            got.sort();
            assert_eq!(
                got,
                [
                    "after the copy was made",
                    "before the copy begins",
                    "first",
                    "its answer",
                    "its answer too",
                    "second"
                ],
                "copy first: {copy_first}"
            );
            // And again, in either order, nothing more.
            two("log", &log);
            two("copy", &copy);
            assert_eq!(texts(&conn).len(), 6);
        }
    }

    #[test]
    fn a_stretch_of_the_agents_own_leaves_the_rest_to_the_log() {
        let conn = ledger();
        let (id, _) = begin(&conn).unwrap();
        let kept = [
            entry("u1", "s", "2026-03-01T10:00:00Z", "asked"),
            entry("u2", "s", "2026-03-01T10:30:00Z", "asked again"),
        ]
        .map(|e| from(Record::Stretch, e));
        put_from(&conn, id, "compaction", &kept);
        let log = [
            entry("log:1", "s", "2026-03-01T10:00:00.4Z", "asked"),
            entry(
                "log:2",
                "s",
                "2026-03-01T12:00:00Z",
                "asked after the compaction",
            ),
        ]
        .map(|e| from(Record::Log, e));
        let got = put_from(&conn, id, "log", &log);
        assert_eq!((got.added, got.second), (1, 1));
        // The agent's own file, found later, is never held back by any of it.
        let own = [entry("u3", "s", "2026-03-01T10:10:00Z", "in between")];
        assert_eq!(put_from(&conn, id, "own", &own).added, 1);
    }

    #[test]
    fn an_import_taken_back_no_longer_holds_back_another_record() {
        let conn = ledger();
        let (one, _) = begin(&conn).unwrap();
        let at = "2026-03-01T10:00:00Z";
        let copy = [from(Record::Copy, entry("copy:0", "s", at, "asked"))];
        let log = [from(Record::Log, entry("log:0", "s", at, "asked"))];
        put_from(&conn, one, "copy", &copy);
        finish(&conn, one).unwrap();
        while !undo(&conn, one, 10).unwrap().done {}
        let (two, _) = begin(&conn).unwrap();
        assert_eq!(put_from(&conn, two, "log", &log).added, 1);
        assert_eq!(put_from(&conn, two, "copy", &copy).second, 1);
    }

    #[test]
    fn a_subagents_file_is_no_record_of_what_the_person_typed() {
        let source = |counted: bool| Source {
            id: "f".into(),
            stamp: "1".into(),
            session: Some("s".into()),
            counted,
            from: None,
            folder: None,
        };
        assert_eq!(Done::of("a", &source(false), 3).session, None);
        assert_eq!(Done::of("a", &source(true), 0).session, None);
        assert_eq!(
            Done::of("a", &source(true), 3).session.as_deref(),
            Some("s")
        );
    }

    /// Has crag erase what says `text`, as a person does by its number.
    fn erase(conn: &Connection, text: &str) {
        let gone = seen::take_out(conn, (1, i64::MAX), |row| row.text == text).unwrap();
        assert_eq!(gone.len(), 1, "{text}");
        never_again(conn, &gone).unwrap();
    }

    #[test]
    fn what_crag_saw_live_and_erased_since_is_not_brought_in_from_the_transcript() {
        let conn = ledger();
        let lived = [
            ("11:00", "the first"),
            ("11:20", "the second"),
            ("11:30", "the last"),
        ];
        for (at, text) in lived {
            let at = format!("2026-03-01T{at}:00.000000+00:00");
            record_at(&conn, &said("s", text), &at).unwrap();
        }
        // The agent has them a moment before or after, and what was there before crag.
        let transcript = [
            entry("1", "s", "2026-03-01T10:00:00Z", "before crag"),
            entry("2", "s", "2026-03-01T10:59:58Z", "the first"),
            entry("3", "s", "2026-03-01T11:20:01Z", "the second"),
            entry("4", "s", "2026-03-01T11:30:02Z", "the last"),
            entry("5", "s", "2026-03-01T12:00:00Z", "after crag"),
        ];
        erase(&conn, "the last");
        erase(&conn, "the first");
        let (id, _) = begin(&conn).unwrap();
        let got = put(&conn, id, &transcript);
        assert_eq!((got.added, got.live), (2, 3));
        assert_eq!(texts(&conn), ["before crag", "the second", "after crag"]);
        erase(&conn, "the second");
        // Also once nothing crag saw itself is left, and after the import is taken back.
        finish(&conn, id).unwrap();
        while !undo(&conn, id, 10).unwrap().done {}
        assert_eq!(texts(&conn), [] as [String; 0]);
        let (id, _) = begin(&conn).unwrap();
        assert_eq!(put(&conn, id, &transcript).added, 2);
        assert_eq!(texts(&conn), ["before crag", "after crag"]);
        // Another session of that time is not meant.
        let other = [entry("6", "t", "2026-03-01T11:20:00Z", "the second")];
        assert_eq!(put(&conn, id, &other).added, 1);
        assert_eq!(list(&conn).unwrap().len(), 1, "it is no import of its own");
    }

    #[test]
    fn what_an_import_brought_in_and_was_erased_stays_out_of_the_next_ones() {
        let conn = ledger();
        let transcript = [
            entry("1", "s", "2026-03-01T10:00:00Z", "one"),
            entry("2", "s", "2026-03-01T10:00:01Z", "two"),
            entry("3", "s", "2026-03-01T10:00:02Z", "three"),
        ];
        let (id, _) = begin(&conn).unwrap();
        assert_eq!(put(&conn, id, &transcript).added, 3);
        erase(&conn, "two");
        assert_eq!(put(&conn, id, &transcript).known, 3);
        finish(&conn, id).unwrap();
        // Taken back, the same history can be brought in again, but for that.
        while !undo(&conn, id, 10).unwrap().done {}
        let (id, _) = begin(&conn).unwrap();
        assert_eq!(put(&conn, id, &transcript).added, 2);
        assert_eq!(texts(&conn), ["one", "three"]);
        finish(&conn, id).unwrap();
        while !undo(&conn, id, 10).unwrap().done {}

        // The transcript is gone, and a log of the prompts has it by another time.
        let (id, _) = begin(&conn).unwrap();
        let log = [
            entry("log:2", "s", "2026-03-01T10:00:01.4Z", "two"),
            entry("log:4", "s", "2026-03-01T10:05:00.4Z", "four"),
        ]
        .map(|e| from(Record::Log, e));
        let got = put_from(&conn, id, "log", &log);
        assert_eq!((got.added, got.known), (1, 1));
        assert_eq!(texts(&conn), ["four"]);
    }

    /// A copy has its times to the second. The agent's own file is read later.
    #[test]
    fn what_was_erased_of_a_copy_stays_out_of_the_agents_own_record() {
        let conn = ledger();
        let (id, _) = begin(&conn).unwrap();
        let copy = [entry("copy:1", "s", "2026-03-01T10:00:00Z", "two")];
        put_from(&conn, id, "copy", &copy.map(|e| from(Record::Copy, e)));
        erase(&conn, "two");
        let mut own = [
            entry("u1", "s", "2026-03-01T10:00:00.7Z", "two"),
            entry("u2", "s", "2026-03-01T10:00:01Z", "its answer"),
            entry("u3", "s", "2026-03-01T10:20:00Z", "three"),
        ];
        own[1].seen.seen = Seen::Reply;
        assert_eq!(put_from(&conn, id, "own", &own).added, 2);
        assert_eq!(texts(&conn), ["its answer", "three"]);
    }

    /// A tool that names no session to its hook can still write one down.
    #[test]
    fn what_was_erased_without_a_session_is_known_by_its_folder() {
        let conn = ledger();
        let mut o = said("s", "two");
        o.session_id = None;
        record_at(&conn, &o, "2026-03-01T10:00:00.000000+00:00").unwrap();
        erase(&conn, "two");
        let (id, _) = begin(&conn).unwrap();
        let mut own = [
            entry("1", "s", "2026-03-01T10:00:01Z", "two"),
            entry("2", "s", "2026-03-01T10:00:01Z", "in another folder"),
        ];
        own[1].seen.folder = "D:/w/other".into();
        assert_eq!(put(&conn, id, &own).added, 1);
        assert_eq!(texts(&conn), ["in another folder"]);
    }

    #[test]
    fn an_import_is_taken_back_whole_and_nothing_else_with_it() {
        let conn = ledger();
        record_at(
            &conn,
            &said("s", "said live"),
            "2026-03-02T10:00:00.000000+00:00",
        )
        .unwrap();
        let many = |from: usize| -> Vec<Entry> {
            (from..from + 25)
                .map(|i| {
                    entry(
                        &format!("k{i}"),
                        "s",
                        &format!("2026-03-01T10:00:{:02}Z", i % 60),
                        &format!("imported number {i}"),
                    )
                })
                .collect()
        };
        let (one, _) = begin(&conn).unwrap();
        put(&conn, one, &many(0));
        finish(&conn, one).unwrap();
        let (two, _) = begin(&conn).unwrap();
        put(&conn, two, &many(25));
        finish(&conn, two).unwrap();

        // Taken back in steps; stopped between two, it takes no entries.
        assert!(!undo(&conn, one, 10).unwrap().done);
        assert!(begin(&conn).is_err());
        while !undo(&conn, one, 10).unwrap().done {}
        assert!(undo(&conn, one, 10).is_err(), "it is gone");
        let left = texts(&conn);
        assert_eq!(left.len(), 26, "{left:?}");
        assert!(left.contains(&"said live".to_string()));
        assert!(!left.contains(&"imported number 3".to_string()));
        let ask = seen::Ask {
            query: "imported number",
            ..Default::default()
        };
        let found = seen::search(&conn, &ask, 100).unwrap();
        assert!(!found.is_empty());
        assert!(found.iter().all(|f| f.row.text != "imported number 3"));
        // The same history can be brought in again.
        let (three, _) = begin(&conn).unwrap();
        assert_eq!(put(&conn, three, &many(0)).added, 25);
    }

    /// Packed, joined into larger parts and read by the encoder, as a ledger is after a while.
    #[test]
    fn an_import_that_was_packed_is_taken_back_and_what_was_live_is_found_as_before() {
        let conn = ledger();
        let live = |i: usize| {
            let text = format!("live{i} we talked about the kettle and about topic{i}");
            record_at(
                &conn,
                &said("s", &text),
                &format!("2026-03-02T10:{:02}:00.000000+00:00", i % 60),
            )
            .unwrap();
        };
        let words = "a long line about the harbour ".repeat(12);
        let old = |from: usize| -> Vec<Entry> {
            let one = |i: usize| {
                let at = format!("2026-03-01T{:02}:{:02}:00Z", i / 60, i % 60);
                entry(&format!("k{i}"), "s", &at, &format!("old{i} {words}"))
            };
            (from..from + 150).map(one).collect()
        };
        (0..150).for_each(live);
        let (one, _) = begin(&conn).unwrap();
        put(&conn, one, &old(0));
        finish(&conn, one).unwrap();
        (150..300).for_each(live);
        let encoder = crate::index::encoder();
        while seen::read_some(&conn, &encoder, 64).unwrap() > 0 {}
        while seen::fold(&conn, 1).unwrap() {}
        let find = |query: &str| -> Vec<String> {
            let ask = seen::Ask {
                query,
                ..Default::default()
            };
            let found = seen::search(&conn, &ask, 5).unwrap();
            found.into_iter().map(|f| f.row.text).collect()
        };
        assert!(find("old77 harbour").iter().any(|t| t.contains("old77")));
        // In a row of its own, and in a passage of the live turns alone.
        assert!(find("live149").iter().all(|t| !t.contains("harbour")));
        while !undo(&conn, one, 10).unwrap().done {}
        assert!(find("old77 harbour").iter().all(|t| !t.contains("harbour")));
        for i in [0, 149, 150, 299] {
            let found = find(&format!("live{i} topic{i}"));
            assert!(found[0].contains(&format!("topic{i}")), "{i}: {found:?}");
        }
        let mut left = Vec::new();
        seen::each(&conn, 0, |r| {
            left.push(r.text);
            Ok(())
        })
        .unwrap();
        assert_eq!(left.len(), 300);
        assert!(left.iter().all(|t| t.starts_with("live")));
    }

    #[test]
    fn a_session_brought_in_says_where_work_stopped_until_it_is_taken_back() {
        let conn = ledger();
        let (id, _) = begin(&conn).unwrap();
        let old = [
            entry("a", "old", "2026-03-01T10:00:00Z", "the March launch plan"),
            entry("b", "older", "2026-02-01T10:00:00Z", "the plan before it"),
        ];
        put(&conn, id, &old);
        let last = |asking: &str| {
            let last = session::before(&conn, "D:/w/shop", asking).unwrap();
            last.map(|now| (now.session, now.state.prompt))
        };
        let is = ("old".to_string(), "the March launch plan".to_string());
        assert_eq!(last("asking"), Some(is));
        while !undo(&conn, id, 10).unwrap().done {}
        assert_eq!(last("asking"), None);
    }

    #[test]
    fn a_long_text_says_how_much_was_cut_and_a_credential_is_replaced() {
        let conn = ledger();
        let (id, _) = begin(&conn).unwrap();
        let mut long = entry("a", "s", "2026-03-01T10:00:00Z", "");
        long.seen.text = format!("password = 'hunter22'\n{}", "x".repeat(20_000));
        put(&conn, id, &[long.clone().trimmed()]);
        let kept = &texts(&conn)[0];
        assert!(kept.starts_with("password = '[redacted: password]'\n"));
        assert_eq!(
            *kept,
            crate::observe::scrub_lines(&long.seen.text, crate::observe::TEXT_CAP),
            "as live recording keeps it"
        );
        // One that skipped the reader's scrub is scrubbed all the same.
        let mut raw = long;
        raw.key = "b".into();
        raw.at = "2026-03-01T11:00:00Z".into();
        put(&conn, id, &[raw]);
        assert_eq!(&texts(&conn)[1], kept);
    }

    #[test]
    fn an_old_session_brought_in_today_is_not_where_work_stopped() {
        let conn = ledger();
        record_at(
            &conn,
            &said("new", "yesterday's work"),
            "2026-12-20T10:00:00.000000+00:00",
        )
        .unwrap();
        let (id, _) = begin(&conn).unwrap();
        put(
            &conn,
            id,
            &[entry(
                "a",
                "old",
                "2026-03-01T10:00:00Z",
                "the March launch plan",
            )],
        );
        let left = crate::observe::left_off(&conn, "D:/w/shop", Some("asking"))
            .unwrap()
            .unwrap();
        assert_eq!(left.session_id.as_deref(), Some("new"));
        let old = crate::observe::session(&conn, "old", None, crate::observe::Depth::WHOLE);
        assert!(old.unwrap().is_some());
    }
}
