//! Who this machine is to the server of a core: whose computer it is, and who says
//! so (crag-principal).

use super::Remote;
use anyhow::Result;
use crag_core::record::{Install, Sealer};
use rusqlite::Connection;

/// Signs in when this machine has something to sign in with and what it was given is
/// used up, and keeps the chain the server vouches for. The writer signs that as the
/// identity of its key when it writes next. Called before anything is signed for a
/// sync, outside a transaction.
pub fn sign_in(_conn: &Connection, _install: &Install, _r: &Remote) -> Result<()> {
    Ok(())
}

/// What an account service says about whose machine this is, for joining the core
/// `core` with this key. `None` when this machine is linked to no account.
pub fn account(_core: &str, _sealer: &Sealer) -> Result<Option<String>> {
    Ok(None)
}
