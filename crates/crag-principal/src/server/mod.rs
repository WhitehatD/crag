//! Checking who someone is, for a server: the tokens that platforms give their
//! jobs and workloads, and the logins of those that have a key.
//!
//! ```no_run
//! use crag_aws::Http;
//! use crag_principal::server::{Error, Organisation, Verifier};
//! use std::time::SystemTime;
//!
//! # fn main() -> Result<(), Error> {
//! // One for the server.
//! let verifier = Verifier::new("https://crag.example", Http::new().public_only());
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
//!    organisation allows for it: RS256, ES256, ES384 or EdDSA with Ed25519. A
//!    JWT-SVID may not have the last.
//! 3. One of that issuer's current keys, of the type for that algorithm, made
//!    its signature.
//! 4. It has not expired, is not from the future, and is not good for longer
//!    than the organisation allows. Clocks may differ by a minute.
//! 5. It is for this server and for nobody else.
//! 6. It has the claims the organisation requires.
//! 7. It was not used before, where the platform gives a new one each time.
//!
//! Where there is no token, the client asks for a [`Verifier::challenge`] and
//! answers it with one of three logins. Each is taken once:
//!
//! | The client has | It sends | The server calls |
//! | --- | --- | --- |
//! | an AWS role | [`AwsLogin`](crate::AwsLogin) | [`Verifier::verify_aws`] |
//! | a SPIFFE certificate | [`CertificateLogin`](crate::CertificateLogin) | [`Verifier::verify_certificate`] |
//! | a key of its own | [`DeviceLogin`](crate::DeviceLogin) | [`Verifier::verify_device`], after [`Verifier::enroll`] |
//!
//! [`Verifier::exchange`] is all of these in one: it takes a
//! [`TokenRequest`](crate::TokenRequest) with any of them, asks the core's [`Policies`] and
//! returns a [`Grant`]. With the feature `passes` it also takes a [`Pass`](crate::Pass), and
//! a grant can be made into one.
//!
//! The caller passes the time. The only network access is through [`Fetch`],
//! and only to an issuer the organisation trusts, and through the
//! [`crag_aws::Transport`] given to `verify_aws`. One [`crag_aws::Http`] is
//! both.

mod act;
mod aws;
mod certificate;
mod devices;
mod exchange;
mod fetch;
mod keys;
mod once;
#[cfg(feature = "passes")]
mod pass;
mod platforms;
mod policy;
mod token;
mod trust;
mod verify;
mod x509;

pub use devices::{join_token, Device, DeviceStore, JoinGrant, Person, Scope, StoreError};
pub use exchange::{Grant, Target};
pub use fetch::Fetch;
pub use policy::{Core, Decision, Policies};
pub use trust::Organisation;
pub use verify::{Verified, Verifier};

use crate::Action;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};
use token::Algorithm;

/// Why a token or a login was not taken, or settings were not. No message has
/// any of the token in it.
///
/// [`Keys`](Error::Keys), [`Aws`](Error::Aws), [`Store`](Error::Store),
/// [`Busy`](Error::Busy) and [`Crypto`](Error::Crypto) are the server's trouble
/// and may pass. [`Settings`](Error::Settings) and [`Policy`](Error::Policy)
/// are the organisation's to mend; the others are about what was sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("the trust settings cannot be used: {0}")]
    Settings(String),
    #[error("this is not a token that is read here: {0}")]
    Malformed(&'static str),
    #[error("the issuer is not one this organisation trusts")]
    Issuer,
    #[error("the signature algorithm is not allowed")]
    Algorithm,
    /// The reason names a URL and what it answered. It is for the server's log.
    #[error("the issuer's keys could not be had: {0}")]
    Keys(String),
    #[error("the issuer has no key like the one that signed it")]
    UnknownKey,
    #[error("the signature is not by the key it should be, or is for another server")]
    Signature,
    #[error("the token or certificate has expired")]
    Expired,
    #[error("the token or certificate is from the future")]
    NotYetValid,
    #[error("the token is good for longer than the {0} seconds allowed")]
    Lifetime(i64),
    /// It names the audience to ask for.
    #[error("the token is not for {0} alone")]
    Audience(String),
    /// It names the claim.
    #[error("the claim {0} is missing or not accepted")]
    Claim(String),
    #[error("the token or challenge was used before")]
    Replayed,
    #[error("too many tokens or challenges are in use")]
    Busy,
    #[error("the challenge is not from this server, or is too old: ask for another")]
    Challenge,
    /// The reason is `crag-aws`'s, or the code with which AWS refused.
    #[error("this does not prove an AWS identity: {0}")]
    AwsProof(String),
    /// AWS could not be asked. The reason is for the server's log.
    #[error("AWS did not answer: {0}")]
    Aws(String),
    #[error("this certificate is not taken: {0}")]
    Certificate(String),
    #[error("the join token was used, has expired or never was one")]
    JoinToken,
    #[error("no device is enrolled with this key")]
    NotEnrolled,
    #[error("the device waits for an administrator to approve it")]
    NotApproved,
    /// What the [`DeviceStore`] said. It is for the server's log.
    #[error("the store of devices failed: {0}")]
    Store(String),
    #[error("the request cannot be answered: {0}")]
    Request(&'static str),
    #[error("the request, the device or the pass is for another core")]
    Core,
    #[error("this pass is not taken: {0}")]
    Pass(String),
    /// The policies are those that forbid it, for the audit log. Without one,
    /// none allowed it.
    #[error("the rules do not allow {action}")]
    Denied {
        action: Action,
        policies: Vec<String>,
    },
    /// The reason is Cedar's, and quotes the policy.
    #[error("the rules cannot be used: {0}")]
    Policy(String),
    #[error(transparent)]
    Crypto(#[from] crag_crypto::Error),
    #[error(transparent)]
    Chain(#[from] crate::Error),
}

/// Seconds since 1970, which is what everything here counts in.
fn since_1970(time: SystemTime) -> i64 {
    let since = time.duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs() as i64)
}

fn at(seconds: i64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds.max(0) as u64)
}

/// Takes a lock that a panic elsewhere may have left behind. What the locks
/// here guard is replaced whole, so it is never half written.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
