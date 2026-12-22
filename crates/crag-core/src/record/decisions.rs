//! The decisions about files: what `crag check` asks the record.
//!
//! A decision here is a note that is current by the record of its core and names
//! a file. Nothing is read from its words. Of a signed one everything is taken
//! from what was signed, so a ledger and a file exported from it give the same
//! answer, but for the numbers of the notes: each ledger counts its own.
//!
//! One that was replaced after a moment the caller gives comes with what was
//! said over it since. Whether that settles it is for [`crate::check`]. So is what
//! to make of a note that was deleted since.
//!
//! A note that names no file, on a subject whose earlier note did, is about the same
//! files. Whoever adds a detail to a decision does not take it off its file.
//!
//! [`topics`] is the same for somebody who reads them all: each decision with what
//! stood before it.

use super::place::{self, placed, Placed, Places, PLACED};
use super::{header_of, id_of, number, one_moment, payload_of, rest_of, view};
use crate::store::stamp;
use anyhow::{anyhow, Context, Result};
use crag_record::{json, Id, Kind, Late, Note, Payload};
use rusqlite::{params, Connection, OptionalExtension};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// A note about files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Decision {
    /// Its number in this ledger.
    pub note: i64,
    /// `None` while it is not signed.
    pub entry: Option<Id>,
    pub subject: Option<String>,
    pub headline: Option<String>,
    pub story: String,
    pub files: Vec<NamedFile>,
    /// Whether it names none itself, and these are of the note it stands over.
    pub are_files_earlier: bool,
    /// What the owner of the core calls the seat it was signed from. `None` while it
    /// is not signed. What a machine says of itself is nowhere here.
    pub writer: Option<String>,
    /// Who wrote the words of a note that somebody else put in this core, by the
    /// word of who did that.
    pub written_by: Vec<(String, String)>,
    /// When it was saved, in microseconds since the epoch.
    pub saved_at: Option<u64>,
    /// Since when it is part of the record of its core. That is later than when it
    /// was saved for one that was put there, or signed late, and never before a note
    /// it stands over.
    pub at: Option<u64>,
    /// Why it was signed some time after it was saved.
    pub entered: Option<Late>,
    /// The other answers of its subject, when nobody has said which holds.
    pub open_with: Vec<(i64, Option<Id>)>,
    /// Who wrote the notes it stands over, each once with the date of the last of
    /// theirs, the newest first. Only for one that is current.
    pub over: Vec<(String, u64)>,
}

/// A note whose words were erased.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gone {
    pub entry: Id,
    /// As [`Decision::writer`].
    pub writer: Option<String>,
    /// When it was signed.
    pub at: u64,
    pub deleted_by: Option<String>,
    pub deleted_at: u64,
}

/// A file a note names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NamedFile {
    /// From the top of its repository.
    pub path: String,
    /// The commit the repository was at.
    pub commit: Option<String>,
    /// Whether there was a file of that name when the note was saved.
    pub existed: bool,
    /// What it was renamed to since. The record does not know: whoever has the
    /// repository says it.
    pub now: Option<String>,
}

/// A note that is not current any more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replaced {
    pub decision: Decision,
    /// What was said over it, itself or over a note that was, the newest first.
    pub newer: Vec<Newer>,
}

/// A note that stands over another one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Newer {
    /// Who said that it does, as [`Decision::writer`]. For a relation that was
    /// declared later, that need not be who wrote the note.
    pub said_by: Option<String>,
    pub at: Option<u64>,
    pub note: Decision,
}

/// Something that was decided, as it stands now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Topic {
    /// The note that is current. Several while nobody has said which of them holds.
    pub answers: Vec<Decision>,
    /// The notes they stand over, all the way down, the newest first.
    pub earlier: Vec<Decision>,
}

/// Everything a project has decided about its files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Topics {
    /// The one with the newest answer first.
    pub all: Vec<Topic>,
    /// How many current notes are not here, because they name no file.
    pub without_files: usize,
    /// What the seats are called that have not ended.
    pub members: BTreeSet<String>,
}

/// What the record has about some files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Decisions {
    /// The newest first.
    pub current: Vec<Decision>,
    pub replaced: Vec<Replaced>,
    /// The notes that stood at the moment asked about, and that somebody else than
    /// their writer deleted since. What they were about nobody can say.
    pub deleted: Vec<Gone>,
    /// What the seats are called that have not ended.
    pub members: BTreeSet<String>,
}

/// The notes of one project of core `core` that name a file `meets` says yes to:
/// those that are current, and those that were replaced by something said after
/// `since`, with every note of the core that was deleted after it. An absent project
/// is the same as an empty one.
pub fn decisions(
    conn: &Connection,
    core: i64,
    project: Option<&str>,
    since: u64,
    meets: &dyn Fn(&str) -> bool,
) -> Result<Decisions> {
    let _one_moment = one_moment(conn)?;
    let mut subjects = Subjects::new(conn)?;
    let mut found = Decisions {
        members: members(conn, core)?,
        ..Decisions::default()
    };
    let mut heirs: HashSet<i64> = HashSet::new();
    for note in about_files(conn, core, project, meets)? {
        if let Some(others) = subjects.others(&note)? {
            // One that is only about a file in another repository is not about any here.
            if !subjects.files_of(&note)?.is_empty() {
                found.current.push(subjects.current(&note, others)?);
                continue;
            }
        }
        for (heir, files) in subjects.heirs(&note)? {
            let is_met = files.iter().any(|file| meets(&file.path));
            if is_met && heirs.insert(heir.placed.id) {
                let others = subjects.others(&heir)?.unwrap_or_default();
                let mut decision = subjects.current(&heir, others)?;
                (decision.files, decision.are_files_earlier) = (files, true);
                found.current.push(decision);
            }
        }
        let newer = subjects.newer(note.clone(), since)?;
        if !newer.is_empty() {
            let decision = subjects.read(&note.placed)?;
            found.replaced.push(Replaced { decision, newer });
        }
    }
    found.deleted = subjects.deleted(core, since)?;
    found.current.sort_by_key(Decision::newest_first);
    found
        .replaced
        .sort_by_key(|replaced| replaced.decision.newest_first());
    Ok(found)
}

/// The current notes of a project that name a file, each with what it replaced. A
/// subject nobody has settled is one topic, with every answer it has.
pub fn topics(conn: &Connection, core: i64, project: Option<&str>) -> Result<Topics> {
    let _one_moment = one_moment(conn)?;
    let mut subjects = Subjects::new(conn)?;
    let mut found = Topics {
        members: members(conn, core)?,
        ..Topics::default()
    };
    let mut seen: HashSet<i64> = HashSet::new();
    let naming = about_files(conn, core, project, &|_| true)?;
    let others = without_files(conn, core, project)?;
    for note in naming.into_iter().chain(others) {
        if seen.contains(&note.placed.id) {
            continue;
        }
        let Some(others) = subjects.others(&note)? else {
            continue;
        };
        let mut answers = vec![note.clone()];
        answers.extend(others.into_iter().map(|placed| note.with(placed)));
        seen.extend(answers.iter().map(|answer| answer.placed.id));
        let mut read = subjects.read_all(&answers)?;
        // Where some answers of a question name a file, the others are read with them.
        let names_any = read.iter().any(|answer| !answer.files.is_empty());
        for answer in answers.iter().filter(|_| !names_any) {
            let files = subjects.files_under(answer)?;
            let is_it = |read: &&mut Decision| read.note == answer.placed.id;
            for answer in read.iter_mut().filter(is_it) {
                answer.are_files_earlier = !files.is_empty();
                answer.files.clone_from(&files);
            }
        }
        if read.iter().all(|answer| answer.files.is_empty()) {
            found.without_files += read.len();
            continue;
        }
        let earlier = subjects.under(&answers)?;
        found.all.push(Topic {
            answers: read,
            earlier: subjects.read_all(&earlier)?,
        });
    }
    found
        .all
        .sort_by_key(|topic| topic.answers[0].newest_first());
    Ok(found)
}

/// The files the notes of a project name, current or not. A file comes once for each
/// commit a note about it was saved at.
pub fn named_files(conn: &Connection, core: i64, project: Option<&str>) -> Result<Vec<NamedFile>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT DISTINCT f.rel, f.commit_at, f.sha256 IS NOT NULL {OF_PROJECT}
            AND f.rel IS NOT NULL ORDER BY 1, 2, 3"
    ))?;
    let files = stmt.query_map(params![core, project], |r| {
        Ok(NamedFile {
            path: r.get(0)?,
            commit: r.get(1)?,
            existed: r.get(2)?,
            now: None,
        })
    })?;
    Ok(files.collect::<rusqlite::Result<_>>()?)
}

/// What the repositories are called whose files the notes of a core name.
pub fn projects(conn: &Connection, core: i64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT i.project FROM insights i JOIN note_files f ON f.note_id = i.id
           LEFT JOIN note_origin o ON o.note_id = i.id
          WHERE COALESCE(o.core, 1) = ?1 AND i.project != '' AND f.rel IS NOT NULL
            AND i.origin = 'ledger' AND i.status IN ('active', 'superseded') ORDER BY 1",
    )?;
    let names = stmt.query_map([core], |r| r.get(0))?;
    Ok(names.collect::<rusqlite::Result<_>>()?)
}

/// The notes of a project that are live or were, each with every file it names, or
/// once with none.
const OF_PROJECT: &str = "FROM insights i
   LEFT JOIN note_origin o ON o.note_id = i.id
   LEFT JOIN note_files f ON f.note_id = i.id
  WHERE COALESCE(o.core, 1) = ?1 AND COALESCE(i.project, '') = COALESCE(?2, '')
    AND i.origin = 'ledger' AND i.status IN ('active', 'superseded')";

/// Where a note is, as far as its subject needs it.
#[derive(Debug, Clone)]
struct Spot {
    placed: Placed,
    core: i64,
    project: String,
    subject: Option<String>,
}

impl Spot {
    /// Another note on the same subject.
    fn with(&self, placed: Placed) -> Spot {
        Spot {
            placed,
            ..self.clone()
        }
    }
}

fn about_files(
    conn: &Connection,
    core: i64,
    project: Option<&str>,
    meets: &dyn Fn(&str) -> bool,
) -> Result<Vec<Spot>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {PLACED}, i.subject, f.rel {OF_PROJECT} AND f.rel IS NOT NULL ORDER BY i.id"
    ))?;
    let mut rows = stmt.query(params![core, project])?;
    let mut found: Vec<Spot> = Vec::new();
    while let Some(row) = rows.next()? {
        let placed = placed(row)?;
        let is_found = found.last().is_some_and(|last| last.placed == placed);
        if !is_found && meets(&row.get::<_, String>(5)?) {
            found.push(Spot {
                placed,
                core,
                project: project.unwrap_or_default().into(),
                subject: row.get(4)?,
            });
        }
    }
    Ok(found)
}

fn without_files(conn: &Connection, core: i64, project: Option<&str>) -> Result<Vec<Spot>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {PLACED}, i.subject {OF_PROJECT} GROUP BY i.id HAVING COUNT(f.rel) = 0"
    ))?;
    let found = stmt.query_map(params![core, project], |r| {
        Ok(Spot {
            placed: placed(r)?,
            core,
            project: project.unwrap_or_default().into(),
            subject: r.get(4)?,
        })
    })?;
    Ok(found.collect::<rusqlite::Result<_>>()?)
}

fn members(conn: &Connection, core: i64) -> Result<BTreeSet<String>> {
    let mut stmt = conn.prepare("SELECT label FROM record_seats WHERE core = ?1 AND cut = 0")?;
    let labels = stmt.query_map([core], |r| r.get(0))?;
    Ok(labels.collect::<rusqlite::Result<_>>()?)
}

/// Something that stands directly over a note.
struct Over {
    note: i64,
    /// The entry that says so. `None` while that is not signed.
    said: Option<i64>,
    at: Option<u64>,
}

/// What was worked out about the subjects of one core and one project.
struct Subjects<'c> {
    conn: &'c Connection,
    places: Places<'c>,
    heads: HashMap<String, Vec<Placed>>,
    /// The current notes of each subject that name no file, with those they have from
    /// the notes under them.
    heirs: HashMap<String, Vec<(Spot, Vec<NamedFile>)>>,
    /// The notes only this machine treats as replaced. Their core says they stand.
    only_here: HashSet<i64>,
    /// Since when each entry that was asked about is in force.
    since: HashMap<i64, u64>,
    now: u64,
}

impl<'c> Subjects<'c> {
    fn new(conn: &'c Connection) -> Result<Subjects<'c>> {
        Ok(Subjects {
            conn,
            places: Places::new(conn),
            heads: HashMap::new(),
            heirs: HashMap::new(),
            only_here: view::only_here(conn)?,
            since: HashMap::new(),
            now: stamp::now_micros(),
        })
    }

    /// One note that is current, beside the other answers of its subject.
    fn current(&mut self, note: &Spot, others: Vec<Placed>) -> Result<Decision> {
        let mut decision = self.read(&note.placed)?;
        for other in others {
            let entry = other.entry.map(|n| id_of(self.conn, n)).transpose()?;
            decision.open_with.push((other.id, entry));
        }
        decision
            .open_with
            .sort_by_key(|(note, entry)| (*entry, *note));
        decision.over = self.writers_under(note)?;
        Ok(decision)
    }

    /// Who wrote the signed notes under this one ([`Decision::over`]).
    fn writers_under(&mut self, note: &Spot) -> Result<Vec<(String, u64)>> {
        let mut last: BTreeMap<String, (u64, i64)> = BTreeMap::new();
        for under in self.under(std::slice::from_ref(note))? {
            let Some(n) = under.placed.entry else {
                continue;
            };
            if let Some(writer) = writer(self.conn, Some(n))? {
                let at = header_of(self.conn, n)?.created_at;
                let known = last.entry(writer).or_insert((at, n));
                *known = (*known).max((at, n));
            }
        }
        let mut found = Vec::new();
        for (writer, (at, n)) in last {
            // One that was signed late says when it was made.
            found.push((writer, self.rest(n)?.saved_at.unwrap_or(at)));
        }
        found.sort_by_key(|(_, at)| Reverse(*at));
        Ok(found)
    }

    /// What entry `n` says of itself besides its texts. Nothing once its words are
    /// gone.
    fn rest(&self, n: i64) -> Result<Note> {
        let stored: Option<Vec<u8>> = self
            .conn
            .prepare_cached("SELECT payload FROM record_entries WHERE n = ?1")?
            .query_row([n], |r| r.get(0))?;
        let Some(stored) = stored else {
            return Ok(Note::default());
        };
        rest_of(&stored, &header_of(self.conn, n)?)
    }

    /// The current notes on the subject of `note` that name no file and stand over
    /// it, each with the files it has from the notes under it.
    fn heirs(&mut self, note: &Spot) -> Result<Vec<(Spot, Vec<NamedFile>)>> {
        let Some(subject) = &note.subject else {
            return Ok(Vec::new());
        };
        if let Some(heirs) = self.heirs.get(subject) {
            return Ok(heirs.clone());
        }
        let project = Some(note.project.as_str());
        let live = self.places.live_in_core(note.core, project, subject)?;
        let mut found = Vec::new();
        for head in self.places.heads(&live)? {
            let head = note.with(head);
            if self.files_of(&head)?.is_empty() {
                let files = self.files_under(&head)?;
                if !files.is_empty() {
                    found.push((head, files));
                }
            }
        }
        self.heirs.insert(subject.clone(), found.clone());
        Ok(found)
    }

    /// The files of the nearest notes under `note` on its subject that name any.
    fn files_under(&mut self, note: &Spot) -> Result<Vec<NamedFile>> {
        let Some(subject) = &note.subject else {
            return Ok(Vec::new());
        };
        let all = place::live_or_replaced(self.conn, note.core, &note.project, subject)?;
        let mut naming = Vec::new();
        for placed in self.places.under(note.placed.at(), &all)? {
            if !self.files_of(&note.with(placed))?.is_empty() {
                naming.push(placed);
            }
        }
        let mut files: Vec<NamedFile> = Vec::new();
        for nearest in self.places.heads(&naming)? {
            for file in self.files_of(&note.with(nearest))? {
                if !files.iter().any(|known| known.path == file.path) {
                    files.push(file);
                }
            }
        }
        Ok(files)
    }

    /// The files a note names. Of a signed one that is what was signed: the ledger it
    /// was saved in also knows of files in other repositories.
    fn files_of(&self, note: &Spot) -> Result<Vec<NamedFile>> {
        let mut found = Decision::default();
        match note.placed.entry {
            Some(n) => {
                for file in self.rest(n)?.files {
                    found.names(Some(file.path), file.commit, file.sha256.is_some());
                }
            }
            None => found.names_here(self.conn, note.placed.id)?,
        }
        Ok(found.files)
    }

    /// The notes of core `core` that somebody else than their writer deleted after
    /// `since`, but for those another note stood over by then.
    fn deleted(&mut self, core: i64, since: u64) -> Result<Vec<Gone>> {
        let mut stmt = self.conn.prepare(
            "SELECT d.n, t.n FROM record_entries d JOIN record_entries t ON t.n = d.about
              WHERE d.core = ?1 AND d.kind = ?2 AND d.state = 0 AND t.kind = ?3 ORDER BY d.n",
        )?;
        let kinds = params![core, Kind::Deletion as u8, Kind::Note as u8];
        let all = stmt.query_map(kinds, |r| Ok((r.get(0)?, r.get(1)?)))?;
        let all: Vec<(i64, i64)> = all.collect::<rusqlite::Result<_>>()?;
        let mut found: Vec<Gone> = Vec::new();
        for (deletion, n) in all {
            let deleted_at = self.in_force(deletion)?;
            let (writer, deleted_by) = (
                writer(self.conn, Some(n))?,
                writer(self.conn, Some(deletion))?,
            );
            if deleted_at <= since || writer == deleted_by {
                continue;
            }
            let entry = id_of(self.conn, n)?;
            if found.iter().any(|gone| gone.entry == entry) {
                continue;
            }
            found.push(Gone {
                entry,
                writer,
                at: header_of(self.conn, n)?.created_at,
                deleted_by,
                deleted_at,
            });
        }
        if found.is_empty() {
            return Ok(found);
        }
        // What a note stands over is in its header, which nothing here is sorted by.
        let mut stmt = self
            .conn
            .prepare("SELECT n FROM record_entries WHERE core = ?1 AND kind = ?2 AND state = 0")?;
        let notes = stmt.query_map(params![core, Kind::Note as u8], |r| r.get(0))?;
        let notes: Vec<i64> = notes.collect::<rusqlite::Result<_>>()?;
        for n in notes {
            let (over, _) = header_of(self.conn, n)?.split();
            if over.iter().any(|id| found.iter().any(|g| g.entry == *id))
                && self.in_force(n)? <= since
            {
                found.retain(|gone| !over.contains(&gone.entry));
            }
        }
        Ok(found)
    }

    /// The other answers of the note's subject, when the note is one itself by the
    /// record of its core. `None` for a note that is not current.
    fn others(&mut self, note: &Spot) -> Result<Option<Vec<Placed>>> {
        let id = note.placed.id;
        let Some(subject) = &note.subject else {
            let stands = self.only_here.contains(&id) || view::is_live(self.conn, id)?;
            return Ok(stands.then(Vec::new));
        };
        if !self.heads.contains_key(subject) {
            let project = Some(note.project.as_str());
            let live = self.places.live_in_core(note.core, project, subject)?;
            let heads = self.places.heads(&live)?;
            self.heads.insert(subject.clone(), heads);
        }
        let mut heads = self.heads[subject].clone();
        let all = heads.len();
        heads.retain(|head| head.id != id);
        Ok((heads.len() < all).then_some(heads))
    }

    /// What stands over a note, all the way up. Nothing when something directly
    /// over it was there by `since`: it was replaced before that.
    fn newer(&mut self, note: Spot, since: u64) -> Result<Vec<Newer>> {
        let mut seen = HashSet::from([note.placed.id]);
        let Some(first) = self.over(&note, Some(since))? else {
            return Ok(Vec::new());
        };
        let mut next = first;
        let mut found = Vec::new();
        while let Some(over) = next.pop() {
            if !seen.insert(over.note) {
                continue;
            }
            let spot = self.spot(over.note)?;
            next.extend(self.over(&spot, None)?.unwrap_or_default());
            // Of two from one moment the one over the other is the newer.
            let place = match over.said {
                Some(n) => header_of(self.conn, n)?.height,
                None => u32::MAX,
            };
            let newer = Newer {
                said_by: writer(self.conn, over.said)?,
                at: over.at,
                note: self.read(&spot.placed)?,
            };
            found.push((place, newer));
        }
        found.sort_by_key(|(place, newer)| {
            Reverse((newer.at, *place, newer.note.entry, newer.note.note))
        });
        Ok(found.into_iter().map(|(_, newer)| newer).collect())
    }

    /// What stands directly over a note: the notes of its subject that were written
    /// over it, and those that were said to replace it. `None` when one of them was
    /// there by `until`.
    fn over(&mut self, note: &Spot, until: Option<u64>) -> Result<Option<Vec<Over>>> {
        let id = note.placed.id;
        // A note nobody signed takes the place of a signed one on this machine alone,
        // and nobody else ever hears of it. So it is never what ended that one.
        let is_old = |entry: Option<i64>, at: Option<u64>| {
            (entry.is_some() || note.placed.entry.is_none())
                && until.is_some_and(|until| at.is_none_or(|at| at <= until))
        };
        let mut found = Vec::new();
        let around = match &note.subject {
            Some(subject) => place::live_or_replaced(self.conn, note.core, &note.project, subject)?,
            None => Vec::new(),
        };
        for upper in around.iter().filter(|upper| upper.id != id) {
            if !self.places.stands_over(upper.at(), note.placed.at())? {
                continue;
            }
            let at = self.holds_since(upper)?;
            if is_old(upper.entry, at) {
                return Ok(None);
            }
            found.push(Over {
                note: upper.id,
                said: upper.entry,
                at,
            });
        }
        for upper in view::replacing_in_its_core(self.conn, id)? {
            let (said, at) = self.said(upper, id)?;
            if is_old(said, at) {
                return Ok(None);
            }
            found.push(Over {
                note: upper,
                said,
                at,
            });
        }
        Ok(Some(found))
    }

    /// What these notes stand over, all the way down: the earlier notes of their
    /// subject, and what they or those were said to replace.
    ///
    /// A note is over all that is under one it stands over. So a subject is walked
    /// from the top once, and not again for each earlier note of it.
    fn under(&mut self, notes: &[Spot]) -> Result<Vec<Spot>> {
        let mut seen: HashSet<i64> = notes.iter().map(|note| note.placed.id).collect();
        let mut found: Vec<Spot> = Vec::new();
        // Each with whether its subject was walked from above it.
        let mut next: Vec<(Spot, bool)> = notes.iter().map(|note| (note.clone(), false)).collect();
        while let Some((note, is_walked)) = next.pop() {
            let mut lower: Vec<(Spot, bool)> = Vec::new();
            if let (Some(subject), false) = (&note.subject, is_walked) {
                let all = place::live_or_replaced(self.conn, note.core, &note.project, subject)?;
                let all = self.places.under(note.placed.at(), &all)?;
                lower.extend(all.into_iter().map(|placed| (note.with(placed), true)));
            }
            for id in view::replaced_in_its_core(self.conn, note.placed.id)? {
                lower.push((self.spot(id)?, false));
            }
            for (note, is_walked) in lower {
                if seen.insert(note.placed.id) {
                    found.push(note.clone());
                    next.push((note, is_walked));
                }
            }
        }
        Ok(found)
    }

    /// The entry that says that `upper` replaces `lower`, and since when it does.
    fn said(&mut self, upper: i64, lower: i64) -> Result<(Option<i64>, Option<u64>)> {
        let sql = "SELECT entry, declared_at FROM note_refs WHERE note_id = ?1 AND ref_id = ?2";
        let (said, declared): (Option<i64>, Option<String>) = self
            .conn
            .prepare_cached(sql)?
            .query_row([upper, lower], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let note = self.spot(upper)?.placed;
        let at = match said {
            Some(n) if note.entry != said => Some(self.in_force(n)?),
            Some(_) => self.holds_since(&note)?,
            None => declared.as_deref().and_then(stamp::parse_iso_micros),
        };
        Ok((said, at))
    }

    fn spot(&self, id: i64) -> Result<Spot> {
        let sql = format!(
            "SELECT {PLACED}, i.subject, COALESCE(o.core, 1), COALESCE(i.project, '')
               FROM insights i LEFT JOIN note_origin o ON o.note_id = i.id WHERE i.id = ?1"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        Ok(stmt.query_row([id], |r| {
            Ok(Spot {
                placed: placed(r)?,
                subject: r.get(4)?,
                core: r.get(5)?,
                project: r.get(6)?,
            })
        })?)
    }

    /// Since when a note is part of its core ([`Decision::at`]).
    fn holds_since(&mut self, note: &Placed) -> Result<Option<u64>> {
        match note.entry {
            Some(n) => self.in_force(n).map(Some),
            None => saved_here(self.conn, note.id),
        }
    }

    /// Since when entry `n` is in force, by its own word and never before anything it
    /// was written over. Every date is the claim of whoever signed it, and what it
    /// links to was there before it. A date that is still to come is of a clock that
    /// is wrong, and says nothing about what was written over it.
    ///
    /// A note from before the record was in force from the day it was saved, and one
    /// that was put in a core or signed late only from then on: before that, nobody
    /// else could know of it.
    fn in_force(&mut self, n: i64) -> Result<u64> {
        let mut next = vec![n];
        while let Some(&n) = next.last() {
            if self.since.contains_key(&n) {
                next.pop();
                continue;
            }
            let header = header_of(self.conn, n)?;
            let mut at = header.created_at;
            if header.known() == Some(Kind::Note) {
                let rest = self.rest(n)?;
                if let (Some(Late::Migration), Some(saved_at)) = (rest.entered, rest.saved_at) {
                    at = saved_at;
                }
            }
            let (over, _) = header.split();
            let mut is_whole = true;
            for id in over {
                let Some(under) = number(self.conn, &id)? else {
                    continue;
                };
                match self.since.get(&under) {
                    Some(since) if *since > self.now => {}
                    Some(since) => at = at.max(*since),
                    None => {
                        is_whole = false;
                        next.push(under);
                    }
                }
            }
            if is_whole {
                self.since.insert(n, at);
                next.pop();
            }
        }
        Ok(self.since[&n])
    }

    fn read_all(&mut self, notes: &[Spot]) -> Result<Vec<Decision>> {
        let read = notes.iter().map(|note| self.read(&note.placed));
        let mut found = read.collect::<Result<Vec<_>>>()?;
        found.sort_by_key(Decision::newest_first);
        Ok(found)
    }

    /// Everything about one note: what was signed, or for one that is not signed what
    /// the ledger has.
    fn read(&mut self, note: &Placed) -> Result<Decision> {
        let (conn, id) = (self.conn, note.id);
        let Some(n) = note.entry else {
            let mut found = conn
                .prepare_cached("SELECT subject, headline, content FROM insights WHERE id = ?1")?
                .query_row([id], |r| {
                    Ok(Decision {
                        note: id,
                        subject: r.get(0)?,
                        headline: r.get(1)?,
                        story: r.get(2)?,
                        ..Decision::default()
                    })
                })
                .optional()?
                .with_context(|| format!("there is no note #{id}"))?;
            found.names_here(conn, id)?;
            found.saved_at = saved_here(conn, id)?;
            found.at = found.saved_at;
            return Ok(found);
        };
        let header = header_of(conn, n)?;
        let payload = payload_of(conn, n)?.with_context(|| format!("#{id} has no words"))?;
        let words = json::decode(&payload)?;
        let Payload::Note(note) = Payload::read(Kind::Note, &words, header.parents.len())? else {
            return Err(anyhow!("#{id} is not a note"));
        };
        let mut found = Decision {
            note: id,
            entry: Some(id_of(conn, n)?),
            subject: note.subject,
            headline: note.headline,
            story: note.story,
            writer: writer(conn, Some(n))?,
            written_by: note.written_by,
            saved_at: note.saved_at.or(Some(header.created_at)),
            at: Some(self.in_force(n)?),
            entered: note.entered,
            ..Decision::default()
        };
        for file in note.files {
            found.names(Some(file.path), file.commit, file.sha256.is_some());
        }
        Ok(found)
    }
}

fn saved_here(conn: &Connection, id: i64) -> Result<Option<u64>> {
    let saved: Option<String> = conn
        .prepare_cached("SELECT created_at FROM insights WHERE id = ?1")?
        .query_row([id], |r| r.get(0))?;
    Ok(saved.as_deref().and_then(stamp::parse_iso_micros))
}

fn writer(conn: &Connection, entry: Option<i64>) -> Result<Option<String>> {
    let label = |n| super::who::label_of(conn, n);
    Ok(entry.map(label).transpose()?.flatten())
}

impl Decision {
    /// An order that is the same in every ledger that holds the same entries.
    pub(crate) fn newest_first(&self) -> impl Ord {
        let date = self.saved_at.or(self.at);
        Reverse((date, self.entry, self.note))
    }

    /// Adds the files of a note that is not signed, but for those that are in another
    /// repository.
    fn names_here(&mut self, conn: &Connection, id: i64) -> Result<()> {
        for file in crate::files::of_note(conn, id)? {
            if !file.is_elsewhere() {
                self.names(file.rel, file.commit_at, file.sha256.is_some());
            }
        }
        Ok(())
    }

    fn names(&mut self, path: Option<String>, commit: Option<String>, existed: bool) {
        let Some(path) = path else { return };
        if !self.files.iter().any(|file| file.path == path) {
            self.files.push(NamedFile {
                path,
                commit,
                existed,
                now: None,
            });
        }
    }
}
