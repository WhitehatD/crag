//! What things are found by, kept in the ledger beside them: the lists
//! `crag_find` ranks, and what waits to join them.
//!
//! All of it is worked out from the notes and can be made from them again,
//! byte for byte. Whoever writes a note need not know of it. Triggers on
//! `insights` mark each note that was added, changed or deleted; [`settle`]
//! indexes what is marked; and a question asked before that reads the marked
//! notes as they are, so an answer never waits for a write.

pub mod notes;

use anyhow::Result;
use rusqlite::{Connection, Transaction, TransactionBehavior};

/// Index what changed since this was last called, in the transaction the
/// caller has open or in one of its own. A note that is gone leaves every list
/// in that same transaction. Returns how many notes had changed.
pub fn settle(conn: &Connection) -> Result<usize> {
    together(conn, notes::settle)
}

/// Do `f` whole or not at all: in the transaction the caller has open, or in
/// one that takes the writer's place at once, so it cannot fail half way for
/// want of it.
pub(crate) fn together<T>(
    conn: &Connection,
    f: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    if !conn.is_autocommit() {
        return f(conn);
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let out = f(&tx)?;
    tx.commit()?;
    Ok(out)
}

/// Read with `f` from one state of the ledger, whatever is written meanwhile.
fn at_one_moment<T>(conn: &Connection, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    if !conn.is_autocommit() {
        return f(conn);
    }
    let tx = conn.unchecked_transaction()?;
    f(&tx)
}
