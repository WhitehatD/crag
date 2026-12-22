//! Who is on the team of a core, as its record has it: what every device judges a
//! change of the team's keys by. All of them have to come to the same answer,
//! however late one hears of a change, so it is never what a server says now.
//!
//! crag-mls has the team's keys. Nothing of its types is named here.

use crate::not_built;
use anyhow::Result;
use rusqlite::Connection;

/// Migration 72.
pub(crate) fn tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "-- A shared core's keys come from its team. `first` is the number the team's
         -- first key has among the core's: 0, or one more than the last key of a core
         -- that was shared before.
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
    /// What the owner calls it.
    pub label: String,
    pub is_owner: bool,
    /// The number of the first core key it does not get, once it was removed.
    pub until: Option<u32>,
    /// The key that gave its seat to this one: an invite's, or an older key of the
    /// same ledger.
    pub from: Option<[u8; 32]>,
}

/// Every key that ever had a seat in the core, from entries that count, in the order
/// they came.
pub fn seats(_conn: &Connection, _core: i64) -> Result<Vec<Seat>> {
    Err(not_built("team keys", "who has a seat, from the record"))
}

/// The highest number a key of the core is known to have reached. Whoever holds an
/// older one alone is behind, whatever a server says.
pub fn reached(conn: &Connection, core: i64) -> Result<u32> {
    let sql = "SELECT epoch_floor FROM cores WHERE n = ?1";
    Ok(conn.query_row(sql, [core], |r| r.get(0))?)
}
