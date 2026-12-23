//! Signing notes that have no entry: those from before the record, those an
//! older crag adds, those that waited for their session or for a key, and those
//! that are put in another core.
//!
//! A note that was saved over others is signed over them. For any other the
//! place on its subject is worked out from the date it was saved: over the live
//! note saved before it, or behind the one saved after it. Such an entry says
//! that it was signed late. It proves that this ledger held these words when it
//! signed them, and nothing about when they were first saved.
//!
//! Nothing keeps a list of what is done. A note with an entry is done, so this
//! can stop at any point and go on later.

use super::asks;
use super::place::{At, Placed, Places, SAVED_ORDER};
use super::write::{attempt, is_failure, relate, Next, Writer};
use super::{core_name, header_of, id_of, payload_of, place, rest_of, view, who, within};
use super::{writer, Install, COLUMNS, KEYS};
use crate::refs::Relation;
use crate::store::stamp;
use anyhow::{anyhow, bail, ensure, Context, Result};
use crag_record::{FileSeen, Id, Late, Link, Note, Payload, Rel, TIME_MAX};
use rusqlite::types::{Value, ValueRef};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use std::collections::hash_map::{Entry, HashMap};
use std::collections::HashSet;
use std::time::Duration;

/// How long a note waits for the hook that knows its session.
pub const SESSION_WAIT: Duration = Duration::from_secs(10);

/// A note that is signed later than this after it was saved says so. In
/// microseconds.
const LATE: u64 = 3_600_000_000;

/// The most entries a header names.
pub(super) const PARENTS: usize = 255;

/// Which notes to sign.
#[derive(Debug, Clone, Copy)]
pub enum Scope<'a> {
    /// All of them, without the ones that still wait for their session.
    All,
    Core(i64),
    /// A core, a project and a subject.
    Subject(i64, Option<&'a str>, &'a str),
    Note(i64),
    /// Those that waited longer than [`SESSION_WAIT`] for their session.
    Held,
    /// Those of a core, without the ones that still wait for their session.
    Ready(i64),
}

/// What [`enter`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entered {
    /// How many notes were signed.
    pub signed: usize,
    /// How many notes and relations another call would sign.
    pub left: usize,
    /// Why this ledger signs nothing in a core that has more: it has no key, or
    /// may not write there. The first reason of several.
    pub why: Option<String>,
}

/// Signs the notes of `scope` that are not signed, in the order they were saved,
/// in one transaction. It begins none after `limit`; one it began takes those it
/// was saved over with it.
///
/// A note that cannot be signed for a reason of its own is passed over, and
/// `note_origin.unsigned_why` says why. What keeps all of them from being signed
/// is in [`Entered::why`].
///
/// While old notes wait for the sessions the transcripts show, nothing is signed
/// ([`crate::origin::awaits_sessions`]): a new note is signed over them, and
/// would take them with it as they are.
pub fn enter(conn: &Connection, install: &Install, scope: Scope, limit: usize) -> Result<Entered> {
    within(conn, |conn| {
        if matches!(scope, Scope::All | Scope::Core(_)) {
            give_origin(conn)?;
        }
        if matches!(scope, Scope::All | Scope::Core(_) | Scope::Ready(_)) {
            view::agree(conn, None)?;
        }
        if matches!(scope, Scope::All) {
            // A later version may be able to sign what this one could not.
            let tried = format!(
                "notes that could not be signed tried again by {}",
                env!("CARGO_PKG_VERSION")
            );
            let sql = "INSERT OR IGNORE INTO jobs_done (name, done_at) VALUES (?1, ?2)";
            if conn.execute(sql, [tried, stamp::utcnow_iso()])? > 0 {
                try_again(conn, None)?;
            }
            asks::drop_old(conn)?;
        }
        let waiting = Waiting::of(scope);
        if crate::origin::awaits_sessions(conn)? {
            return Ok(Entered {
                left: waiting.left(conn, &[])?,
                ..Entered::default()
            });
        }
        let mut signing = Signing::new(conn, install);
        let mut why = None;
        let mut closed: Vec<i64> = Vec::new();
        for core in waiting.cores(conn)? {
            if let Err(reason) = signing.writer(core)? {
                closed.push(core);
                why.get_or_insert(reason);
            }
        }
        for id in waiting.notes(conn, &closed, limit)? {
            if signing.signed >= limit {
                break;
            }
            signing.note(id)?;
        }
        let room = limit.saturating_sub(signing.signed);
        for (id, to, relation) in waiting.relations(conn, &closed, room)? {
            signing.relation(id, to, relation)?;
        }
        signing.asks(scope)?;
        Ok(Entered {
            signed: signing.signed,
            left: waiting.left(conn, &closed)?,
            why,
        })
    })
}

/// Gives every note an older crag saved a row in `note_origin`, with the tool
/// and the session the save log and the edits say.
fn give_origin(conn: &Connection) -> Result<()> {
    conn.execute(
        "INSERT INTO note_origin (note_id, harness, session_id)
         SELECT i.id,
                (SELECT a.harness FROM save_attempts a
                  WHERE a.note_id = i.id AND a.harness IS NOT NULL ORDER BY a.id LIMIT 1),
                (SELECT MIN(e.session_id) FROM note_edits e WHERE e.note_id = i.id)
           FROM insights i
          WHERE i.origin = 'ledger' AND i.status IS NOT 'deleted'
            AND NOT EXISTS (SELECT 1 FROM note_origin o WHERE o.note_id = i.id)",
        [],
    )?;
    Ok(())
}

/// Forgets why notes could not be signed, in one core or in all, so that they
/// are tried again.
pub fn try_again(conn: &Connection, core: Option<i64>) -> Result<()> {
    conn.execute(
        "UPDATE note_origin SET unsigned_why = NULL
          WHERE entry IS NULL AND unsigned_why IS NOT NULL AND (?1 IS NULL OR core = ?1)",
        [core],
    )?;
    Ok(())
}

// --- What waits

/// Which notes were saved so long ago that their session is not waited for, in a query that
/// is given the moment [`SESSION_WAIT`] began. The date is one crag wrote, and one that has
/// not come yet is from a clock that was ahead: nobody waits until it comes.
const WAITED: &str = "(i.created_at < ?1
      OR i.created_at > strftime('%Y-%m-%dT%H:%M:%f', 'now', '+1 minute') || '~')";

/// Which notes still wait for their session. Only a note this crag saved does, and only
/// until its session is known.
fn still_waits() -> String {
    format!("(o.held IS NOT NULL AND o.session_id IS NULL AND NOT {WAITED})")
}

/// Whether a note still waits for its session. Once it waited long enough
/// [`Scope::Held`] signs it.
pub fn waits_for_a_session(conn: &Connection) -> Result<bool> {
    let since = stamp::utc_iso_seconds_ago(SESSION_WAIT.as_secs());
    let sql = format!(
        "SELECT 1 FROM note_origin o JOIN insights i ON i.id = o.note_id
          WHERE o.entry IS NULL AND o.unsigned_why IS NULL AND {}",
        still_waits()
    );
    Ok(conn.prepare_cached(&sql)?.exists([since])? || asks::waits_for_a_session(conn)?)
}

/// The part of a query that says which notes are in a scope, and what it is
/// given.
struct Waiting {
    notes: String,
    given: Vec<Value>,
    /// The core whose relations and owed deletions are in the scope, or every
    /// one.
    relations: Option<Option<i64>>,
}

impl Waiting {
    fn of(scope: Scope) -> Waiting {
        let wait = || Value::Text(stamp::utc_iso_seconds_ago(SESSION_WAIT.as_secs()));
        let (notes, given, relations) = match scope {
            Scope::All => (format!("NOT {}", still_waits()), vec![wait()], Some(None)),
            Scope::Core(core) => ("o.core = ?1".into(), vec![core.into()], Some(Some(core))),
            Scope::Subject(core, project, subject) => (
                "o.core = ?1 AND i.subject = ?2 AND COALESCE(i.project, '') = ?3".into(),
                vec![
                    core.into(),
                    subject.to_string().into(),
                    project.unwrap_or_default().to_string().into(),
                ],
                None,
            ),
            Scope::Note(id) => ("o.note_id = ?1".into(), vec![id.into()], None),
            Scope::Held => (
                format!("o.held IS NOT NULL AND {WAITED}"),
                vec![wait()],
                None,
            ),
            Scope::Ready(core) => (
                format!("NOT {} AND o.core = ?2", still_waits()),
                vec![wait(), core.into()],
                Some(Some(core)),
            ),
        };
        Waiting {
            notes,
            given,
            relations,
        }
    }

    /// The notes of the scope that nothing is known to keep from being signed,
    /// in cores that are not `closed`.
    fn notes_sql(&self, closed: &[i64]) -> String {
        format!(
            "FROM note_origin o JOIN insights i ON i.id = o.note_id
              WHERE o.entry IS NULL AND o.unsigned_why IS NULL AND {} AND {}",
            self.notes,
            not_in("o.core", closed)
        )
    }

    /// The relations of the scope that no entry states although both notes have
    /// one.
    fn relations_sql(&self, closed: &[i64]) -> String {
        let words = Relation::ALL.map(|relation| format!("'{}'", relation.as_str()));
        let scope = match self.relations {
            None => "0".into(),
            Some(None) => "1".into(),
            Some(Some(core)) => format!("a.core = {core}"),
        };
        format!(
            "{UNSTATED} AND r.relation IN ({}) AND {scope} AND {}",
            words.join(", "),
            not_in("a.core", closed)
        )
    }

    /// The cores that have something to sign. A deletion that is owed is signed
    /// when the place to write at is asked for.
    fn cores(&self, conn: &Connection) -> Result<Vec<i64>> {
        let sql = format!("SELECT DISTINCT o.core {}", self.notes_sql(&[]));
        let mut cores: Vec<i64> = conn
            .prepare(&sql)?
            .query_map(params_from_iter(&self.given), |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let sql = format!("SELECT DISTINCT a.core {}", self.relations_sql(&[]));
        let mut stmt = conn.prepare(&sql)?;
        for core in stmt.query_map([], |r| r.get(0))? {
            cores.push(core?);
        }
        if let Some(core) = self.relations {
            let sql = "SELECT core FROM note_origin
                        WHERE deletion_owed IS NOT NULL AND (?1 IS NULL OR core = ?1)
                       UNION
                       SELECT e.core FROM note_left l CROSS JOIN record_entries e ON e.n = l.entry
                        WHERE l.deletion_owed IS NOT NULL AND (?1 IS NULL OR e.core = ?1)";
            for core in conn.prepare(sql)?.query_map([core], |r| r.get(0))? {
                cores.push(core?);
            }
        }
        cores.sort_unstable();
        cores.dedup();
        Ok(cores)
    }

    fn notes(&self, conn: &Connection, closed: &[i64], limit: usize) -> Result<Vec<i64>> {
        let sql = format!(
            "SELECT o.note_id {} ORDER BY {SAVED_ORDER} LIMIT {}",
            self.notes_sql(closed),
            i64::try_from(limit).unwrap_or(i64::MAX)
        );
        let mut stmt = conn.prepare(&sql)?;
        let notes = stmt.query_map(params_from_iter(&self.given), |r| r.get(0))?;
        Ok(notes.collect::<rusqlite::Result<_>>()?)
    }

    fn relations(
        &self,
        conn: &Connection,
        closed: &[i64],
        limit: usize,
    ) -> Result<Vec<(i64, i64, Relation)>> {
        let sql = format!(
            "SELECT r.note_id, r.ref_id, r.relation {} ORDER BY r.note_id, r.ref_id LIMIT {}",
            self.relations_sql(closed),
            i64::try_from(limit).unwrap_or(i64::MAX)
        );
        read_relations(&mut conn.prepare(&sql)?, &[])
    }

    fn left(&self, conn: &Connection, closed: &[i64]) -> Result<usize> {
        let sql = format!("SELECT COUNT(*) {}", self.notes_sql(closed));
        let notes: i64 = conn.query_row(&sql, params_from_iter(&self.given), |r| r.get(0))?;
        let sql = format!("SELECT COUNT(*) {}", self.relations_sql(closed));
        let relations: i64 = conn.query_row(&sql, [], |r| r.get(0))?;
        Ok(usize::try_from(notes + relations)?)
    }
}

/// The relations between notes `a` and `b` that no entry states although both
/// have one in one core that another entry can link to.
const UNSTATED: &str = "FROM note_refs r
       JOIN note_origin a ON a.note_id = r.note_id JOIN record_entries ae ON ae.n = a.entry
       JOIN note_origin b ON b.note_id = r.ref_id JOIN record_entries be ON be.n = b.entry
      WHERE r.entry IS NULL AND r.note_id != r.ref_id AND a.core = b.core
        AND ae.state NOT IN (1, 2) AND be.state NOT IN (1, 2)";

fn not_in(column: &str, cores: &[i64]) -> String {
    let cores: Vec<String> = cores.iter().map(i64::to_string).collect();
    format!("{column} NOT IN ({})", cores.join(", "))
}

/// Rows of a note, the one it relates to, and how. A word crag does not use for
/// a relation is left out.
fn read_relations(
    stmt: &mut rusqlite::Statement,
    given: &[i64],
) -> Result<Vec<(i64, i64, Relation)>> {
    let mut found = Vec::new();
    let mut rows = stmt.query(params_from_iter(given))?;
    while let Some(row) = rows.next()? {
        let word: String = row.get(2)?;
        if let Some(relation) = Relation::ALL.into_iter().find(|r| r.as_str() == word) {
            found.push((row.get(0)?, row.get(1)?, relation));
        }
    }
    Ok(found)
}

// --- Signing

/// Signs notes in one transaction, with one place to write at in each core.
struct Signing<'c> {
    conn: &'c Connection,
    install: &'c Install,
    writers: HashMap<i64, std::result::Result<Writer, String>>,
    places: Places<'c>,
    signed: usize,
    /// The notes whose relations are being signed before them, and those that
    /// make way for later ones. Each can lead to the other, and to the same note
    /// again, which then goes first.
    relating: HashSet<i64>,
    yielding: HashSet<i64>,
}

impl<'c> Signing<'c> {
    fn new(conn: &'c Connection, install: &'c Install) -> Signing<'c> {
        Signing {
            conn,
            install,
            writers: HashMap::new(),
            places: Places::new(conn),
            signed: 0,
            relating: HashSet::new(),
            yielding: HashSet::new(),
        }
    }

    /// The place this ledger writes at in a core, or why it has none.
    fn writer(&mut self, core: i64) -> Result<std::result::Result<&mut Writer, String>> {
        let found = match self.writers.entry(core) {
            Entry::Occupied(found) => found.into_mut(),
            Entry::Vacant(free) => {
                let writer = attempt(self.conn, || writer(self.conn, self.install, core));
                free.insert(match writer {
                    Ok(writer) => Ok(writer),
                    Err(e) if is_failure(&e) => return Err(e),
                    Err(e) => Err(format!("{e:#}")),
                })
            }
        };
        Ok(found.as_mut().map_err(|why| why.clone()))
    }

    /// Signs a note, after those it stands over and those it relates to.
    fn note(&mut self, id: i64) -> Result<()> {
        for note in self.places.below(id)? {
            self.related(note)?;
            self.one(note)?;
        }
        Ok(())
    }

    /// Signs the notes `id` relates to, as far as they do not have to come after
    /// it: one that stands over `id`, or over a note that is making way for it,
    /// is signed later, and the relation is then an entry of its own.
    fn related(&mut self, id: i64) -> Result<()> {
        if !self.relating.insert(id) {
            return Ok(());
        }
        view::agree(self.conn, Some(id))?;
        for to in self.relates_to(id)? {
            let below = self.places.below(to)?;
            let is_later = |note: &i64| *note == id || self.yielding.contains(note);
            if !below.iter().any(is_later) {
                for note in below {
                    self.one(note)?;
                }
            }
        }
        self.relating.remove(&id);
        Ok(())
    }

    /// Signs the notes that were saved after `id` and never saw it. Returns the
    /// entry of the oldest of them, which it goes behind.
    fn make_way(&mut self, id: i64) -> Result<Option<i64>> {
        let mut later = self.places.unaware(id)?;
        if !self.yielding.insert(id) {
            return Ok(later.and_then(|later| later.entry));
        }
        while let Some(waits) = later.filter(|later| later.entry.is_none()) {
            self.note(waits.id)?;
            later = self.places.unaware(id)?;
            if later == Some(waits) {
                break;
            }
        }
        self.yielding.remove(&id);
        Ok(later.and_then(|later| later.entry))
    }

    /// The notes `id` relates to that have no entry in its core yet and can get
    /// one, the oldest first.
    fn relates_to(&self, id: i64) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT i.id FROM note_refs r JOIN insights i ON i.id = r.ref_id
               LEFT JOIN note_origin o ON o.note_id = i.id
              WHERE r.note_id = ?1 AND i.id != ?1
                AND i.origin = 'ledger' AND i.status IS NOT 'deleted'
                AND o.entry IS NULL AND o.unsigned_why IS NULL
                AND COALESCE(o.core, 1) =
                    COALESCE((SELECT core FROM note_origin WHERE note_id = ?1), 1)
              ORDER BY {SAVED_ORDER}"
        ))?;
        let notes = stmt.query_map([id], |r| r.get(0))?;
        Ok(notes.collect::<rusqlite::Result<_>>()?)
    }

    /// Signs one note, when what it stands over is signed.
    fn one(&mut self, id: i64) -> Result<()> {
        let conn = self.conn;
        conn.prepare_cached("INSERT OR IGNORE INTO note_origin (note_id) VALUES (?1)")?
            .execute([id])?;
        let core: Option<i64> = conn
            .prepare_cached(
                "SELECT core FROM note_origin
                  WHERE note_id = ?1 AND entry IS NULL AND unsigned_why IS NULL",
            )?
            .query_row([id], |r| r.get(0))
            .optional()?;
        let Some(core) = core else {
            return Ok(());
        };
        let above = self.make_way(id)?;
        let signed = "SELECT 1 FROM note_origin WHERE note_id = ?1 AND entry IS NOT NULL";
        if conn.prepare_cached(signed)?.exists([id])? {
            return Ok(());
        }
        if self.writer(core)?.is_err() {
            return Ok(());
        }
        view::agree(conn, Some(id))?;
        let done = self.sign(core, id, above, |conn| Said::of(conn, id));
        match done {
            Ok(()) => self.signed += 1,
            Err(e) if is_failure(&e) => return Err(e),
            Err(e) => {
                conn.execute(
                    "UPDATE note_origin SET unsigned_why = ?2 WHERE note_id = ?1",
                    params![id, format!("{e:#}")],
                )?;
                // Nobody else will hear what it was said to replace.
                self.places = Places::new(conn);
            }
        }
        Ok(())
    }

    /// Signs note `id` in core `core`, whose writer is there, or changes nothing.
    fn sign(
        &mut self,
        core: i64,
        id: i64,
        above: Option<i64>,
        said: impl FnOnce(&Connection) -> Result<Said>,
    ) -> Result<()> {
        let (conn, places) = (self.conn, &mut self.places);
        let Some(Ok(writer)) = self.writers.get_mut(&core) else {
            bail!("this ledger has no place in the core");
        };
        let done = writer.attempt(conn, |writer| {
            sign(conn, places, writer, id, above, said(conn)?)
        });
        self.places.forget();
        done
    }

    fn relation(&mut self, id: i64, to: i64, relation: Relation) -> Result<()> {
        let conn = self.conn;
        let core = "SELECT core FROM note_origin WHERE note_id = ?1";
        let core = conn.prepare_cached(core)?.query_row([id], |r| r.get(0))?;
        match self.writer(core)? {
            Ok(writer) => relate(conn, writer, id, to, relation),
            Err(_) => Ok(()),
        }
    }

    /// Signs what people asked to be asked first about, once its note is signed. One
    /// that cannot be signed waits on.
    fn asks(&mut self, scope: Scope) -> Result<()> {
        let conn = self.conn;
        let (only, core) = match scope {
            Scope::Note(id) => (Some(id), None),
            Scope::Core(core) | Scope::Ready(core) | Scope::Subject(core, ..) => (None, Some(core)),
            Scope::All | Scope::Held => (None, None),
        };
        for ask in asks::ready(conn, only)? {
            if core.is_some_and(|core| core != ask.core) {
                continue;
            }
            if let Ok(writer) = self.writer(ask.core)? {
                match writer.attempt(conn, |writer| ask.sign(conn, writer)) {
                    Err(e) if is_failure(&e) => return Err(e),
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

/// The place a note is signed at.
struct Stands {
    /// The entries it is written over.
    over: Vec<i64>,
    behind: Option<i64>,
}

/// Where note `id` stands, once everything below it is signed: behind the entry
/// `above` when there is one.
fn stands(places: &mut Places, id: i64, above: Option<i64>) -> Result<Stands> {
    let over = if let Some(above) = above {
        let mut before = places.before(id)?;
        before.retain(|note| note.entry.is_some());
        let under = places.under(At::Entry(above), &before)?;
        under.last().map(Placed::at).into_iter().collect()
    } else {
        let over = places.over(id)?;
        places.standing_for(over)?
    };
    let entry = |at| match at {
        At::Entry(entry) => Some(entry),
        At::Note(_) => None,
    };
    Ok(Stands {
        over: over.into_iter().filter_map(entry).collect(),
        behind: above,
    })
}

/// Of what note `id` says about others, what its own words can say. That makes
/// a link of each, and whatever a link leads to stands under the note.
///
/// A note behind another has no room for more links. And a relation settles
/// nothing: one that leads to a live note of the same subject which this one was
/// not saved over, say one that came or stood again since, is an entry of its
/// own.
fn of_its_own(
    places: &mut Places,
    id: i64,
    stands: &Stands,
    mut about: Vec<(Rel, i64)>,
) -> Result<Vec<(Rel, i64)>> {
    if stands.behind.is_some() || about.is_empty() {
        return Ok(Vec::new());
    }
    let around = places.around(id)?;
    let mut others: Vec<Placed> = around.before.iter().chain(&around.after).copied().collect();
    others.retain(|note| note.entry.is_some_and(|n| !stands.over.contains(&n)));
    for &over in &stands.over {
        let under = places.under(At::Entry(over), &others)?;
        others.retain(|note| !under.contains(note));
    }
    let mut settles = HashSet::new();
    for &(_, to) in about.iter().filter(|_| !others.is_empty()) {
        let is_other = others.iter().any(|note| note.entry == Some(to));
        if is_other || !places.under(At::Entry(to), &others)?.is_empty() {
            settles.insert(to);
        }
    }
    about.retain(|(_, to)| !settles.contains(to));
    Ok(about)
}

/// What is signed of a note besides its texts, its links and its files.
struct Said {
    by: Authors,
    entered: Option<Late>,
    saved_at: Option<u64>,
    created_at: u64,
}

/// Who acted, as the entry of a note says it.
#[derive(Default)]
struct Authors {
    /// What follows its writer: the agent and the session.
    chain: Vec<Link>,
    /// Who wrote the words of a note that somebody else moved, as a kind and a
    /// name each.
    written_by: Vec<(String, String)>,
}

impl Said {
    /// What the ledger knows of a note that was never signed.
    fn of(conn: &Connection, id: i64) -> Result<Said> {
        type Row = (Option<String>, Option<String>, bool);
        let (harness, session, held): Row = conn
            .prepare_cached(
                "SELECT harness, session_id, held IS NOT NULL FROM note_origin WHERE note_id = ?1",
            )?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let saved = saved_at(conn, id)?;
        let now = stamp::now_micros();
        let entered = match saved {
            _ if !held => Some(Late::Migration),
            Some(saved) if now.saturating_sub(saved) <= LATE => None,
            _ => Some(Late::Late),
        };
        let link = |(kind, name): (&str, Option<String>)| {
            Some(Link {
                kind: kind.into(),
                name: name?,
                vouched: None,
            })
        };
        let chain = [("agent", harness), ("session", session)];
        Ok(Said {
            by: Authors {
                chain: chain.into_iter().filter_map(link).collect(),
                written_by: Vec::new(),
            },
            entered,
            saved_at: saved.filter(|_| entered.is_some()),
            created_at: saved.filter(|_| entered.is_none()).unwrap_or(now),
        })
    }
}

/// When a note was first saved, as far as its date can be read.
fn saved_at(conn: &Connection, id: i64) -> Result<Option<u64>> {
    let saved = conn
        .prepare_cached("SELECT created_at FROM insights WHERE id = ?1")?
        .query_row([id], |r| {
            let date = r.get_ref(0)?.as_str_or_null();
            Ok(date.ok().flatten().and_then(stamp::parse_iso_micros))
        })?;
    ensure!(
        saved.is_none_or(|saved| saved <= TIME_MAX),
        "its date is later than an entry can hold"
    );
    Ok(saved)
}

/// Signs note `id` at its place, behind the entry `above` when there is one, and
/// then the relations between it and other notes that nothing states yet.
fn sign(
    conn: &Connection,
    places: &mut Places,
    writer: &mut Writer,
    id: i64,
    above: Option<i64>,
    said: Said,
) -> Result<()> {
    let stands = stands(places, id, above)?;
    let about = of_its_own(places, id, &stands, relations_of(conn, id)?)?;
    let Linked { parents, refs } = linked(conn, about, &stands)?;
    let [story, note_type, headline, subject, project, tags] = texts_of(conn, id)?;
    let payload = Payload::Note(Note {
        story: story.unwrap_or_default(),
        note_type: note_type.unwrap_or_default(),
        headline,
        subject,
        project,
        tags,
        chain: said.by.chain,
        files: files_of(conn, id, said.entered == Some(Late::Migration))?,
        refs,
        entered: said.entered,
        saved_at: said.saved_at,
        written_by: said.by.written_by,
    });
    let next = Next {
        payload: &payload,
        parents,
        behind: stands.behind.map(|n| id_of(conn, n)).transpose()?,
        created_at: said.created_at,
        note: Some(id),
    };
    writer.write(conn, next)?;

    // Storing it set the entry of every relation its words state. What is left
    // could not be among them, or is what another note says about this one.
    let mut unstated = conn.prepare_cached(&format!(
        "SELECT r.note_id, r.ref_id, r.relation {UNSTATED}
            AND (r.note_id = ?1 OR r.ref_id = ?1) ORDER BY r.note_id, r.ref_id"
    ))?;
    for (id, to, relation) in read_relations(&mut unstated, &[id])? {
        relate(conn, writer, id, to, relation)?;
    }
    Ok(())
}

/// The six texts of a note, in the order of [`KEYS`].
fn texts_of(conn: &Connection, id: i64) -> Result<[Option<String>; 6]> {
    let mut stmt = conn.prepare_cached(&format!("SELECT {COLUMNS} FROM insights WHERE id = ?1"))?;
    let mut rows = stmt.query([id])?;
    let row = rows.next()?.with_context(|| format!("there is no #{id}"))?;
    let mut texts = [const { None }; 6];
    for (at, key) in KEYS.iter().enumerate() {
        texts[at] = match row.get_ref(at)? {
            ValueRef::Null => None,
            ValueRef::Text(text) => {
                let text = std::str::from_utf8(text);
                Some(
                    text.map_err(|_| anyhow!("its {key} is not valid UTF-8"))?
                        .into(),
                )
            }
            _ => bail!("its {key} is not text"),
        };
    }
    Ok(texts)
}

/// The files a note declares, as far as they are in its repository. What is signed is
/// a path from the top of that one. A path outside means nothing on another machine,
/// and one inside another repository would be taken for a file of this one that is
/// called the same. A note from before the record does not say which its files are in.
fn files_of(conn: &Connection, id: i64, is_old: bool) -> Result<Vec<FileSeen>> {
    let mut files: Vec<FileSeen> = Vec::new();
    for file in crate::files::of_note(conn, id)? {
        if !is_old && file.is_elsewhere() {
            continue;
        }
        let Some(path) = file.rel else { continue };
        if files.iter().any(|seen| seen.path == path) {
            continue;
        }
        let hash = |text: Option<String>, sizes: &[usize]| {
            let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
            text.filter(|text| sizes.contains(&text.len()) && text.bytes().all(hex))
        };
        files.push(FileSeen {
            path,
            sha256: hash(file.sha256, &[64]),
            commit: hash(file.commit_at, &[40, 64]),
        });
    }
    Ok(files)
}

/// What note `id` says about notes that are signed in its core, each by its
/// entry.
fn relations_of(conn: &Connection, id: i64) -> Result<Vec<(Rel, i64)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT r.note_id, o.entry, r.relation FROM note_refs r
           JOIN note_origin o ON o.note_id = r.ref_id JOIN record_entries e ON e.n = o.entry
          WHERE r.note_id = ?1 AND r.ref_id != ?1 AND e.state NOT IN (1, 2)
            AND o.core = (SELECT core FROM note_origin WHERE note_id = ?1)
          ORDER BY r.ref_id",
    )?;
    let found = read_relations(&mut stmt, &[id])?.into_iter();
    Ok(found
        .map(|(_, to, relation)| (relation.into(), to))
        .collect())
}

/// The entries a note links to in the order of its header, and what it says about
/// each by its position there.
struct Linked {
    parents: Vec<Id>,
    refs: Vec<(Rel, u8)>,
}

/// The links of a note that relates to `about` and stands where it stands, as
/// its header has them, and what it says about each by its position there. When
/// there are more than a header holds, what it relates to comes first, then the
/// notes it stands over with the highest places.
fn linked(conn: &Connection, mut about: Vec<(Rel, i64)>, stands: &Stands) -> Result<Linked> {
    about.truncate(PARENTS);
    let mut over: Vec<(u32, Id)> = Vec::new();
    for &n in stands.over.iter().chain(&stands.behind) {
        over.push((header_of(conn, n)?.height, id_of(conn, n)?));
    }
    over.sort_unstable_by(|a, b| b.cmp(a));
    let mut parents: Vec<Id> = Vec::new();
    let mut said: Vec<(Rel, Id)> = Vec::new();
    for (rel, n) in about {
        let id = id_of(conn, n)?;
        parents.push(id);
        said.push((rel, id));
    }
    for (_, id) in over {
        if parents.len() < PARENTS && !parents.contains(&id) {
            parents.push(id);
        }
    }
    parents.sort_unstable();
    let mut refs: Vec<(Rel, u8)> = Vec::new();
    for (rel, id) in said {
        let at = parents
            .binary_search(&id)
            .map_err(|_| anyhow!("not a parent"))?;
        refs.push((rel, u8::try_from(at)?));
    }
    refs.sort_unstable_by_key(|(_, at)| *at);
    Ok(Linked { parents, refs })
}

// --- Another core

/// What came of putting a note in another core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    /// The names of the core it was in and the one it is in now.
    pub from: String,
    pub to: String,
    /// Why it is still in the first one for everybody else who has that.
    pub left: Option<String>,
    /// The notes it had replaced in the first one, and that stand again there for
    /// everybody who has that. This machine goes on treating them as replaced.
    pub stands_again: Vec<i64>,
    /// Who asked to be asked first about it in the first one. That stays there: nobody
    /// signs for somebody else. What this ledger asked goes with the note.
    pub asks_left: Vec<String>,
}

/// What note `id` holds that looks like a key or a password, by kind. crag 1.0 saved
/// every word as it came, so a note is asked this before it goes to other people.
pub fn secret_in(conn: &Connection, id: i64) -> Result<Option<&'static str>> {
    use crate::read::redact::{hide, hide_under};
    let [story, note_type, headline, subject, project, tags] =
        texts_of(conn, id)?.map(Option::unwrap_or_default);
    let files = crate::files::of_note(conn, id)?;
    let files = files.into_iter().flat_map(|f| [Some(f.path), f.rel]);
    let (_, in_story) = hide_under(&[&headline, &subject], &story);
    let others = [note_type, headline, subject, project, tags];
    let others = others.into_iter().chain(files.flatten());
    let mut found = in_story
        .into_iter()
        .chain(others.flat_map(|text| hide(&text).1));
    Ok(found.next())
}

/// Puts note `id` in core `core`, and takes it out of the one it is in. Its
/// number and its words stay. In the record it is a new entry with a blinder of
/// its own, which says nothing about the core it was in.
///
/// Notes that are moved together go one after the other, in the order they were
/// saved ([`saved_order`]). After an error the caller drops its transaction.
pub fn put(conn: &Connection, install: &Install, id: i64, core: i64) -> Result<Moved> {
    move_to(conn, install, id, core, None)
}

/// What came of putting the notes in a core that waited for it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wanted {
    pub moved: Vec<i64>,
    /// Those that stay in `personal`, each with the reason.
    pub stayed: Vec<(i64, String)>,
}

/// Puts the notes in core `core` whose repository named it by its id while this
/// ledger could not write to it. They link only to each other: whoever wrote them
/// had not seen what the core holds, so a subject both have is open. The core
/// calls their repository what its `.crag/core` says.
pub fn put_wanted(conn: &Connection, install: &Install, core: i64) -> Result<Wanted> {
    within(conn, |conn| {
        let mut done = Wanted::default();
        let Some(id) = super::core_id(conn, core)? else {
            return Ok(done);
        };
        let mut last: HashMap<(Option<String>, String), i64> = HashMap::new();
        for note in saved_order(conn, &crate::cores::wanted(conn, &id)?)? {
            let (project, subject): (Option<String>, Option<String>) = conn.query_row(
                "SELECT COALESCE(o.wanted_project, i.project), i.subject
                   FROM insights i JOIN note_origin o ON o.note_id = i.id WHERE i.id = ?1",
                [note],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let on = subject.map(|subject| (project.clone(), subject));
            let over = on.as_ref().and_then(|on| last.get(on)).copied();
            let given = Given {
                held: over.into_iter().collect(),
                project,
            };
            match attempt(conn, || move_to(conn, install, note, core, Some(given))) {
                Ok(_) => {
                    done.moved.push(note);
                    last.extend(on.map(|on| (on, note)));
                }
                Err(e) if is_failure(&e) => return Err(e),
                Err(e) => done.stayed.push((note, format!("{e:#}"))),
            }
        }
        Ok(done)
    })
}

/// What is given of a note that is moved, and not worked out from its date.
struct Given {
    /// The notes of the core it stands over.
    held: Vec<i64>,
    /// What the core calls its repository.
    project: Option<String>,
}

fn move_to(
    conn: &Connection,
    install: &Install,
    id: i64,
    core: i64,
    given: Option<Given>,
) -> Result<Moved> {
    within(conn, |conn| {
        conn.prepare_cached(
            "INSERT OR IGNORE INTO note_origin (note_id)
             SELECT id FROM insights
              WHERE id = ?1 AND origin = 'ledger' AND status IS NOT 'deleted'",
        )?
        .execute([id])?;
        let find = || -> Result<(Option<i64>, i64)> {
            conn.prepare_cached(
                "SELECT o.entry, o.core FROM note_origin o JOIN insights i ON i.id = o.note_id
                  WHERE o.note_id = ?1 AND i.status IS NOT 'deleted'",
            )?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .with_context(|| format!("there is no note #{id}, or its words are gone"))
        };
        let (entry, from) = find()?;
        ensure!(
            from != core,
            "#{id} is in {} already",
            core_name(conn, core)?
        );

        // Both cores are asked before anything is changed. One whose key is
        // lost starts again, and the note is then not signed in it any more.
        let mut signing = Signing::new(conn, install);
        if let Err(why) = signing.writer(core)? {
            bail!(why);
        }
        if entry.is_some() {
            let _ = signing.writer(from)?;
        }
        let (entry, _) = find()?;

        let asks = asks::on_note(conn, from, id)?;
        let only_here = view::only_here(conn)?;
        let mut said = Said::of(conn, id)?;
        said.entered = Some(Late::Moved);
        said.saved_at = saved_at(conn, id)?;
        said.created_at = stamp::now_micros();
        place::pass_on(conn, id)?;
        // What entries say about it and other notes is said in the core it
        // leaves. Here it stays true.
        conn.execute(
            "UPDATE note_refs SET entry = NULL
              WHERE entry IS NOT NULL AND (note_id = ?1 OR ref_id = ?1)",
            [id],
        )?;
        let mut old = None;
        if let Some(n) = entry {
            said.by = authors(conn, n)?;
            // From now on no row holds a part of what this entry says.
            let whole = payload_of(conn, n)?;
            let sql = "UPDATE record_entries SET payload = ?2 WHERE n = ?1";
            conn.execute(sql, params![n, whole])?;
            old = Some((n, id_of(conn, n)?));
        }
        let held = given.as_ref().map(|given| &given.held);
        let held = held.map(serde_json::to_string).transpose()?;
        conn.execute(
            "UPDATE note_origin
                SET core = ?2, entry = NULL, held = ?3, wanted = NULL, wanted_id = NULL,
                    wanted_project = NULL, unsigned_why = NULL
              WHERE note_id = ?1",
            params![id, core, held],
        )?;
        if let Some(Given { project, .. }) = given {
            let sql = "UPDATE insights SET project = ?2 WHERE id = ?1 AND project IS NOT ?2";
            conn.execute(sql, params![id, project])?;
        }
        signing.places = Places::new(conn);

        let mut below = signing.places.below(id)?;
        below.pop();
        for note in below {
            signing.one(note)?;
        }
        signing.related(id)?;
        let above = signing.make_way(id)?;
        signing.sign(core, id, above, |_| Ok(said))?;
        if let Some(how) = &asks.own {
            asks::wait_again(conn, id, how, 0)?;
        }
        signing.asks(Scope::Note(id))?;

        let mut left = None;
        let mut stands_again = Vec::new();
        if let Some((n, old)) = old {
            let deleted = match signing.writer(from)? {
                Err(why) => Err(anyhow!(why)),
                Ok(writer) => writer.attempt(conn, |writer| {
                    let mut deletion = Next::now(&Payload::Deletion);
                    deletion.parents.push(old);
                    writer.write(conn, deletion)
                }),
            };
            match deleted {
                Err(e) if is_failure(&e) => return Err(e),
                Err(e) => {
                    left = Some(format!("{e:#}"));
                    // Its words are in this ledger twice now, and whoever
                    // deletes the note means both.
                    let sql = "INSERT INTO note_left (entry, note_id) VALUES (?1, ?2)";
                    conn.execute(sql, [n, id])?;
                }
                Ok(_) => {
                    let new = view::only_here(conn)?.into_iter();
                    for note in new.filter(|note| !only_here.contains(note)) {
                        let is_there = "SELECT 1 FROM note_origin
                                         WHERE note_id = ?1 AND core = ?2 AND entry IS NOT NULL";
                        if conn.prepare_cached(is_there)?.exists([note, from])? {
                            stands_again.push(note);
                        }
                    }
                    stands_again.sort_unstable();
                }
            }
        }
        Ok(Moved {
            from: core_name(conn, from)?,
            to: core_name(conn, core)?,
            left,
            stands_again,
            asks_left: asks.others,
        })
    })
}

/// These notes in the order they were saved, each once.
pub fn saved_order(conn: &Connection, notes: &[i64]) -> Result<Vec<i64>> {
    let sql = format!(
        "SELECT i.id FROM insights i WHERE i.id IN (SELECT value FROM json_each(?1))
          ORDER BY {SAVED_ORDER}"
    );
    let mut stmt = conn.prepare(&sql)?;
    let sorted = stmt.query_map([serde_json::to_string(notes)?], |r| r.get(0))?;
    Ok(sorted.collect::<rusqlite::Result<_>>()?)
}

/// Who wrote the note of entry `n`, for another core. When this ledger's own
/// seat signed it, that is the chain it was signed with. Else it is the names of
/// whoever did: what the mover signs never says that somebody else acted.
fn authors(conn: &Connection, n: i64) -> Result<Authors> {
    let stored: Vec<u8> = conn
        .prepare_cached("SELECT payload FROM record_entries WHERE n = ?1")?
        .query_row([n], |r| r.get(0))?;
    let note = rest_of(&stored, &header_of(conn, n)?)?;
    let own = conn
        .prepare_cached(
            "SELECT 1 FROM record_entries e JOIN record_writers w ON w.core = e.core
               JOIN record_entries tip ON tip.n = w.tip
              WHERE e.n = ?1 AND tip.seat = e.seat",
        )?
        .exists([n])?;
    if own || !note.written_by.is_empty() {
        return Ok(Authors {
            chain: if own { note.chain } else { Vec::new() },
            written_by: note.written_by,
        });
    }
    let label = who::label_of(conn, n)?.map(|label| ("writer".to_string(), label));
    let chain = who::identity_of(conn, n)?.into_iter().chain(note.chain);
    let names = chain.map(|link| (link.kind, link.name));
    Ok(Authors {
        chain: Vec::new(),
        written_by: label.into_iter().chain(names).collect(),
    })
}
