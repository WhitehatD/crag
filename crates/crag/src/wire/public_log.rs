//! What the public list says to a device, and to anybody.
//!
//! ```text
//! GET  /v2/log/checkpoint     anybody    the last state enough witnesses signed
//! GET  /v2/log/tile/...       anybody    the list itself, in the public C2SP form
//! GET  /v2/log/about          anybody    About
//! POST /v2/proofs             a member   Prove, answered with Proven
//! ```

// Goes with the last of these that is not used yet.
#![allow(dead_code)]

use super::{as_hex, at_most, EntryId, IDS_MAX};
use serde::{Deserialize, Serialize};

/// Where the list is, for whoever reads or copies it.
pub const LIST: &str = "/v2/log/";
pub const PROOFS: &str = "/v2/proofs";

/// Which list it is and whose signatures make a state of it count. An invite carries
/// it, so that a newcomer does not take the server's word for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct About {
    /// The list's key, as crag_tlog::note::VerifierKey writes it.
    pub key: String,
    /// The keys of its witnesses, as crag_tlog::WitnessKey writes them.
    pub witnesses: Vec<String>,
    /// How many of them it takes.
    pub quorum: usize,
}

/// Asks for a proof that these entries are on the list.
#[derive(Serialize, Deserialize)]
pub struct Prove {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
    #[serde(deserialize_with = "at_most::<_, _, IDS_MAX>")]
    pub ids: Vec<EntryId>,
}

/// One proof for all of those that are on it by now.
#[derive(Serialize, Deserialize)]
pub struct Proven {
    /// In the order of the numbers in `bundle`.
    pub ids: Vec<EntryId>,
    /// A crag_tlog::Bundle as text. `None` when none of them is on it yet.
    pub bundle: Option<String>,
}
