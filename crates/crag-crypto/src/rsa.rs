//! RSA PKCS#1 v1.5 with SHA-256, verification only: RS256 tokens from
//! identity providers that sign with nothing newer.

use crate::backend::signature::{RsaPublicKeyComponents, RSA_PKCS1_2048_8192_SHA256};
use crate::{Error, Message};

/// An RSA public key of 2,048 to 8,192 bits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyingKey {
    n: Vec<u8>,
    e: Vec<u8>,
}

impl VerifyingKey {
    /// Takes the modulus and exponent big-endian and without leading zeros,
    /// as a JWK's `n` and `e` decode.
    ///
    /// The exponent is odd and from 65,537 (FIPS 186-5) to 2^33 - 1, the most
    /// ring takes. Sizes are checked here and not left to the backend, so
    /// ring and AWS-LC take the same keys.
    pub fn from_components(n: &[u8], e: &[u8]) -> Result<VerifyingKey, Error> {
        if !(2048..=8192).contains(&bits(n)) || n[n.len() - 1] & 1 == 0 {
            return Err(Error::Key("an RSA modulus is odd and 2,048 to 8,192 bits"));
        }
        if !(17..=33).contains(&bits(e)) || e[e.len() - 1] & 1 == 0 {
            return Err(Error::Key("an RSA exponent is odd and at least 65,537"));
        }
        Ok(VerifyingKey {
            n: n.to_vec(),
            e: e.to_vec(),
        })
    }

    pub fn verify(&self, message: Message<'_>, signature: &[u8]) -> Result<(), Error> {
        RsaPublicKeyComponents {
            n: &self.n,
            e: &self.e,
        }
        .verify(&RSA_PKCS1_2048_8192_SHA256, &message.to_bytes(), signature)
        .map_err(|_| Error::Rejected)
    }
}

/// The length in bits of a big-endian number; 0 when it is empty or starts
/// with a zero byte, which is not its shortest form.
fn bits(number: &[u8]) -> usize {
    match number.first() {
        None | Some(0) => 0,
        Some(top) => number.len() * 8 - top.leading_zeros() as usize,
    }
}
