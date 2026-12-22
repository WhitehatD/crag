//! Who acted: a chain from the organisation or the person something was done
//! for to the agent, or the agent's agent, that did it.
//!
//! Each link of a [`PrincipalChain`] says who vouches for it: an issuer whose
//! evidence a server checked, or nobody but the one who wrote it.
//!
//! ```
//! use crag_principal::{ChainLink, Kind, PrincipalChain};
//!
//! let chain = PrincipalChain::new(vec![
//!     ChainLink::self_asserted(Kind::Human, "alice"),
//!     ChainLink::self_asserted(Kind::Harness, "claude-code"),
//! ])?
//! .with(ChainLink::self_asserted(Kind::Agent, "main"))?;
//!
//! let stored = serde_json::to_string(&chain).unwrap();
//! let read: PrincipalChain = serde_json::from_str(&stored).unwrap();
//! assert_eq!(read.digest(), chain.digest());
//! # Ok::<(), crag_principal::Error>(())
//! ```
//!
//! A device that no platform vouches for has a key of its own, and signs in
//! with it:
//!
//! ```no_run
//! use crag_principal::{DeviceLogin, Enrollment, FileKey};
//!
//! # let (path, token, challenge) = (std::path::Path::new(""), "", "");
//! // The server as this device was set up with it.
//! let server = "https://crag.example";
//! let key = FileKey::open_or_create(path)?;
//! // Once, with the token an administrator made:
//! let request = Enrollment::new(server, token, "alice-laptop", &key)?;
//! // For each session, with a new challenge from the server:
//! let login = DeviceLogin::new(server, challenge, &key)?;
//! # Ok::<(), crag_principal::KeyError>(())
//! ```
//!
//! A device needs no more than that, and gets no more. A program that signs in
//! with an AWS role turns on `aws`. Checking all of it is in `server`, behind
//! the feature of the same name. The README says how to wire them in.

#![forbid(unsafe_code)]

#[cfg(feature = "aws")]
mod aws;
mod chain;
mod key;
mod login;
#[cfg(feature = "server")]
pub mod server;

#[cfg(feature = "aws")]
pub use aws::AwsLogin;
pub use chain::{evidence_digest, ChainLink, Kind, Method, PrincipalChain, Vouch};
pub use key::{FileKey, KeyError, KeyStore, PublicKey};
pub use login::{CertificateLogin, DeviceLogin, Enrollment};

/// Why something is not a principal chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a principal chain: {0}")]
pub struct Error(pub(crate) &'static str);

/// Compiles the examples in the README.
#[cfg(all(doctest, feature = "server"))]
#[doc = include_str!("../README.md")]
struct Readme;
