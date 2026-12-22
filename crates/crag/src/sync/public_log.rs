//! Whether what this machine sent is on the public list of its server, and that the
//! list was only ever added to. A device takes nothing from the server that enough
//! witnesses did not sign (crag-tlog), and keeps what it was shown, so that the
//! server cannot show it another past later.

// Goes with the last body here that is not there yet.
#![allow(dead_code)]

use super::Remote;
use crate::wire::public_log::About;
use anyhow::Result;
use crag_core::record::Install;
use rusqlite::Connection;

/// What one sync found out about the list.
#[derive(Debug, Default)]
pub struct Checked {
    /// Entries that are on it with a proof, as of this sync.
    pub proven: usize,
}

impl Checked {
    /// What `crag core sync` says of it, in whole lines. Empty when there is nothing to
    /// say.
    pub fn text(&self) -> String {
        String::new()
    }
}

/// The list of a core's server, for an invite to carry. `None` when it has none.
pub fn about(_conn: &Connection, _r: &Remote) -> Result<Option<About>> {
    Ok(None)
}

/// Keeps the list an invite names as that of the server at `url`, before anything of
/// the server is believed. A list this machine knows already has to be the same one.
pub fn pin(_conn: &Connection, _url: &str, _about: Option<&About>) -> Result<()> {
    Ok(())
}

/// Checks the list after the entries went, and keeps the proofs that are new. It is
/// asked outside a transaction. That a list is late is no error, and that it does not
/// hold is one.
pub fn check(_conn: &Connection, _r: &Remote) -> Result<Checked> {
    Ok(Checked::default())
}

/// What `crag core verify` says of a core and the list, in whole lines, and then what
/// does not hold: each proof kept here that does not fit its entry any more. It asks
/// nobody. An entry without a proof is said to have none, and is no fault.
pub fn verified(
    _conn: &Connection,
    _install: &Install,
    _core: i64,
) -> Result<(String, Vec<String>)> {
    Ok(Default::default())
}
