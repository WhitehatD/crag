//! The decisions about files: what `crag check` asks the record.
//!
//! A decision here is a note that is current by the record of its core and names
//! a file. Nothing is read from its words. Of a signed one everything is taken
//! from what was signed, so a ledger and a file exported from it give the same
//! answer, but for the numbers of the notes: each ledger counts its own.
//!
//! One that somebody asked to be asked first about comes with who that is
//! ([`super::asks`]). What to make of it is for [`crate::check`].
//!
//! A note that names no file, on a subject whose earlier note did, is about the same
//! files. Whoever adds a detail to a decision does not take it off its file.
//!
//! [`topics`] is the same for somebody who reads them all: each decision with what
//! stood before it.

use super::asks::{covers, in_order, Asked, Asker, Cover, People};
use super::place::{self, placed, At, Placed, Places, PLACED};
use super::{header_of, id_of, one_moment, payload_of, rest_of, view};
use crate::store::stamp;
use anyhow::{anyhow, Context, Result};
use crag_record::{json, FileSeen, Id, Kind, Late, Note, Payload};
use rusqlite::{params, Connection, OptionalExtension};
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};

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
    /// Why it was signed some time after it was saved.
    pub entered: Option<Late>,
    /// The other answers of its subject, when nobody has said which holds.
    pub open_with: Vec<(i64, Option<Id>)>,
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
    /// Every name it can have had since, for one somebody asked to be asked about. Which
    /// of them it has can be hidden by moving it away and back.
    pub since: Vec<String>,
}

/// Something that was decided, as it stands now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Topic {
    /// The note that is current. Several while nobody has said which of them holds.
    pub answers: Vec<Decision>,
    /// The notes they stand over, all the way down, the newest first.
    pub earlier: Vec<Decision>,
    /// Who asked to be asked first about it, the first to ask first.
    pub askers: Vec<Asker>,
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
    /// The notes that are current and that nobody asked to be asked first about, the
    /// newest first.
    pub notes: Vec<Decision>,
    /// What somebody asked to be asked first about, the last to ask first. Also what
    /// they took back, and the notes somebody else than they deleted.
    pub asks: Vec<Asked>,
    /// What the seats are called that have not ended.
    pub members: BTreeSet<String>,
}

/// The current notes of one project of core `core` that name a file `meets` says yes
/// to, and the marks that hold over one, also over a note that somebody deleted. An absent
/// project is the same as an empty one.
pub fn decisions(
    conn: &Connection,
    core: i64,
    project: Option<&str>,
    meets: &dyn Fn(&str) -> bool,
) -> Result<Decisions> {
    let _one_moment = one_moment(conn)?;
    let mut subjects = Subjects::new(conn)?;
    let mut found = Decisions {
        members: members(conn, core)?,
        ..Decisions::default()
    };
    let mut marked: HashSet<i64> = HashSet::new();
    for cover in covers(&mut subjects, core)? {
        let is_here = cover.project == project.unwrap_or_default();
        if !is_here || !cover.files.iter().any(|file| meets(&file.path)) {
            continue;
        }
        let asked = cover.read(&mut subjects)?;
        if cover.holds() {
            marked.extend(asked.current.iter().map(|decision| decision.note));
        }
        found.asks.push(asked);
    }
    let mut heirs: HashSet<i64> = HashSet::new();
    for note in about_files(conn, core, project, meets)? {
        // One that is only about a file in another repository is not about any here.
        if subjects.others(&note)?.is_some() && !subjects.files_of(&note)?.is_empty() {
            found.notes.push(subjects.current(&note)?);
            continue;
        }
        for (heir, files) in subjects.heirs(&note)? {
            let is_met = files.iter().any(|file| meets(&file.path));
            if is_met && heirs.insert(heir.placed.id) {
                let mut decision = subjects.current(&heir)?;
                (decision.files, decision.are_files_earlier) = (files, true);
                found.notes.push(decision);
            }
        }
    }
    found.notes.retain(|note| !marked.contains(&note.note));
    found.notes.sort_by_key(Decision::newest_first);
    found
        .asks
        .sort_by_key(|asked| Reverse((asked.at, asked.marked.entry, asked.by.clone())));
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
    let mut covers = covers(&mut subjects, core)?;
    covers.retain(|cover| cover.holds() && !cover.is_deleted());
    let mut people = People::default();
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
        let is_about = |cover: &&Cover| read.iter().any(|answer| cover.is_about(answer.note));
        let askers = covers.iter().filter(is_about);
        let askers = askers.map(|cover| cover.asker(conn, &mut people));
        let mut askers = askers.collect::<Result<_>>()?;
        in_order(&mut askers);
        found.all.push(Topic {
            earlier: subjects.read_all(&earlier)?,
            answers: read,
            askers,
        });
    }
    found
        .all
        .sort_by_key(|topic| topic.answers[0].newest_first());
    Ok(found)
}

/// The files the notes of a project name, current or not, and those somebody asked to be
/// asked about whose note is deleted. A file comes once for each commit a note about it was
/// saved at.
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
            ..NamedFile::default()
        })
    })?;
    let mut files: Vec<NamedFile> = files.collect::<rusqlite::Result<_>>()?;
    let _one_moment = one_moment(conn)?;
    for cover in covers(&mut Subjects::new(conn)?, core)? {
        if cover.is_deleted() && cover.project == project.unwrap_or_default() {
            files.extend(cover.files);
        }
    }
    Ok(files)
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
pub(super) struct Spot {
    placed: Placed,
    core: i64,
    pub project: String,
    subject: Option<String>,
}

impl Spot {
    pub fn id(&self) -> i64 {
        self.placed.id
    }

    /// Another note on the same subject.
    pub fn with(&self, placed: Placed) -> Spot {
        Spot {
            placed,
            ..self.clone()
        }
    }

    fn on(&self) -> Option<Subject> {
        let subject = self.subject.clone()?;
        Some((self.core, self.project.clone(), subject))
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

/// What was worked out about the subjects of notes.
pub(super) struct Subjects<'c> {
    pub conn: &'c Connection,
    places: Places<'c>,
    heads: HashMap<Subject, Vec<Placed>>,
    /// The current notes of each subject that name no file, with those they have from
    /// the notes under them.
    heirs: HashMap<Subject, Vec<(Spot, Vec<NamedFile>)>>,
    /// The notes only this machine treats as replaced. Their core says they stand.
    only_here: HashSet<i64>,
}

/// A core, a project and a subject.
type Subject = (i64, String, String);

impl<'c> Subjects<'c> {
    pub fn new(conn: &'c Connection) -> Result<Subjects<'c>> {
        Ok(Subjects {
            conn,
            places: Places::new(conn),
            heads: HashMap::new(),
            heirs: HashMap::new(),
            only_here: view::only_here(conn)?,
        })
    }

    /// One note that is current, beside the other answers of its subject.
    pub fn current(&mut self, note: &Spot) -> Result<Decision> {
        let mut decision = self.read(note)?;
        for other in self.others(note)?.unwrap_or_default() {
            let entry = other.entry.map(|n| id_of(self.conn, n)).transpose()?;
            decision.open_with.push((other.id, entry));
        }
        decision
            .open_with
            .sort_by_key(|(note, entry)| (*entry, *note));
        Ok(decision)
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
        let Some(on) = note.on() else {
            return Ok(Vec::new());
        };
        if let Some(heirs) = self.heirs.get(&on) {
            return Ok(heirs.clone());
        }
        let mut found = Vec::new();
        for head in self.heads(&on)? {
            let head = note.with(head);
            if self.files_of(&head)?.is_empty() {
                let files = self.files_under(&head)?;
                if !files.is_empty() {
                    found.push((head, files));
                }
            }
        }
        self.heirs.insert(on, found.clone());
        Ok(found)
    }

    /// The nearest notes under `note` on its subject that name a file.
    fn naming_under(&mut self, note: &Spot) -> Result<Vec<Spot>> {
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
        let nearest = self.places.heads(&naming)?.into_iter();
        Ok(nearest.map(|placed| note.with(placed)).collect())
    }

    /// The files of the nearest notes under `note` on its subject that name any.
    pub fn files_under(&mut self, note: &Spot) -> Result<Vec<NamedFile>> {
        let mut files: Vec<NamedFile> = Vec::new();
        for nearest in self.naming_under(note)? {
            for file in self.files_of(&nearest)? {
                if !files.iter().any(|known| known.path == file.path) {
                    files.push(file);
                }
            }
        }
        Ok(files)
    }

    /// What was signed of the files a signed note is about: its own, or those of the
    /// notes under it.
    pub fn signed_files(&mut self, note: &Spot) -> Result<Vec<FileSeen>> {
        let mut all = vec![note.clone()];
        if self.files_of(note)?.is_empty() {
            all = self.naming_under(note)?;
        }
        let mut files: Vec<FileSeen> = Vec::new();
        for note in all {
            let Some(n) = note.placed.entry else { continue };
            for file in self.rest(n)?.files {
                if files.iter().all(|known| known.path != file.path) {
                    files.push(file);
                }
            }
        }
        Ok(files)
    }

    /// Whether the note of entry `upper` stands over that of entry `lower`, also when one
    /// of them has no words any more.
    pub fn is_over(&mut self, upper: i64, lower: i64) -> Result<bool> {
        self.places.stands_over(At::Entry(upper), At::Entry(lower))
    }

    /// The files a note names. Of a signed one that is what was signed: the ledger it
    /// was saved in also knows of files in other repositories.
    pub fn files_of(&self, note: &Spot) -> Result<Vec<NamedFile>> {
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

    /// The other answers of the note's subject, when the note is one itself by the
    /// record of its core. `None` for a note that is not current.
    pub fn others(&mut self, note: &Spot) -> Result<Option<Vec<Placed>>> {
        let id = note.placed.id;
        let Some(on) = note.on() else {
            let stands = self.only_here.contains(&id) || view::is_live(self.conn, id)?;
            return Ok(stands.then(Vec::new));
        };
        let mut heads = self.heads(&on)?;
        let all = heads.len();
        heads.retain(|head| head.id != id);
        Ok((heads.len() < all).then_some(heads))
    }

    fn heads(&mut self, on: &Subject) -> Result<Vec<Placed>> {
        if let Some(heads) = self.heads.get(on) {
            return Ok(heads.clone());
        }
        let (core, project, subject) = on;
        let live = self.places.live_in_core(*core, Some(project), subject)?;
        let heads = self.places.heads(&live)?;
        self.heads.insert(on.clone(), heads.clone());
        Ok(heads)
    }

    /// What stands over a note, all the way up: the later notes of its subject, and
    /// what was said to replace it or one of those.
    pub fn standing_over(&mut self, note: &Spot) -> Result<Vec<Spot>> {
        let mut seen = HashSet::from([note.placed.id]);
        let mut found: Vec<Spot> = Vec::new();
        let mut next = vec![note.clone()];
        // The notes of a subject that were compared with one below them.
        let mut walked: HashSet<i64> = HashSet::new();
        while let Some(note) = next.pop() {
            let mut upper: Vec<Spot> = Vec::new();
            if let (Some(subject), true) = (&note.subject, walked.insert(note.placed.id)) {
                let all = place::live_or_replaced(self.conn, note.core, &note.project, subject)?;
                for placed in all.into_iter().filter(|upper| upper.id != note.placed.id) {
                    if self.places.stands_over(placed.at(), note.placed.at())? {
                        // Whatever stands over that one stands over this one too.
                        walked.insert(placed.id);
                        upper.push(note.with(placed));
                    }
                }
            }
            for id in view::replacing_in_its_core(self.conn, note.placed.id)? {
                upper.push(self.spot(id)?);
            }
            for note in upper {
                if seen.insert(note.placed.id) {
                    found.push(note.clone());
                    next.push(note);
                }
            }
        }
        Ok(found)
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

    pub fn spot(&self, id: i64) -> Result<Spot> {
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

    fn read_all(&self, notes: &[Spot]) -> Result<Vec<Decision>> {
        let read = notes.iter().map(|note| self.read(note));
        let mut found = read.collect::<Result<Vec<_>>>()?;
        found.sort_by_key(Decision::newest_first);
        Ok(found)
    }

    /// Everything about one note: what was signed, or for one that is not signed what
    /// the ledger has.
    pub fn read(&self, note: &Spot) -> Result<Decision> {
        let (conn, id) = (self.conn, note.placed.id);
        let Some(n) = note.placed.entry else {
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

pub(super) fn writer(conn: &Connection, entry: Option<i64>) -> Result<Option<String>> {
    let label = |n| super::who::label_of(conn, n);
    Ok(entry.map(label).transpose()?.flatten())
}

impl Decision {
    /// An order that is the same in every ledger that holds the same entries.
    pub(crate) fn newest_first(&self) -> impl Ord {
        Reverse((self.saved_at, self.entry, self.note))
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
                ..NamedFile::default()
            });
        }
    }
}
