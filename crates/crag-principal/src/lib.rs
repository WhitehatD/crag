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
//! A device needs no more than that, and gets no more. Checking the tokens
//! that platforms issue is in `server`, behind the feature of the same name.
//! The README says how to wire both in.

#![forbid(unsafe_code)]

mod chain;
#[cfg(feature = "server")]
pub mod server;

pub use chain::{evidence_digest, ChainLink, Kind, Method, PrincipalChain, Vouch};

/// Why something is not a principal chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a principal chain: {0}")]
pub struct Error(pub(crate) &'static str);

/// Compiles the examples in the README.
#[cfg(all(doctest, feature = "server"))]
#[doc = include_str!("../README.md")]
struct Readme;
