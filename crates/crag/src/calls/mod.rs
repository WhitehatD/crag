//! What crag does when it is called, as plain functions: each takes an open
//! ledger, who calls, what is asked, and where it can take long, when the
//! answer is due. They know nothing of HTTP, of a daemon, or of what an agent is
//! shown; a hook and the bridge call the same ones.
//!
//! Three rules hold for every function here:
//!
//! * **One that reads writes nothing**, and says so in its name's comment. What
//!   it put in front of the agent is recorded by another call, after the answer.
//! * **One that writes joins the transaction its caller has open**, and has one
//!   of its own when there is none ([`crag_core::store::together`], and
//!   [`crag_core::record::change`] where the record is written). A hook does
//!   all its writing in one, after it has printed.
//! * **An error is what the caller is told.** [`Refused`] is the agent's to put
//!   right; anything else is crag's own trouble.

pub(crate) mod asks;
pub(crate) mod first;
pub(crate) mod moments;
pub(crate) mod pages;
pub(crate) mod past;
pub(crate) mod reading;
pub(crate) mod recall;
pub(crate) mod save;
pub(crate) mod unasked;

#[cfg(test)]
pub(crate) mod bed;
#[cfg(test)]
mod record_tests;
#[cfg(test)]
mod tests;

use crag_core::store::DeviceRoots;
use rusqlite::Connection;

/// The ledger a call works on, and where projects are on this device.
#[derive(Clone, Copy)]
pub(crate) struct Ledger<'a> {
    pub(crate) conn: &'a Connection,
    pub(crate) roots: &'a DeviceRoots,
}

impl Ledger<'_> {
    /// The project a call names, or, when it names none, the project of the
    /// repository the caller stands in. Reads.
    pub(crate) fn project(&self, named: Option<&str>, caller: &Caller) -> Option<String> {
        if let Some(p) = named.filter(|p| !p.trim().is_empty()) {
            return Some(p.to_string());
        }
        let folder = std::path::Path::new(caller.folder.as_deref()?);
        crate::standing::project_at(folder, self.conn, self.roots)
    }

    /// The name everybody uses for the caller's repository in the core it names,
    /// when this machine has that core, else `standing`
    /// ([`crag_core::cores::project_for`]). Reads.
    pub(crate) fn project_in_core(
        &self,
        caller: &Caller,
        standing: Option<String>,
    ) -> Option<String> {
        let folder = caller.folder.as_deref().map(std::path::Path::new);
        crag_core::cores::project_for(self.conn, folder, standing.clone()).unwrap_or(standing)
    }
}

/// Who calls, as its harness or its transport said. What it did not say is
/// absent, and never guessed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Caller {
    /// `claude-code`, `codex`, or an MCP client's own name.
    pub(crate) harness: Option<String>,
    /// The harness's id for the session.
    pub(crate) session: Option<String>,
    /// Where it works, as a full path with forward slashes.
    pub(crate) folder: Option<String>,
}

impl Caller {
    pub(crate) fn new(harness: Option<&str>, session: Option<&str>, folder: Option<&str>) -> Self {
        Caller {
            harness: harness.and_then(sanitise_provenance),
            session: session.and_then(sanitise_provenance),
            folder: folder.map(crag_core::paths::slash),
        }
    }
}

/// Why a call is refused, in words its agent can act on.
#[derive(Debug)]
pub(crate) struct Refused(pub(crate) String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// Refuse a call, saying `why`.
pub(crate) fn refuse<T>(why: impl Into<String>) -> anyhow::Result<T> {
    Err(Refused(why.into()).into())
}

/// Longest a caller-declared harness or session value is stored at. Anything
/// longer is cut here rather than refused: the value is provenance, and a
/// clipped provenance is still more than none.
pub(crate) const PROVENANCE_MAX_CHARS: usize = 64;

/// A caller-declared provenance value: trimmed, at most
/// [`PROVENANCE_MAX_CHARS`] characters, and every character outside printable
/// ASCII replaced by `?` so the value survives as an HTTP header. Empty is
/// absent.
pub(crate) fn sanitise_provenance(raw: &str) -> Option<String> {
    let v: String = raw
        .trim()
        .chars()
        .take(PROVENANCE_MAX_CHARS)
        .map(|c| {
            if c == ' ' || c.is_ascii_graphic() {
                c
            } else {
                '?'
            }
        })
        .collect();
    let v = v.trim_end().to_string();
    (!v.is_empty()).then_some(v)
}
