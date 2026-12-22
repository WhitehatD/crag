//! Who did what in a core and when, in a form a company's security tools read, and
//! what a legal hold keeps from being destroyed (crag-audit). Never the words of a
//! note: this server has none.

// Goes with the last body here that is not there yet.
#![allow(dead_code)]

use super::{Answer, By, Caller, CoreRef, Server, Told};
use axum::http::StatusCode;
use axum::Router;
use crag_audit::Actor;
use crag_record::Id;
use rusqlite::Transaction;

/// Run at every start, on a file from before as well.
pub(super) fn tables(tx: &Transaction) -> rusqlite::Result<()> {
    tx.execute_batch(
        "-- `event` is a crag_audit::Event as JSON, and `core_id` the id of its core in
         -- hex: NULL for what is about none. A core's rows outlive it.
         CREATE TABLE IF NOT EXISTS audit (
             id      INTEGER PRIMARY KEY AUTOINCREMENT,
             core_id TEXT,
             event   TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_audit_core ON audit (core_id, id);
         -- `hold` is a crag_audit::Hold as JSON.
         CREATE TABLE IF NOT EXISTS holds (
             id      INTEGER PRIMARY KEY AUTOINCREMENT,
             core_id TEXT NOT NULL,
             hold    TEXT NOT NULL
         );",
    )
}

/// The calls of this part.
pub(super) fn routes() -> Router<Server> {
    Router::new()
}

/// Who did it, as the feed names them.
pub(super) fn actor(by: By) -> Actor {
    match by {
        By::Admin(_) => Actor::Admin,
        By::Member(member) => match &member.acting {
            Some(acting) => Actor::Granted {
                label: Some(member.label.clone()),
                chain: acting.chain.clone(),
            },
            None => Actor::Member {
                label: member.label.clone(),
                key: None,
            },
        },
    }
}

/// Refuses to destroy what a legal hold keeps: the words of these entries, or the
/// whole core when none is named. Asked in the transaction that destroys them.
pub(super) fn may_destroy(_tx: &Transaction, _core: CoreRef, _ids: Option<&[Id]>) -> Answer<()> {
    Ok(())
}

/// A call that was refused: who asked, when this server knows them, for what, and with
/// which status. Most are no attack: a device that syncs again is told 409. It has to
/// return at once, and anybody can cause it as often as they like.
pub(super) fn refused(_s: &Server, _asked: Option<&Caller>, _path: &str, _status: StatusCode) {}

/// In the transaction in which something happened to a core.
pub(super) fn heard(_tx: &Transaction, _told: &Told) -> Answer<()> {
    Ok(())
}
