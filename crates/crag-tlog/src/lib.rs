//! A transparency log: a public, append-only list whose keeper cannot remove,
//! change or reorder an entry without being caught.
//!
//! The entries are the leaves of a Merkle tree ([RFC 6962] section 2.1). The
//! keeper signs a *checkpoint*: the number of leaves and one hash that stands
//! for all of them. Two short proofs follow from it, and anyone holding the
//! checkpoint can check them without the log:
//!
//! - inclusion: this entry is leaf number `i` ([`verify_inclusion`]);
//! - consistency: a later checkpoint only added to an earlier one
//!   ([`verify_consistency`]).
//!
//! The formats are the public C2SP ones, so the log can be read, mirrored and
//! witnessed by programs that know nothing of crag: [signed-note],
//! [tlog-checkpoint] and [tlog-tiles].
//!
//! # Two sides
//!
//! - **A device** checks. That is this crate as it comes: [`Checkpoint::open`]
//!   with a pinned [`note::VerifierKey`], then the two `verify_` functions.
//! - **A server** keeps the log. That is the `log` feature: `log::Log`, over a
//!   `log::TileStore`. A program that runs on a device must not turn it on.
//!
//! The README has the threat model and says how to wire the log into crag.
//!
//! [RFC 6962]: https://www.rfc-editor.org/rfc/rfc6962.html
//! [signed-note]: https://c2sp.org/signed-note@v1.1.0
//! [tlog-checkpoint]: https://c2sp.org/tlog-checkpoint@v1.1.0
//! [tlog-tiles]: https://c2sp.org/tlog-tiles@v1.0.0

#![deny(unsafe_code)]

mod checkpoint;
#[cfg(feature = "log")]
pub mod log;
mod merkle;
pub mod note;

pub use checkpoint::Checkpoint;
pub use merkle::{verify_consistency, verify_inclusion, Hash, Tree};

/// Why a note, a checkpoint or a proof was not accepted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("malformed {0}")]
    Malformed(&'static str),
    /// No known key signed the note.
    #[error("not signed by a known key")]
    Unsigned,
    /// The signature that names this known key is not its signature of this
    /// text.
    #[error("invalid signature for the key {0}")]
    Signature(String),
    /// Two of the keys to check with have one name and one key id.
    #[error("more than one key given as {0}")]
    AmbiguousKey(String),
    /// The checkpoint is signed by the right key and speaks for another log.
    #[error("a checkpoint of another log")]
    Origin,
    #[error("the proof does not hold")]
    Proof,
}

/// Compiles and runs the examples in the README.
#[cfg(all(doctest, feature = "log"))]
#[doc = include_str!("../README.md")]
struct Readme;
