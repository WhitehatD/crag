//! A key for each entry, under a master key the customer holds.
//!
//! A crag server uses this crate to store entries it can only read back while
//! the customer lets it. Each entry is sealed with a random key of its own (the
//! *data key*). The data key is stored next to it, but wrapped: encrypted by a
//! key in the customer's KMS, which never leaves there. Every entry that is
//! opened is a request to the KMS, for that one entry.
//!
//! - **The customer stops it.** They take away the server's access to their
//!   key. Once their KMS refuses and the data keys kept in memory have run out,
//!   [`EntryKeys::open`] gives [`Error::Refused`] for every entry.
//! - **One entry is destroyed.** [`EntryKeys::destroy`] deletes its wrapped
//!   key and gives a signed record of it, [`Sanitised`].
//!
//! The customer's key is a [`KeyEncryptionKey`]: [`AwsKms`], [`GoogleKms`],
//! [`AzureKeyVault`], [`VaultTransit`], or for development [`LocalKek`]. Each
//! reaches its provider through a [`Transport`], which tests replace.
//!
//! This is for servers. A program on a device has no use for any of it and
//! must not link it; the README says why, and how to wire it into `crag serve`.
//!
//! ```
//! use crag_keys::{EntryKeys, LocalKek, Place};
//! use std::time::{Duration, SystemTime};
//!
//! # fn main() -> Result<(), crag_keys::Error> {
//! # let file = std::env::temp_dir().join(format!("crag-keys-doc-{}", std::process::id()));
//! let keys = EntryKeys::new(LocalKek::open_or_create(&file)?, Duration::from_secs(60));
//! let place = Place { core: "77c1e0", entry: "9f2c41d7", sealer: "ed25519:4f1c", version: 1 };
//!
//! let sealed = keys.seal(&place, b"the entry", SystemTime::now())?;
//! let text = keys.open(&place, &sealed, SystemTime::now())?;
//! assert_eq!(text.expose(), b"the entry");
//! # std::fs::remove_file(file).unwrap();
//! # Ok(()) }
//! ```
//!
//! Calls block until the provider answers. With [`Http`] that is 30 seconds at
//! most, and on top of it what the server's own credentials take when they are
//! asked for: 5 seconds from the metadata service of Google Cloud or Azure, 15
//! from that of EC2, 30 from AWS STS. So a call can take a minute, and looking up
//! a host's name comes on top. Many threads do not make it longer: those that
//! wait for credentials share one answer, also when it is a failure.
//!
//! In async code, use `spawn_blocking`, and give the threads of one customer's
//! key a limit: the README says why. The caller passes the time, which a request
//! to AWS is signed with.

#![forbid(unsafe_code)]

mod aws;
mod azure;
mod cache;
mod google;
mod keys;
mod local;
mod provider;
mod shred;
#[cfg(test)]
mod testing;
mod token;
mod vault;

pub use aws::AwsKms;
pub use azure::AzureKeyVault;
pub use crag_aws::{Chain, Http, Request, Response, Transport};
pub use google::GoogleKms;
pub use keys::{DataKey, EntryKeys, KeyEncryptionKey, Place, Sealed};
pub use local::LocalKek;
pub use shred::{DekStore, Found, Sanitised, StoreError};
pub use vault::{TransitKey, VaultTransit};

/// Compiles and runs the example in the README.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

/// Why an entry was not sealed, opened or destroyed. `key` names the provider
/// and the key, and `why` is what the provider said. No error carries a data
/// key, a token or the text of an entry.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The key's owner does not let this server use it: access was taken away,
    /// or the key is disabled, deleted or about to be. No other entry under
    /// this key will open either, until the owner allows it again.
    #[error("the owner of {key} does not let this server use it: {why}")]
    Refused { key: String, why: String },
    /// The provider let this server use the key, and the request did not work.
    /// For an entry being opened: its data key was wrapped by another key or
    /// for another place, or was changed.
    #[error("{key} does not accept this: {why}")]
    Rejected { key: String, why: String },
    /// The provider did not answer, or not now. The same call can work later.
    #[error("no answer from {key}: {why}")]
    Unavailable { key: String, why: String },
    /// This server's own setup is wrong: the name of a key that cannot be one,
    /// or credentials that are missing, expired or not valid.
    #[error("{0}")]
    Setup(String),
    /// There is no data key for this entry in the store.
    #[error("no data key is kept for this entry")]
    NoKey,
    /// The store of wrapped keys failed.
    #[error("the store of wrapped keys failed: {0}")]
    Store(String),
    /// The text of an entry was sealed with another key or for another place,
    /// or was changed.
    #[error(transparent)]
    Crypto(#[from] crag_crypto::Error),
}
