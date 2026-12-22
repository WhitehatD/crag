//! Who is on the team of a core, as its record has it: what every device judges a
//! change of the team's keys by. All of them have to come to the same answer,
//! however late one hears of a change, so it is never what a server says now.
//!
//! crag-mls has the team's keys. Nothing of its types is named here.

use super::accept::words;
use super::identity::{leave_out, left_out};
use super::write::end;
use super::{core_id, file_of, header_of, within, Install};
use crate::cores;
use anyhow::{Context, Result};
use crag_crypto::ed25519::SigningKey;
use crag_record::{Id, Payload, Removed};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Migration 72.
pub(crate) fn tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "-- A shared core's keys come from its team. `first` is the number the team's
         -- first key has among the core's: 0, or one more than the last key of a core
         -- that was shared before. It is here once every key of that team and from before
         -- it is.
         CREATE TABLE IF NOT EXISTS core_teams (
             core  INTEGER PRIMARY KEY,
             first INTEGER NOT NULL
         );",
    )?;
    Ok(())
}

/// A key that has or had a seat in a core. It stays the key of that seat after the
/// seat ended: a change that was right when it was made stays right.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seat {
    pub key: [u8; 32],
    /// What the owner calls it, as [`called`] has it.
    pub label: String,
    pub is_owner: bool,
    /// It came in an invite. Whoever used that gave the seat to a key of their own, and
    /// nobody signs with this one any more.
    pub is_invite: bool,
    /// The number of the first core key it does not get, once it was removed.
    pub until: Option<u32>,
    /// The key that gave its seat to this one: an invite's, or an older key of the
    /// same ledger.
    pub from: Option<[u8; 32]>,
    /// The number here of the entry that let it in.
    pub let_in: i64,
    /// That of the last entry that removed it.
    pub removed: Option<i64>,
}

/// What a server and a team call the seat an owner gave this label. Whoever made a core
/// called itself what it liked, which need not do for a label.
pub fn called(label: &str) -> String {
    cores::label(label).unwrap_or_else(|_| "owner".into())
}

/// Whether somebody has this label in the core, and a seat that did not end.
pub fn has_seat(conn: &Connection, core: i64, label: &str) -> Result<bool> {
    let seats = seats(conn, core)?;
    let mut called = seats.iter().filter(|seat| seat.label == label);
    Ok(called.any(|seat| seat.until.is_none()))
}

/// Every key that ever had a seat in the core, from entries that count, in the order
/// they came.
pub fn seats(conn: &Connection, core: i64) -> Result<Vec<Seat>> {
    let removals = removals(conn, core)?;
    let mut stmt = conn.prepare_cached(
        "SELECT w.key, s.label, s.owner, s.cut, l.n, s.n = l.n AND l.kind = 1,
                CASE WHEN s.n != l.n THEN f.key END, s.n
           FROM record_writers w
           JOIN record_entries l ON l.n = w.let_in
           JOIN record_seats s
             ON s.n = CASE WHEN EXISTS (SELECT 1 FROM record_seats WHERE n = l.n) THEN l.n
                           ELSE l.seat END
           JOIN record_writers f ON f.w = l.writer
          WHERE w.core = ?1 ORDER BY l.n",
    )?;
    let seats = stmt.query_map([core], |r| {
        let removal = removals.get(&r.get(7)?);
        // A seat can also end with the entry that made it, and then nobody ever had it.
        let is_cut = r.get::<_, bool>(3)?.then_some(0);
        let until = removal.map(|(until, _)| *until).or(is_cut);
        Ok(Seat {
            key: r.get(0)?,
            label: called(&r.get::<_, String>(1)?),
            is_owner: r.get(2)?,
            is_invite: r.get(5)?,
            until,
            from: r.get(6)?,
            let_in: r.get(4)?,
            removed: removal.map(|(_, n)| *n),
        })
    })?;
    Ok(seats.collect::<rusqlite::Result<_>>()?)
}

/// For the entry that made each seat that ended, the key number the removals of it ask
/// for and the last of them. The one seat no removal can name ends as its person says on
/// another computer.
fn removals(conn: &Connection, core: i64) -> Result<HashMap<i64, (u32, i64)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT n FROM record_entries WHERE core = ?1 AND kind = 2 AND state = 0 ORDER BY n",
    )?;
    let entries = stmt.query_map([core], |r| r.get::<_, i64>(0))?;
    let mut removals = HashMap::new();
    for n in entries {
        let n = n?;
        let said = words(conn, n, &header_of(conn, n)?)?;
        let Some(Payload::WriterRemoved(Removed { seat, epoch })) = said else {
            continue;
        };
        if let Some(seat) = super::number(conn, &seat)? {
            ends(&mut removals, (seat, epoch, n));
        }
    }
    for out in left_out(conn, core)? {
        ends(&mut removals, out);
    }
    Ok(removals)
}

/// A seat that ends twice does not get the later of the two keys either.
fn ends(removals: &mut HashMap<i64, (u32, i64)>, (seat, epoch, n): (i64, u32, i64)) {
    let (until, last) = removals.entry(seat).or_insert((epoch, n));
    (*until, *last) = (epoch.max(*until), n.max(*last));
}

/// Whether the server is not known to have entry `n`, so that nobody else can judge by
/// it yet.
pub fn is_unsent(conn: &Connection, n: i64) -> Result<bool> {
    let sql = "SELECT 1 FROM record_entries WHERE n = ?1 AND on_server = 0";
    Ok(conn.prepare_cached(sql)?.exists([n])?)
}

/// The keys of this ledger that have or had a seat in the core, the newest first. Each is
/// a member of the team of its own.
pub fn own_keys(conn: &Connection, install: &Install, core: i64) -> Result<Vec<Arc<SigningKey>>> {
    let mut found = Vec::new();
    for key in install.keys(conn)? {
        if super::server::is_let_in(conn, core, &key.public)? {
            found.push(Arc::new(key.signing));
        }
    }
    Ok(found)
}

/// Whether this ledger has the seat an invite opened, by the key that was in the invite.
pub fn came_by(conn: &Connection, install: &Install, core: i64, invite: &[u8; 32]) -> Result<bool> {
    let own = own_keys(conn, install, core)?;
    let is_own = |key: &[u8; 32]| own.iter().any(|own| own.verifying_key().as_bytes() == key);
    let seats = seats(conn, core)?;
    let mut heirs = seats
        .iter()
        .filter(|seat| seat.from.as_ref() == Some(invite));
    Ok(heirs.any(|heir| is_own(&heir.key)))
}

/// Ends the seat this key has in core `core`, as [`super::remove`] does for a label, and
/// says whether there was one to end that this ledger can end.
pub fn remove_key(
    conn: &Connection,
    install: &Install,
    core: i64,
    key: &[u8; 32],
    epoch: u32,
) -> Result<bool> {
    within(conn, |conn| {
        let ended: Vec<i64> = left_out(conn, core)?.iter().map(|(n, ..)| *n).collect();
        let seat: Option<(i64, [u8; 32], bool)> = conn
            .prepare_cached(
                "SELECT s.n, e.id, e.kind = 0 FROM record_writers w
                   JOIN record_entries l ON l.n = w.let_in
                   JOIN record_seats s
                     ON s.n = CASE WHEN EXISTS (SELECT 1 FROM record_seats WHERE n = l.n)
                                   THEN l.n ELSE l.seat END
                   JOIN record_entries e ON e.n = s.n
                  WHERE w.core = ?1 AND w.key = ?2 AND s.cut = 0",
            )?
            .query_row(params![core, key], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        let Some((seat, id, made_it)) = seat.filter(|(n, ..)| !ended.contains(n)) else {
            return Ok(false);
        };
        if made_it {
            return leave_out(conn, install, core, epoch);
        }
        end(conn, install, core, (seat, Id(id)), epoch, Vec::new())?;
        Ok(true)
    })
}

/// The folder this ledger keeps its places in the team of a core in, one for each key it
/// had: `<ledger>.team/<core id>`. No backup of a ledger may bring it back, because a
/// place that went back in time does not fit any more.
pub fn folder(conn: &Connection, core: i64) -> Result<PathBuf> {
    let ledger = conn.path().filter(|path| !path.is_empty());
    let ledger = ledger.context("a ledger in memory cannot be on a team")?;
    let id = core_id(conn, core)?.context("the core has no id yet")?;
    let beside = file_of(Path::new(ledger)).with_extension("team");
    Ok(beside.join(id.to_string()))
}
