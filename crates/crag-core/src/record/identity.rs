//! Who the key of this ledger says it is in a core, and who vouches for it.
//!
//! crag-principal has the chain a server grants. Nothing of its types is named
//! here: the record has a form of its own for a chain, [`Link`], and whoever signs
//! in writes the one as the other.

use super::Install;
use anyhow::Result;
use crag_record::Link;
use rusqlite::Connection;

/// Migration 71.
pub(crate) fn tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "-- The last sign-in of this ledger to the server of a core: the chain that
         -- server vouches for, as JSON, and what it gave for the session, until when.
         CREATE TABLE IF NOT EXISTS core_sign_ins (
             core       INTEGER PRIMARY KEY,
             chain      TEXT NOT NULL,
             token      TEXT,
             expires_at TEXT
         );",
    )?;
    Ok(())
}

/// Who this ledger is in a core, from whom it works for down to the machine. The
/// writer signs it as the identity of its key before anything else, and again when
/// it is another. Empty when nobody is known, and then it signs none.
pub(super) fn links(_conn: &Connection, install: &Install, _core: i64) -> Result<Vec<Link>> {
    let known = [("person", &install.person), ("machine", &install.machine)];
    let link = |(kind, name): (&str, &Option<String>)| {
        Some(Link {
            kind: kind.into(),
            name: name.clone()?,
            vouched: None,
        })
    };
    Ok(known.into_iter().filter_map(link).collect())
}
