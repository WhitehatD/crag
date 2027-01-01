//! Erasing what crag recorded: one session, everything about a folder, or single things
//! by their numbers ([`things`]).
//!
//! Of a folder goes what [`crate::keep`] would have left out if crag had been kept
//! out of it from the start. The same function decides both, so what a person
//! erases and what they keep out are the same things: what was seen in the folder,
//! a call from elsewhere that went into it with the rest of its turn, and what a
//! session did after something was typed there.
//!
//! The words have to leave the file, and a deleted row does not do that by itself.
//! SQLite leaves it in unused parts of the file, and the write-ahead log holds the
//! pages as they were. So the change overwrites what it deletes, and packs again what
//! was packed with it ([`forget`]). Then the whole file is written anew, and the log is
//! emptied ([`finish`]). A full-text index of an older crag, which only marks a word as
//! deleted, is made anew before that. Only writing the file anew reaches the copies an earlier version
//! left behind when it moved a row. It takes about three seconds for 100 MB and for
//! that time up to three times the disk space of the ledger, and nobody else can write
//! while the file is written. What could not be done is written down, and the next
//! call does it ([`is_owed`]).
//!
//! Notes stay unless they are asked for: somebody chose to keep them. One that is
//! signed goes through [`record::delete`], like any other deletion. What ties a note
//! that stays to its session and its folder is kept as hashes ([`keep_ties`]), so that
//! it is still found when somebody asks for it later.
//!
//! A session goes with those its agent ran for it. Some agents run a subagent in a
//! session of its own, and nobody knows that one by name ([`record_parent`]).

use crate::index::seen::{self, Row};
use crate::keep::{self, Folder, Moment, Past, Rules, Said};
use crate::moving::purge;
use crate::observe::Seen as Kind;
use crate::read::tool_log::conversation;
use crate::record::{self, Deleted, Install};
use crate::store::schema::has_table;
use crate::store::{self, stamp};
use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;
mod things;

pub use things::{things, Thing, Things};

/// What to erase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    /// The session with this id, those that continue it or that it continues, and those
    /// that worked for it or that it worked for.
    Session(String),
    Folder(Folder),
    /// What was seen under these numbers. The sessions they are of go on.
    Things(Vec<i64>),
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
    /// How many pages crag read in the folder ([`crate::pages`]).
    pub pages: usize,
    /// Sessions that can have worked for this one, and of which that is not known.
    pub beside: Vec<Seen>,
    rows: Vec<i64>,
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
        let has_no_more = self.notes.is_empty() && self.pages == 0;
        self.rows.is_empty() && self.whole.is_empty() && has_no_more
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

/// What the record says of a session.
#[derive(Default)]
struct One {
    agent: Option<String>,
    /// Where it began, and where it was last.
    began: String,
    folder: String,
    first_at: String,
    last_at: String,
    /// The numbers of its rows.
    first: i64,
    last: i64,
    count: usize,
    /// The last thing that was typed in it.
    typed: Option<i64>,
    spoke: bool,
    places: BTreeMap<(String, Option<String>), Stay>,
}

/// What a session did in one folder.
struct Stay {
    first: i64,
    last: i64,
    first_at: String,
    last_at: String,
    count: usize,
    typed: bool,
}

/// What the record says of its sessions and its folders, without a word of theirs.
#[derive(Default)]
struct Skim {
    sessions: BTreeMap<String, One>,
    /// How many rows each folder has.
    folders: BTreeMap<String, usize>,
    /// Each project with a folder it was seen in.
    projects: BTreeSet<(String, String)>,
}

/// Goes through all that was seen, wherever it is kept, once. `also` is given each row
/// in the order they were recorded.
fn skim(conn: &Connection, mut also: impl FnMut(&Row)) -> Result<Skim> {
    let mut skim = Skim::default();
    seen::each(conn, 0, |row| {
        also(&row);
        match skim.folders.get_mut(&row.folder) {
            Some(n) => *n += 1,
            None => drop(skim.folders.insert(row.folder.clone(), 1)),
        }
        if let Some(project) = row.project.filter(|p| !p.is_empty()) {
            skim.projects.insert((project, row.folder.clone()));
        }
        let Some(id) = row.session_id else {
            return Ok(());
        };
        let is_typed = row.seen == Kind::Message.as_str();
        let one = skim.sessions.entry(id).or_insert_with(|| One {
            began: row.folder.clone(),
            first_at: row.seen_at.clone(),
            first: row.id,
            ..One::default()
        });
        // What was brought in later can have been seen before.
        if row.seen_at >= one.last_at {
            one.last_at.clone_from(&row.seen_at);
            one.folder.clone_from(&row.folder);
            one.agent.clone_from(&row.harness);
        }
        if row.seen_at < one.first_at {
            one.first_at.clone_from(&row.seen_at);
        }
        one.last = row.id;
        one.count += 1;
        one.spoke |= row.seen != Kind::Tool.as_str();
        if is_typed {
            one.typed = Some(row.id);
        }
        let stay = one
            .places
            .entry((row.folder, row.harness))
            .or_insert_with(|| Stay {
                first: row.id,
                last: row.id,
                first_at: row.seen_at.clone(),
                last_at: String::new(),
                count: 0,
                typed: false,
            });
        stay.last = row.id;
        stay.last_at = row.seen_at;
        stay.count += 1;
        stay.typed |= is_typed;
        Ok(())
    })?;
    Ok(skim)
}

/// The sessions on record, the one that was used last first. One that worked for
/// another counts with that.
pub fn sessions(conn: &Connection, limit: usize) -> Result<Vec<Seen>> {
    let parents = parents(conn)?;
    let all = skim(conn, |_| {})?.sessions;
    let mut whose: BTreeMap<&str, Seen> = BTreeMap::new();
    for (id, one) in &all {
        let head = parents.get(id).filter(|p| all.contains_key(*p));
        let head = head.unwrap_or(id).as_str();
        let first = whose.entry(head).or_insert_with(|| Seen {
            id: Some(head.into()),
            agent: one.agent.clone(),
            folder: one.folder.clone(),
            first: one.first_at.clone(),
            last: one.last_at.clone(),
            count: 0,
        });
        first.count += one.count;
        if one.first_at < first.first {
            first.first.clone_from(&one.first_at);
        }
        if one.last_at > first.last {
            first.last.clone_from(&one.last_at);
            first.folder.clone_from(&one.folder);
            first.agent.clone_from(&one.agent);
        }
    }
    let mut seen: Vec<Seen> = whose.into_values().collect();
    seen.sort_by(|a, b| b.last.cmp(&a.last));
    seen.truncate(limit);
    Ok(seen)
}

/// What the record has from a folder, which it can keep when crag is kept out from now
/// on: how many things sessions did there, and the notes that were saved there.
pub fn held(conn: &Connection, crag_home: &Path, folder: &Folder) -> Result<(usize, Vec<Note>)> {
    if !has_table(conn, "observations")? || !has_table(conn, "note_ties")? {
        return Ok((0, Vec::new()));
    }
    let rules = Rules::only(folder, crag_home);
    let within = Within::of(&rules);
    let skim = skim(conn, |_| {})?;
    let here: BTreeMap<&str, usize> = skim
        .folders
        .iter()
        .filter(|(place, _)| within.has(place))
        .map(|(place, n)| (place.as_str(), *n))
        .collect();
    let mut found = Found::default();
    // A session that began there is one of the folder.
    for (id, one) in &skim.sessions {
        if here.contains_key(one.began.as_str()) {
            found.whole.insert(id.clone());
        }
    }
    found.projects = projects(conn, &within, &skim)?;
    let notes = notes(conn, &What::Folder(folder.clone()), crag_home, &found)?;
    Ok((here.values().sum(), notes))
}

// --- Sessions that belong together

/// Writes down that `session` works for `parent`: a subagent in a session of its own.
pub fn record_parent(conn: &Connection, session: &str, parent: &str) -> Result<()> {
    if session != parent {
        let sql = "INSERT OR IGNORE INTO session_parents (session_id, parent_id) VALUES (?1, ?2)";
        conn.prepare_cached(sql)?.execute([session, parent])?;
    }
    Ok(())
}

/// Every session that goes with `id`: those of one conversation, and those that worked
/// for them or that they worked for. `id` comes first.
fn together(conn: &Connection, id: &str) -> Result<Vec<String>> {
    let mut ids = vec![id.to_string()];
    let mut stmt = conn.prepare(
        "SELECT session_id FROM session_parents WHERE parent_id = ?1
         UNION SELECT parent_id FROM session_parents WHERE session_id = ?1",
    )?;
    let mut next = 0;
    while let Some(id) = ids.get(next).cloned() {
        let known = stmt.query_map([&id], |r| r.get(0))?;
        let mut linked = known.collect::<rusqlite::Result<Vec<String>>>()?;
        linked.extend(conversation(conn, &id)?);
        for id in linked {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        next += 1;
    }
    Ok(ids)
}

/// Which session each one works for.
fn parents(conn: &Connection) -> Result<BTreeMap<String, String>> {
    let mut stmt = conn.prepare("SELECT session_id, parent_id FROM session_parents")?;
    let parents = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(parents.collect::<rusqlite::Result<_>>()?)
}

/// Sessions that can have worked for one of `ids`, seen before crag was told which do:
/// of the same agent, in the same folder, in the same time, and with nothing typed in
/// them.
fn beside(conn: &Connection, ids: &[String], skim: &Skim) -> Result<Vec<Seen>> {
    let parents = parents(conn)?;
    let mut found: Vec<Seen> = Vec::new();
    for me in ids.iter().filter_map(|id| skim.sessions.get(id)) {
        for (place, mine) in me.places.iter().filter(|((_, agent), _)| agent.is_some()) {
            for (id, one) in &skim.sessions {
                let Some(stay) = one.places.get(place) else {
                    continue;
                };
                let is_known = ids.contains(id)
                    || parents.contains_key(id)
                    || found.iter().any(|f| f.id.as_ref() == Some(id));
                if is_known || one.spoke || one.first < mine.first || one.last > mine.last {
                    continue;
                }
                found.push(Seen {
                    id: Some(id.clone()),
                    agent: place.1.clone(),
                    folder: place.0.clone(),
                    first: stay.first_at.clone(),
                    last: stay.last_at.clone(),
                    count: stay.count,
                });
            }
        }
    }
    Ok(found)
}

/// The tables that say in which session something happened, and how they call it.
/// Every row of a session that is erased goes from all of them. Those of an older crag
/// can be packed away ([`purge`]).
const BY_SESSION: [(&str, &str); 11] = [
    ("session_parents", "session_id"),
    ("session_now", "session"),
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
const WHAT_IT_DID: [&str; 3] = ["tool_calls", "working_set", "session_now"];

/// The session a person names by its id or by how that begins.
pub fn session_named(conn: &Connection, word: &str) -> Result<String> {
    let mut found = BTreeSet::new();
    for (table, column) in BY_SESSION {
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
    if !found.contains(word) && !word.is_empty() {
        let all = skim(conn, |_| {})?.sessions.into_keys();
        found.extend(all.filter(|id| id.starts_with(word)));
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
        // It was erased, and notes that were saved in it stayed.
        _ if !word.is_empty() && !tied(conn, &session_tie(word))?.is_empty() => Ok(word.into()),
        _ => bail!("there is no session {word:?} on record"),
    }
}

// --- What ties a note to what was erased

/// How much of a session's number is shown to a person. It is enough to name it by.
pub fn short(id: &str) -> &str {
    id.char_indices().nth(8).map_or(id, |(at, _)| &id[..at])
}

fn session_tie(id: &str) -> String {
    crate::identity::sha256_hex(format!("session {id}").as_bytes())
}

/// `folder` is a [`keep::key`].
fn folder_tie(folder: &str) -> String {
    crate::identity::sha256_hex(format!("folder {folder}").as_bytes())
}

/// The ties of a note to the folder it was saved in: that one and every folder above.
fn folder_ties(folder: &str) -> Vec<String> {
    let mut ties = Vec::new();
    let key = keep::key(folder);
    let mut here = Some(key.as_str());
    while let Some(folder) = here {
        ties.push(folder_tie(folder));
        here = folder.rsplit_once('/').map(|(above, _)| above);
    }
    ties
}

fn tied(conn: &Connection, tie: &str) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached("SELECT note_id FROM note_ties WHERE tie = ?1")?;
    let notes = stmt.query_map([tie], |r| r.get(0))?;
    Ok(notes.collect::<rusqlite::Result<_>>()?)
}

/// Keeps what the notes of `found` are found by, before the rows that say it go. Only
/// as hashes: the ledger does not say any more what was erased.
fn keep_ties(conn: &Connection, what: &What, found: &Found) -> Result<()> {
    let mut sessions_of = conn.prepare(
        "SELECT session_id FROM note_edits WHERE note_id = ?1
         UNION SELECT session_id FROM note_origin WHERE note_id = ?1 AND session_id IS NOT NULL
         UNION SELECT session_id FROM first_notes WHERE note_id = ?1 AND session_id != ''",
    )?;
    let mut folders_of = conn.prepare(
        "SELECT DISTINCT folder FROM save_attempts WHERE note_id = ?1 AND folder IS NOT NULL",
    )?;
    let mut keep =
        conn.prepare("INSERT OR IGNORE INTO note_ties (note_id, tie) VALUES (?1, ?2)")?;
    for note in &found.notes {
        let sessions = sessions_of.query_map([note.id], |r| r.get(0))?;
        let mut sessions = sessions.collect::<rusqlite::Result<Vec<String>>>()?;
        let folders = folders_of.query_map([note.id], |r| r.get(0))?;
        let mut folders = folders.collect::<rusqlite::Result<Vec<String>>>()?;
        match what {
            What::Session(id) => {
                sessions.push(id.clone());
                folders.extend(found.stays.keys().cloned());
            }
            What::Folder(folder) => folders.extend(folder.names().map(String::from)),
            What::Things(_) => {}
        }
        let of_sessions = sessions
            .iter()
            .flat_map(|id| [session_tie(id), session_tie(short(id))]);
        let of_folders = folders.iter().flat_map(|folder| folder_ties(folder));
        for tie in of_sessions.chain(of_folders) {
            keep.execute(params![note.id, tie])?;
        }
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
pub(crate) fn arguments(subject: &str) -> Option<Vec<String>> {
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
        // A session that stands nowhere for now.
        if folder.is_empty() {
            return false;
        }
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

    /// Whether a row goes, by itself or by what came before it in its session or in one
    /// of the same `family`.
    fn takes(&mut self, family: Option<&str>, row: &Row) -> bool {
        let places = [PathBuf::from(&row.folder)];
        let subject = row.subject.as_deref().unwrap_or_default();
        let values = arguments(subject);
        let is_prompt = row.seen == Kind::Message.as_str();
        let is_notice = is_prompt && keep::is_notice(&row.text);
        let m = Moment {
            session: family,
            places: &places,
            typed: is_prompt && !is_notice,
            relayed: is_notice,
            said: Said {
                command: if values.is_some() { "" } else { subject },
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
            let ids = together(conn, id)?;
            let of = |row: &Row| row.session_id.as_ref().is_some_and(|id| ids.contains(id));
            let mut taken = Taken::default();
            let skim = skim(conn, |row| {
                if of(row) {
                    taken.take(&mut found, row, true, |_| false);
                }
            })?;
            taken.put(&mut found);
            found.beside = beside(conn, &ids, &skim)?;
            found.whole.extend(ids);
        }
        What::Folder(folder) => {
            let rules = Rules::only(folder, crag_home);
            let mut within = Within::of(&rules);
            let here = Within::of(&rules);
            let parents = parents(conn)?;
            let mut taken = Taken::default();
            let skim = skim(conn, |row| {
                let head = row.session_id.as_ref();
                let head = head.map(|id| parents.get(id).unwrap_or(id).as_str());
                let goes = within.takes(head, row);
                taken.take(&mut found, row, goes, |f| !here.has(f));
            })?;
            taken.put(&mut found);
            // Sessions of which only the beginning is known.
            let mut stmt = conn.prepare(
                "SELECT session_uuid, cwd FROM session_meta WHERE cwd IS NOT NULL
                  UNION SELECT session, folder FROM session_now",
            )?;
            let known = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            for known in known.collect::<rusqlite::Result<Vec<(String, String)>>>()? {
                if !skim.sessions.contains_key(&known.0) && within.has(&known.1) {
                    found.whole.insert(known.0);
                }
            }
            found.projects = projects(conn, &within, &skim)?;
            found.pages = crate::pages::count_in(conn, &|folder| here.has(folder))?;
        }
        What::Things(ids) => {
            let mut taken = Taken::default();
            for row in seen::by_ids(conn, &ids.iter().copied().collect())? {
                taken.take(&mut found, &row, true, |_| false);
            }
            taken.put(&mut found);
            // A session goes on, also when this was all that was seen of it.
            found.whole.clear();
        }
    }
    found.sessions.sort_by(|a, b| b.last.cmp(&a.last));
    found.notes = notes(conn, what, crag_home, &found)?;
    Ok(found)
}

/// The rows that go, while the record is gone through.
#[derive(Default)]
struct Taken {
    /// The sessions something is left of.
    stays: BTreeSet<String>,
    seen: BTreeMap<String, Seen>,
    elsewhere: BTreeMap<String, bool>,
}

impl Taken {
    fn take(
        &mut self,
        found: &mut Found,
        row: &Row,
        goes: bool,
        is_elsewhere: impl Fn(&str) -> bool,
    ) {
        // What came without a session is told apart by its folder.
        let whose = row.session_id.as_ref().unwrap_or(&row.folder);
        if !goes {
            if !self.stays.contains(whose) {
                self.stays.insert(whose.clone());
            }
            return;
        }
        match row.seen.as_str() {
            "message" => found.typed += 1,
            "reply" => found.answers += 1,
            _ => found.calls += 1,
        }
        found.rows.push(row.id);
        let is_elsewhere = *self
            .elsewhere
            .entry(row.folder.clone())
            .or_insert_with(|| is_elsewhere(&row.folder));
        found.elsewhere += usize::from(is_elsewhere);
        if let Some(at) = stamp::parse_iso_micros(&row.seen_at) {
            let (from, to) = found.stays.entry(row.folder.clone()).or_insert((at, at));
            (*from, *to) = ((*from).min(at), (*to).max(at));
        }
        if row.seen != Kind::Tool.as_str() {
            found.spoke.insert(whose.clone());
        }
        let one = self.seen.entry(whose.clone()).or_insert_with(|| Seen {
            id: row.session_id.clone(),
            agent: row.harness.clone(),
            folder: String::new(),
            first: row.seen_at.clone(),
            last: String::new(),
            count: 0,
        });
        if row.seen_at >= one.last {
            one.folder.clone_from(&row.folder);
            one.last.clone_from(&row.seen_at);
        }
        if row.seen_at < one.first {
            one.first.clone_from(&row.seen_at);
        }
        one.count += 1;
    }

    fn put(self, found: &mut Found) {
        let whole = self.seen.values().filter_map(|one| one.id.clone());
        found
            .whole
            .extend(whole.filter(|id| !self.stays.contains(id)));
        found.touched.extend(self.seen.keys().cloned());
        found.sessions.extend(self.seen.into_values());
    }
}

/// The projects crag saw only in the folder. A name that is also used elsewhere
/// says nothing about where something was.
fn projects(conn: &Connection, within: &Within, skim: &Skim) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT project, cwd FROM session_meta WHERE cwd IS NOT NULL
         UNION SELECT project, folder FROM project_folders",
    )?;
    let known = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let known = known.collect::<rusqlite::Result<Vec<(String, String)>>>()?;
    let mut only_here: BTreeMap<&str, bool> = BTreeMap::new();
    for (project, folder) in known.iter().chain(&skim.projects) {
        if !project.is_empty() {
            *only_here.entry(project).or_insert(true) &= within.has(folder);
        }
    }
    let here = only_here.into_iter().filter(|(_, is_here)| *is_here);
    Ok(here.map(|(project, _)| project.to_string()).collect())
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
            "SELECT note_id FROM first_notes WHERE session_id = ?1",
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
    // Those that stayed when their session or their folder was erased before.
    let ties: Vec<String> = match what {
        What::Session(id) => {
            let ids = found.whole.iter().chain([id]);
            ids.map(|id| session_tie(id)).collect()
        }
        What::Folder(folder) => {
            let names = folder.names();
            names.map(|name| folder_tie(&keep::key(name))).collect()
        }
        What::Things(_) => Vec::new(),
    };
    for tie in ties {
        add("SELECT note_id FROM note_ties WHERE tie = ?1", &tie)?;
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
    described(conn, ids)
}

/// What a person is shown of these notes, without those that somebody else wrote and
/// those that were deleted.
fn described(conn: &Connection, ids: BTreeSet<i64>) -> Result<Vec<Note>> {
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
/// here. No import brings any of it back. Which sessions those are is asked once more
/// when nobody else can write: one can have come to it meanwhile. Of single things
/// nothing is written down before: they have their numbers, so they are written already.
pub fn forget(
    conn: &Connection,
    install: &Install,
    crag_home: &Path,
    what: &What,
    with_notes: bool,
) -> Result<Done> {
    match what {
        What::Session(id) => {
            let ids = together(conn, id)?;
            keep::change(crag_home, |kept| kept.forget_sessions(&ids))?;
        }
        What::Folder(folder) => {
            let now = stamp::now_micros();
            keep::change(crag_home, |kept| kept.forget_folder(folder, now))?;
        }
        What::Things(_) => {}
    }
    // Without a write-ahead log SQLite copies what it is about to overwrite into
    // another file first. Whoever else has the ledger open can keep it from having
    // one, and then it goes without.
    let _ = conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()));
    // Large changes are kept apart until they are done, else in a file as well.
    conn.execute_batch("PRAGMA temp_store = MEMORY")?;
    let mut done = Done::default();
    // What takes longest is done before anybody is kept from writing.
    let (rows, links) = match what {
        What::Things(ids) => {
            let ids: BTreeSet<i64> = ids.iter().copied().collect();
            let links = things::links(conn, &ids)?;
            (ids.into_iter().collect(), links)
        }
        // They can be more by the time they are erased.
        _ => (look(conn, crag_home, what)?.rows, Vec::new()),
    };
    let ahead = seen::Ahead::of(conn, rows.into_iter().collect())?;
    let change = record::begin(conn)?;
    let found = look(&change, crag_home, what)?;
    match what {
        What::Session(_) => {
            let rules = keep::load(crag_home);
            if found.whole.iter().any(|id| !rules.forgot(id)) {
                let ids: Vec<String> = found.whole.iter().cloned().collect();
                keep::change(crag_home, |kept| kept.forget_sessions(&ids))?;
            }
        }
        // They still know what is erased here.
        What::Folder(folder) => leave_alone(&change, crag_home, folder, false)?,
        What::Things(_) => {}
    }
    if !with_notes {
        keep_ties(&change, what, &found)?;
    }
    erase(&change, crag_home, what, &found, &ahead, &links)?;
    if with_notes {
        for note in &found.notes {
            let deleted = record::delete(&change, install, note.id)?;
            change.execute("DELETE FROM note_ties WHERE note_id = ?1", [note.id])?;
            done.notes.push((note.id, deleted));
        }
    }
    owe(&change)?;
    change.commit()?;
    conn.execute_batch("PRAGMA temp_store = DEFAULT")?;
    done.left = finish(conn, crag_home)?;
    Ok(done)
}

/// Erases the words of notes by their numbers, and gets them out of the files.
pub fn forget_notes(
    conn: &Connection,
    install: &Install,
    crag_home: &Path,
    ids: &[i64],
) -> Result<Done> {
    let mut done = Done::default();
    let change = record::begin(conn)?;
    for id in ids {
        let deleted = record::delete(&change, install, *id)?;
        change.execute("DELETE FROM note_ties WHERE note_id = ?1", [id])?;
        done.notes.push((*id, deleted));
    }
    owe(&change)?;
    change.commit()?;
    done.left = finish(conn, crag_home)?;
    Ok(done)
}

/// The notes with these numbers, as [`Found::notes`] has them. An error for a number
/// that no note saved on this computer has.
pub fn notes_numbered(conn: &Connection, ids: &[i64]) -> Result<Vec<Note>> {
    let found = described(conn, ids.iter().copied().collect())?;
    for id in ids {
        if !found.iter().any(|note| note.id == *id) {
            bail!("there is no note #{id} that was saved on this computer");
        }
    }
    Ok(found)
}

/// How long after the last thing that was seen of it a turn can still go on, in
/// seconds.
const A_TURN_LASTS: u64 = 3 * 86_400;

/// Leaves the sessions alone that know something of a folder and can still be open: one
/// that was used in it for good, and one whose last turn went into it until something is
/// typed again. It is for a rule that is made now: no hook refused anything in them yet.
/// `is_kept_out` says whether the folder can be let in again, or was forgotten.
pub fn leave_alone(
    conn: &Connection,
    crag_home: &Path,
    folder: &Folder,
    is_kept_out: bool,
) -> Result<()> {
    if !has_table(conn, "observations")? || !has_table(conn, "session_parents")? {
        return Ok(());
    }
    let rules = Rules::only(folder, crag_home);
    let mut within = Within::of(&rules);
    let mut held: BTreeMap<String, keep::Held> = BTreeMap::new();
    let parents = parents(conn)?;
    let skim = skim(conn, |_| {})?;
    let since = stamp::utc_iso_seconds_ago(A_TURN_LASTS);
    // From what was typed last on, in each family of which something was seen lately.
    let mut recent: BTreeSet<&str> = BTreeSet::new();
    let mut from: BTreeMap<&str, i64> = BTreeMap::new();
    let mut families: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (id, one) in &skim.sessions {
        let places = one.places.iter().filter(|(_, stay)| stay.typed);
        if places.into_iter().any(|((place, _), _)| within.has(place)) {
            held.insert(id.clone(), keep::USED_THERE);
        }
        let head = parents.get(id).unwrap_or(id).as_str();
        families.entry(head).or_default().push(id);
        if one.last_at >= since {
            recent.insert(head);
        }
        let last = from.entry(head).or_default();
        *last = (*last).max(one.typed.unwrap_or(0));
    }
    from.retain(|head, _| recent.contains(head));
    if let Some(first) = from.values().min() {
        seen::each(conn, first - 1, |row| {
            let Some(id) = &row.session_id else {
                return Ok(());
            };
            let head = parents.get(id).unwrap_or(id).as_str();
            if from.get(head).is_some_and(|from| row.id >= *from) {
                within.takes(Some(head), &row);
            }
            Ok(())
        })?;
    }
    for head in from.keys() {
        let now = within.past.held(head);
        if now.is_quiet() {
            for id in families[head].iter().chain([head]) {
                held.entry(id.to_string()).or_insert(now);
            }
        }
    }
    let held = held.iter().map(|(id, held)| (id.as_str(), *held));
    keep::leave_alone(crag_home, is_kept_out.then_some(folder), held);
    Ok(())
}

/// Works out anew whose words stay on this computer for now: those of the notes that
/// were saved in a folder crag is kept out of, as long as the server of their core does
/// not have them. The entry of such a note is sent all the same, without its words,
/// since later entries name it. The words follow once crag is let into the folder again.
/// Returns how many those are.
pub fn hold_back(conn: &Connection, rules: &Rules) -> Result<usize> {
    let kept = rules.kept().map_err(|why| {
        anyhow::anyhow!("crag cannot read what it has to keep back: privacy.toml: {why}")
    })?;
    let mut held: BTreeSet<i64> = BTreeSet::new();
    let mut stmt = conn.prepare(
        "SELECT o.entry FROM note_origin o JOIN record_entries e ON e.n = o.entry
          WHERE e.payload IS NOT NULL AND e.on_server IN (0, 2)
            AND o.note_id IN (SELECT note_id FROM save_attempts WHERE folder = ?1
                              UNION SELECT note_id FROM note_ties WHERE tie = ?2)",
    )?;
    let folders = "SELECT DISTINCT folder FROM save_attempts
                    WHERE folder IS NOT NULL AND note_id IS NOT NULL";
    let mut places = strings(conn, folders)?;
    places.retain(|place| rules.keeps_out_of(Path::new(place)).is_some());
    places.extend(
        kept.folders()
            .iter()
            .flat_map(Folder::names)
            .map(String::from),
    );
    for place in places {
        let given = params![place, folder_tie(&keep::key(&place))];
        for entry in stmt.query_map(given, |r| r.get(0))? {
            held.insert(entry?);
        }
    }
    let mut stmt = conn.prepare("SELECT entry FROM words_held")?;
    let before = stmt.query_map([], |r| r.get(0))?;
    if before.collect::<rusqlite::Result<BTreeSet<i64>>>()? == held {
        return Ok(held.len());
    }
    store::together(conn, |conn| {
        conn.execute("DELETE FROM words_held", [])?;
        for entry in &held {
            conn.execute("INSERT INTO words_held (entry) VALUES (?1)", [entry])?;
        }
        Ok(held.len())
    })
}

/// What a hook knows of a note that its agent just saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Saved {
    Number(i64),
    /// What it was called, from a hook that is not told what the save answered.
    Named {
        headline: String,
        subject: String,
    },
}

/// How long after it was saved a note can be taken back, in seconds.
const JUST_NOW: u64 = 600;

/// Erases a note that was saved just now in a session crag leaves alone. The save
/// itself could not be refused: it comes through a bridge that is not told its session.
/// The hook that runs after it knows. Returns the number of the note, or `None` when
/// this ledger saved no such note in the last ten minutes.
pub fn take_back(conn: &Connection, install: &Install, saved: &Saved) -> Result<Option<i64>> {
    let since = stamp::utc_iso_seconds_ago(JUST_NOW);
    let sql = "SELECT id FROM insights WHERE origin = 'ledger' AND status IS NOT 'deleted'
                  AND created_at >= ?1";
    let id: Option<i64> = match saved {
        Saved::Number(id) => {
            let sql = format!("{sql} AND id = ?2");
            conn.query_row(&sql, params![since, id], |r| r.get(0))
        }
        Saved::Named { headline, subject } => {
            let subject = crate::subject::normalise(subject).unwrap_or_else(|_| subject.clone());
            let sql = format!("{sql} AND headline = ?2 AND subject = ?3 ORDER BY id DESC LIMIT 1");
            conn.query_row(&sql, params![since, headline.trim(), subject], |r| r.get(0))
        }
    }
    .optional()?;
    let Some(id) = id else {
        return Ok(None);
    };
    let change = record::begin(conn)?;
    record::delete(&change, install, id)?;
    change.execute("DELETE FROM save_attempts WHERE note_id = ?1", [id])?;
    change.execute("DELETE FROM note_edits WHERE note_id = ?1", [id])?;
    change.commit()?;
    Ok(Some(id))
}

fn erase(
    conn: &Connection,
    crag_home: &Path,
    what: &What,
    found: &Found,
    ahead: &seen::Ahead,
    links: &[(String, String)],
) -> Result<()> {
    let gone = seen::by_ids(conn, &found.rows.iter().copied().collect())?;
    seen::take_out_these(conn, &gone, ahead)?;
    if let What::Things(_) = what {
        return things::copies(conn, &gone, links);
    }
    drop(gone);
    // What was said, as an older crag cut it to find it.
    purge(conn, "passages", &["session_key"], &mut |of| {
        found.spoke.contains(&of[0])
    })?;
    for (table, column) in BY_SESSION {
        let is_part = WHAT_IT_DID.contains(&table);
        purge(conn, table, &[column], &mut |of| {
            found.whole.contains(&of[0]) || (is_part && found.touched.contains(&of[0]))
        })?;
    }
    for session in &found.whole {
        for sql in [
            "UPDATE session_meta SET continues = NULL WHERE continues = ?1",
            "DELETE FROM session_parents WHERE parent_id = ?1",
            "UPDATE note_origin SET session_id = NULL WHERE session_id = ?1",
            // A mark stays with its note. Whether a person asked for one that waits was
            // in what they typed.
            "DELETE FROM asks_waiting WHERE session_id = ?1 AND how IS NULL",
            "UPDATE asks_waiting SET session_id = NULL WHERE session_id = ?1",
            "UPDATE harness_sightings SET last_session = NULL, last_cwd = NULL
              WHERE last_session = ?1",
            // The name of the file an import read it from has its own in it, and often
            // the folder's.
            "DELETE FROM import_sources WHERE instr(source, ?1) > 0 OR (harness, source) IN
                 (SELECT harness, source FROM import_records WHERE session_id = ?1)",
            "DELETE FROM import_records WHERE session_id = ?1",
            // What a reading for the first notes knows of it. A note that was written
            // from it stays or goes like one that was saved in it.
            "DELETE FROM first_sessions WHERE session_id = ?1",
            "DELETE FROM first_chats WHERE session_id = ?1",
            "UPDATE first_notes SET session_id = '' WHERE session_id = ?1",
        ] {
            conn.execute(sql, [session])?;
        }
    }
    // Which files a session touched while nothing from outside could be in it. Without
    // that its answers are not read any more, which is right for one that lost a part.
    for session in found.whole.iter().chain(&found.touched) {
        conn.execute("DELETE FROM first_files WHERE session_id = ?1", [session])?;
    }
    match what {
        What::Session(_) => by_time(conn, found)?,
        What::Folder(folder) => by_folder(conn, crag_home, folder, found)?,
        What::Things(_) => {}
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
            "UPDATE save_attempts SET folder = NULL WHERE folder = ?1 AND at BETWEEN ?2 AND ?3",
        ] {
            conn.execute(sql, params![folder, from, to])?;
        }
        purge(
            conn,
            "git_watermarks",
            &["repo_path", "updated_at"],
            &mut |of| of[0] == *folder && of[1] >= from && of[1] <= to,
        )?;
    }
    Ok(())
}

/// A session that goes on in what it did elsewhere: where it began, and in which project.
const BEGAN_THERE: (&str, &str, &str) = (
    "session_meta",
    "cwd",
    "UPDATE session_meta SET cwd = NULL, project = ''",
);

/// Makes each of these changes, a table with its column of folders and what becomes of a
/// row, for every folder that is `out`.
fn out_of_folders(
    conn: &Connection,
    changes: &[(&str, &str, &str)],
    is_out: &dyn Fn(&str) -> bool,
) -> Result<()> {
    for (table, column, change) in changes {
        let sql = format!("SELECT DISTINCT {column} FROM {table} WHERE {column} IS NOT NULL");
        for here in strings(conn, &sql)?.iter().filter(|here| is_out(here)) {
            conn.execute(&format!("{change} WHERE {column} = ?1"), [here])?;
        }
    }
    Ok(())
}

/// Tables that know a folder: whatever is about it.
fn by_folder(conn: &Connection, crag_home: &Path, folder: &Folder, found: &Found) -> Result<()> {
    let rules = Rules::only(folder, crag_home);
    let within = Within::of(&rules);
    let changes = [
        ("notes_shown_in", "folder", "DELETE FROM notes_shown_in"),
        ("session_now", "folder", "DELETE FROM session_now"),
        ("project_folders", "folder", "DELETE FROM project_folders"),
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
        BEGAN_THERE,
    ];
    out_of_folders(conn, &changes, &|here| within.has(here))?;
    crate::pages::take_out(conn, &|folder| within.has(folder))?;
    purge(conn, "git_watermarks", &["repo_path"], &mut |of| {
        within.has(&of[0])
    })?;
    purge(conn, "tool_calls", &["subject", "project"], &mut |of| {
        found.projects.contains(&of[1]) || (!of[0].is_empty() && within.is_named_in(&of[0]))
    })?;
    for project in &found.projects {
        for table in ["working_set", "note_edits"] {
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
    let sql = "SELECT CAST(id AS TEXT) FROM insights WHERE origin = 'repo' AND project = ?1";
    let files = conn
        .prepare(sql)?
        .query_map([project], |r| r.get(0))?
        .collect::<rusqlite::Result<BTreeSet<String>>>()?;
    // The rows of a table that are about one of `of`, by their own numbers.
    let about = |table: &str, column: &str, of: &BTreeSet<String>| -> Result<BTreeSet<String>> {
        let mut ids = BTreeSet::new();
        purge(conn, table, &["id", column], &mut |row| {
            if of.contains(&row[1]) {
                ids.insert(row[0].clone());
            }
            false
        })?;
        Ok(ids)
    };
    let checks = about("checks", "insight_id", &files)?;
    let lanes = about("check_lanes", "check_id", &checks)?;
    for (table, column, of) in [
        ("check_results", "check_lane_id", &lanes),
        ("check_lanes", "check_id", &checks),
        ("check_sites", "check_id", &checks),
        ("corroborations", "check_id", &checks),
        ("fact_cache", "check_id", &checks),
        ("fact_deliveries", "check_id", &checks),
        ("checks", "insight_id", &files),
        ("extractions", "note_id", &files),
        ("line_reasons", "source_id", &files),
        ("source_embeddings", "source_id", &files),
        ("insights", "id", &files),
    ] {
        purge(conn, table, &[column], &mut |row| of.contains(&row[0]))?;
    }
    Ok(())
}

// --- Out of the files

/// What `jobs_done` says while the file has still to be written anew.
const OWED: &str = "the ledger is written anew after a forget";

/// The same, once that is done, while something beside it is still to be erased. An import
/// that is running can keep its copy for minutes, and nobody writes the file anew for that.
const OWED_BESIDE: &str = "what is beside the ledger is erased after a forget";

/// The full-text indexes an older crag made. Each is made anew from its table, which is the only way
/// that leaves no word behind: merging one can keep a deleted word, marked as such.
const INDEXES: [&str; 3] = ["observations_fts", "passages_fts", "insights_fts"];

/// How long [`finish`] waits for others to let go of the log.
const LOG_WAIT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 20 });

fn owe(conn: &Connection) -> Result<()> {
    let sql = "INSERT OR REPLACE INTO jobs_done (name, done_at) VALUES (?1, ?2)";
    conn.execute(sql, [OWED, &stamp::utcnow_iso()])?;
    record::may_be_in_log(conn)
}

fn owes(conn: &Connection, what: &str) -> Result<bool> {
    let sql = "SELECT 1 FROM jobs_done WHERE name = ?1";
    Ok(conn.prepare(sql)?.exists([what])?)
}

/// Whether erased words can still be in the files of the ledger.
pub fn is_owed(conn: &Connection) -> Result<bool> {
    Ok(owes(conn, OWED)? || owes(conn, OWED_BESIDE)? || record::has_erased_in_log(conn)?)
}

/// Where a hook keeps a payload it could not read, so an unknown harness shape is seen
/// whole rather than guessed at. `CRAG_CAPTURES` moves it, which is how a test keeps a
/// hook out of the real home.
pub fn captures(crag_home: &Path) -> PathBuf {
    std::env::var_os("CRAG_CAPTURES")
        .map(PathBuf::from)
        .unwrap_or_else(|| crag_home.join("captures"))
}

/// How the name of a copy of the ledger begins that an update makes before it changes it, in
/// the folder `update` of crag's own.
pub const COPY_BEFORE: &str = "ledger-before-";

/// Those copies, with what SQLite left beside them.
pub fn copies_before(crag_home: &Path) -> Vec<PathBuf> {
    let all = std::fs::read_dir(crag_home.join("update"));
    let all = all.into_iter().flatten().flatten();
    all.filter(|f| f.file_name().to_string_lossy().starts_with(COPY_BEFORE))
        .map(|f| f.path())
        .collect()
}

/// Erases what crag keeps beside the ledger that can hold something of a session: payloads
/// it could not read; a copy of the ledger from before an update; the log of a daemon of an earlier version, which had the beginning of
/// every prompt; and the copy of an agent's database that an import left which was killed.
/// None of them says whose it is, so all of it goes.
fn clean_beside(crag_home: &Path) -> std::result::Result<(), String> {
    let mut left = Ok(());
    let mut done = |path: &Path, done: std::io::Result<()>| match done {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            left = Err(format!(
                "{} cannot be erased: {e}",
                crate::paths::slash(path)
            ));
        }
        _ => {}
    };
    let captures = captures(crag_home);
    match std::fs::read_dir(&captures) {
        Err(e) => done(&captures, Err(e)),
        Ok(all) => {
            for path in all.flatten().map(|capture| capture.path()) {
                if path.extension().is_some_and(|x| x == "json") {
                    done(&path, std::fs::remove_file(&path));
                }
            }
        }
    }
    for copy in copies_before(crag_home) {
        done(&copy, std::fs::remove_file(&copy));
    }
    let log = crag_home.join("logs").join("daemon.log");
    // A daemon that is still there goes on writing to the same file.
    let emptied = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(&log);
    done(&log, emptied.map(drop));
    left.and(crate::import::store::clear_left(
        &crate::import::store::copies(crag_home),
    ))
}

/// Writes the ledger anew without what was erased, empties its log, and erases what is
/// beside it ([`clean_beside`]), if that is owed. Says why it could not, and then the
/// next call tries again. Nothing that is kept depends on it.
pub fn finish(conn: &Connection, crag_home: &Path) -> Result<Option<String>> {
    // It is owed until what is beside the ledger is erased as well: whoever comes after a
    // forget that was cut off finds nowhere else that it is to be done.
    let (is_file_owed, is_beside_owed) = (owes(conn, OWED)?, owes(conn, OWED_BESIDE)?);
    let mut beside = None;
    if is_file_owed || is_beside_owed {
        beside = clean_beside(crag_home).err();
    }
    let done = |conn: &Connection, what: &str| {
        conn.execute("DELETE FROM jobs_done WHERE name = ?1", [what])
    };
    if is_beside_owed && beside.is_none() {
        done(conn, OWED_BESIDE)?;
    }
    if is_file_owed {
        let mut anew = Vec::new();
        for index in INDEXES {
            if has_table(conn, index)? {
                anew.push(format!("INSERT INTO {index} ({index}) VALUES ('rebuild')"));
            }
        }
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
            done(conn, OWED)?;
            if beside.is_some() {
                let sql = "INSERT OR REPLACE INTO jobs_done (name, done_at) VALUES (?1, ?2)";
                conn.execute(sql, [OWED_BESIDE, &stamp::utcnow_iso()])?;
            }
            record::may_be_in_log(conn)
        })?;
    }
    if !record::has_erased_in_log(conn)? {
        return Ok(beside);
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
    Ok(beside)
}

fn why_not(e: &rusqlite::Error) -> String {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked, DiskFull};
    match e.sqlite_error_code() {
        Some(DiskFull) => "there is not enough room on the disk to write the ledger anew".into(),
        Some(DatabaseBusy | DatabaseLocked) => "another program is writing to the ledger".into(),
        _ => format!("writing the ledger anew failed: {e}"),
    }
}
