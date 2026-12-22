//! The team of a core: this server passes on what its devices say to each other
//! about the core's keys (crag-mls), and can read none of it. Who is on the team is
//! what those messages say, and a member who was removed by one is out here from the
//! same moment.
//!
//! `cores.epoch` stays the number of the key a core's entries are sealed with. A team
//! counts from 0, and `team_cores.first` says which of the core's keys was its first.

// Goes with the last body here that is not there yet.
#![allow(dead_code)]

use super::{Answer, Did, Server, Told};
use axum::Router;
use crag_crypto::encoding::hex;
use rusqlite::Transaction;

/// Run at every start, on a file from before as well.
pub(super) fn tables(tx: &Transaction) -> rusqlite::Result<()> {
    crag_mls::server::create_tables(tx)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS team_cores (
             core  INTEGER PRIMARY KEY,
             first INTEGER NOT NULL
         );",
    )
}

/// The calls of this part ([`crate::wire::team`]).
pub(super) fn routes() -> Router<Server> {
    Router::new()
}

/// In the transaction in which something happened to a core.
pub(super) fn heard(tx: &Transaction, told: &Told) -> Answer<()> {
    if let Did::Deleted = told.did {
        crag_mls::server::delete_core(tx, &hex(told.core.id))?;
        tx.execute("DELETE FROM team_cores WHERE core = ?1", [told.core.n])?;
    }
    Ok(())
}
