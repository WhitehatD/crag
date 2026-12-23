//! A core as a file: a line that names it, then every entry on a line of its
//! own, in the order of their places. There is one file for a set of entries,
//! so two copies that hold the same write the same bytes.

use super::accept::{take, Taken};
use super::{core_id, core_name, entry_of, one_moment, within};
use crate::cores::{self, Named};
use anyhow::{anyhow, bail, ensure, Context, Result};
use crag_record::{line, Entry, Header, Id, Kind, Payload, Place, PAYLOAD_MAX};
use rusqlite::{params, Connection, OptionalExtension};
use std::io::{BufRead, Read, Seek, Write};

/// Writes core `core` as a file, as it is at one moment. Every entry's words are
/// checked against what was signed on the way. Returns how many there are.
pub fn export(conn: &Connection, core: i64, out: &mut impl Write) -> Result<usize> {
    export_some(conn, core, out, |_| true)
}

/// [`export`] of the entries whose number is one to `keep`.
pub fn export_some(
    conn: &Connection,
    core: i64,
    out: &mut impl Write,
    keep: impl Fn(i64) -> bool,
) -> Result<usize> {
    let _one_moment = one_moment(conn)?;
    let Some(id) = core_id(conn, core)? else {
        bail!("nothing in {} is signed yet", core_name(conn, core)?);
    };
    writeln!(out, "{}", line::write_head(&id))?;
    let mut stmt =
        conn.prepare("SELECT n FROM record_entries WHERE core = ?1 ORDER BY height, id")?;
    let mut rows = stmt.query([core])?;
    let mut written = 0;
    while let Some(row) = rows.next()? {
        let n = row.get(0)?;
        if !keep(n) {
            continue;
        }
        out.write_all(&line::write(&entry_of(conn, n)?))?;
        out.write_all(b"\n")?;
        written += 1;
    }
    Ok(written)
}

/// What says which core a file should be. Its name says nothing: anyone can make
/// a core with any name, and every signature in it verifies.
#[derive(Debug, Clone, Copy, Default)]
pub struct Meant<'a> {
    /// The id a person gave.
    pub id: Option<Id>,
    /// What `.crag/core` says where the command was given.
    pub named: Option<&'a Named>,
}

/// What an import did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    /// The core's number here.
    pub n: i64,
    pub id: Id,
    /// What this machine calls it, and what it was called when it was made, when
    /// the file says so and that is understood.
    pub core: String,
    pub named: Option<String>,
    /// Whether something other than the file says that this is the core meant.
    pub is_vouched: bool,
    /// New entries here, by kind.
    pub notes: usize,
    pub relations: usize,
    pub deletions: usize,
    pub asks: usize,
    pub others: usize,
    /// How many were here.
    pub known: usize,
    /// How many entries of the core wait for one that is not here.
    pub waiting: usize,
}

/// Takes in every entry of a file, or nothing when one line is not what `export`
/// writes. A core this machine does not have is added.
pub fn import(conn: &Connection, input: impl BufRead + Seek, meant: Meant) -> Result<Imported> {
    within(conn, |conn| take_in(conn, Some(conn), input, meant))
}

/// [`import`] into `conn`, in the caller's change. What the file should be is
/// asked of the ledger `ours`, when there is one.
pub(super) fn take_in(
    conn: &Connection,
    ours: Option<&Connection>,
    input: impl BufRead + Seek,
    meant: Meant,
) -> Result<Imported> {
    let mut lines = Lines { input, number: 0 };
    let id = lines.head()?;

    let mut next = lines.entry(&id)?;
    // Its header alone says that an entry is the first of its core. The words can
    // be ones of a later version, and all that follows counts the same.
    let is_first = |entry: &&Checked| entry.header.known() == Some(Kind::Genesis);
    let first = next.as_ref().filter(is_first);
    let named = first.and_then(name_of);
    let is_vouched = compare(ours, &id, named.as_deref(), meant)?;
    let n = match cores::with_id(conn, &id)? {
        Some(n) => n,
        None if first.is_some() => {
            // One whose name cannot be read is called by its id.
            cores::arrive(conn, &id, named.as_deref().unwrap_or_default())?
        }
        None => bail!(
            "this machine does not have core {id}, and the file does not start with its first \
             entry: nothing in it could count"
        ),
    };
    if meant.id.is_some() {
        cores::confirm(conn, n)?;
    }

    let mut done = Imported {
        n,
        id,
        core: core_name(conn, n)?,
        named,
        is_vouched,
        notes: 0,
        relations: 0,
        deletions: 0,
        asks: 0,
        others: 0,
        known: 0,
        waiting: 0,
    };
    let mut last: Option<Place> = None;
    while let Some(Checked { id, header, entry }) = next {
        let place = Place {
            height: header.height,
            id,
        };
        ensure!(
            last.is_none_or(|last| last < place),
            "line {}: the lines are not in order",
            lines.number
        );
        last = Some(place);
        let count = match (take(conn, n, &id, &header, &entry, 0)?, header.known()) {
            (Taken::Known, _) => &mut done.known,
            (_, Some(Kind::Note)) => &mut done.notes,
            (_, Some(Kind::Relation)) => &mut done.relations,
            (_, Some(Kind::Deletion)) => &mut done.deletions,
            (_, Some(Kind::Ask)) => &mut done.asks,
            _ => &mut done.others,
        };
        *count += 1;
        next = lines.entry(&done.id)?;
    }
    if has_ended_deletions(conn, n)? {
        // A note stands before its deletion in the file, and that before the
        // removal of whoever signed it. By then the words are erased here, and
        // the file still has them.
        lines.number = 0;
        lines.input.rewind()?;
        lines.head()?;
        while let Some(Checked { id, header, entry }) = lines.entry(&done.id)? {
            take(conn, n, &id, &header, &entry, 0)?;
        }
    }
    done.waiting = conn.query_row(
        "SELECT COUNT(*) FROM record_entries WHERE core = ?1 AND state = 1",
        [n],
        |r| r.get(0),
    )?;
    Ok(done)
}

/// Whether a note of the core has no words although no deletion of it counts any
/// more.
fn has_ended_deletions(conn: &Connection, core: i64) -> Result<bool> {
    Ok(conn
        .prepare(
            "SELECT 1 FROM record_entries d JOIN record_entries e ON e.n = d.about
              WHERE d.core = ?1 AND d.kind = 5 AND d.state != 0 AND e.payload IS NULL
                AND NOT EXISTS (SELECT 1 FROM record_entries other
                                 WHERE other.about = e.n AND other.kind = 5 AND other.state = 0)",
        )?
        .exists([core])?)
}

/// Compares the core a file says it is with everything here that says which one
/// is meant. An error when one of them says another. Says whether any says this
/// one.
fn compare(ours: Option<&Connection>, id: &Id, name: Option<&str>, meant: Meant) -> Result<bool> {
    if let Some(given) = meant.id {
        ensure!(given == *id, "this file is of core {id}, not of {given}");
        return Ok(true);
    }
    let name = name.unwrap_or_default();
    let another = |who: &str, other: &str| {
        anyhow!(
            "this file is of core {id}, which calls itself {name:?}. {who} {other}: that is \
             another core. If this one is meant, say so with --core {id}"
        )
    };
    let mut is_vouched = false;
    if let Some((named, given)) = meant.named.and_then(|named| Some((named, named.id?))) {
        if given == *id {
            is_vouched = true;
        } else if named.name == name {
            return Err(another(
                "Here .crag/core says that core has the id",
                &given.to_string(),
            ));
        }
    }
    let Some(ours) = ours else {
        return Ok(is_vouched);
    };
    let known: Option<bool> = ours
        .query_row("SELECT confirmed FROM cores WHERE id = ?1", [id.0], |r| {
            r.get(0)
        })
        .optional()?;
    if let Some(confirmed) = known {
        return Ok(is_vouched || confirmed);
    }
    let same_name: Option<Option<[u8; 32]>> = ours
        .query_row("SELECT id FROM cores WHERE name = ?1", params![name], |r| {
            r.get(0)
        })
        .optional()?;
    match same_name {
        None => Ok(is_vouched),
        Some(None) => Err(another(
            "The core this machine calls that",
            "has no entry yet",
        )),
        Some(Some(other)) => Err(another(
            "The one this machine calls that has the id",
            &Id(other).to_string(),
        )),
    }
}

/// What the first entry of a core calls it. `None` when its words are not
/// understood.
fn name_of(first: &Checked) -> Option<String> {
    let words = crag_record::json::decode(&first.entry.body.as_ref()?.payload).ok()?;
    match Payload::read(Kind::Genesis, &words, 0) {
        Ok(Payload::Genesis(genesis)) => Some(genesis.name),
        _ => None,
    }
}

/// An entry that passed [`Entry::check`], with what that gave.
struct Checked {
    id: Id,
    header: Header,
    entry: Entry,
}

/// The most bytes in a line: the longest words, and more than everything around
/// them takes.
const LINE_MAX: usize = PAYLOAD_MAX + 16 * 1024;

/// Reads a file line by line, and holds one of them at a time.
struct Lines<R> {
    input: R,
    /// The line read last, counted from 1.
    number: usize,
}

impl<R: BufRead> Lines<R> {
    /// The core the first line names.
    fn head(&mut self) -> Result<Id> {
        let head = self.next()?.context("the file is empty")?;
        let head = std::str::from_utf8(&head).map_err(|_| anyhow!("line 1: it is not UTF-8"))?;
        line::read_head(head).map_err(|why| anyhow!("line 1: {why}"))
    }

    /// The next line without its end; `None` after the last.
    fn next(&mut self) -> Result<Option<Vec<u8>>> {
        let mut line = Vec::new();
        let most = LINE_MAX as u64 + 1;
        self.input
            .by_ref()
            .take(most)
            .read_until(b'\n', &mut line)?;
        if line.is_empty() {
            return Ok(None);
        }
        self.number += 1;
        if line.pop() != Some(b'\n') {
            let why = if line.len() >= LINE_MAX {
                "it is longer than an entry can be"
            } else {
                "the file ends in the middle of it"
            };
            bail!("line {}: {why}", self.number);
        }
        Ok(Some(line))
    }

    /// The entry on the next line.
    fn entry(&mut self, core: &Id) -> Result<Option<Checked>> {
        let Some(line) = self.next()? else {
            return Ok(None);
        };
        let checked = line::read(&line).and_then(|entry| {
            let (id, header) = entry.check(core)?;
            Ok(Checked { id, header, entry })
        });
        checked
            .map(Some)
            .map_err(|why| anyhow!("line {}: {why}", self.number))
    }
}
