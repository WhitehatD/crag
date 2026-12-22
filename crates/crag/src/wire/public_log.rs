//! What the public list says to a device, and to anybody.
//!
//! ```text
//! GET  /v2/log/checkpoint          anybody    the last state enough witnesses signed
//! GET  /v2/log/tile/...            anybody    the list itself, in the public C2SP form
//! GET  /v2/log/about               anybody    About
//! GET  /v2/log/request?old=N       anybody    what a witness that signed a list of N
//!                                             codes is asked now (tlog-witness)
//! POST /v2/log/cosignature?size=N  anybody    what it answered: its signature
//! POST /v2/proofs                  a member   Prove, answered with Proven
//! ```
//!
//! Whoever hands in a signature is known by it, and needs no token.

use super::{as_hex, at_most, IDS_MAX};
use serde::{Deserialize, Serialize};

/// Where the list is, for whoever reads or copies it.
pub const LIST: &str = "/v2/log/";
pub const ABOUT: &str = "/v2/log/about";
pub const PROOFS: &str = "/v2/proofs";

/// The most states of the list in one answer to [`Prove`].
pub const STATES_MAX: usize = 200;

/// The most witnesses of a list.
pub const WITNESSES_MAX: usize = 32;

/// Which list it is and whose signatures make a state of it count. An invite carries
/// it, so that a newcomer does not take the server's word for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct About {
    /// The list's key, as crag_tlog::note::VerifierKey writes it.
    pub key: String,
    /// The keys of its witnesses, as crag_tlog::WitnessKey writes them.
    pub witnesses: Vec<String>,
    /// How many of them it takes. With no witness it is 0, and the times on the list
    /// are its keeper's word.
    pub quorum: usize,
}

/// 32 bytes of the list: the code of an entry ([`crag_record::leaf`]), or a hash of a
/// proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Code(#[serde(with = "as_hex")] pub [u8; 32]);

/// Asks for proofs that these codes are on the list, and that the list only grew.
///
/// It names codes and not ids: a member can send another signature under the id of a
/// real entry, and its code is not that of the entry this device has.
#[derive(Serialize, Deserialize)]
pub struct Prove {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
    #[serde(deserialize_with = "at_most::<_, _, IDS_MAX>")]
    pub codes: Vec<Code>,
    /// The size of the last state this device was shown.
    pub seen: u64,
}

#[derive(Serialize, Deserialize)]
pub struct Proven {
    pub about: About,
    /// The last state of the list that counts. `None` while there is none.
    pub checkpoint: Option<String>,
    /// That it only added to the state of [`Prove::seen`].
    pub grew: Vec<Code>,
    /// Codes that are on it, each under the first state that had it, which is what
    /// says when. At most [`STATES_MAX`]; whoever lacks some asks again.
    pub listed: Vec<Listed>,
}

/// Codes that came on the list together.
#[derive(Serialize, Deserialize)]
pub struct Listed {
    /// In the order of the numbers in `bundle`.
    pub codes: Vec<Code>,
    /// A crag_tlog::Bundle as text.
    pub bundle: String,
    /// That [`Proven::checkpoint`] only added to the state in it.
    pub grew: Vec<Code>,
}
