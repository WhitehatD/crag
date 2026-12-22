//! Where a reading stands, and what came of it.
//!
//! A part is saved and the next one becomes the current one in one transaction.
//! Broken off before that, nothing of the part was saved and it comes again.
//! After it, the next one comes. So of two windows on one part, the second is
//! told, and is given the current one.
//!
//! The date and the session of a note come from this record, never from the
//! model that wrote it: a note names the piece it rests on, and a piece is one
//! thing a person typed or a command that ran often.

use super::part::{body, text, Ask, Place, Taken};
use super::{most, Measured, Piece, LOOKED_AT, NOTE_TYPE};
use crate::observe::{row_by_id, rows_of, sessions_since, Row};
use crate::record::{self, Install, NewNote};
use crate::store::stamp::{iso_of_micros, parse_iso_micros, utc_iso_days_ago, utcnow_iso};
use anyhow::{bail, ensure, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use std::collections::HashSet;

/// A reading of one tool's sessions by one tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    pub id: i64,
    /// Whose sessions.
    pub harness: String,
    /// Who reads.
    pub reader: String,
    pub agreed_at: String,
    pub agreed_by: String,
    pub parts: usize,
    /// The part that is to be saved next.
    pub part: usize,
    pub wanted: usize,
    pub finished_at: Option<String>,
}

impl Reading {
    pub fn is_finished(&self) -> bool {
        self.finished_at.is_some()
    }

    /// The name of the folder its notes are handed over in. The same for as long
    /// as the reading lasts, and not to be guessed by somebody else on the
    /// computer.
    pub fn folder_name(&self) -> String {
        let of = format!("{} {} {}", self.id, self.agreed_at, self.harness);
        let digest = crag_crypto::sha256(crag_crypto::Message::external(of.as_bytes()));
        let hex: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
        format!("crag-first-{hex}")
    }

    fn place(&self) -> Place {
        Place {
            part: self.part,
            parts: self.parts,
            wanted: self.wanted,
            agreed: parse_iso_micros(&self.agreed_at).unwrap_or(0),
        }
    }
}

/// Every reading that was not taken back, the newest first.
pub fn readings(conn: &Connection) -> Result<Vec<Reading>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, harness, reader, agreed_at, agreed_by, parts, part, wanted, finished_at
           FROM first_readings WHERE undone_at IS NULL ORDER BY id DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Reading {
            id: r.get(0)?,
            harness: r.get(1)?,
            reader: r.get(2)?,
            agreed_at: r.get(3)?,
            agreed_by: r.get(4)?,
            parts: r.get::<_, i64>(5)? as usize,
            part: r.get::<_, i64>(6)? as usize,
            wanted: r.get::<_, i64>(7)? as usize,
            finished_at: r.get(8)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The reading of `harness`'s sessions, begun or finished.
pub fn reading_of(conn: &Connection, harness: &str) -> Result<Option<Reading>> {
    Ok(readings(conn)?.into_iter().find(|r| r.harness == harness))
}

/// The sessions of `harness` that a reading has.
pub fn taken(conn: &Connection, harness: &str) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT session_id FROM first_sessions WHERE harness = ?1")?;
    let rows = stmt.query_map([harness], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The recent sessions of `harness` in this ledger, each with its rows.
pub fn sessions(conn: &Connection, harness: &str) -> Result<Vec<Vec<Row>>> {
    let since = utc_iso_days_ago(super::DAYS);
    sessions_since(conn, harness, &since, LOOKED_AT)?
        .iter()
        .map(|session| rows_of(conn, harness, session))
        .collect()
}

/// Who agreed to a reading, and what is read by whom.
#[derive(Debug, Clone, Copy)]
pub struct Agreed<'a> {
    pub harness: &'a str,
    pub reader: &'a str,
    pub at: &'a str,
    pub by: &'a str,
}

/// Begins the reading that was measured, unless there is one already: then that
/// one is given back.
pub fn begin(conn: &Connection, agreed: Agreed<'_>, m: &Measured) -> Result<Reading> {
    if let Some(there) = reading_of(conn, agreed.harness)? {
        return Ok(there);
    }
    ensure!(m.is_enough(), "there are too few old sessions to read");
    conn.execute(
        "INSERT INTO first_readings (harness, reader, agreed_at, agreed_by, parts, part, wanted)
         VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)",
        params![
            agreed.harness,
            agreed.reader,
            agreed.at,
            agreed.by,
            m.parts.len() as i64,
            m.wanted as i64
        ],
    )?;
    let id = conn.last_insert_rowid();
    let mut line = conn.prepare(
        "INSERT INTO first_lines (reading, part, line, kind, observation, times)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for (p, pieces) in m.parts.iter().enumerate() {
        for (n, piece) in pieces.iter().enumerate() {
            let mut put = |kind: &str, of: i64, times: usize| {
                let (p, n) = (p as i64 + 1, n as i64 + 1);
                line.execute(params![id, p, n, kind, of, times as i64])
            };
            match piece {
                Piece::Said {
                    typed,
                    before,
                    after,
                } => {
                    put("typed", *typed, 1)?;
                    for (kind, of) in [("before", before), ("after", after)] {
                        if let Some(of) = of {
                            put(kind, *of, 1)?;
                        }
                    }
                }
                Piece::Ran { last, sessions } => {
                    put("ran", *last, *sessions)?;
                }
            }
        }
    }
    let mut session = conn
        .prepare("INSERT INTO first_sessions (harness, session_id, reading) VALUES (?1, ?2, ?3)")?;
    for s in &m.choice.sessions {
        session.execute(params![agreed.harness, s, id])?;
    }
    match reading_of(conn, agreed.harness)? {
        Some(r) => Ok(r),
        None => bail!("the reading was not kept"),
    }
}

/// The pieces of one part, in their order.
fn pieces(conn: &Connection, reading: i64, part: usize) -> Result<Vec<Piece>> {
    let mut stmt = conn.prepare_cached(
        "SELECT line, kind, observation, times FROM first_lines
          WHERE reading = ?1 AND part = ?2 ORDER BY line, kind DESC",
    )?;
    let rows = stmt.query_map(params![reading, part as i64], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)? as usize,
        ))
    })?;
    // `typed` comes first of a line: the kinds are read from the end of the
    // alphabet.
    let mut out: Vec<Piece> = Vec::new();
    for row in rows {
        let (_, kind, of, times) = row?;
        match (kind.as_str(), out.last_mut()) {
            ("ran", _) => out.push(Piece::Ran {
                last: of,
                sessions: times,
            }),
            ("typed", _) => out.push(Piece::Said {
                typed: of,
                before: None,
                after: None,
            }),
            ("before", Some(Piece::Said { before, .. })) => *before = Some(of),
            ("after", Some(Piece::Said { after, .. })) => *after = Some(of),
            _ => {}
        }
    }
    Ok(out)
}

/// The row a line of a part shows, unless it is gone or may not be read now.
fn row(conn: &Connection, id: i64) -> Option<Row> {
    let row = row_by_id(conn, id).ok().flatten()?;
    super::may_read(&row).then_some(row)
}

/// The current part as the agent reads it. `whole` when its rules were not
/// shown in this run.
pub fn shown(conn: &Connection, r: &Reading, ask: &Ask, whole: bool) -> Result<String> {
    let pieces = pieces(conn, r.id, r.part)?;
    let row = |id: i64| row(conn, id);
    let projects: Vec<Option<String>> = pieces
        .iter()
        .filter_map(|p| row(p.rests_on()))
        .map(|r| r.project)
        .collect();
    let taken = with_a_note(conn, &projects)?;
    let body = body(r.part, &pieces, &row);
    Ok(text(ask, &r.place(), whole, &taken, &body))
}

/// The subjects of these projects that have a current note, the newest first in
/// each.
fn with_a_note(conn: &Connection, projects: &[Option<String>]) -> Result<Vec<Taken>> {
    let mut out = Vec::new();
    let mut had: Vec<&str> = Vec::new();
    let mut stmt = conn.prepare_cached(
        "SELECT subject, COALESCE(headline, '') FROM insights
          WHERE project = ?1 AND subject IS NOT NULL AND status = 'active'
            AND superseded_by IS NULL AND origin = 'ledger'
          ORDER BY id DESC LIMIT 10",
    )?;
    for project in projects.iter().flatten() {
        if had.contains(&project.as_str()) {
            continue;
        }
        had.push(project);
        let rows = stmt.query_map([project], |r| {
            Ok(Taken {
                project: project.clone(),
                subject: r.get(0)?,
                headline: r.get(1)?,
            })
        })?;
        out.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
    }
    Ok(out)
}

/// One note as the agent wrote it into its file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Given {
    from: String,
    headline: String,
    subject: String,
    story: String,
    files: Vec<String>,
}

impl Given {
    fn read(v: &Value) -> Given {
        let text = |v: &Value| match v {
            Value::String(s) => s.trim().to_string(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        };
        // Of several pieces a note can rest on, the first is the newest.
        let from = match &v["from"] {
            Value::Array(a) => a.first().map(text).unwrap_or_default(),
            one => text(one),
        };
        let files = v["files"].as_array().into_iter().flatten();
        Given {
            from,
            headline: text(&v["headline"]),
            subject: text(&v["subject"]),
            story: text(&v["story"]),
            files: files.map(text).filter(|f| !f.is_empty()).collect(),
        }
    }
}

/// What saving a part came to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Saved {
    /// The number of each note that was saved, and its headline.
    pub notes: Vec<(i64, String)>,
    /// What was not saved, by its place in the file from one, its subject, and
    /// why.
    pub refused: Vec<(usize, String, String)>,
    /// Files named by a note that git does not know: the note is kept without
    /// them.
    pub without: Vec<String>,
    /// The part was saved before this. Nothing of this file was.
    pub again: bool,
}

/// How a tool is called where a person reads it.
pub type Named<'a> = &'a dyn Fn(&str) -> String;

/// Saves the notes of part `part` and goes on to the next, in the caller's
/// transaction.
pub fn save(
    conn: &Connection,
    install: &Install,
    r: &Reading,
    part: usize,
    notes: &[Value],
    named: Named<'_>,
) -> Result<Saved> {
    let mut out = Saved::default();
    // The last part stays open for what was refused of it.
    let is_after = r.is_finished() && part == r.parts;
    if part != r.part && !is_after {
        out.again = true;
        return Ok(out);
    }
    let count = "SELECT COUNT(*) FROM first_notes WHERE reading = ?1";
    let mut have: usize = conn.query_row(count, [r.id], |row| row.get::<_, i64>(0))? as usize;
    for (n, v) in notes.iter().enumerate() {
        let given = Given::read(v);
        let one = || one(conn, install, r, part, &given, have, named);
        let refused = match record::attempt(conn, one) {
            Ok(Ok((id, without))) => {
                have += 1;
                out.notes.push((id, given.headline.clone()));
                out.without.extend(without);
                continue;
            }
            Ok(Err(why)) => why,
            // A ledger that cannot be written is no fault of the note.
            Err(e) if e.chain().any(|c| c.is::<rusqlite::Error>()) => return Err(e),
            Err(e) => format!("{e:#}"),
        };
        out.refused.push((n + 1, given.subject, refused));
    }
    let next = (r.part + 1).min(r.parts);
    let is_last = r.part == r.parts;
    conn.execute(
        "UPDATE first_readings SET part = ?2, finished_at = COALESCE(finished_at, ?3)
          WHERE id = ?1",
        params![r.id, next as i64, is_last.then(utcnow_iso)],
    )?;
    Ok(out)
}

/// Saves one note, or says why not. The second value of a saved one is the files
/// it named that git does not know.
fn one(
    conn: &Connection,
    install: &Install,
    r: &Reading,
    part: usize,
    given: &Given,
    have: usize,
    named: Named<'_>,
) -> Result<std::result::Result<(i64, Vec<String>), String>> {
    macro_rules! refuse {
        ($($why:tt)*) => { return Ok(Err(format!($($why)*))) };
    }
    let Some((piece, main)) = piece_named(conn, r, part, &given.from)? else {
        refuse!(
            "from is {:?}: name the number in front of a piece you were shown, like {part}.1",
            given.from
        );
    };
    if let Some(why) = crate::subject::headline_refusal(Some(&given.headline)) {
        refuse!("{why}");
    }
    let subject = match crate::subject::normalise(&given.subject) {
        Ok(s) => s,
        Err(why) => refuse!("{why}"),
    };
    if given.story.is_empty() {
        refuse!("story is missing: say what holds and why");
    }
    if crate::refs::has_line(&given.story) {
        refuse!("the story has a refs line: leave it out");
    }
    let all = [
        &given.headline,
        &given.subject,
        &given.story,
        &given.files.join(" "),
    ];
    if let Some(kind) = all
        .iter()
        .find_map(|t| crate::read::redact::scan_content_secrets(t))
    {
        refuse!("it holds what looks like a credential ({kind}): write it without");
    }
    let most = most(r.wanted);
    if have >= most {
        refuse!("{most} notes are saved, and that is the most of one reading");
    }
    if let Some((id, headline)) = current(conn, main.project.as_deref(), &subject)? {
        refuse!(
            "{subject} has a note already, #{id} {}. The parts run newest first, so that one stands",
            crate::words::quote(&crate::words::clip(&headline, 80))
        );
    }
    let mut files = Vec::new();
    let mut without = Vec::new();
    for f in &given.files {
        match crate::files::declare(f, Some(&main.folder)) {
            Ok(d) => files.push(d),
            Err(_) => without.push(f.clone()),
        }
    }
    let story = format!(
        "{}\n\n{}",
        given.story.trim_end(),
        origin(&piece, &main, &named(&r.harness))
    );
    let saved = record::save(
        conn,
        install,
        &NewNote {
            story: &story,
            headline: Some(given.headline.trim()),
            subject: Some(&subject),
            project: main.project.as_deref(),
            note_type: NOTE_TYPE,
            files: &files,
            harness: Some(&r.reader),
            // Always in the personal core, whatever core the repository names:
            // one person's old sessions do not reach a team by one yes.
            named: None,
            ..NewNote::default()
        },
    )?;
    conn.execute(
        "INSERT INTO first_notes (note_id, reading, harness, session_id, happened_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            saved.id,
            r.id,
            r.harness,
            main.session,
            iso_of_micros(main.at)
        ],
    )?;
    let logged = crate::refs::Logged {
        folder: Some(&main.folder),
        harness: Some(&r.reader),
        note_id: Some(saved.id),
        ..Default::default()
    };
    crate::refs::log_attempt(conn, crate::refs::Attempt::NoneDeclared, &logged)?;
    Ok(Ok((saved.id, without)))
}

/// The sentence crag puts under a note, so that nobody takes it for one that was
/// written that day.
fn origin(piece: &Piece, main: &Row, tool: &str) -> String {
    let now = crate::clock::day_in_words(crate::store::stamp::now_micros());
    let day = crate::clock::day_in_words(main.at);
    match piece {
        Piece::Said { .. } => format!(
            "Written afterwards on {now} from {} session of {day}.",
            crate::words::a(tool)
        ),
        Piece::Ran { sessions, .. } => format!(
            "Written afterwards on {now} from a command {tool} ran in {sessions} sessions, \
             the last on {day}."
        ),
    }
}

/// The piece `from` names, when it is of this part or of one before it.
fn piece_named(
    conn: &Connection,
    r: &Reading,
    part: usize,
    from: &str,
) -> Result<Option<(Piece, Row)>> {
    let numbers = from
        .split_once('.')
        .and_then(|(p, n)| Some((p.parse::<usize>().ok()?, n.parse::<usize>().ok()?)));
    let Some((p, n)) = numbers.filter(|(p, n)| *p >= 1 && *p <= part && *n >= 1) else {
        return Ok(None);
    };
    let Some(piece) = pieces(conn, r.id, p)?.into_iter().nth(n - 1) else {
        return Ok(None);
    };
    Ok(row(conn, piece.rests_on()).map(|row| (piece, row)))
}

/// The note that is current on `subject` in `project`, in any core: also one a
/// session saved itself or a colleague's.
fn current(
    conn: &Connection,
    project: Option<&str>,
    subject: &str,
) -> Result<Option<(i64, String)>> {
    let note = conn
        .prepare_cached(
            "SELECT id, COALESCE(headline, '') FROM insights
              WHERE subject = ?1 AND COALESCE(project, '') = COALESCE(?2, '')
                AND status = 'active' AND origin = 'ledger'
              ORDER BY superseded_by IS NOT NULL, id DESC LIMIT 1",
        )?
        .query_row(params![subject, project], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(note)
}

/// A first note as it stands now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub id: i64,
    pub reading: i64,
    pub project: Option<String>,
    pub headline: String,
    /// The tool of the session it is from, and when that was.
    pub harness: String,
    pub happened_at: String,
    /// Another note on its subject has taken its place.
    pub replaced: bool,
}

/// The first notes that are still there, in the order they were written.
pub fn notes(conn: &Connection) -> Result<Vec<Note>> {
    let mut stmt = conn.prepare(
        "SELECT f.note_id, f.reading, i.project, COALESCE(i.headline, ''), f.harness,
                f.happened_at, i.superseded_by IS NOT NULL
           FROM first_notes f JOIN insights i ON i.id = f.note_id
          WHERE i.status = 'active' ORDER BY f.note_id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Note {
            id: r.get(0)?,
            reading: r.get(1)?,
            project: r.get(2)?,
            headline: r.get(3)?,
            harness: r.get(4)?,
            happened_at: r.get(5)?,
            replaced: r.get(6)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The tool and the time of the session note `id` was written from afterwards.
/// `None` for every note that was saved in its own session.
pub fn written_from(conn: &Connection, id: i64) -> Result<Option<(String, String)>> {
    Ok(conn
        .prepare_cached("SELECT harness, happened_at FROM first_notes WHERE note_id = ?1")?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?)
}

/// Takes first notes back: those in `which`, or with none given all of them, and
/// with them what was agreed to be read. Gives how many went.
pub fn undo(conn: &Connection, install: &Install, which: &[i64]) -> Result<usize> {
    let there = notes(conn)?;
    for id in which {
        ensure!(
            there.iter().any(|n| n.id == *id),
            "#{id} is not one of the first notes: `crag first-notes` lists them"
        );
    }
    let mut gone = 0;
    for note in there {
        if which.is_empty() || which.contains(&note.id) {
            record::delete(conn, install, note.id)?;
            conn.execute("DELETE FROM first_notes WHERE note_id = ?1", [note.id])?;
            gone += 1;
        }
    }
    if which.is_empty() {
        conn.execute_batch(
            "DELETE FROM first_lines; DELETE FROM first_sessions; DELETE FROM first_notes;",
        )?;
        conn.execute(
            "UPDATE first_readings SET undone_at = ?1 WHERE undone_at IS NULL",
            [utcnow_iso()],
        )?;
    }
    Ok(gone)
}
