//! What a person is shown of the record: who may write in a core, who wrote a
//! note and over what, and which notes are not signed yet. Nothing here writes.

use super::accept::words;
use super::write::is_failure;
use super::{core_name, header_of, id_of, may_write, note_named, rest_of, state_of, view, Install};
use anyhow::{bail, Context, Result};
use crag_crypto::encoding::hex;
use crag_record::{json, Header, Id, Kind, Late, LetIn, Link, Payload, State};
use rusqlite::{params, Connection, OptionalExtension};

// --- Keys and seats

/// The label of the seat entry `n` was written from. `None` when nobody let its
/// key in.
pub(super) fn label_of(conn: &Connection, n: i64) -> Result<Option<String>> {
    Ok(conn
        .prepare_cached(
            "SELECT s.label FROM record_entries e JOIN record_seats s ON s.n = e.seat WHERE e.n = ?1",
        )?
        .query_row([n], |r| r.get(0))
        .optional()?)
}

/// Who the key that signed entry `n` says it is: its newest identity that counts
/// and has its words.
pub(super) fn identity_of(conn: &Connection, n: i64) -> Result<Vec<Link>> {
    let writer = "SELECT writer FROM record_entries WHERE n = ?1";
    let writer = conn.prepare_cached(writer)?.query_row([n], |r| r.get(0))?;
    said_by(conn, writer)
}

fn said_by(conn: &Connection, writer: i64) -> Result<Vec<Link>> {
    let said: Option<Vec<u8>> = conn
        .prepare_cached(
            "SELECT payload FROM record_entries
              WHERE writer = ?1 AND kind = 6 AND state = 0 AND payload IS NOT NULL
              ORDER BY seq DESC, height DESC, id DESC LIMIT 1",
        )?
        .query_row([writer], |r| r.get(0))
        .optional()?;
    let Some(said) = said else {
        return Ok(Vec::new());
    };
    Ok(
        match Payload::read(Kind::Identity, &json::decode(&said)?, 0)? {
            Payload::Identity(chain) => chain,
            _ => Vec::new(),
        },
    )
}

/// The keys of a core that signed two entries with one number: the first
/// characters of the key, the label of its seat, and the lowest such number.
pub(super) fn forks(conn: &Connection, core: i64) -> Result<Vec<(String, Option<String>, u32)>> {
    let mut stmt = conn.prepare(
        "SELECT w.key, w.fork, (SELECT MIN(n) FROM record_entries WHERE writer = w.w)
           FROM record_writers w WHERE w.core = ?1 AND w.fork IS NOT NULL ORDER BY w.w",
    )?;
    let mut rows = stmt.query([core])?;
    let mut forks = Vec::new();
    while let Some(row) = rows.next()? {
        let label = label_of(conn, row.get(2)?)?;
        forks.push((short(&row.get(0)?), label, row.get(1)?));
    }
    Ok(forks)
}

/// The first characters of a key, which is what people are shown.
fn short(key: &[u8; 32]) -> String {
    hex(&key[..4])
}

/// A key that was used twice, as `crag core writers` and `crag status` say it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Twice {
    pub key: String,
    /// The first number that shows it.
    pub seq: u32,
    /// This ledger did not write the entries from there on, although the key is
    /// its own. Else two entries have the number.
    pub is_elsewhere: bool,
    /// The key came in an invite, and more than one machine used it.
    pub is_invite: bool,
    /// The key that signs since, when it handed its seat over.
    pub since: Option<String>,
}

/// One seat of a core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriterSeen {
    /// What the owner calls it.
    pub label: String,
    pub is_owner: bool,
    /// The key it signs with now, and `None` when only the key of its invite
    /// has the seat.
    pub key: Option<String>,
    pub entries: usize,
    /// How many of them do not count.
    pub uncounted: usize,
    /// When it signed its last entry, by its own clock, in microseconds.
    pub last: Option<u64>,
    /// Who it says it is.
    pub says: Vec<Link>,
    pub is_removed: bool,
    /// A removal of it waits for an entry that is not here, and does not apply
    /// until that comes.
    pub removal_waits: bool,
    pub twice: Vec<Twice>,
}

/// The entry of core `core` a person means: by its id, by at least the first 8
/// characters of that, or by the number of its note, `#12`.
pub fn entry_named(conn: &Connection, core: i64, word: &str) -> Result<Id> {
    let unknown = || {
        format!(
            "{} has no entry {word}",
            core_name(conn, core).unwrap_or_default()
        )
    };
    if let Some(note) = word.strip_prefix('#') {
        let note: i64 = note.parse().with_context(unknown)?;
        let sql = "SELECT e.id FROM note_origin o JOIN record_entries e ON e.n = o.entry
                    WHERE o.note_id = ?1 AND e.core = ?2";
        let id = conn.query_row(sql, [note, core], |r| r.get(0)).optional()?;
        return id.map(Id).with_context(unknown);
    }
    let mut stmt = conn.prepare(
        "SELECT id FROM record_entries
          WHERE core = ?1 AND length(?2) BETWEEN 8 AND 64
            AND substr(lower(hex(id)), 1, length(?2)) = ?2 LIMIT 2",
    )?;
    let found = stmt.query_map(params![core, word], |r| Ok(Id(r.get(0)?)))?;
    match found.collect::<rusqlite::Result<Vec<_>>>()?[..] {
        [] => bail!(unknown()),
        [id] => Ok(id),
        _ => bail!("more than one entry begins with {word}: give more of its id"),
    }
}

/// Everyone who signed something in a core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writers {
    /// The seats, in the order they were made.
    pub seats: Vec<WriterSeen>,
    /// The start of each key nobody let in, and how many entries it signed.
    pub strangers: Vec<(String, usize)>,
}

/// Who may write in a core, and who else tried.
pub fn writers(conn: &Connection, core: i64) -> Result<Writers> {
    let ending = removals_waiting(conn, core)?;
    let mut stmt = conn.prepare(
        "SELECT s.n, s.label, s.owner, s.cut, e.id FROM record_seats s
           JOIN record_entries e ON e.n = s.n
          WHERE s.core = ?1 ORDER BY e.height, e.id",
    )?;
    let mut rows = stmt.query([core])?;
    let mut seats = Vec::new();
    while let Some(row) = rows.next()? {
        let n: i64 = row.get(0)?;
        let keys = keys_of(conn, core, n)?;
        let current = keys.last();
        // Beside MAX, SQLite gives the other columns of the row that has it.
        let (entries, uncounted, last): (usize, Option<usize>, Option<Vec<u8>>) = conn
            .prepare_cached(
                "SELECT COUNT(*), SUM(state != 0), header, MAX(height) FROM record_entries
                  WHERE core = ?1 AND seat = ?2",
            )?
            .query_row(params![core, n], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let last = last.map(|header| Header::from_bytes(&header)).transpose()?;
        let invited = keys.len() == 1 && entries == 0;
        let mut twice = Vec::new();
        for key in &keys {
            twice.extend(key.twice(conn)?);
        }
        seats.push(WriterSeen {
            label: row.get(1)?,
            is_owner: row.get(2)?,
            key: current.filter(|_| !invited).map(|key| short(&key.key)),
            entries,
            uncounted: uncounted.unwrap_or(0),
            last: last.map(|header| header.created_at),
            says: match current {
                Some(key) => said_by(conn, key.w)?,
                None => Vec::new(),
            },
            is_removed: row.get(3)?,
            removal_waits: ending.contains(&Id(row.get(4)?)),
            twice,
        });
    }
    let mut stmt = conn.prepare(
        "SELECT w.key, COUNT(*) FROM record_writers w JOIN record_entries e ON e.writer = w.w
          WHERE w.core = ?1 AND w.let_in IS NULL GROUP BY w.w ORDER BY w.w",
    )?;
    let strangers = stmt.query_map([core], |r| Ok((short(&r.get(0)?), r.get(1)?)))?;
    Ok(Writers {
        seats,
        strangers: strangers.collect::<rusqlite::Result<_>>()?,
    })
}

/// The seats that a removal which waits names.
fn removals_waiting(conn: &Connection, core: i64) -> Result<Vec<Id>> {
    let mut stmt = conn.prepare(
        "SELECT n, header FROM record_entries WHERE core = ?1 AND kind = 2 AND state = 1",
    )?;
    let mut rows = stmt.query([core])?;
    let mut seats = Vec::new();
    while let Some(row) = rows.next()? {
        let header = Header::from_bytes(&row.get::<_, Vec<u8>>(1)?)?;
        if let Some(Payload::WriterRemoved(removed)) = words(conn, row.get(0)?, &header)? {
            seats.push(removed.seat);
        }
    }
    Ok(seats)
}

/// A key that has, or had, a seat.
struct Key {
    w: i64,
    key: [u8; 32],
    /// Whether an owner let it in, and not the key that had the seat before.
    is_first: bool,
    fork: Option<u32>,
    elsewhere: Option<u32>,
}

/// The keys of a seat, in the order they got it.
fn keys_of(conn: &Connection, core: i64, seat: i64) -> Result<Vec<Key>> {
    let mut stmt = conn.prepare_cached(
        "SELECT w.w, w.key, l.n = ?2, w.fork, w.elsewhere
           FROM record_writers w JOIN record_entries l ON l.n = w.let_in
          WHERE w.core = ?1
            AND (l.n = ?2 OR l.seat = ?2 AND l.n NOT IN (SELECT n FROM record_seats))
          ORDER BY l.height, l.id",
    )?;
    let keys = stmt.query_map([core, seat], |r| {
        Ok(Key {
            w: r.get(0)?,
            key: r.get(1)?,
            is_first: r.get(2)?,
            fork: r.get(3)?,
            elsewhere: r.get(4)?,
        })
    })?;
    Ok(keys.collect::<rusqlite::Result<_>>()?)
}

impl Key {
    fn twice(&self, conn: &Connection) -> Result<Vec<Twice>> {
        // The machine a key belongs to knows more than that it forked. The key
        // of an invite belongs to none: whoever used it as well had it too.
        let is_invite = self.is_first && self.fork == Some(0);
        let elsewhere = self.elsewhere.filter(|_| !is_invite);
        let found = [(self.fork, false), (elsewhere, true)];
        let mut twice = Vec::new();
        for (seq, is_elsewhere) in found {
            if let Some(seq) = seq.filter(|_| is_elsewhere || elsewhere.is_none()) {
                twice.push(Twice {
                    key: short(&self.key),
                    seq,
                    is_elsewhere,
                    is_invite: self.is_first && seq == 0,
                    since: self.handed_to(conn)?,
                });
            }
        }
        Ok(twice)
    }

    /// The key this one gave its seat to. A key of this ledger that did it on
    /// this ledger's own branch gave it to the one this ledger uses.
    fn handed_to(&self, conn: &Connection) -> Result<Option<String>> {
        let mut stmt = conn.prepare_cached(
            "SELECT e.n, e.header FROM record_entries e
              WHERE e.writer = ?1 AND e.kind = 1 AND e.state IN (0, 3)
              ORDER BY e.n = (SELECT tip FROM record_writers WHERE w = ?1) DESC,
                       e.height DESC, e.id DESC",
        )?;
        let mut rows = stmt.query([self.w])?;
        while let Some(row) = rows.next()? {
            let header = Header::from_bytes(&row.get::<_, Vec<u8>>(1)?)?;
            if let Some(Payload::Writer(LetIn::Continues { key })) =
                words(conn, row.get(0)?, &header)?
            {
                return Ok(Some(short(&key)));
            }
        }
        Ok(None)
    }
}

/// The keys of this ledger that were used twice, each with the name of its core.
pub fn own_keys_used_twice(conn: &Connection) -> Result<Vec<(String, Twice)>> {
    let mut stmt = conn.prepare(
        "SELECT w.core, w.w, w.key, l.n IN (SELECT n FROM record_seats), w.fork, w.elsewhere
           FROM record_writers w LEFT JOIN record_entries l ON l.n = w.let_in
          WHERE w.elsewhere IS NOT NULL OR w.fork IS NOT NULL AND w.tip IS NOT NULL
          ORDER BY w.core, w.w",
    )?;
    let mut rows = stmt.query([])?;
    let mut found = Vec::new();
    while let Some(r) = rows.next()? {
        let key = Key {
            w: r.get(1)?,
            key: r.get(2)?,
            is_first: r.get::<_, Option<bool>>(3)?.unwrap_or(false),
            fork: r.get(4)?,
            elsewhere: r.get(5)?,
        };
        let core = core_name(conn, r.get(0)?)?;
        for twice in key.twice(conn)? {
            found.push((core.clone(), twice));
        }
    }
    Ok(found)
}

// --- One note

/// Whether a note's words are here, and why not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Words {
    Here,
    /// Erased by a deletion signed under this label at this time.
    Deleted {
        by: String,
        at: u64,
    },
    /// Erased, and this ledger could not sign the deletion yet.
    DeletionOwed,
    /// Erased by a deletion that does not count any more.
    DeletionEnded,
    /// It came without them.
    NeverCame,
}

/// What the record says of a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    pub core: String,
    /// `None` while it is not signed.
    pub signed: Option<Signed>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    pub entry: Id,
    pub state: State,
    /// When it was signed by its writer's clock, in microseconds.
    pub at: u64,
    /// Why it was signed some time after it was saved, and when that was.
    pub entered: Option<Late>,
    pub saved_at: Option<u64>,
    /// `None` when nobody let its key in.
    pub label: Option<String>,
    pub is_owner: bool,
    pub key: String,
    /// Who its writer says acted: the writer, and what followed.
    pub says: Vec<Link>,
    /// Who wrote the words of a note that somebody else moved.
    pub written_by: Vec<(String, String)>,
    /// The notes it was written over and the one it is behind: `#12`, or the
    /// start of the entry's id for one that has no number here.
    pub over: Vec<String>,
    pub behind: Option<String>,
    pub words: Words,
}

/// What the record says of note `id`. An error when there is no such note.
pub fn about(conn: &Connection, id: i64) -> Result<About> {
    let (core, entry): (i64, Option<i64>) = conn
        .query_row(
            "SELECT COALESCE(o.core, 1), o.entry
               FROM insights i LEFT JOIN note_origin o ON o.note_id = i.id
              WHERE i.id = ?1 AND i.origin = 'ledger'",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .with_context(|| format!("there is no note #{id}"))?;
    let core = core_name(conn, core)?;
    let Some(n) = entry else {
        return Ok(About { core, signed: None });
    };
    let header = header_of(conn, n)?;
    let (state, owner, stored): (i64, Option<bool>, Option<Vec<u8>>) = conn.query_row(
        "SELECT e.state, s.owner, e.payload FROM record_entries e
           LEFT JOIN record_seats s ON s.n = e.seat WHERE e.n = ?1",
        [n],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let named = |id: Id| -> Result<String> {
        Ok(match note_named(conn, &id)? {
            Some(note) => format!("#{note}"),
            None => format!("entry {}", id.short()),
        })
    };
    let (over, behind) = header.split();
    let mut says = identity_of(conn, n)?;
    let (mut entered, mut saved_at, mut written_by) = (None, None, Vec::new());
    let words = match stored {
        Some(stored) => {
            let note = rest_of(&stored, &header)?;
            says.extend(note.chain);
            (entered, saved_at, written_by) = (note.entered, note.saved_at, note.written_by);
            Words::Here
        }
        None => wordless(conn, n)?,
    };
    Ok(About {
        core,
        signed: Some(Signed {
            entry: id_of(conn, n)?,
            state: state_of(state)?,
            at: header.created_at,
            entered,
            saved_at,
            label: label_of(conn, n)?,
            is_owner: owner.unwrap_or(false),
            key: short(&header.writer),
            says,
            written_by,
            over: over.into_iter().map(named).collect::<Result<_>>()?,
            behind: behind.map(named).transpose()?,
            words,
        }),
    })
}

/// Why an entry has no words.
fn wordless(conn: &Connection, n: i64) -> Result<Words> {
    let deletion: Option<(i64, i64)> = conn
        .prepare_cached(
            "SELECT n, state FROM record_entries WHERE about = ?1 AND kind = 5
              ORDER BY state != 0, height, id LIMIT 1",
        )?
        .query_row([n], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(match deletion {
        Some((d, 0)) => Words::Deleted {
            by: label_of(conn, d)?.unwrap_or_default(),
            at: header_of(conn, d)?.created_at,
        },
        _ if view::is_deleted(conn, n)? => Words::DeletionOwed,
        Some(_) => Words::DeletionEnded,
        None => Words::NeverCame,
    })
}

/// Why an entry in this state does not count, in a sentence about it. `None` for
/// one that does.
pub fn uncounted(state: State, core: &str) -> Option<String> {
    Some(match state {
        State::Counts => return None,
        State::Waits => "it waits for an entry this copy does not have".into(),
        State::Unadmitted => format!("nobody let its writer into {core}"),
        State::AfterRemoval => format!("its writer had been removed from {core}"),
        State::NotPermitted => format!("its writer may not write that in {core}"),
        State::NotUnderstood => "this crag does not understand it".into(),
    })
}

/// Why note `id` is not part of what this ledger knows, in the words an agent that
/// names it is told. `None` for a note that is, replaced or not.
pub fn outside(conn: &Connection, id: i64) -> Result<Option<String>> {
    type Row = (Option<String>, i64, Option<i64>);
    let row: Option<Row> = conn
        .prepare_cached(
            "SELECT i.status, COALESCE(o.core, 1), e.state
               FROM insights i LEFT JOIN note_origin o ON o.note_id = i.id
               LEFT JOIN record_entries e ON e.n = o.entry
              WHERE i.id = ?1 AND i.origin = 'ledger'
                AND i.status IN ('waiting', 'refused', 'deleted')",
        )?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    let Some((status, core, state)) = row else {
        return Ok(None);
    };
    if status.as_deref() == Some("deleted") {
        return Ok(Some("deleted: its words are gone".into()));
    }
    let state = state.map(state_of).transpose()?;
    if state == Some(State::Waits) {
        return Ok(Some(
            "waits for an entry this copy does not have, and does not count until it comes".into(),
        ));
    }
    let why = match state {
        Some(state) => uncounted(state, &core_name(conn, core)?),
        None => None,
    };
    Ok(why.map(|why| format!("not part of the record: {why}")))
}

// --- What is not signed

/// The notes that are not signed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Unsigned {
    /// How many wait to be, and why they still do when it is not only for their
    /// turn.
    pub waiting: usize,
    pub why: Option<String>,
    /// Those that cannot be signed, each with its reason.
    pub cannot: Vec<(i64, String)>,
}

/// The notes of core `core`, or of every core, that are not signed.
pub fn unsigned(conn: &Connection, install: &Install, core: Option<i64>) -> Result<Unsigned> {
    let mut found = Unsigned::default();
    let mut stmt = conn.prepare(
        "SELECT COALESCE(o.core, 1), COUNT(*)
           FROM insights i LEFT JOIN note_origin o ON o.note_id = i.id
          WHERE i.origin = 'ledger' AND i.status IS NOT 'deleted'
            AND o.entry IS NULL AND o.unsigned_why IS NULL
            AND (?1 IS NULL OR COALESCE(o.core, 1) = ?1)
          GROUP BY 1 ORDER BY 1",
    )?;
    let mut rows = stmt.query([core])?;
    while let Some(row) = rows.next()? {
        let (core, count): (i64, usize) = (row.get(0)?, row.get(1)?);
        found.waiting += count;
        if found.why.is_none() {
            match may_write(conn, install, core) {
                Err(e) if is_failure(&e) => return Err(e),
                Err(e) => found.why = Some(format!("{e:#}")),
                Ok(()) => {}
            }
        }
    }
    found.cannot = conn
        .prepare(
            "SELECT note_id, unsigned_why FROM note_origin
              WHERE entry IS NULL AND unsigned_why IS NOT NULL AND (?1 IS NULL OR core = ?1)
              ORDER BY note_id",
        )?
        .query_map([core], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(found)
}
