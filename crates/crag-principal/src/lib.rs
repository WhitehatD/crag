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
//! With any [`Proof`] of who it is, a program asks for rights in a core with a
//! [`TokenRequest`]. An agent that got a [`Pass`] narrows it for each agent it
//! starts, without asking the server:
//!
//! ```
//! use crag_principal::{Action, Pass, PassError, Proof, TokenRequest};
//! use std::time::{Duration, SystemTime};
//!
//! /// For a sub-agent that may add notes for 15 minutes.
//! fn hire(pass: &Pass) -> Result<Pass, PassError> {
//!     let until = SystemTime::now() + Duration::from_secs(15 * 60);
//!     pass.narrow("reviewer", &[Action::Append], until)
//! }
//!
//! /// What the sub-agent sends to the server.
//! fn ask(pass: Pass) -> TokenRequest {
//!     TokenRequest::new("acme/notes", &[Action::Append], &Proof::Pass(pass), None)
//! }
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
mod pass;
mod request;
#[cfg(feature = "server")]
pub mod server;

#[cfg(feature = "aws")]
pub use aws::AwsLogin;
pub use chain::{evidence_digest, ChainLink, Kind, Method, PrincipalChain, Vouch};
pub use key::{FileKey, KeyError, KeyStore, PublicKey};
pub use login::{CertificateLogin, DeviceLogin, Enrollment};
pub use pass::{Pass, PassError};
pub use request::{Action, Proof, TokenRequest};

/// Why something is not a principal chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a principal chain: {0}")]
pub struct Error(pub(crate) &'static str);

/// Compiles the examples in the README.
#[cfg(all(doctest, feature = "server"))]
#[doc = include_str!("../README.md")]
struct Readme;
