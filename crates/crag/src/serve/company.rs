//! A company's own key: a second lock around the words of entries that are sealed
//! already (crag-keys). The key is in the company's own cloud account. Once they take
//! it away this server can pass on nothing of theirs, to anyone.
//!
//! Asking for the key is a request to another company's service. So it is done before
//! the database is asked for, or after, and never while somebody has it.

// Goes with the last body here that is not there yet.
#![allow(dead_code)]

use super::{not_built, Answer, Did, Member, Server, Setup, Told};
use crate::wire::Page;
use anyhow::Result;
use axum::Router;
use crag_record::seal::Envelope;
use rusqlite::{params, Transaction};

/// The keys companies have named, while the server runs.
#[derive(Default)]
pub(super) struct Company;

impl Company {
    pub(super) fn open(_setup: &Setup) -> Result<Company> {
        Ok(Company)
    }
}

/// Run at every start, on a file from before as well.
pub(super) fn tables(tx: &Transaction) -> rusqlite::Result<()> {
    tx.execute_batch(
        "-- The key of one entry, wrapped by the company's key number `version`. An
         -- entry with a row here has the locked text in `entries.payload`. It is apart
         -- for the same reason as `entry_keys`, and is left out of the same backups.
         CREATE TABLE IF NOT EXISTS entry_locks (
             seq         INTEGER PRIMARY KEY,
             version     INTEGER NOT NULL,
             wrapped_key BLOB    NOT NULL
         );",
    )
}

/// The calls of this part.
pub(super) fn routes() -> Router<Server> {
    Router::new()
}

/// The words of an entry under the company's key.
pub(super) struct Lock {
    pub(super) version: u32,
    pub(super) wrapped_key: Vec<u8>,
    /// What stands for the payload part after its start.
    pub(super) text: Vec<u8>,
}

/// An envelope as it is stored.
pub(super) struct ToStore {
    pub(super) envelope: Envelope,
    /// `None` for a core whose company has no key, and an entry without words.
    pub(super) lock: Option<Lock>,
}

/// Locks what a member sent, with no database at hand. `sealer` is the key that
/// sealed all of it.
pub(super) async fn lock(
    _s: &Server,
    _member: &Member,
    _sealer: &[u8; 32],
    envelopes: Vec<Envelope>,
) -> Answer<Vec<ToStore>> {
    let as_it_came = |envelope| ToStore {
        envelope,
        lock: None,
    };
    Ok(envelopes.into_iter().map(as_it_came).collect())
}

/// Keeps the lock of the entry that was stored as `seq`, in the same transaction.
pub(super) fn keep(tx: &Transaction, seq: i64, lock: &Lock) -> Answer<()> {
    tx.prepare_cached(
        "INSERT OR REPLACE INTO entry_locks (seq, version, wrapped_key) VALUES (?1, ?2, ?3)",
    )?
    .execute(params![seq, lock.version, lock.wrapped_key])?;
    Ok(())
}

/// Forgets the lock of an entry whose words are dropped or stored anew.
pub(super) fn forget(tx: &Transaction, seq: i64) -> Answer<()> {
    tx.prepare_cached("DELETE FROM entry_locks WHERE seq = ?1")?
        .execute([seq])?;
    Ok(())
}

/// Unlocks a page before a member gets it, with no database at hand. Each entry that
/// `locked` names by its place in the page has the start of its payload part, and the
/// rest is under the lock. It is all of the page or none.
pub(super) async fn unlock(
    _s: &Server,
    _member: &Member,
    page: Page,
    locked: Vec<(usize, Lock)>,
) -> Answer<Page> {
    if locked.is_empty() {
        return Ok(page);
    }
    Err(not_built("opening what a company's key has locked"))
}

/// In the transaction in which something happened to a core.
pub(super) fn heard(tx: &Transaction, told: &Told) -> Answer<()> {
    if let Did::Deleted = told.did {
        tx.execute(
            "DELETE FROM entry_locks WHERE seq IN (SELECT seq FROM entries WHERE core = ?1)",
            [told.core.n],
        )?;
    }
    Ok(())
}

/// Lets go of keys whose time is over, and finishes what was being destroyed when the
/// server stopped, for as long as the server runs.
pub(super) async fn keep_up(_s: Server) {}
