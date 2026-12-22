//! The public list: a code for every entry this server takes in, in an order that
//! nobody can change later, this server included. Others sign each state of it, so
//! that a code on it shows when the entry was there.
//!
//! crag-tlog keeps it, in files beside the database. A server has one list for all
//! its cores. Whoever reads it sees that a code was added and when, and not whose it
//! is; and its witnesses, who have to be told of each list they sign, are told once.
//!
//! What an entry's code is made of is [`crag_record::leaf`].

// Goes with the last body here that is not there yet.
#![allow(dead_code)]

use super::{Answer, Server, Setup, Told};
use anyhow::Result;
use axum::Router;
use rusqlite::Transaction;

/// The list, while the server runs. `None` when it has none: then nothing here does
/// anything, and a core works as it does without.
#[derive(Default)]
pub(super) struct PublicLog;

impl PublicLog {
    pub(super) fn open(_setup: &Setup) -> Result<PublicLog> {
        Ok(PublicLog)
    }
}

/// Run at every start, on a file from before as well.
pub(super) fn tables(tx: &Transaction) -> rusqlite::Result<()> {
    tx.execute_batch(
        "-- What has to be on the list, and its number there: NULL until it is. The
         -- signature is part of what it is known by. A member can send another one
         -- under the id of an entry, and that must not keep the real one off.
         CREATE TABLE IF NOT EXISTS log_leaves (
             core      INTEGER NOT NULL,
             id        BLOB    NOT NULL,
             signature BLOB    NOT NULL,
             leaf      INTEGER,
             PRIMARY KEY (core, id, signature)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS idx_log_leaves_new ON log_leaves (core) WHERE leaf IS NULL;
         -- The states of the list that enough witnesses signed, and when, in seconds
         -- since the epoch.
         CREATE TABLE IF NOT EXISTS log_checkpoints (
             size INTEGER NOT NULL,
             time INTEGER NOT NULL,
             note TEXT    NOT NULL,
             PRIMARY KEY (size, time)
         ) WITHOUT ROWID;",
    )
}

/// The calls of this part ([`crate::wire::public_log`]).
pub(super) fn routes() -> Router<Server> {
    Router::new()
}

/// Whether anybody may make this call, without a token: the list itself is public.
pub(super) fn is_open(_path: &str) -> bool {
    false
}

/// In the transaction in which something happened to a core.
pub(super) fn heard(_tx: &Transaction, _told: &Told) -> Answer<()> {
    Ok(())
}

/// Puts on the list what is not there yet and has its witnesses sign, each time
/// something changed ([`super::Parts::changed`]) and for as long as the server runs.
/// A push never waits for this.
pub(super) async fn keep_up(_s: Server) {}
