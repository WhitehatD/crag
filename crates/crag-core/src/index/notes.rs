//! Notes in the index.
//!
//! A note is read twice. When it is written it waits in `note_new` with its
//! own words. Then the encoder reads it ([`unread`], [`Unread::read`],
//! [`keep`]), which takes a twentieth of a second and holds up nobody, and adds
//! the word pieces a question about it would use. Notes the encoder has read
//! are folded, many together, into a part ([`fold`]): one block of facts, and
//! for each word and piece the list of the notes it is in. One it has not read
//! is never folded, or it would never be found by more than its own words.
//!
//! Whether a note still stands is not kept here. That is asked of
//! [`crate::subject`], once a question has ranked them.

use super::meant::{self, Nearness};
use super::{asked_for, at_one_moment, together};
use crate::recall::sentences::flat_body;
use anyhow::Result;
use crag_find::{best, lists, rank, unasked, Doc, Index, Note, Ranked};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;

pub use crag_find::Encoder;

/// How many notes the encoder has read wait before they are folded.
pub const WAITING: usize = 64;

/// A part is folded into again while it is smaller than this many times what
/// joins it: few parts to look in, and no note moved more than a few times.
const GROWTH: usize = 8;

/// Which rows of `insights` are notes with something to be found by. One that
/// was replaced is among them: the words of all notes say how rare a word is.
pub(super) const HAS_WORDS: &str = "origin = 'ledger' AND content != ''
    AND COALESCE(status, '') NOT IN ('archived', 'deleted')";

/// The index's tables, and the triggers that mark what changed. Idempotent.
///
/// `note_changed` is written with a test rather than `OR IGNORE`, since a
/// trigger takes the conflict rule of the statement that fired it. Replacing a
/// note changes nothing it is found by, so it is not marked.
pub fn ensure(conn: &Connection) -> Result<()> {
    let mark = |note: &str| {
        format!(
            "INSERT INTO note_changed (note) SELECT {note}
              WHERE NOT EXISTS (SELECT 1 FROM note_changed WHERE note = {note});"
        )
    };
    let differ: Vec<String> = [
        "id",
        "origin",
        "project",
        "subject",
        "headline",
        "tags",
        "content",
        "created_at",
    ]
    .iter()
    .map(|c| format!("old.{c} IS NOT new.{c}"))
    .collect();
    let hidden = |row: &str| format!("(COALESCE({row}.status, '') IN ('archived', 'deleted'))");
    conn.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS note_part (
             id    INTEGER PRIMARY KEY,
             facts BLOB NOT NULL
         );
         CREATE TABLE IF NOT EXISTS note_list (
             part  INTEGER NOT NULL,
             term  INTEGER NOT NULL,
             notes BLOB    NOT NULL,
             PRIMARY KEY (part, term)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS note_new (
             note INTEGER PRIMARY KEY,
             read INTEGER NOT NULL,
             doc  BLOB    NOT NULL
         );
         CREATE TABLE IF NOT EXISTS note_changed (note INTEGER PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS note_project (
             id   INTEGER PRIMARY KEY,
             name TEXT NOT NULL UNIQUE
         );
         CREATE TRIGGER IF NOT EXISTS note_added AFTER INSERT ON insights BEGIN {added} END;
         CREATE TRIGGER IF NOT EXISTS note_edited AFTER UPDATE ON insights
             WHEN {differ} OR {was} IS NOT {is} BEGIN {removed} {added} END;
         CREATE TRIGGER IF NOT EXISTS note_removed AFTER DELETE ON insights BEGIN {removed} END;",
        added = mark("new.id"),
        removed = mark("old.id"),
        differ = differ.join(" OR "),
        was = hidden("old"),
        is = hidden("new"),
    ))?;
    Ok(())
}

/// What a note is found by, as the ledger has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Text {
    saved: Option<String>,
    project: String,
    subject: String,
    headline: String,
    tags: String,
    content: String,
}

pub(super) fn text(conn: &Connection, note: i64) -> Result<Option<Text>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT created_at, COALESCE(project, ''), COALESCE(subject, ''),
                COALESCE(headline, ''), COALESCE(tags, ''), content
           FROM insights WHERE id = ?1 AND {HAS_WORDS}"
    ))?;
    // A note whose text is damaged is found by what of it can be read.
    let read = |r: &rusqlite::Row, i: usize| -> rusqlite::Result<String> {
        let bytes = r.get_ref(i)?.as_bytes()?;
        Ok(String::from_utf8_lossy(bytes).into_owned())
    };
    let text = stmt.query_row([note], |r| {
        Ok(Text {
            saved: r.get(0)?,
            project: read(r, 1)?,
            subject: read(r, 2)?,
            headline: read(r, 3)?,
            tags: read(r, 4)?,
            content: read(r, 5)?,
        })
    });
    Ok(text.optional()?)
}

impl Text {
    fn doc(&self, number: u32, project: u16, encoder: Option<&Encoder>) -> Doc {
        let saved = self.saved.as_deref().and_then(crate::clock::unix_seconds);
        let body = flat_body(&self.content);
        let note = Note {
            number,
            saved_at: saved.unwrap_or(0).clamp(0, i64::from(u32::MAX)) as u32,
            project,
            ..self.note(&body)
        };
        Doc::of(&note, encoder)
    }

    /// What it says, under no number and of no project.
    fn note<'a>(&'a self, body: &'a str) -> Note<'a> {
        Note {
            subject: &self.subject,
            headline: &self.headline,
            tags: &self.tags,
            body,
            ..Default::default()
        }
    }

    /// All it says as one text, for the network that reads what it means.
    pub(super) fn whole(&self) -> String {
        self.note(&flat_body(&self.content)).whole()
    }
}

/// The number project `name` goes by in the index, given on first sight.
fn project(conn: &Connection, name: &str) -> Result<u16> {
    if name.is_empty() {
        return Ok(0);
    }
    conn.prepare_cached("INSERT OR IGNORE INTO note_project (name) VALUES (?1)")?
        .execute([name])?;
    let id: i64 = conn
        .prepare_cached("SELECT id FROM note_project WHERE name = ?1")?
        .query_row([name], |r| r.get(0))?;
    Ok(u16::try_from(id).unwrap_or(u16::MAX))
}

fn put(conn: &Connection, doc: &Doc, read: bool) -> Result<()> {
    conn.prepare_cached("INSERT OR REPLACE INTO note_new (note, read, doc) VALUES (?1, ?2, ?3)")?
        .execute(params![doc.number, read, doc.to_bytes()])?;
    Ok(())
}

/// The notes marked as changed, in order.
fn changed(conn: &Connection) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached("SELECT note FROM note_changed ORDER BY note")?;
    let ids = stmt.query_map([], |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn settle(conn: &Connection) -> Result<usize> {
    let changed = changed(conn)?;
    if changed.is_empty() {
        return Ok(0);
    }
    overwriting(conn, |conn| {
        forget(conn, &changed)?;
        let mut any_gone = false;
        for id in &changed {
            let (Some(text), Ok(number)) = (text(conn, *id)?, u32::try_from(*id)) else {
                any_gone = true;
                continue;
            };
            let project = project(conn, &text.project)?;
            put(conn, &text.doc(number, project, None), false)?;
            meant::wait_for(conn, number)?;
        }
        conn.execute("DELETE FROM note_changed", [])?;
        if any_gone {
            // The name of a project goes with its last note: it is one of its words.
            conn.execute(
                "DELETE FROM note_project WHERE NOT EXISTS
                   (SELECT 1 FROM insights WHERE insights.project = note_project.name)",
                [],
            )?;
        }
        Ok(changed.len())
    })
}

/// Run `f`, and have what it takes out of a table overwritten in the file.
/// Whatever moves a note from one place of the index to another does it here
/// too: a copy left behind in the free space would outlive the note, and the
/// numbers of its words with it.
pub(crate) fn overwriting<T>(
    conn: &Connection,
    f: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    let set = |to: i64| conn.query_row(&format!("PRAGMA secure_delete = {to}"), [], |_| Ok(()));
    let was = conn.query_row("PRAGMA secure_delete", [], |r| r.get(0))?;
    set(1)?;
    let done = f(conn);
    set(was)?;
    done
}

/// Take `notes`, in order, out of the index: from those that wait, from
/// the facts and every list of the parts they are in, and what each means.
fn forget(conn: &Connection, notes: &[i64]) -> Result<()> {
    meant::forget(conn, notes)?;
    for id in notes {
        conn.prepare_cached("DELETE FROM note_new WHERE note = ?1")?
            .execute([id])?;
    }
    for (part, mut facts) in parts(conn)? {
        let gone: Vec<bool> = lists::numbers(&facts)
            .map(|n| n != 0 && notes.binary_search(&i64::from(n)).is_ok())
            .collect();
        if !gone.contains(&true) {
            continue;
        }
        for place in (0..gone.len()).filter(|p| gone[*p]) {
            lists::clear(&mut facts, place);
        }
        if lists::numbers(&facts).all(|n| n == 0) {
            remove_part(conn, part)?;
            continue;
        }
        conn.execute(
            "UPDATE note_part SET facts = ?2 WHERE id = ?1",
            params![part, facts],
        )?;
        for (term, list) in lists_of(conn, part)? {
            match lists::without(&list, |place| gone.get(place) == Some(&true)) {
                None => {}
                Some(left) if left.is_empty() => {
                    conn.prepare_cached("DELETE FROM note_list WHERE part = ?1 AND term = ?2")?
                        .execute(params![part, term])?;
                }
                Some(left) => {
                    conn.prepare_cached(
                        "UPDATE note_list SET notes = ?3 WHERE part = ?1 AND term = ?2",
                    )?
                    .execute(params![part, term, left])?;
                }
            }
        }
    }
    Ok(())
}

/// Each part with its facts, in order of number.
fn parts(conn: &Connection) -> Result<Vec<(i64, Vec<u8>)>> {
    let mut stmt = conn.prepare_cached("SELECT id, facts FROM note_part ORDER BY id")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Each term of a part with its list, in order of term.
fn lists_of(conn: &Connection, part: i64) -> Result<Vec<(u32, Vec<u8>)>> {
    let mut stmt =
        conn.prepare_cached("SELECT term, notes FROM note_list WHERE part = ?1 ORDER BY term")?;
    let rows = stmt.query_map([part], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn remove_part(conn: &Connection, part: i64) -> Result<()> {
    conn.execute("DELETE FROM note_list WHERE part = ?1", [part])?;
    conn.execute("DELETE FROM note_part WHERE id = ?1", [part])?;
    Ok(())
}

/// Whether notes were written that [`super::settle`] has yet to index.
pub fn waits(conn: &Connection) -> Result<bool> {
    let any = conn.query_row("SELECT EXISTS (SELECT 1 FROM note_changed)", [], |r| {
        r.get(0)
    })?;
    Ok(any)
}

/// Whether the notes wait for [`super::read_some`]: one is marked or was not read,
/// or enough of them were to be folded.
pub fn gathered(conn: &Connection) -> Result<bool> {
    let any = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM note_changed)
             OR EXISTS (SELECT 1 FROM note_new WHERE read = 0)
             OR (SELECT COUNT(*) FROM note_new) >= ?1",
        [WAITING as i64],
        |r| r.get(0),
    )?;
    Ok(any)
}

/// How many notes there are, and how many have each of `words`: anywhere, and in
/// what labels them (their subject, headline and tags).
pub fn held(conn: &Connection, words: &[u32]) -> Result<(u64, Vec<[u64; 2]>)> {
    fn add(has: &mut [u64; 2], times: u8) {
        has[0] += 1;
        has[1] += u64::from(times & 15 > 0);
    }
    let mut has = vec![[0; 2]; words.len()];
    let facts: u64 = conn.query_row(
        "SELECT COALESCE(SUM(length(facts)), 0) FROM note_part",
        [],
        |r| r.get(0),
    )?;
    let mut all = facts / lists::FACTS as u64;
    let mut list = conn.prepare_cached(
        "SELECT notes FROM note_list WHERE part IN (SELECT id FROM note_part) AND term = ?1",
    )?;
    for (word, has) in words.iter().zip(&mut has) {
        let mut rows = list.query([word])?;
        while let Some(r) = rows.next()? {
            lists::each(r.get_ref(0)?.as_blob()?, |_, times| add(has, times));
        }
    }
    let mut new = conn.prepare_cached("SELECT doc FROM note_new")?;
    let mut rows = new.query([])?;
    while let Some(r) = rows.next()? {
        let Some(doc) = Doc::from_bytes(r.get_ref(0)?.as_blob()?) else {
            continue;
        };
        all += 1;
        for (word, has) in words.iter().zip(&mut has) {
            if let Ok(i) = doc.terms.binary_search_by_key(word, |t| t.0) {
                add(has, doc.terms[i].1);
            }
        }
    }
    Ok((all, has))
}

/// How many notes the encoder has yet to read.
pub fn unread_count(conn: &Connection) -> Result<i64> {
    let n = conn.query_row("SELECT COUNT(*) FROM note_new WHERE read = 0", [], |r| {
        r.get(0)
    })?;
    Ok(n)
}

/// A note the encoder has yet to read.
pub struct Unread {
    number: u32,
    text: Text,
}

/// A note as the encoder read it.
pub struct Read {
    doc: Doc,
    text: Text,
}

/// At most `most` notes the encoder has yet to read, newest first.
pub fn unread(conn: &Connection, most: usize) -> Result<Vec<Unread>> {
    at_one_moment(conn, |conn| {
        let mut stmt = conn.prepare_cached(
            "SELECT note FROM note_new
              WHERE read = 0 AND note NOT IN (SELECT note FROM note_changed)
              ORDER BY note DESC LIMIT ?1",
        )?;
        let ids: Vec<u32> = stmt
            .query_map([most as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut out = Vec::with_capacity(ids.len());
        for number in ids {
            if let Some(text) = text(conn, i64::from(number))? {
                out.push(Unread { number, text });
            }
        }
        Ok(out)
    })
}

impl Unread {
    /// Have the encoder read it. This is the slow part, and touches no ledger.
    pub fn read(self, encoder: &Encoder) -> Read {
        Read {
            doc: self.text.doc(self.number, 0, Some(encoder)),
            text: self.text,
        }
    }
}

/// Keep what the encoder read, each note only if it still says what was read.
/// Returns how many were kept.
pub fn keep(conn: &Connection, read: Vec<Read>) -> Result<usize> {
    let kept = |conn: &Connection| {
        let mut kept = 0;
        for Read { mut doc, text: was } in read {
            let waiting = conn
                .prepare_cached("SELECT 1 FROM note_new WHERE note = ?1 AND read = 0")?
                .exists([doc.number])?;
            if waiting && text(conn, i64::from(doc.number))?.as_ref() == Some(&was) {
                doc.project = project(conn, &was.project)?;
                put(conn, &doc, true)?;
                kept += 1;
            }
        }
        Ok(kept)
    };
    together(conn, |conn| overwriting(conn, kept))
}

/// Notes made into parts, ready to take the place of what they were made from.
pub struct Fold {
    parts: Vec<(i64, Vec<u8>)>,
    new: Vec<(i64, Vec<u8>)>,
    made: lists::Part,
}

/// Fold the notes the encoder has read, once `waiting` of them wait, together
/// with the parts that are small beside them. Only reads; [`Fold::put`] writes.
pub fn fold(conn: &Connection, waiting: usize) -> Result<Option<Fold>> {
    at_one_moment(conn, |conn| {
        let mut stmt = conn.prepare_cached(
            "SELECT note, doc FROM note_new WHERE read = 1 ORDER BY note LIMIT ?1",
        )?;
        let new: Vec<(i64, Vec<u8>)> = stmt
            .query_map([lists::MOST as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if new.len() < waiting.max(1) {
            return Ok(None);
        }
        let docs: Vec<Doc> = new.iter().filter_map(|n| Doc::from_bytes(&n.1)).collect();
        let mut all = parts(conn)?;
        all.sort_by_key(|p| p.1.len());
        let (mut join, mut notes) = (Vec::new(), docs.len());
        let mut taken = Vec::new();
        for (part, facts) in all {
            let holds = facts.len() / lists::FACTS;
            if holds >= notes * GROWTH || notes + holds > lists::MOST {
                break;
            }
            notes += holds;
            join.push(lists::Part {
                facts: facts.clone(),
                lists: lists_of(conn, part)?,
            });
            taken.push((part, facts));
        }
        Ok(Some(Fold {
            parts: taken,
            new,
            made: lists::join(&join, &docs),
        }))
    })
}

impl Fold {
    /// Put the parts in place, unless what they were made from has changed
    /// since: then nothing is done, and it is folded another time.
    pub fn put(self, conn: &Connection) -> Result<bool> {
        together(conn, |conn| overwriting(conn, |conn| self.put_now(conn)))
    }

    fn put_now(self, conn: &Connection) -> Result<bool> {
        for (part, facts) in &self.parts {
            let same = conn
                .prepare_cached("SELECT 1 FROM note_part WHERE id = ?1 AND facts = ?2")?
                .exists(params![part, facts])?;
            if !same {
                return Ok(false);
            }
        }
        for (note, doc) in &self.new {
            let same = conn
                .prepare_cached("SELECT 1 FROM note_new WHERE note = ?1 AND doc = ?2")?
                .exists(params![note, doc])?;
            if !same {
                return Ok(false);
            }
        }
        for (part, _) in &self.parts {
            remove_part(conn, *part)?;
        }
        for (note, _) in &self.new {
            conn.prepare_cached("DELETE FROM note_new WHERE note = ?1")?
                .execute([note])?;
        }
        let mut add =
            conn.prepare_cached("INSERT INTO note_list (part, term, notes) VALUES (?1, ?2, ?3)")?;
        conn.execute(
            "INSERT INTO note_part (facts) VALUES (?1)",
            [&self.made.facts],
        )?;
        let id = conn.last_insert_rowid();
        for (term, list) in &self.made.lists {
            add.execute(params![id, term, list])?;
        }
        Ok(true)
    }
}

/// A question, and where it is asked from.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ask<'a> {
    pub prompt: &'a str,
    /// The prompt with the reply before it, which often says what it is about.
    pub with_reply: Option<&'a str>,
    /// What the session has been doing: files touched, things searched for.
    pub record: Option<&'a str>,
    /// The projects asked from.
    pub here: &'a [String],
    /// Projects no folder is known for, where a note of one is to count as one of no
    /// project ([`crate::store::DeviceRoots::nowhere`]).
    pub nowhere: &'a [String],
    /// Notes that give up their place to the next one: who asks has them.
    pub without: &'a [i64],
    /// The notes as they rank, an older value of a subject beside its newest:
    /// what plain search would give, for a comparison.
    pub as_ranked: bool,
    /// The times the question names ([`crate::clock::during`]): what was saved
    /// then comes up.
    pub during: &'a [(u32, u32)],
}

/// A note a question found.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub id: i64,
    pub score: f32,
    /// The older note of its subject that was found, in whose place it stands.
    pub stood_in_for: Option<i64>,
}

impl From<crag_find::Shown> for Found {
    fn from(shown: crag_find::Shown) -> Found {
        Found {
            id: i64::from(shown.number),
            score: shown.score,
            stood_in_for: shown.stands_for.map(i64::from),
        }
    }
}

/// Which note answers for one that was found, in one search.
struct Stands<'c> {
    slots: crate::subject::Slots<'c>,
    speaks: HashMap<crate::subject::Key, i64>,
}

impl<'c> Stands<'c> {
    fn new(conn: &'c Connection) -> Result<Stands<'c>> {
        Ok(Stands {
            slots: crate::subject::Slots::new(conn)?,
            speaks: HashMap::new(),
        })
    }

    fn for_note(&mut self, number: u32, ask: &Ask) -> Result<Option<u32>> {
        let current = self.slots.current(i64::from(number))?;
        if ask.as_ranked {
            return Ok(current.map(|_| number));
        }
        let current = current.filter(|id| !ask.without.contains(id));
        // Of an open subject the answer that was found first speaks for it: the
        // others are named under it. A key in another project, or another core,
        // is another subject.
        if let Some((current, key)) = current.zip(self.slots.key(i64::from(number))?) {
            if *self.speaks.entry(key).or_insert(current) != current {
                return Ok(None);
            }
        }
        Ok(current.and_then(|n| u32::try_from(n).ok()))
    }
}

/// The best `most` notes about what is asked that stand, best first.
pub fn search(conn: &Connection, ask: &Ask, most: usize) -> Result<Vec<Found>> {
    at_one_moment(conn, |conn| {
        let mut stands = Stands::new(conn)?;
        let stands = |number| stands.for_note(number, ask);
        let shown = best(ranked(conn, ask, None)?, most, stands)?;
        Ok(shown.into_iter().map(Found::from).collect())
    })
}

/// The notes worth saying at a prompt that asked for none, best first
/// ([`crag_find::unasked`]): the score of each is how far it is over the floor. The
/// first `at_least` come whatever that is, below nought too, for a caller that has
/// another reason to say one.
pub fn likely(
    conn: &Connection,
    ask: &Ask,
    near: &Nearness,
    at_least: usize,
) -> Result<Vec<Found>> {
    at_one_moment(conn, |conn| {
        let mut stands = Stands::new(conn)?;
        let ranked = ranked(conn, ask, Some(near))?.enumerate();
        let counts = ranked.take_while(|(i, (_, over))| *over >= 0.0 || *i < at_least);
        let counts = counts.map(|(_, note)| note);
        let shown = unasked::best(counts, usize::MAX, |number| stands.for_note(number, ask))?;
        Ok(shown.into_iter().map(Found::from).collect())
    })
}

/// Every note about what is asked with its score, best first, whether or not
/// it still stands: by what each means as well, where `near` says how near it is.
fn ranked(conn: &Connection, ask: &Ask, near: Option<&Nearness>) -> Result<Ranked> {
    let mut projects = Projects::known(conn)?;
    let changed = changed(conn)?;
    let marked = |n: i64| changed.binary_search(&n).is_ok();
    let mut parts = parts(conn)?;
    let mut new: Vec<Vec<u8>> = Vec::new();
    let mut stmt = conn.prepare_cached("SELECT note, doc FROM note_new ORDER BY note")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        if !marked(r.get(0)?) {
            new.push(r.get(1)?);
        }
    }
    // A marked note is read as it is now, in place of what the index has of it.
    if !changed.is_empty() {
        for (_, facts) in &mut parts {
            let gone: Vec<usize> = lists::numbers(facts)
                .enumerate()
                .filter(|(_, n)| marked(i64::from(*n)))
                .map(|(place, _)| place)
                .collect();
            gone.into_iter().for_each(|p| lists::clear(facts, p));
        }
        for id in &changed {
            if let (Some(text), Ok(number)) = (text(conn, *id)?, u32::try_from(*id)) {
                let project = projects.of(&text.project);
                new.push(text.doc(number, project, None).to_bytes());
            }
        }
    }
    let here: Vec<u16> = ask.here.iter().map(|p| projects.of(p)).collect();
    let nowhere: Vec<u16> = ask.nowhere.iter().map(|p| projects.of(p)).collect();
    let facts: Vec<&[u8]> = parts.iter().map(|p| p.1.as_slice()).collect();
    let new: Vec<&[u8]> = new.iter().map(Vec::as_slice).collect();
    let now = crate::store::stamp::now().as_secs();
    let prompt = asked_for(ask.prompt, ask.during);
    let ask = crag_find::Ask {
        prompt: &prompt,
        with_reply: ask.with_reply,
        record: ask.record,
        here: &here,
        nowhere: &nowhere,
        now: u32::try_from(now).unwrap_or(u32::MAX),
        during: ask.during,
    };
    let index = Index {
        parts: &facts,
        new: &new,
    };
    let mut list =
        conn.prepare_cached("SELECT notes FROM note_list WHERE part = ?1 AND term = ?2")?;
    let lists = |part: usize, term: u32, read: &mut dyn FnMut(&[u8])| {
        let mut rows = list.query(params![parts[part].0, term])?;
        if let Some(r) = rows.next()? {
            read(r.get_ref(0)?.as_blob()?);
        }
        Ok(())
    };
    match near {
        None => rank(&ask, &index, lists),
        // What is kept of a marked note is what it meant before.
        Some(near) => unasked::likely(&ask, &index, lists, |note| {
            near.of(note).filter(|_| !marked(i64::from(note)))
        }),
    }
}

/// The numbers projects go by. One the index has not met is given a number for
/// this question only, from the far end.
struct Projects {
    by_name: HashMap<String, u16>,
    next: u16,
}

impl Projects {
    fn known(conn: &Connection) -> Result<Projects> {
        let mut stmt = conn.prepare_cached("SELECT name, id FROM note_project")?;
        let rows = stmt.query_map([], |r| {
            let id = u16::try_from(r.get::<_, i64>(1)?).unwrap_or(u16::MAX);
            Ok((r.get::<_, String>(0)?, id))
        })?;
        Ok(Projects {
            by_name: rows.collect::<rusqlite::Result<_>>()?,
            next: u16::MAX,
        })
    }

    fn of(&mut self, name: &str) -> u16 {
        if name.is_empty() {
            return 0;
        }
        if let Some(n) = self.by_name.get(name) {
            return *n;
        }
        self.next -= 1;
        self.by_name.insert(name.to_string(), self.next);
        self.next
    }
}

#[cfg(test)]
mod tests;
