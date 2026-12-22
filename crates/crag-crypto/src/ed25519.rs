//! Ed25519 (RFC 8032): crag's own signatures.
//!
//! Verification is strict, so one signature has one answer everywhere and
//! speaks for one message only. Beyond RFC 8032's own checks (a canonical
//! `S`, the cofactorless equation) it refuses a public key or an `R` that is
//! not canonically encoded or has small order. A small-order public key would
//! let its holder publish one signature that verifies for every message. The
//! accepted set is the one ed25519-dalek calls `verify_strict`, less the few
//! non-canonical public keys that one lets through.

use crate::backend::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use crate::wiped::Wiped;
use crate::{Error, Message};
use zeroize::Zeroizing;

/// An Ed25519 secret key, wiped when dropped.
///
/// It has no `Debug`, `Display` or `Clone`, so it cannot reach a log by way
/// of a struct that holds it:
///
/// ```compile_fail,E0277
/// let key = crag_crypto::ed25519::SigningKey::generate().unwrap();
/// println!("{key:?}");
/// ```
pub struct SigningKey {
    seed: Box<Zeroizing<[u8; 32]>>,
    pair: Wiped<Ed25519KeyPair>,
}

impl SigningKey {
    pub fn generate() -> Result<SigningKey, Error> {
        #[cfg(not(feature = "fips"))]
        let seed = crate::random::<32>()?;
        // The module makes the pair itself, which is its approved service for
        // making keys; the seed is read back from it.
        #[cfg(feature = "fips")]
        let seed = {
            use aws_lc_rs::encoding::AsBigEndian;
            let pair = Ed25519KeyPair::generate().map_err(|_| Error::Backend)?;
            let bytes = pair.seed().and_then(|seed| seed.as_be_bytes());
            let bytes = bytes.map_err(|_| Error::Backend)?;
            Zeroizing::new(<[u8; 32]>::try_from(bytes.as_ref()).map_err(|_| Error::Backend)?)
        };
        Self::from_seed(&seed)
    }

    /// The key a 32-byte seed stands for (RFC 8032's "secret key").
    pub fn from_seed(seed: &[u8; 32]) -> Result<SigningKey, Error> {
        let pair = Ed25519KeyPair::from_seed_unchecked(seed).map_err(|_| Error::Backend)?;
        Ok(SigningKey {
            seed: Box::new(Zeroizing::new(*seed)),
            pair: Wiped::new(pair),
        })
    }

    /// The seed, to store where secrets are stored.
    pub fn expose_seed(&self) -> &[u8; 32] {
        &self.seed
    }

    pub fn verifying_key(&self) -> VerifyingKey {
        let bytes = self.pair.public_key().as_ref();
        VerifyingKey(bytes.try_into().expect("an Ed25519 public key is 32 bytes"))
    }

    pub fn sign(&self, message: Message<'_>) -> [u8; 64] {
        let signature = self.pair.sign(&message.to_bytes());
        let bytes = signature.as_ref();
        bytes.try_into().expect("an Ed25519 signature is 64 bytes")
    }
}

/// An Ed25519 public key that is canonical and does not have small order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VerifyingKey([u8; 32]);

impl VerifyingKey {
    /// Refuses the keys no honest signer has. A key that is not a point on
    /// the curve is accepted here and verifies nothing.
    pub fn from_bytes(bytes: &[u8; 32]) -> Result<VerifyingKey, Error> {
        if !is_sound_point(bytes) {
            return Err(Error::Key("an Ed25519 key of small order or not canonical"));
        }
        Ok(VerifyingKey(*bytes))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn verify(&self, message: Message<'_>, signature: &[u8]) -> Result<(), Error> {
        match signature.first_chunk::<32>() {
            Some(r) if signature.len() == 64 && is_sound_point(r) => {}
            _ => return Err(Error::Rejected),
        }
        UnparsedPublicKey::new(&ED25519, &self.0)
            .verify(&message.to_bytes(), signature)
            .map_err(|_| Error::Rejected)
    }
}

/// The y coordinates of the eight points whose order divides 8, little-endian
/// without the sign bit: 0, 1, -1 and the two of order 8.
const SMALL_ORDER_Y: [[u8; 32]; 5] = [
    [0; 32],
    {
        let mut one = [0; 32];
        one[0] = 1;
        one
    },
    {
        let mut minus_one = [0xff; 32];
        minus_one[0] = 0xec;
        minus_one[31] = 0x7f;
        minus_one
    },
    [
        0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef, 0x98,
        0xf0, 0xd5, 0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88, 0x6d, 0x53,
        0xfc, 0x05,
    ],
    [
        0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10, 0x67,
        0x0f, 0x2a, 0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77, 0x92, 0xac,
        0x03, 0x7a,
    ],
];

/// Whether an encoded point has a canonical y (below 2^255 - 19) and an order
/// above 8. It is only asked about public values, so its time may vary.
fn is_sound_point(encoded: &[u8; 32]) -> bool {
    let mut y = *encoded;
    y[31] &= 0x7f;
    let canonical = y[31] != 0x7f || y[0] < 0xed || y[1..31].iter().any(|b| *b != 0xff);
    canonical && !SMALL_ORDER_Y.contains(&y)
}
