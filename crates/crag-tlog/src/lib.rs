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
//! What they do not show is that everyone is given the same checkpoints. For
//! that, others who keep watch over the log, its *witnesses*, cosign each one
//! after checking that it extends the last. A [`Policy`] says whose
//! cosignatures count and how many are needed. Each has a time in it, so they
//! also say when.
//!
//! A [`Bundle`] is all of this in one file, to be checked offline.
//!
//! The formats are the public C2SP ones, so the log can be read, mirrored and
//! witnessed by programs that know nothing of crag: [signed-note],
//! [tlog-checkpoint], [tlog-tiles], [tlog-cosignature] and [tlog-witness].
//!
//! # Two sides
//!
//! - **A device** checks. That is this crate as it comes: [`Policy::check`]
//!   with a pinned [`note::VerifierKey`], then the two `verify_` functions, or
//!   [`Bundle::verify`] for a file.
//! - **A server** keeps the log, or is a witness of others' logs. That is the
//!   `log` feature: `log::Log`, and `witness::Witness`. The feature `server`
//!   adds the witness's HTTP interface, an axum router. A program that runs on
//!   a device must turn on neither.
//!
//! The README has the threat model and says how to wire the log into crag.
//!
//! [RFC 6962]: https://www.rfc-editor.org/rfc/rfc6962.html
//! [signed-note]: https://c2sp.org/signed-note@v1.1.0
//! [tlog-checkpoint]: https://c2sp.org/tlog-checkpoint@v1.1.0
//! [tlog-tiles]: https://c2sp.org/tlog-tiles@v1.0.0
//! [tlog-cosignature]: https://c2sp.org/tlog-cosignature@v1.1.0
//! [tlog-witness]: https://c2sp.org/tlog-witness@v1.1.0

#![deny(unsafe_code)]

mod bundle;
mod checkpoint;
mod cosignature;
#[cfg(feature = "log")]
pub mod log;
mod merkle;
pub mod note;
#[cfg(feature = "log")]
pub mod witness;

pub use bundle::Bundle;
pub use checkpoint::Checkpoint;
pub use cosignature::{Cosignature, Cosigned, Policy, WitnessKey};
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
    /// Fewer of the policy's witnesses cosigned the checkpoint than it asks
    /// for.
    #[error("cosigned by {found} of the {needed} witnesses it takes")]
    Quorum { needed: usize, found: usize },
    /// Two witnesses share a name or a key, one has the log's own key, or there
    /// are fewer of them than must cosign.
    #[error("not a witness policy: a name or key twice, the log's own key, or too few witnesses")]
    Policy,
}

/// Compiles and runs the examples in the README.
#[cfg(all(doctest, feature = "log"))]
#[doc = include_str!("../README.md")]
struct Readme;
