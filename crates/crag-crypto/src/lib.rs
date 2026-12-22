//! The cryptography every crag crate uses, in one place.
//!
//! ring does the work, or the AWS-LC FIPS module with the `fips` feature: the
//! same API and the same bytes either way. Nothing here implements a cipher,
//! a hash or a curve.
//!
//! Two rules shape the API:
//!
//! - What is signed, hashed, authenticated or derived is a [`Message`]. It
//!   either names its purpose ([`Domain::over`]) or says that another format
//!   already does ([`Message::external`]: a JWT, a signed note, an AWS
//!   request). Bytes signed for one purpose never verify for another.
//! - What a caller could get wrong is not asked for. A nonce is never a
//!   parameter, associated data always is, a weak public key is refused where
//!   it enters, and nothing secret has a `Debug`, `Display` or `Clone`: not
//!   the key types, and not the [`Secret`] that random and derived keys and
//!   opened texts come in.

#![deny(unsafe_code)]

#[cfg(feature = "fips")]
use aws_lc_rs as backend;
#[cfg(not(feature = "fips"))]
use ring as backend;

pub mod aead;
pub mod ed25519;
pub mod encoding;
mod hash;
mod key;
mod message;
#[cfg(feature = "mls")]
pub mod mls;
pub mod p256;
pub mod p384;
pub mod rsa;
mod secret;
mod wiped;

pub use hash::{hkdf_sha256, hmac_sha256, hmac_sha256_verify, sha256, Sha256};
pub use key::{KeyError, KeyStore, PublicKey};
pub use message::{Domain, Message};
pub use secret::Secret;

use backend::rand::SecureRandom;
use subtle::ConstantTimeEq;

/// Why an operation gave nothing. It never says which check failed, and never
/// carries key material or the data that was checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// A signature, tag or sealed text is not the one this key made for this
    /// message.
    #[error("does not verify: another key, another message, or changed on the way")]
    Rejected,
    /// The key itself is malformed, too small or weak.
    #[error("not a usable key: {0}")]
    Key(&'static str),
    /// Text is not the canonical form of the named encoding.
    #[error("not {0}")]
    Encoding(&'static str),
    /// The backend failed for a reason that is not the caller's input: no
    /// randomness from the system, or a text too long to seal.
    #[error("the cryptographic backend failed")]
    Backend,
}

/// Compiles and runs the example in the README.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

/// `N` bytes from the system's random generator (the module's own in a FIPS
/// build), as a [`Secret`] because most of them become keys.
pub fn random<const N: usize>() -> Result<Secret<[u8; N]>, Error> {
    let mut bytes = Secret::new([0u8; N]);
    backend::rand::SystemRandom::new()
        .fill(bytes.expose_mut())
        .map_err(|_| Error::Backend)?;
    Ok(bytes)
}

/// Whether two byte strings are equal, taking the same time wherever they
/// differ. Only their lengths can be told apart by timing.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

/// Whether the FIPS module is doing the work, asked of the module itself: a
/// deployment that must run in FIPS mode refuses to start on `false`.
pub fn fips_mode() -> bool {
    #[cfg(feature = "fips")]
    {
        aws_lc_rs::try_fips_mode().is_ok()
    }
    #[cfg(not(feature = "fips"))]
    {
        false
    }
}
