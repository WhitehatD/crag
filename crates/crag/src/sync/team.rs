//! The keys of a core from its team (crag-mls): every change of the team gives the
//! core a new key, which each device works out for itself. A device judges a change by
//! the record ([`crag_core::record::team`]) and by nothing a server says.

// Goes with the last body here that is not there yet.
#![allow(dead_code)]

use super::{Keys, Remote};
use anyhow::Result;
use crag_core::record::Install;
use rusqlite::Connection;

/// What one sync did for the team.
#[derive(Debug, Default)]
pub struct Followed {
    /// The labels of who was let in by this machine, because a seat was theirs and the
    /// key was not yet.
    pub let_in: Vec<String>,
}

impl Followed {
    /// What `crag core sync` says of it, in whole lines. Empty when there is nothing to
    /// say.
    pub fn text(&self) -> String {
        String::new()
    }
}

/// Follows the team to where the server has it, and gives the number of the core's
/// current key. Every new key goes into `keys`. It comes after a pull, because a change
/// is judged by the record; when there are new keys, what they seal is pulled after it.
///
/// An owner then lets in whoever has a seat and is not on the team, and takes out
/// whoever's seat has ended.
pub fn follow(
    _conn: &Connection,
    _install: &Install,
    _r: &Remote,
    _keys: &mut Keys,
    current: u32,
) -> Result<(u32, Followed)> {
    Ok((current, Followed::default()))
}
