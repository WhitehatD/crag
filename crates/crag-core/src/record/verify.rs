//! The full check of a core: every signature, link and word, and everything the
//! ledger keeps because it follows from them. Nothing else checks what is
//! stored twice, so this is what finds a ledger that was damaged or changed.
//!
//! It holds one entry at a time, the writers, the seats and which seat each
//! removal ends, whatever the length of the record.

use super::accept::{self, End};
use super::file::{take_in, Imported, Meant};
use super::write::is_failure;
use super::{begin, core_id, core_name, entry_of, id_of, number, one_moment, rest_of};
use super::{server, state_of, who};
use crate::private_file;
use crate::store::schema;
use anyhow::{bail, ensure, Context, Result};
use crag_crypto::encoding::hex;
use crag_record::{Header, Id, Kind, Late, LetIn, Payload, Role, State};
use rusqlite::{Connection, OptionalExtension};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::BufReader;
use std::path::{Path, PathBuf};

/// The most damaged entries that are named.
const NAMED: usize = 20;

/// An entry that is not here and that another one points to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    /// The start of its id.
    pub id: String,
    /// The label of its writer, and the number it has among theirs, when that is known.
    pub of: Option<(String, u32)>,
}

/// What a full check found. Only [`Verified::damage`] is a failure. The rest is
/// what is worth knowing about a core in which everything verifies.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Verified {
    pub core: String,
    /// `None` for a core in which nothing is signed.
    pub id: Option<Id>,
    pub entries: usize,
    /// How many keys signed them.
    pub writers: usize,
    /// What does not verify, and why: the first few, and how many there are.
    pub damage: Vec<String>,
    pub damaged: usize,
    /// Notes whose place was worked out from dates when they were signed.
    pub migrated: usize,
    pub moved: usize,
    /// Notes whose place is known and whose signature came later.
    pub late: usize,
    /// Entries that do not count, by why.
    pub unadmitted: usize,
    pub after_removal: usize,
    pub not_permitted: usize,
    pub not_understood: usize,
    pub waiting: usize,
    /// The entries they wait for, the first few.
    pub missing: Vec<Missing>,
    /// The seats a waiting entry ends once what it waits for comes, by label.
    pub removals_waiting: Vec<String>,
    /// Each key that signed two entries with one number: the first characters
    /// of the key, the label of its seat, and the number.
    pub forks: Vec<(String, String, u32)>,
    /// Notes without words that no deletion speaks of.
    pub wordless: usize,
}

impl Verified {
    fn damaged(&mut self, what: String) {
        self.damaged += 1;
        if self.damage.len() < NAMED {
            self.damage.push(what);
        }
    }
}

/// Checks core `core` as it is at one moment.
pub fn verify(conn: &Connection, core: i64) -> Result<Verified> {
    let _one_moment = one_moment(conn)?;
    let mut done = Verified {
        core: core_name(conn, core)?,
        id: core_id(conn, core)?,
        ..Verified::default()
    };
    let Some(id) = done.id else {
        return Ok(done);
    };
    let mut derived = Derived::default();
    let mut stmt =
        conn.prepare("SELECT n FROM record_entries WHERE core = ?1 ORDER BY height, id")?;
    let mut rows = stmt.query([core])?;
    while let Some(row) = rows.next()? {
        let n: i64 = row.get(0)?;
        done.entries += 1;
        match entry(conn, &id, n, &mut done, &mut derived) {
            Ok(()) => {}
            Err(e) if is_failure(&e) => return Err(e),
            Err(e) => {
                let which = match id_of(conn, n) {
                    Ok(id) => id.short(),
                    Err(_) => format!("number {n}"),
                };
                done.damaged(format!("entry {which}: {e:#}"));
            }
        }
    }
    // What follows from all entries together says nothing once one is damaged.
    if done.damaged == 0 {
        whole(conn, core, &mut done, &derived)?;
    }
    done.writers = conn.query_row(
        "SELECT COUNT(DISTINCT writer) FROM record_entries WHERE core = ?1",
        [core],
        |r| r.get(0),
    )?;
    done.wordless = server::wordless(conn, core)?;
    done.missing = missing(conn, core)?;
    for (key, label, fork) in who::forks(conn, core)? {
        done.forks.push((key, label.unwrap_or_default(), fork));
    }
    Ok(done)
}

/// What entries of a core wait for that is not here. Where the next entry of the same
/// writer is here, it says whose the missing one is.
fn missing(conn: &Connection, core: i64) -> Result<Vec<Missing>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT w.on_id FROM record_waiting w JOIN record_entries e ON e.n = w.n
          WHERE e.core = ?1 AND NOT EXISTS (SELECT 1 FROM record_entries h WHERE h.id = w.on_id)
          ORDER BY w.on_id LIMIT ?2",
    )?;
    let ids = stmt.query_map((core, NAMED as i64), |r| r.get::<_, [u8; 32]>(0))?;
    let mut found = Vec::new();
    for id in ids {
        let id = id?;
        // Bytes 83 to 114 of a header are the id of the entry its writer signed before it.
        let next: Option<([u8; 32], u32)> = conn
            .prepare_cached(
                "SELECT k.key, e.seq FROM record_waiting w JOIN record_entries e ON e.n = w.n
                   JOIN record_writers k ON k.w = e.writer
                  WHERE w.on_id = ?1 AND substr(e.header, 83, 32) = ?1 AND e.seq > 0
                  ORDER BY e.n LIMIT 1",
            )?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let of = match next {
            Some((key, seq)) => {
                let seat = who::seat_with(conn, core, &key)?;
                seat.map(|seat| (seat.label, seq - 1))
            }
            None => None,
        };
        let id = Id(id).short();
        found.push(Missing { id, of });
    }
    Ok(found)
}

/// What the entries say about keys and seats, to compare with what the ledger
/// keeps of it.
#[derive(Default)]
struct Derived {
    /// The first entry, in the order of places, that lets each key in.
    let_in: HashMap<[u8; 32], i64>,
    /// The label of each seat by the entry that made it, and whether it is an
    /// owner's.
    seats: HashMap<i64, (String, bool)>,
}

/// Checks one entry: alone, against the columns that repeat its header, and by
/// rules 1 to 7. What it links to comes before it in this order, or is missing.
fn entry(
    conn: &Connection,
    core: &Id,
    n: i64,
    done: &mut Verified,
    derived: &mut Derived,
) -> Result<()> {
    let stored = entry_of(conn, n)?;
    let (id, header) = stored.check(core)?;
    type Row = (
        [u8; 32],
        u8,
        u32,
        u32,
        [u8; 32],
        i64,
        Option<i64>,
        Option<i64>,
    );
    let (row_id, kind, seq, height, writer, state, seat, about): Row = conn
        .prepare_cached(
            "SELECT e.id, e.kind, e.seq, e.height, w.key, e.state, e.seat, e.about
               FROM record_entries e JOIN record_writers w ON w.w = e.writer AND w.core = e.core
              WHERE e.n = ?1",
        )?
        .query_row([n], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            ))
        })?;
    ensure!(
        (Id(row_id), kind, seq, height, writer)
            == (id, header.kind, header.seq, header.height, header.writer),
        "its row does not say what its header says"
    );

    let found = accept::judged(conn, n)?;
    let state = state_of(state)?;
    // Whether a removal ends it is asked of all of them together.
    let same = match found.state {
        State::Counts => matches!(state, State::Counts | State::AfterRemoval),
        expected => state == expected,
    };
    ensure!(same, "it is kept as something else than the rules say");
    let refers = matches!(
        header.known(),
        Some(Kind::Relation | Kind::Deletion | Kind::Ask)
    );
    let to = match header.parents.first() {
        Some(first) if refers && state != State::Waits => number(conn, first)?,
        _ => None,
    };
    ensure!(
        (seat, about) == (found.seat, to),
        "its row names other entries than its header"
    );

    match state {
        State::Counts => {}
        State::Waits => {
            done.waiting += 1;
            let waits = "SELECT 1 FROM record_waiting WHERE n = ?1";
            let noted = conn.prepare_cached(waits)?.exists([n])?;
            ensure!(noted, "it waits, and nothing says for what");
            if header.known() == Some(Kind::WriterRemoved) {
                if let Some(label) = removes(conn, n, &header)? {
                    done.removals_waiting.push(label);
                }
            }
        }
        State::Unadmitted => done.unadmitted += 1,
        State::AfterRemoval => done.after_removal += 1,
        State::NotPermitted => done.not_permitted += 1,
        State::NotUnderstood => done.not_understood += 1,
    }

    let admitted = matches!(state, State::Counts | State::AfterRemoval);
    match header.known() {
        Some(Kind::Genesis) if found.seat.is_some() => {
            let label = match accept::words(conn, n, &header)? {
                Some(Payload::Genesis(genesis)) => genesis.label,
                _ => String::new(),
            };
            derived.let_in.entry(header.writer).or_insert(n);
            derived.seats.insert(n, (label, true));
        }
        Some(Kind::Writer) if admitted => match &found.let_in {
            Some(LetIn::Added { key, role, label }) => {
                derived.let_in.entry(*key).or_insert(n);
                let owner = *role == Role::Owner;
                derived.seats.insert(n, (label.clone(), owner));
            }
            Some(LetIn::Continues { key }) => {
                derived.let_in.entry(*key).or_insert(n);
            }
            None => {}
        },
        Some(Kind::Note) => late(conn, n, &header, done)?,
        _ => {}
    }
    Ok(())
}

/// Counts a note that was signed some time after it was saved.
fn late(conn: &Connection, n: i64, header: &Header, done: &mut Verified) -> Result<()> {
    let sql = "SELECT e.payload FROM record_entries e JOIN note_origin o ON o.entry = e.n
                WHERE e.n = ?1 AND e.payload IS NOT NULL";
    let stored: Option<Vec<u8>> = conn
        .prepare_cached(sql)?
        .query_row([n], |r| r.get(0))
        .optional()?;
    let entered = match stored {
        Some(stored) => rest_of(&stored, header)?.entered,
        None => None,
    };
    match entered {
        Some(Late::Migration) => done.migrated += 1,
        Some(Late::Moved) => done.moved += 1,
        Some(Late::Late) => done.late += 1,
        None => {}
    }
    Ok(())
}

/// The label of the seat a removal names.
fn removes(conn: &Connection, n: i64, header: &Header) -> Result<Option<String>> {
    let Some(Payload::WriterRemoved(removed)) = accept::words(conn, n, header)? else {
        return Ok(None);
    };
    Ok(conn
        .prepare_cached(
            "SELECT s.label FROM record_seats s JOIN record_entries e ON e.n = s.n
              WHERE e.id = ?1 AND e.core = (SELECT core FROM record_entries WHERE n = ?2)",
        )?
        .query_row(rusqlite::params![removed.seat.0, n], |r| r.get(0))
        .optional()?)
}

/// Checks what follows from all entries together: the removals, the seats, the
/// keys and their forks, and that what is deleted is erased.
fn whole(conn: &Connection, core: i64, done: &mut Verified, derived: &Derived) -> Result<()> {
    let (ends, floor) = accept::ends(conn, core)?;
    let mut wrong: Vec<i64> = Vec::new();
    for end in &ends {
        if end.cut != end.was_cut {
            let id = id_of(conn, end.n)?.short();
            done.damaged(format!(
                "the seat made by entry {id} is kept as another one"
            ));
        }
        wrong.extend(accept::wrong(conn, end)?);
    }
    let cut: Vec<i64> = ends.iter().map(|end: &End| end.n).collect();
    let mut others = conn.prepare(
        "SELECT n FROM record_entries
          WHERE core = ?1 AND state = 3 AND seat NOT IN (SELECT value FROM json_each(?2))",
    )?;
    for n in others.query_map((core, serde_json::to_string(&cut)?), |r| r.get(0))? {
        wrong.push(n?);
    }
    for n in wrong {
        let id = id_of(conn, n)?.short();
        done.damaged(format!(
            "entry {id}: whether it counts is not what the removals say"
        ));
    }
    let kept: u32 = conn.query_row("SELECT epoch_floor FROM cores WHERE n = ?1", [core], |r| {
        r.get(0)
    })?;
    if kept < floor {
        done.damaged(format!(
            "a removal asks for key {floor}, and the core is at {kept}"
        ));
    }

    let mut seats = conn.prepare("SELECT n, label, owner FROM record_seats WHERE core = ?1")?;
    let mut rows = seats.query([core])?;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        count += 1;
        let n: i64 = row.get(0)?;
        let seat = (row.get(1)?, row.get(2)?);
        if derived.seats.get(&n) != Some(&seat) {
            done.damaged(format!("the seat {:?} is not one an entry made", seat.0));
        }
    }
    if count != derived.seats.len() {
        done.damaged("a seat an entry made is missing".into());
    }

    let mut keys = conn.prepare(
        "SELECT w.key, w.let_in, w.fork,
                (SELECT MIN(seq) FROM (SELECT seq FROM record_entries WHERE writer = w.w
                                        GROUP BY seq HAVING COUNT(*) > 1))
           FROM record_writers w WHERE w.core = ?1",
    )?;
    let mut rows = keys.query([core])?;
    while let Some(row) = rows.next()? {
        let key: [u8; 32] = row.get(0)?;
        let let_in: Option<i64> = row.get(1)?;
        let forks: [Option<u32>; 2] = [row.get(2)?, row.get(3)?];
        if let_in != derived.let_in.get(&key).copied() || forks[0] != forks[1] {
            let key = hex(&key[..4]);
            done.damaged(format!(
                "what is kept of key {key} is not what the entries say"
            ));
        }
    }

    let mut erased = conn.prepare(
        "SELECT DISTINCT e.n FROM record_entries d JOIN record_entries e ON e.n = d.about
          WHERE d.core = ?1 AND d.kind = 5 AND d.state = 0 AND e.payload IS NOT NULL",
    )?;
    for n in erased.query_map([core], |r| r.get(0))? {
        let id = id_of(conn, n?)?.short();
        done.damaged(format!(
            "entry {id} is deleted, and its words are still here"
        ));
    }
    Ok(())
}

// --- A file

/// Checks the core in a file as if it were one of this machine, in a ledger of
/// its own that is gone afterwards. What the file should be is asked of `ours`,
/// this machine's ledger, when there is one.
pub fn verify_file(
    file: &Path,
    ours: Option<&Connection>,
    meant: Meant,
) -> Result<(Imported, Verified)> {
    let input = File::open(file).with_context(|| format!("opening {}", file.display()))?;
    let temporary = Temporary::beside(file)?;
    let conn = Connection::open(&temporary.0)?;
    // Nobody needs this ledger after a power cut.
    conn.pragma_update(None, "synchronous", "OFF")?;
    schema::ensure(&conn)?;
    let change = begin(&conn)?;
    let imported = take_in(&change, ours, BufReader::new(input), meant)?;
    change.commit()?;
    let mut verified = verify(&conn, imported.n)?;
    if let Some(name) = &imported.named {
        verified.core.clone_from(name);
    }
    Ok((imported, verified))
}

/// A ledger that is removed with this.
struct Temporary(PathBuf);

impl Temporary {
    /// An empty one beside `file`, or in the system's temporary folder when
    /// nothing can be made there. Only this account can read it: it will hold
    /// every word of the core.
    fn beside(file: &Path) -> Result<Temporary> {
        let mut name = file.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".checking-{}", std::process::id()));
        let places = [file.with_file_name(&name), std::env::temp_dir().join(&name)];
        let mut why = None;
        for path in places {
            if path.exists() {
                continue;
            }
            // An empty file is an empty ledger, and says whether one can be made.
            let made = private_file::new_database(&path)
                .and_then(|()| OpenOptions::new().append(true).create(true).open(&path));
            match made {
                Ok(_) => return Ok(Temporary(path)),
                Err(e) => why = Some(e),
            }
        }
        match why {
            Some(why) => Err(why).context("no ledger can be made to check the file in"),
            None => bail!("a check of this file is running already"),
        }
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        for more in ["", "-journal", "-wal", "-shm"] {
            let mut path = self.0.clone().into_os_string();
            path.push(more);
            let _ = std::fs::remove_file(path);
        }
    }
}
