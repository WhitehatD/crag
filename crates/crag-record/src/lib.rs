//! The format of crag's signed record: bytes in, bytes out. The README has all
//! of it, for whoever writes another implementation or checks a core without
//! crag.
//!
//! A core is a set of entries that starts with one genesis entry. An entry is
//! a signed [`Header`] of 148 bytes and 32 more for each parent, and the words
//! it commits to while they are kept:
//!
//! ```text
//! commitment = SHA-256(message("payload", blinder, payload))
//! id         = SHA-256(message("entry", header))
//! signature  = Ed25519(writer's key, message("signature", id))
//! ```
//!
//! The payload is canonical JSON ([`json`]) with everything that can reveal
//! content, and the blinder 32 random bytes hashed with it. So an id says
//! nothing about the words, even to someone who guesses them exactly, and once
//! both are erased the header, its signature and every link to it still verify.
//!
//! [`sign`] makes an entry, [`Entry::check`] checks one alone, and
//! [`line`](mod@line) writes and reads it as a line of an export. [`judge`] and
//! [`cuts`] say whether an entry counts, [`heads`] which notes answer a
//! subject, and [`replaced`] which no longer do. [`seal`](seal::seal) makes the
//! form in which an entry goes to a server that must not read it.
//!
//! Nothing here opens a file or a connection, reads a clock or the
//! environment, starts a thread or asks for randomness: a caller passes the
//! time and the random bytes in. The one exception is the nonce of a sealed
//! text, which `crag-crypto` draws itself. The crate therefore runs wherever
//! Rust does, `wasm32-unknown-unknown` included.

#![forbid(unsafe_code)]

mod entry;
mod header;
mod heads;
pub mod json;
pub mod line;
mod payload;
mod rules;
pub mod seal;

pub use entry::{leaf, sign, signed_by, Body, Draft, Entry};
pub use header::{id_of, Header, Kind};
pub use heads::{heads, replaced, stands_over, under, under_any, Links};
pub use payload::{
    Ask, Asks, FileSeen, Genesis, Late, LetIn, Link, Note, Payload, Rel, Removed, Role, Vouched,
};
pub use rules::{cuts, judge, Chains, Cuts, Judged, Leaving, Linked, Out, Removal, Seat, State};
pub use seal::ENVELOPE_MAX;

use crag_crypto::encoding::{hex, unhex};
use crag_crypto::Domain;
use std::fmt;
use std::str::FromStr;

/// Compiles and runs the example in the README.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

/// The version of the format, and the first byte of every header.
pub const FORMAT: u8 = 2;
/// The most bytes in the payload of a note, of an identity, or of a kind this
/// version does not know.
pub const PAYLOAD_MAX: usize = 1 << 20;
/// The most bytes in the payload of any other kind.
pub const SMALL_MAX: usize = 4096;
/// The latest time an entry can have, in microseconds since the Unix epoch: a
/// day in the year 2255. It is the largest whole number a payload can hold,
/// and the largest every JSON reader reads exactly.
pub const TIME_MAX: u64 = (1 << 53) - 1;

/// What the commitment to a blinder and a payload is a hash of.
const PAYLOAD: Domain = Domain::new("crag-record/payload/v2");
/// What the id of a header is a hash of.
const ENTRY: Domain = Domain::new("crag-record/entry/v2");
/// What a writer signs: the id.
const SIGNATURE: Domain = Domain::new("crag-record/signature/v2");
/// What the keys of an envelope's two parts are derived for.
const HEADER_KEY: Domain = Domain::new("crag-record/seal-header-key/v2");
const PAYLOAD_KEY: Domain = Domain::new("crag-record/seal-payload-key/v2");
/// What each sealed text of an envelope is: its two parts, and the key of one
/// entry under the key of the core.
const SEALED_HEADER: Domain = Domain::new("crag-record/sealed-header/v2");
const SEALED_PAYLOAD: Domain = Domain::new("crag-record/sealed-payload/v2");
const WRAPPED_DATA_KEY: Domain = Domain::new("crag-record/wrapped-data-key/v2");
/// What stands for a payload part in the sealer's signature.
const PAYLOAD_PART: Domain = Domain::new("crag-record/payload-part/v2");
/// What a sealer signs.
const ENVELOPE: Domain = Domain::new("crag-record/envelope/v2");
/// What the key is derived for that hands an epoch key to a member, and what
/// the epoch key is once it is wrapped.
const EPOCH_KEY: Domain = Domain::new("crag-record/epoch-key/v2");
const WRAPPED_EPOCH_KEY: Domain = Domain::new("crag-record/wrapped-epoch-key/v2");
/// What the maker of a core signs to put it on a server.
const SHARE: Domain = Domain::new("crag-record/share/v2");
/// What a key signs to be registered with a server.
const REGISTER: Domain = Domain::new("crag-record/register/v2");
/// What a public log keeps of an entry.
const LEAF: Domain = Domain::new("crag-record/leaf/v2");

/// The hash of a header, which names its entry. A core's id is that of its
/// genesis entry.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id(pub [u8; 32]);

impl Id {
    /// 32 zero bytes: the core and the previous entry of a genesis entry.
    pub const NONE: Id = Id([0; 32]);

    /// The first 8 characters, which is what people are shown.
    pub fn short(&self) -> String {
        hex(&self.0[..4])
    }
}

/// 64 lower-case hex characters.
impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex(&self.0))
    }
}

impl fmt::Debug for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Exactly what `Display` writes.
impl FromStr for Id {
    type Err = Error;

    fn from_str(text: &str) -> Result<Id, Error> {
        hex32(text)
            .map(Id)
            .ok_or(Error::Crypto(crag_crypto::Error::Encoding(
                "an id, which is 64 lower-case hex characters",
            )))
    }
}

/// The 32 bytes 64 lower-case hex characters stand for: an id, a public key,
/// the hash of a file.
fn hex32(text: &str) -> Option<[u8; 32]> {
    unhex(text).ok()?.try_into().ok()
}

/// Where an entry stands in its core. Sorting by place puts every entry after
/// all it links to, and gives the same order on every copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place {
    /// One more than the highest among the entries it links to; 0 for genesis.
    pub height: u32,
    pub id: Id,
}

/// Why something is not an entry, or not one of this core.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("not a crag entry: {0}")]
    Form(&'static str),
    #[error("an export in format {0}; this crag reads format {FORMAT}")]
    Format(u64),
    #[error("an entry of another core")]
    Core,
    #[error("the signature does not verify")]
    Signature,
    #[error("the words are not the ones signed")]
    Words,
    #[error("its words are missing")]
    Missing,
    #[error("does not open: another key, another core, or changed on the way")]
    Sealed,
    #[error("the words are {0} bytes; an entry of this kind holds at most {1}")]
    TooLong(usize, usize),
    #[error(transparent)]
    Crypto(#[from] crag_crypto::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_has_one_spelling() {
        let id = Id(std::array::from_fn(|i| i as u8 + 0xa0));
        let text = id.to_string();
        assert_eq!(text.len(), 64);
        assert_eq!(id.short(), "a0a1a2a3");
        assert_eq!(text.parse(), Ok(id));
        for bad in [
            "",
            "a0a1a2a3",
            &text.to_uppercase(),
            &format!("{text}a0"),
            &format!(" {}", &text[1..]),
        ] {
            let err = bad.parse::<Id>().unwrap_err().to_string();
            assert!(err.starts_with("not an id"), "{bad}: {err}");
        }
    }

    /// Another implementation starts from these bytes.
    #[test]
    fn a_message_starts_with_its_purpose() {
        assert_eq!(
            hex(&PAYLOAD.over(&[]).to_bytes()),
            "637261670016637261672d7265636f72642f7061796c6f61642f7632"
        );
    }

    #[test]
    fn height_comes_before_id_in_the_order_of_places() {
        let place = |height, byte| Place {
            height,
            id: Id([byte; 32]),
        };
        let mut places = [place(2, 0), place(1, 9), place(0, 5), place(1, 3)];
        places.sort();
        assert_eq!(places, [place(0, 5), place(1, 3), place(1, 9), place(2, 0)]);
    }
}
