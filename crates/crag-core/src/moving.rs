//! A ledger of an older crag, moved to this one, and back.
//!
//! Moving goes in small steps that may stop anywhere. Nothing is dropped: what
//! can be made again from the notes and the record is made again, and what only
//! a retired engine read is packed whole into `attic`.

use crate::deadline::Deadline;
use anyhow::Result;
use rusqlite::Connection;
use std::path::Path;

/// Migration 68. `attic` holds the rows of a retired table, many to a row,
/// packed ([`crate::store::pack`]).
pub fn ensure(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS attic (
             name TEXT    NOT NULL,
             part INTEGER NOT NULL,
             rows INTEGER NOT NULL,
             data BLOB    NOT NULL,
             PRIMARY KEY (name, part)
         ) WITHOUT ROWID;",
    )?;
    Ok(())
}

/// Tables made again from the notes and the record by whoever needs them: gone
/// once nothing reads them.
pub const MADE_AGAIN: &[&str] = &[
    "insights_fts",
    "note_sentences",
    "source_embeddings",
    "note_near",
    "observations_fts",
    "passages_fts",
    "passages",
];

/// Tables only a retired engine read: packed into `attic`, then gone. Of these
/// the hooks still read `tool_calls`, until they read [`crate::session`].
pub const PACKED_AWAY: &[&str] = &[
    "check_results",
    "statement_reasons",
    "checks",
    "check_lanes",
    "check_sites",
    "extractions",
    "corroborations",
    "fact_deliveries",
    "fact_cache",
    "git_watermarks",
    "tool_calls",
];

/// How far a ledger has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// It has the new tables, and its notes are found by their own words.
    Added,
    /// The encoder has read every note and all that was said.
    Read,
    /// What was seen is in blocks, and the retired tables are in `attic`.
    Packed,
    /// The file has given its free pages back.
    Small,
}

/// How far the ledger has come, as its tables show it.
pub fn stage(_conn: &Connection) -> Result<Stage> {
    Err(crate::not_built(6, "how far a ledger has come"))
}

/// Move the ledger on by one bounded piece, whatever comes next for it. Whether
/// there is more to do. The caller holds the lock that lets one run at a time,
/// and has made sure that no daemon of an older crag has the ledger open.
pub fn step(_conn: &Connection, _until: Deadline) -> Result<bool> {
    Err(crate::not_built(6, "moving a ledger over"))
}

/// Write the ledger at `from` to the new file `to` as an older crag reads it:
/// every row of every table it had. `from` is only read.
pub fn unpack(_from: &Path, _to: &Path) -> Result<()> {
    Err(crate::not_built(6, "crag unpack"))
}
