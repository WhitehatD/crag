//! What this ledger knows of the public list its entries are on: the list of each
//! server, with its key, whose signatures it takes and the last state that was
//! checked, and for an entry the proof that it is there.
//!
//! crag-tlog has the list and its proofs. Nothing of its types is stored or named
//! here: a key, a checkpoint and a proof are the texts it reads and writes.

use anyhow::Result;
use rusqlite::Connection;

/// Migration 70. One row of `public_logs` for each server, because a server has
/// one list for all its cores.
pub(crate) fn tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "-- `key` is the list's, `policy` the witnesses' keys and how many of them it
         -- takes, `checkpoint` the last one that was checked here, with their
         -- signatures.
         CREATE TABLE IF NOT EXISTS public_logs (
             url        TEXT PRIMARY KEY,
             key        TEXT NOT NULL,
             policy     TEXT NOT NULL,
             checkpoint TEXT,
             seen_at    TEXT
         );
         -- `n` is record_entries.n. `at` is when enough witnesses had signed, in
         -- seconds since the epoch, and `bundle` proves both without a network.
         CREATE TABLE IF NOT EXISTS record_proofs (
             n      INTEGER PRIMARY KEY,
             url    TEXT    NOT NULL,
             leaf   INTEGER NOT NULL,
             at     INTEGER NOT NULL,
             bundle TEXT    NOT NULL
         );",
    )?;
    Ok(())
}
