//! Checking the tokens that platforms give their jobs and workloads, for a
//! server.
//!
//! ```no_run
//! use crag_principal::server::{Error, Https, Organisation, Verifier};
//! use std::time::SystemTime;
//!
//! # fn main() -> Result<(), Error> {
//! // One for the server.
//! let verifier = Verifier::new("https://crag.example", Https::public_only());
//!
//! // One for each organisation, from its settings.
//! let acme = Organisation::from_toml(
//!     r#"
//!     [[issuer]]
//!     preset = "github-actions"
//!     require = { repository_owner_id = "123456" }
//!     "#,
//! )?;
//!
//! # let token = "";
//! let verified = verifier.verify(&acme, token, SystemTime::now())?;
//! println!("{:?} until {:?}", verified.chain, verified.expires_at);
//! # Ok(()) }
//! ```
//!
//! A token passes when all of this is true, and otherwise the [`Error`] says
//! what was not:
//!
//! 1. It is a signed JWT of at most 16 KiB, needs no extension and does not
//!    say it is another type.
//! 2. Its issuer is one the organisation trusts, and its algorithm is one the
//!    organisation allows for it: RS256, ES256 or EdDSA with Ed25519.
//! 3. One of that issuer's current keys, of the type for that algorithm, made
//!    its signature.
//! 4. It has not expired, is not from the future, and is not good for longer
//!    than the organisation allows. Clocks may differ by a minute.
//! 5. It is for this server and for nobody else.
//! 6. It has the claims the organisation requires.
//! 7. It was not used before, where the platform gives a new one each time.
//!
//! The caller passes the time. The only network access is through [`Fetch`],
//! and only to an issuer the organisation trusts.

mod act;
mod fetch;
mod keys;
mod platforms;
mod token;
mod trust;
mod verify;

pub use fetch::{Fetch, Https};
pub use trust::Organisation;
pub use verify::{Verified, Verifier};

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Why a token was not taken, or settings were not. No message has any of the
/// token in it.
///
/// [`Keys`](Error::Keys) and [`Busy`](Error::Busy) are the server's trouble
/// and may pass; the others are about the token or the settings.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("the trust settings cannot be used: {0}")]
    Settings(String),
    #[error("this is not a token that is read here: {0}")]
    Malformed(&'static str),
    #[error("the token's issuer is not one this organisation trusts")]
    Issuer,
    #[error("the token's signature algorithm is not allowed")]
    Algorithm,
    /// The reason names a URL and what it answered. It is for the server's log.
    #[error("the issuer's keys could not be had: {0}")]
    Keys(String),
    #[error("the issuer has no key like the one that signed the token")]
    UnknownKey,
    #[error("the token's signature is not its issuer's")]
    Signature,
    #[error("the token has expired")]
    Expired,
    #[error("the token is from the future")]
    NotYetValid,
    #[error("the token is good for longer than the {0} seconds allowed")]
    Lifetime(i64),
    /// It names the audience to ask for.
    #[error("the token is not for {0} alone")]
    Audience(String),
    /// It names the claim.
    #[error("the token's claim {0} is missing or not accepted")]
    Claim(String),
    #[error("the token was used before")]
    Replayed,
    #[error("too many tokens of this issuer are in use")]
    Busy,
    #[error(transparent)]
    Chain(#[from] crate::Error),
}

/// Takes a lock that a panic elsewhere may have left behind. What the locks
/// here guard is replaced whole, so it is never half written.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
