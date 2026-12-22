//! ECDSA on P-384 with SHA-384: ES384 tokens, and the certificates and keys
//! of authorities that moved on from P-256 (SPIRE's default since 1.17).
//!
//! What [`p256`](crate::p256) says about signatures holds here: anyone can
//! write a second valid one, so their bytes never identify anything. Keys are
//! made elsewhere and only read here.

use crate::backend::rand::SystemRandom;
use crate::backend::signature::{
    EcdsaKeyPair, KeyPair, UnparsedPublicKey, ECDSA_P384_SHA384_ASN1, ECDSA_P384_SHA384_FIXED,
    ECDSA_P384_SHA384_FIXED_SIGNING,
};
use crate::wiped::Wiped;
use crate::{Error, Message};

/// What stands before the secret number in the PKCS#8 form this crate reads:
/// the curve, and no second mention of it inside the key.
const BEFORE_SECRET: &[u8] = b"\x30\x81\xb6\x02\x01\x00\x30\x10\
    \x06\x07\x2a\x86\x48\xce\x3d\x02\x01\x06\x05\x2b\x81\x04\x00\x22\
    \x04\x81\x9e\x30\x81\x9b\x02\x01\x01\x04\x30";

/// What stands between the secret number and the public key, which ends the
/// document. The `04` is that key's own first byte: it is not compressed.
const BEFORE_POINT: &[u8] = b"\xa1\x64\x03\x62\x00\x04";

/// A P-384 secret key held in software, wiped when dropped. Like the others
/// it cannot be printed or cloned:
///
/// ```compile_fail,E0277
/// let key = crag_crypto::p384::SigningKey::from_pkcs8(&[]).unwrap();
/// println!("{key:?}");
/// ```
pub struct SigningKey(Wiped<EcdsaKeyPair>);

impl SigningKey {
    /// Reads an unencrypted PKCS#8 document in DER, in the one form
    /// [`p256::SigningKey::from_pkcs8`](crate::p256::SigningKey::from_pkcs8)
    /// takes, for the same reason.
    pub fn from_pkcs8(der: &[u8]) -> Result<SigningKey, Error> {
        let refused = Error::Key("not a P-384 key in PKCS#8 with its public key");
        let after_secret = der
            .strip_prefix(BEFORE_SECRET)
            .and_then(|rest| rest.get(48..));
        let point = after_secret.and_then(|rest| rest.strip_prefix(BEFORE_POINT));
        if point.is_none_or(|point| point.len() != 96) {
            return Err(refused);
        }
        let pair = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P384_SHA384_FIXED_SIGNING,
            der,
            #[cfg(not(feature = "fips"))]
            &SystemRandom::new(),
        )
        .map_err(|_| refused)?;
        Ok(SigningKey(Wiped::new(pair)))
    }

    pub fn verifying_key(&self) -> VerifyingKey {
        let bytes = self.0.public_key().as_ref();
        VerifyingKey(bytes.try_into().expect("an uncompressed point is 97 bytes"))
    }

    /// The signature as `r` then `s`, 48 bytes each: the form ES384 uses.
    pub fn sign(&self, message: Message<'_>) -> Result<[u8; 96], Error> {
        let signature = self
            .0
            .sign(&SystemRandom::new(), &message.to_bytes())
            .map_err(|_| Error::Backend)?;
        signature.as_ref().try_into().map_err(|_| Error::Backend)
    }
}

/// A P-384 public key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VerifyingKey([u8; 97]);

impl VerifyingKey {
    /// Reads an uncompressed point: `04`, then x, then y. A point that is not
    /// on the curve is accepted here and verifies nothing.
    pub fn from_sec1(bytes: &[u8]) -> Result<VerifyingKey, Error> {
        match <[u8; 97]>::try_from(bytes) {
            Ok(point) if point[0] == 4 => Ok(VerifyingKey(point)),
            _ => Err(Error::Key("not an uncompressed P-384 point")),
        }
    }

    pub fn as_sec1(&self) -> &[u8; 97] {
        &self.0
    }

    /// Checks a signature written as `r` then `s`, as in an ES384 token.
    pub fn verify_fixed(&self, message: Message<'_>, signature: &[u8]) -> Result<(), Error> {
        UnparsedPublicKey::new(&ECDSA_P384_SHA384_FIXED, &self.0)
            .verify(&message.to_bytes(), signature)
            .map_err(|_| Error::Rejected)
    }

    /// Checks a signature in DER, as certificates have it.
    pub fn verify_der(&self, message: Message<'_>, signature: &[u8]) -> Result<(), Error> {
        UnparsedPublicKey::new(&ECDSA_P384_SHA384_ASN1, &self.0)
            .verify(&message.to_bytes(), signature)
            .map_err(|_| Error::Rejected)
    }
}
