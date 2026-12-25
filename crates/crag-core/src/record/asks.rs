//! Who asked to be asked first, and about what.
//!
//! A person marks a note, and until they take that back whoever is about to change
//! what it is about has to ask them. A mark is an entry of its own over the note
//! ([`crag_record::Kind::Ask`]), signed by the ledger of whoever asked. Of the
//! entries one person has about one note the one with the highest place holds. A
//! person is what the core calls the seat, so two machines under one name are one.
//!
//! A mark holds over the note and over every later note that stands over it: whoever
//! says something newer on a subject does not take somebody else's mark off it. It is
//! about the files of all of them. Whoever deletes the note does not end it either: the
//! mark has the files of its own, and stays about those.
//!
//! [`ask`] is the way in. Whether a person said so is for the caller to know. What
//! still has to wait for that, or for the session it was said in, is in
//! `asks_waiting`, a table of this ledger that no other one sees.

use super::accept::{judge_again, words};
use super::decisions::{writer, Decision, NamedFile, Spot, Subjects};
use super::enter::{enter, Scope, SESSION_WAIT};
use super::who::{called, Called};
use super::write::{attempt, is_failure, Next, Writer};
use super::{header_of, id_of, number, one_moment, within, Install};
use crate::observe::Words;
use crate::store::stamp;
use anyhow::{ensure, Context, Result};
use crag_record::{Asks, FileSeen, Header, Id, Link, Payload, Place};
use rusqlite::{params, Connection, OptionalExtension, ToSql};
use std::cmp::Reverse;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

/// How long a mark waits for the person to say yes to it.
pub const YES_WAIT: Duration = Duration::from_secs(7 * 24 * 3600);

/// Somebody who asked to be asked first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asker {
    /// What the core calls them ([`Decision::writer`]). Empty for a mark this ledger
    /// has not signed yet.
    pub name: String,
    /// The person behind that, as somebody is told who has to ask them ([`called`]).
    /// `None` when nobody says a name, and for a mark of this ledger.
    pub person: Option<String>,
    /// Whether it is this ledger's own.
    pub own: bool,
    /// When, in microseconds since the epoch.
    pub at: u64,
}

impl Asker {
    /// Who that is.
    pub fn shown(&self) -> &str {
        self.person.as_deref().unwrap_or(&self.name)
    }
}

/// The people of every core that was looked into, by the label of their seat.
#[derive(Default)]
pub(super) struct People(HashMap<i64, HashMap<String, Called>>);

impl People {
    fn of(&mut self, conn: &Connection, core: i64) -> Result<&HashMap<String, Called>> {
        Ok(match self.0.entry(core) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => new.insert(called(conn, core)?),
        })
    }
}

/// Something somebody asked to be asked first about.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Asked {
    /// What the owner of the core calls the seat it was signed from.
    pub by: String,
    pub at: u64,
    /// When they took it back, for one that does not hold any more.
    pub taken_back: Option<u64>,
    /// The note they marked. Of one that was deleted, only which it was.
    pub marked: Decision,
    /// What holds now where that note stood: itself, or what was said over it since.
    /// Every answer, while nobody has said which holds.
    pub current: Vec<Decision>,
    /// The files of all of them.
    pub files: Vec<NamedFile>,
    /// Who erased the note's words, when that was somebody else, and when. The files are
    /// then those it had when it was marked.
    pub deleted_by: Option<(String, u64)>,
}

/// What one person said last about one note.
#[derive(Debug, Clone)]
struct Mark {
    core: i64,
    by: String,
    own: bool,
    at: u64,
    holds: bool,
    /// The entry of the note. `None` while that is not signed.
    note_entry: Option<i64>,
    /// The note, when it has a row here.
    note: Option<i64>,
    /// The ask, which another one that corrects it links to. `None` while it is not
    /// signed.
    said: Option<Id>,
    how: String,
    /// The project of the note and its files, as they were signed with the mark.
    project: String,
    files: Vec<NamedFile>,
}

/// A mark with the notes and the files it holds over.
pub(super) struct Cover {
    mark: Mark,
    pub project: String,
    /// The marked note. `None` once its words are gone.
    marked: Option<Spot>,
    /// The notes that stand over it.
    over: HashSet<i64>,
    /// The notes that hold where it stood.
    current: Vec<Spot>,
    pub files: Vec<NamedFile>,
    deleted_by: Option<(String, u64)>,
}

/// What everyone said last about every note of core `core`, or of every core.
fn marks(conn: &Connection, core: Option<i64>) -> Result<Vec<Mark>> {
    // `tip` is only set for a key this ledger writes with.
    let mut stmt = conn.prepare_cached(
        "SELECT e.n, e.id, e.core, e.about, e.header, s.label, o.note_id,
                EXISTS (SELECT 1 FROM record_writers w JOIN record_entries tip ON tip.n = w.tip
                          JOIN record_seats own ON own.n = tip.seat
                         WHERE w.core = e.core AND own.label = s.label)
           FROM record_entries e
           JOIN record_seats s ON s.n = e.seat
           JOIN record_entries t ON t.n = e.about AND t.state = 0
           LEFT JOIN note_origin o ON o.entry = e.about
          WHERE e.kind = 7 AND e.state = 0 AND (?1 IS NULL OR e.core = ?1)
          ORDER BY e.height, e.id",
    )?;
    let mut rows = stmt.query([core])?;
    let mut last: BTreeMap<(i64, String), Mark> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let header = Header::from_bytes(&row.get::<_, Vec<u8>>(4)?)?;
        let (n, about, by): (i64, i64, String) = (row.get(0)?, row.get(3)?, row.get(5)?);
        let ask = match words(conn, n, &header)? {
            Some(Payload::Ask(ask)) => ask,
            // One whose words are gone still says that somebody asked.
            _ => crag_record::Ask {
                ask: Asks::First,
                project: None,
                files: Vec::new(),
                chain: Vec::new(),
                how: String::new(),
            },
        };
        let named = |file: FileSeen| NamedFile {
            path: file.path,
            commit: file.commit,
            existed: file.sha256.is_some(),
            ..NamedFile::default()
        };
        let mark = Mark {
            core: row.get(2)?,
            by: by.clone(),
            own: row.get(7)?,
            at: header.created_at,
            holds: ask.ask == Asks::First,
            note_entry: Some(about),
            note: row.get(6)?,
            said: Some(Id(row.get(1)?)),
            how: ask.how,
            project: ask.project.unwrap_or_default(),
            files: ask.files.into_iter().map(named).collect(),
        };
        last.insert((about, by), mark);
    }
    Ok(last.into_values().collect())
}

/// Of the asks in `asks_waiting`, those a person stands behind, in a query that is
/// given the moment [`SESSION_WAIT`] began as `?1`.
const SURE: &str = "a.how IS NOT NULL
    AND (a.how != 'said' OR a.session_id IS NOT NULL OR a.created_at < ?1)";

fn session_wait() -> String {
    stamp::utc_iso_seconds_ago(SESSION_WAIT.as_secs())
}

/// The marks of this ledger that hold here although nothing is signed of them yet.
fn marks_to_sign(conn: &Connection) -> Result<Vec<Mark>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT a.note_id, COALESCE(o.core, 1), o.entry, a.how, a.created_at
           FROM asks_waiting a JOIN insights i ON i.id = a.note_id
           LEFT JOIN note_origin o ON o.note_id = a.note_id
          WHERE a.first = 1 AND i.status IS NOT 'deleted' AND {SURE} ORDER BY a.note_id"
    ))?;
    let found = stmt.query_map([session_wait()], |r| {
        let at: String = r.get(4)?;
        Ok(Mark {
            core: r.get(1)?,
            by: String::new(),
            own: true,
            at: stamp::parse_iso_micros(&at).unwrap_or_default(),
            holds: true,
            note_entry: r.get(2)?,
            note: Some(r.get(0)?),
            said: None,
            how: r.get(3)?,
            project: String::new(),
            files: Vec::new(),
        })
    })?;
    Ok(found.collect::<rusqlite::Result<_>>()?)
}

/// Every mark of core `core` with what it holds over. One that was taken back is among
/// them. One whose writer deleted the note is not, and neither is one whose writer
/// marked a later note over that: what they said last says what they mean.
pub(super) fn covers(subjects: &mut Subjects, core: i64) -> Result<Vec<Cover>> {
    let mut found = Vec::new();
    for mark in marks(subjects.conn, Some(core))? {
        found.extend(cover(subjects, mark)?);
    }
    narrow(subjects, &mut found)?;
    Ok(found)
}

/// The marks that hold, in every core and with those that are not signed yet.
fn holding(subjects: &mut Subjects) -> Result<Vec<Cover>> {
    let mut all = marks(subjects.conn, None)?;
    all.retain(|mark| mark.holds);
    for mark in marks_to_sign(subjects.conn)? {
        let is_same = |known: &Mark| known.own && known.note == mark.note;
        if !all.iter().any(is_same) {
            all.push(mark);
        }
    }
    let mut found = Vec::new();
    for mark in all {
        found.extend(cover(subjects, mark)?);
    }
    Ok(found)
}

/// Those an agent here is told of.
fn told(subjects: &mut Subjects) -> Result<Vec<Cover>> {
    let mut found = holding(subjects)?;
    narrow(subjects, &mut found)?;
    Ok(found)
}

fn narrow(subjects: &mut Subjects, all: &mut Vec<Cover>) -> Result<()> {
    // Of a deleted note the ledger has no subject any more. What stood over it still says
    // so in the record.
    for at in 0..all.len() {
        let Some(gone) = all[at].mark.note_entry.filter(|_| all[at].is_deleted()) else {
            continue;
        };
        let is_own = |other: &&Cover| {
            let (was, is) = (&all[at].mark, &other.mark);
            !other.is_deleted() && was.core == is.core && was.by == is.by
        };
        let others = all.iter().filter(is_own);
        let others = others.filter_map(|other| other.mark.note.zip(other.mark.note_entry));
        for (note, entry) in others.collect::<Vec<_>>() {
            if subjects.is_over(entry, gone)? {
                all[at].over.insert(note);
            }
        }
    }
    let is_narrowed = |cover: &Cover, later: &Cover| {
        let (was, is) = (&cover.mark, &later.mark);
        // Whom the core calls the same. One that is not signed yet has no name there.
        let is_unsigned = was.by.is_empty() || is.by.is_empty();
        let is_same_person =
            was.core == is.core && (was.by == is.by || is_unsigned && was.own && is.own);
        let stands_over =
            |upper: &Mark, lower: &Cover| upper.note.is_some_and(|note| lower.over.contains(&note));
        // Two that were said to replace each other stand over each other.
        is_same_person && is.holds && stands_over(is, cover) && !stands_over(was, later)
    };
    let keep: Vec<bool> = all
        .iter()
        .map(|cover| !cover.mark.holds || !all.iter().any(|later| is_narrowed(cover, later)))
        .collect();
    let mut keep = keep.into_iter();
    all.retain(|_| keep.next().unwrap_or(true));
    Ok(())
}

/// What a mark holds over. `None` when nothing is left of what it was about.
fn cover(subjects: &mut Subjects, mark: Mark) -> Result<Option<Cover>> {
    let conn = subjects.conn;
    let mut cover = Cover {
        mark,
        project: String::new(),
        marked: None,
        over: HashSet::new(),
        current: Vec::new(),
        files: Vec::new(),
        deleted_by: None,
    };
    if let Some(n) = cover.mark.note_entry {
        let has_words = "SELECT 1 FROM record_entries WHERE n = ?1 AND payload IS NOT NULL";
        if cover.mark.note.is_none() || !conn.prepare_cached(has_words)?.exists([n])? {
            cover.deleted_by = deleted_by(conn, n, &cover.mark)?;
            cover.project.clone_from(&cover.mark.project);
            cover.files.clone_from(&cover.mark.files);
            return Ok(cover.deleted_by.is_some().then_some(cover));
        }
    }
    let Some(note) = cover.mark.note else {
        return Ok(None);
    };
    let marked = subjects.spot(note)?;
    cover.project.clone_from(&marked.project);
    let mut all = vec![marked.clone()];
    all.extend(subjects.standing_over(&marked)?);
    cover.over = all.iter().skip(1).map(Spot::id).collect();
    for spot in &all {
        let Some(others) = subjects.others(spot)? else {
            continue;
        };
        // Until somebody says which answer holds, it is about all of them.
        let others = others.into_iter().map(|other| spot.with(other));
        for spot in [spot.clone()].into_iter().chain(others) {
            if cover.current.iter().all(|known| known.id() != spot.id()) {
                cover.current.push(spot);
            }
        }
    }
    for spot in all.iter().chain(&cover.current) {
        for file in subjects.files_of(spot)? {
            if cover.files.iter().all(|known| known.path != file.path) {
                cover.files.push(file);
            }
        }
    }
    if cover.files.is_empty() {
        cover.files = subjects.files_under(&marked)?;
    }
    cover.marked = Some(marked);
    Ok(Some(cover))
}

/// Who deleted the note of entry `n`. `None` when that was whoever marked it, which
/// ends the mark, and when nobody signed that anybody did.
fn deleted_by(conn: &Connection, n: i64, mark: &Mark) -> Result<Option<(String, u64)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT n FROM record_entries WHERE about = ?1 AND kind = 5 AND state = 0
          ORDER BY height, id",
    )?;
    let deletions = stmt.query_map([n], |r| r.get::<_, i64>(0))?;
    let mut first = None;
    for deletion in deletions {
        let deletion = deletion?;
        let by = writer(conn, Some(deletion))?.unwrap_or_default();
        if by == mark.by {
            return Ok(None);
        }
        if first.is_none() {
            first = Some((by, header_of(conn, deletion)?.created_at));
        }
    }
    Ok(first)
}

impl Cover {
    pub fn holds(&self) -> bool {
        self.mark.holds
    }

    pub fn is_deleted(&self) -> bool {
        self.marked.is_none()
    }

    pub fn asker(&self, conn: &Connection, people: &mut People) -> Result<Asker> {
        let Mark { core, own, at, .. } = self.mark;
        let name = self.mark.by.clone();
        let called = match own {
            true => None,
            false => people.of(conn, core)?.get(&name),
        };
        Ok(Asker {
            person: called.map(|called| called.in_full(&name)),
            name,
            own,
            at,
        })
    }

    /// Whether this note is one of those the mark holds over.
    pub fn is_about(&self, note: i64) -> bool {
        self.mark.note == Some(note)
            || self.over.contains(&note)
            || self.current.iter().any(|spot| spot.id() == note)
    }

    /// Everything about it.
    pub fn read(&self, subjects: &mut Subjects) -> Result<Asked> {
        let mark = &self.mark;
        let marked = match &self.marked {
            Some(marked) => subjects.read(marked)?,
            None => Decision {
                note: mark.note.unwrap_or_default(),
                entry: mark
                    .note_entry
                    .map(|n| id_of(subjects.conn, n))
                    .transpose()?,
                writer: writer(subjects.conn, mark.note_entry)?,
                saved_at: mark
                    .note_entry
                    .map(|n| header_of(subjects.conn, n))
                    .transpose()?
                    .map(|header| header.created_at),
                ..Decision::default()
            },
        };
        let mut current = Vec::new();
        for spot in &self.current {
            let mut decision = subjects.current(spot)?;
            if decision.files.is_empty() {
                decision.files.clone_from(&self.files);
                decision.are_files_earlier = true;
            }
            current.push(decision);
        }
        current.sort_by_key(Decision::newest_first);
        Ok(Asked {
            by: mark.by.clone(),
            at: mark.at,
            taken_back: (!mark.holds).then_some(mark.at),
            marked,
            current,
            files: self.files.clone(),
            deleted_by: self.deleted_by.clone(),
        })
    }
}

// --- What an agent is told

/// Who asked to be asked before something is changed about each of these notes, the
/// first to ask first. A note nobody asked about is not in it.
pub fn asked_first(conn: &Connection, notes: &[i64]) -> Result<HashMap<i64, Vec<Asker>>> {
    let mut found: HashMap<i64, Vec<Asker>> = HashMap::new();
    if notes.is_empty() || !has_asks(conn)? {
        return Ok(found);
    }
    let _one_moment = one_moment(conn)?;
    let mut people = People::default();
    for cover in told(&mut Subjects::new(conn)?)? {
        for note in notes.iter().filter(|note| cover.is_about(**note)) {
            let asker = cover.asker(conn, &mut people)?;
            found.entry(*note).or_default().push(asker);
        }
    }
    found.values_mut().for_each(in_order);
    Ok(found)
}

/// A mark on a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskedAbout {
    pub asker: Asker,
    /// The note that was marked. It tells one mark from another.
    pub marked: i64,
    /// The notes that hold there now.
    pub current: Vec<i64>,
}

/// The marks on a file of project `project` in core `core`, given by its path from the
/// top of the repository, the newest first. A teammate's note does not say where its
/// repository is on this machine, so nothing else finds it by a file.
pub fn asked_about(
    conn: &Connection,
    core: i64,
    project: Option<&str>,
    path: &str,
) -> Result<Vec<AskedAbout>> {
    if !has_asks(conn)? {
        return Ok(Vec::new());
    }
    let _one_moment = one_moment(conn)?;
    let mut found = Vec::new();
    let mut people = People::default();
    for cover in told(&mut Subjects::new(conn)?)? {
        let is_here = cover.mark.core == core && cover.project == project.unwrap_or_default();
        let (Some(marked), true) = (cover.mark.note, is_here) else {
            continue;
        };
        if cover.files.iter().any(|file| file.path == path) {
            let mut current: Vec<i64> = cover.current.iter().map(Spot::id).collect();
            if current.is_empty() {
                current.push(marked);
            }
            found.push(AskedAbout {
                asker: cover.asker(conn, &mut people)?,
                marked,
                current,
            });
        }
    }
    found.sort_by_key(|asked| Reverse((asked.asker.at, asked.marked)));
    Ok(found)
}

/// Whether anybody ever asked about anything here.
pub fn has_asks(conn: &Connection) -> Result<bool> {
    Ok(conn
        .prepare_cached(
            "SELECT 1 FROM record_entries WHERE kind = 7 UNION ALL SELECT 1 FROM asks_waiting",
        )?
        .exists([])?)
}

/// Each person once, the first to ask first.
pub(super) fn in_order(askers: &mut Vec<Asker>) {
    askers.sort_by(|a, b| (a.at, &a.name).cmp(&(b.at, &b.name)));
    let mut seen = HashSet::new();
    askers.retain(|asker| seen.insert((!asker.own).then(|| asker.shown().to_string())));
}

// --- Asking, and taking it back

/// A mark to set on a note, or to take off it.
#[derive(Debug, Clone, Copy)]
pub struct NewAsk<'a> {
    pub note: i64,
    /// `false` takes it back.
    pub first: bool,
    /// How the person did it: `said` or `typed`. `None` while nobody knows that they
    /// did, or they still have to say yes.
    pub how: Option<&'a str>,
    pub harness: Option<&'a str>,
    /// The session it was said in. While that is not known, a hook is about to say it.
    pub session: Option<&'a str>,
    /// The words it was said in, which are then not good for another note.
    pub words: Option<&'a Words>,
}

/// What came of [`ask`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskDone {
    /// It holds, once the session is known that a hook is about to say.
    Marked {
        /// Whether what it is about names a file.
        has_files: bool,
        /// Whether anyone else can have the note.
        is_shared: bool,
    },
    /// This ledger asks no more, and these people still do.
    TakenBack(Vec<String>),
    /// Only these can take it back.
    Theirs(Vec<String>),
    /// Nobody asked to be asked first about it.
    Nobody,
    /// It waits here until the person says yes.
    Waits,
    /// It is not in the record yet, because of this.
    Unsigned(String),
}

/// Sets a mark on a note, or takes back every one of this ledger that holds over it.
/// Whether a person said so is not asked here.
pub fn ask(conn: &Connection, install: &Install, new: &NewAsk) -> Result<AskDone> {
    within(conn, |conn| {
        let id = new.note;
        let is_there = "SELECT 1 FROM insights WHERE id = ?1 AND origin = 'ledger'
                           AND (?2 = 0 OR status IS NOT 'deleted')";
        let is_there = conn
            .prepare_cached(is_there)?
            .exists(params![id, new.first])?;
        ensure!(is_there, "there is no note #{id}");
        let mut theirs = Vec::new();
        if !new.first {
            let mut people = People::default();
            let mut askers = Vec::new();
            for cover in holding_over(conn, id)? {
                askers.push(cover.asker(conn, &mut people)?);
            }
            let (own, mut others): (Vec<_>, Vec<_>) =
                askers.into_iter().partition(|asker| asker.own);
            in_order(&mut others);
            theirs.extend(others.iter().map(|asker| asker.shown().to_string()));
            if own.is_empty() {
                return Ok(match theirs.is_empty() {
                    true => AskDone::Nobody,
                    false => AskDone::Theirs(theirs),
                });
            }
        }
        // What nobody said yes to never takes the place of what somebody did.
        conn.execute(
            "INSERT INTO asks_waiting (note_id, first, how, harness, session_id, created_at,
                                       message, starts, ends)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (note_id) DO UPDATE
                SET first = excluded.first, how = excluded.how, harness = excluded.harness,
                    session_id = excluded.session_id, created_at = excluded.created_at,
                    message = excluded.message, starts = excluded.starts, ends = excluded.ends
              WHERE excluded.how IS NOT NULL OR how IS NULL",
            params![
                id,
                new.first,
                new.how,
                new.harness,
                new.session,
                stamp::utcnow_iso(),
                new.words.map(|words| words.message),
                new.words.map(|words| words.at.start),
                new.words.map(|words| words.at.end),
            ],
        )?;
        let Some(how) = new.how else {
            return Ok(AskDone::Waits);
        };
        served(conn, new.words, id, new.first)?;
        if how != "said" || new.session.is_some() {
            if let Some(why) = sign(conn, install, id)? {
                return Ok(AskDone::Unsigned(why));
            }
        }
        if !new.first {
            return Ok(AskDone::TakenBack(theirs));
        }
        let mut subjects = Subjects::new(conn)?;
        let mark = Mark {
            core: 1,
            by: String::new(),
            own: true,
            at: 0,
            holds: true,
            note_entry: None,
            note: Some(id),
            said: None,
            how: how.into(),
            project: String::new(),
            files: Vec::new(),
        };
        let cover = cover(&mut subjects, mark)?;
        let core = "SELECT COALESCE((SELECT core FROM note_origin WHERE note_id = ?1), 1)";
        let core: i64 = conn.prepare_cached(core)?.query_row([id], |r| r.get(0))?;
        Ok(AskDone::Marked {
            has_files: cover.is_some_and(|cover| !cover.files.is_empty()),
            is_shared: core != 1,
        })
    })
}

/// Keeps that these words were about this note, so that they are not good for another one
/// ([`crate::observe::asked_me_first`]).
fn served(conn: &Connection, words: Option<&Words>, note: i64, first: bool) -> Result<()> {
    if let Some(Words { message, at }) = words {
        conn.execute(
            "INSERT OR REPLACE INTO asks_said (message, note_id, first, starts, ends)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![message, note, first, at.start, at.end],
        )?;
    }
    Ok(())
}

/// Signs the ask that waits on a note, after the note itself. Returns why it could not
/// be.
fn sign(conn: &Connection, install: &Install, id: i64) -> Result<Option<String>> {
    match attempt(conn, || enter(conn, install, Scope::Note(id), 1)) {
        Err(e) if is_failure(&e) => return Err(e),
        Err(e) => return Ok(Some(format!("{e:#}"))),
        Ok(entered) if entered.why.is_some() => return Ok(entered.why),
        Ok(_) => {}
    }
    let left = "SELECT o.unsigned_why FROM asks_waiting a
                  LEFT JOIN note_origin o ON o.note_id = a.note_id WHERE a.note_id = ?1";
    let left: Option<Option<String>> = conn
        .prepare_cached(left)?
        .query_row([id], |r| r.get(0))
        .optional()?;
    let left =
        left.map(|why| why.unwrap_or("notes from before the record are signed first".into()));
    Ok(left)
}

/// The marks that hold over note `id`, also where the same person marked another note
/// over that since.
fn holding_over(conn: &Connection, id: i64) -> Result<Vec<Cover>> {
    let mut found = holding(&mut Subjects::new(conn)?)?;
    found.retain(|cover| cover.is_about(id));
    Ok(found)
}

/// The notes this ledger marked whose marks hold over note `id`. Somebody who saves
/// something newer does not end them, not even whoever set them.
pub fn own_marks_over(conn: &Connection, id: i64) -> Result<Vec<i64>> {
    if !has_asks(conn)? {
        return Ok(Vec::new());
    }
    // One they took back a moment ago is signed once its session is known.
    let ends = "SELECT note_id FROM asks_waiting WHERE first = 0 AND how IS NOT NULL";
    let mut ends = conn.prepare_cached(ends)?;
    let ends = ends.query_map([], |r| r.get(0))?;
    let ends: Vec<i64> = ends.collect::<rusqlite::Result<_>>()?;
    let own = holding_over(conn, id)?.into_iter();
    let own = own.filter(|cover| cover.mark.own && !ends.iter().any(|end| cover.is_about(*end)));
    Ok(own.filter_map(|cover| cover.mark.note).collect())
}

/// An ask in `asks_waiting`, for whoever says whether a person stands behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unheard {
    pub note: i64,
    pub first: bool,
    /// The tool it was said in.
    pub harness: Option<String>,
    /// The words it was taken from, while the message with them is there.
    pub said: Option<String>,
}

fn unheard_in(conn: &Connection, which: &str, given: &[&dyn ToSql]) -> Result<Vec<Unheard>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT note_id, first, harness, message, starts, ends FROM asks_waiting WHERE {which}
          ORDER BY created_at DESC, note_id DESC"
    ))?;
    let found = stmt.query_map(given, |r| {
        let (message, starts, ends): (Option<i64>, Option<usize>, Option<usize>) =
            (r.get(3)?, r.get(4)?, r.get(5)?);
        let words = message.zip(starts.zip(ends)).map(|(message, at)| Words {
            message,
            at: at.0..at.1,
        });
        let unheard = Unheard {
            note: r.get(0)?,
            first: r.get(1)?,
            harness: r.get(2)?,
            said: None,
        };
        Ok((unheard, words))
    })?;
    let found: Vec<_> = found.collect::<rusqlite::Result<_>>()?;
    let mut all = Vec::with_capacity(found.len());
    for (mut unheard, words) in found {
        if let Some(words) = words {
            unheard.said = crate::observe::words_at(conn, &words)?;
        }
        all.push(unheard);
    }
    Ok(all)
}

/// The ask on note `id` that waits for the session it was said in, if one does.
pub fn unheard(conn: &Connection, id: i64) -> Result<Option<Unheard>> {
    let which = "note_id = ?1 AND session_id IS NULL AND how IS NOT 'typed'";
    Ok(unheard_in(conn, which, &[&id])?.pop())
}

/// The asks made in this session of `harness` that nobody stands behind yet.
pub fn unclear(conn: &Connection, harness: &str, session: &str) -> Result<Vec<Unheard>> {
    let which = "how IS NULL AND harness = ?1 AND session_id = ?2";
    unheard_in(conn, which, &[&harness, &session])
}

/// What is known of an ask once its session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard<'a> {
    /// The person said it there, in these words.
    Said(Option<&'a Words>),
    /// The tool has not said who wrote these words, and the person can still say yes.
    Unclear(Option<&'a Words>),
    /// They did not. It is dropped, and nothing was ever signed of it.
    NotSaid,
}

/// Gives the ask on note `id` its session, and what the person said there. A message of
/// another session that was taken for it is free again.
pub fn heard(conn: &Connection, id: i64, session: &str, heard: Heard) -> Result<()> {
    let first = "SELECT first FROM asks_waiting WHERE note_id = ?1";
    let first: Option<bool> = conn.query_row(first, [id], |r| r.get(0)).optional()?;
    let Some(first) = first else { return Ok(()) };
    conn.execute(
        "DELETE FROM asks_said
          WHERE note_id = ?1
            AND message = (SELECT message FROM asks_waiting WHERE note_id = ?1)",
        [id],
    )?;
    let (how, words) = match heard {
        Heard::Said(words) => (Some("said"), words),
        Heard::Unclear(words) => (None, words),
        Heard::NotSaid => {
            conn.execute("DELETE FROM asks_waiting WHERE note_id = ?1", [id])?;
            return Ok(());
        }
    };
    conn.execute(
        "UPDATE asks_waiting
            SET session_id = ?2, how = ?3, message = ?4, starts = ?5, ends = ?6
          WHERE note_id = ?1",
        params![
            id,
            session,
            how,
            words.map(|words| words.message),
            words.map(|words| words.at.start),
            words.map(|words| words.at.end),
        ],
    )?;
    served(conn, words.filter(|_| how.is_some()), id, first)
}

/// Whether an ask still waits for its session.
pub(super) fn waits_for_a_session(conn: &Connection) -> Result<bool> {
    let sql = "SELECT 1 FROM asks_waiting
                WHERE how = 'said' AND session_id IS NULL AND created_at >= ?1";
    Ok(conn.prepare_cached(sql)?.exists([session_wait()])?)
}

/// An ask that waits for nothing but a signature.
pub(super) struct Ready {
    note: i64,
    pub core: i64,
    first: bool,
    how: String,
    chain: Vec<Link>,
}

/// The asks a person stands behind whose note is signed, on note `only` or on any.
pub(super) fn ready(conn: &Connection, only: Option<i64>) -> Result<Vec<Ready>> {
    let any = "SELECT 1 FROM asks_waiting";
    if !conn.prepare_cached(any)?.exists([])? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(&format!(
        "SELECT a.note_id, o.core, a.first, a.how, a.harness, a.session_id
           FROM asks_waiting a JOIN note_origin o ON o.note_id = a.note_id
           JOIN record_entries e ON e.n = o.entry
          WHERE {SURE} AND e.state NOT IN (1, 2) AND (?2 IS NULL OR a.note_id = ?2)
          ORDER BY a.created_at, a.note_id"
    ))?;
    let found = stmt.query_map(params![session_wait(), only], |r| {
        let link = |kind: &str, name: Option<String>| {
            Some(Link {
                kind: kind.into(),
                name: name?,
                vouched: None,
            })
        };
        let chain = [link("agent", r.get(4)?), link("session", r.get(5)?)];
        Ok(Ready {
            note: r.get(0)?,
            core: r.get(1)?,
            first: r.get(2)?,
            how: r.get(3)?,
            chain: chain.into_iter().flatten().collect(),
        })
    })?;
    Ok(found.collect::<rusqlite::Result<_>>()?)
}

/// Drops the asks nobody said yes to in [`YES_WAIT`].
pub(super) fn drop_old(conn: &Connection) -> Result<()> {
    conn.prepare_cached("DELETE FROM asks_waiting WHERE how IS NULL AND created_at < ?1")?
        .execute([stamp::utc_iso_seconds_ago(YES_WAIT.as_secs())])?;
    Ok(())
}

impl Ready {
    /// Signs it with the writer of its core, unless the record says so already.
    pub fn sign(&self, conn: &Connection, writer: &mut Writer) -> Result<()> {
        if self.first {
            let mut own = marks(conn, Some(self.core))?;
            own.retain(|mark| mark.own && mark.note == Some(self.note));
            if !own.iter().any(|mark| mark.holds) {
                let was = own.pop().and_then(|mark| mark.said);
                let entry = "SELECT entry FROM note_origin WHERE note_id = ?1";
                let entry: i64 = conn.query_row(entry, [self.note], |r| r.get(0))?;
                self.write(conn, writer, entry, was)?;
            }
        } else {
            for Cover { mark, .. } in holding_over(conn, self.note)? {
                let is_ours = mark.own && mark.core == self.core && mark.said.is_some();
                if let Some(entry) = mark.note_entry.filter(|_| is_ours) {
                    self.write(conn, writer, entry, mark.said)?;
                }
            }
        }
        conn.execute("DELETE FROM asks_waiting WHERE note_id = ?1", [self.note])?;
        Ok(())
    }

    /// Links to what it corrects, or it could be below it.
    fn write(
        &self,
        conn: &Connection,
        writer: &mut Writer,
        note: i64,
        was: Option<Id>,
    ) -> Result<()> {
        let (mut project, mut files) = (None, Vec::new());
        if self.first {
            let mut subjects = Subjects::new(conn)?;
            let spot = subjects.spot(self.note)?;
            files = subjects.signed_files(&spot)?;
            project = Some(spot.project).filter(|project| !project.is_empty());
        }
        let payload = Payload::Ask(crag_record::Ask {
            ask: if self.first {
                Asks::First
            } else {
                Asks::Nobody
            },
            project,
            files,
            chain: self.chain.clone(),
            how: self.how.clone(),
        });
        let next = Next {
            parents: [id_of(conn, note)?].into_iter().chain(was).collect(),
            ..Next::now(&payload)
        };
        writer.write(conn, next)?;
        Ok(())
    }
}

/// A mark of this ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnAsk {
    pub note: i64,
    pub at: u64,
    /// Whether anyone else can have the note, and a pull request can wait for it.
    pub is_shared: bool,
    /// Who deleted the note, when somebody else did.
    pub deleted_by: Option<String>,
    pub project: String,
    pub files: Vec<String>,
}

/// The marks this ledger has, and those that wait for its person.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnAsks {
    /// The marked notes, the newest first.
    pub marked: Vec<OwnAsk>,
    /// What agents asked for in tools that gave crag no message, the newest first.
    pub waiting: Vec<Unheard>,
}

pub fn own_asks(conn: &Connection) -> Result<OwnAsks> {
    let _one_moment = one_moment(conn)?;
    let mut own = OwnAsks::default();
    for cover in told(&mut Subjects::new(conn)?)? {
        if let (true, Some(note)) = (cover.mark.own, cover.mark.note) {
            own.marked.push(OwnAsk {
                note,
                at: cover.mark.at,
                is_shared: cover.mark.core != 1,
                deleted_by: cover.deleted_by.map(|(by, _)| by),
                project: cover.project,
                files: cover.files.into_iter().map(|file| file.path).collect(),
            });
        }
    }
    own.marked.sort_by_key(|own| Reverse((own.at, own.note)));
    let since = stamp::utc_iso_seconds_ago(YES_WAIT.as_secs());
    own.waiting = unheard_in(conn, "how IS NULL AND created_at >= ?1", &[&since])?;
    Ok(own)
}

/// How much somebody the core calls `label` wants to be asked about in core `core`.
pub fn asks_of(conn: &Connection, core: i64, label: &str) -> Result<usize> {
    let _one_moment = one_moment(conn)?;
    let all = covers(&mut Subjects::new(conn)?, core)?;
    let is_theirs = |cover: &&Cover| cover.holds() && cover.mark.by == label;
    Ok(all.iter().filter(is_theirs).count())
}

// --- A note that is signed once more

/// The marks on a note that is about to leave its core.
#[derive(Debug, Default)]
pub(super) struct Left {
    /// How this ledger marked it, when it did.
    pub own: Option<String>,
    /// Who else did.
    pub others: Vec<String>,
}

pub(super) fn on_note(conn: &Connection, core: i64, id: i64) -> Result<Left> {
    let mut left = Left::default();
    for mark in marks(conn, Some(core))? {
        if mark.holds && mark.note == Some(id) {
            match mark.own {
                true => left.own = Some(mark.how),
                false => left.others.push(mark.by),
            }
        }
    }
    left.others.sort();
    Ok(left)
}

/// Lets the marks of this ledger in core `core` be signed again, before what it holds
/// of the core is dropped.
pub(super) fn keep_own(conn: &Connection, core: i64) -> Result<()> {
    for mark in marks(conn, Some(core))? {
        if let (true, true, Some(note)) = (mark.own, mark.holds, mark.note) {
            wait_again(conn, note, &mark.how, mark.at)?;
        }
    }
    Ok(())
}

/// Puts a mark that was signed back among those that wait for it.
pub(super) fn wait_again(conn: &Connection, note: i64, how: &str, at: u64) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO asks_waiting (note_id, first, how, created_at)
         VALUES (?1, 1, ?2, ?3)",
        params![note, how, stamp::iso_of_micros(at)],
    )?;
    Ok(())
}

/// Judges the asks again that an older crag took in without understanding them.
pub(crate) fn learn(conn: &Connection) -> Result<()> {
    let mut all: Vec<(Place, i64)> = conn
        .prepare("SELECT height, id, n FROM record_entries WHERE kind = 7 AND state != 1")?
        .query_map([], |r| {
            let (height, id) = (r.get(0)?, Id(r.get(1)?));
            Ok((Place { height, id }, r.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    all.sort_unstable();
    for (_, n) in all {
        let about = match header_of(conn, n)?.parents.first() {
            Some(first) => number(conn, first)?,
            None => None,
        };
        let sql = "UPDATE record_entries SET about = ?2 WHERE n = ?1";
        conn.execute(sql, params![n, about])?;
        judge_again(conn, n).with_context(|| format!("entry {n} cannot be judged again"))?;
    }
    Ok(())
}
