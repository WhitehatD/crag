//! ECDSA on P-256 with SHA-256: hardware keys, cloud KMS keys and ES256
//! tokens.
//!
//! Anyone holding a valid ECDSA signature can write a second valid one for
//! the same message and key, so a signature's bytes never identify anything.

use crate::backend::rand::SystemRandom;
use crate::backend::signature::{
    EcdsaKeyPair, KeyPair, UnparsedPublicKey, ECDSA_P256_SHA256_ASN1, ECDSA_P256_SHA256_FIXED,
    ECDSA_P256_SHA256_FIXED_SIGNING,
};
use crate::wiped::Wiped;
use crate::{Error, Message};
use zeroize::Zeroizing;

/// A P-256 secret key held in software, wiped when dropped. Like the Ed25519
/// one it cannot be printed or cloned:
///
/// ```compile_fail,E0277
/// let key = crag_crypto::p256::SigningKey::generate().unwrap();
/// println!("{key:?}");
/// ```
pub struct SigningKey {
    pkcs8: Zeroizing<Vec<u8>>,
    pair: Wiped<EcdsaKeyPair>,
}

impl SigningKey {
    pub fn generate() -> Result<SigningKey, Error> {
        let document = Wiped::new(
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
                .map_err(|_| Error::Backend)?,
        );
        Self::from_pkcs8(document.as_ref())
    }

    /// Reads an unencrypted PKCS#8 document in DER, with its public key.
    pub fn from_pkcs8(der: &[u8]) -> Result<SigningKey, Error> {
        let pair = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            der,
            #[cfg(not(feature = "fips"))]
            &SystemRandom::new(),
        )
        .map_err(|_| Error::Key("not a P-256 key in PKCS#8 with its public key"))?;
        Ok(SigningKey {
            pkcs8: Zeroizing::new(der.to_vec()),
            pair: Wiped::new(pair),
        })
    }

    /// The PKCS#8 document, to store where secrets are stored.
    pub fn expose_pkcs8(&self) -> &[u8] {
        &self.pkcs8
    }

    pub fn verifying_key(&self) -> VerifyingKey {
        let bytes = self.pair.public_key().as_ref();
        VerifyingKey(bytes.try_into().expect("an uncompressed point is 65 bytes"))
    }

    /// The signature as `r` then `s`, 32 bytes each: the form ES256 uses.
    pub fn sign(&self, message: Message<'_>) -> Result<[u8; 64], Error> {
        let signature = self
            .pair
            .sign(&SystemRandom::new(), &message.to_bytes())
            .map_err(|_| Error::Backend)?;
        signature.as_ref().try_into().map_err(|_| Error::Backend)
    }
}

/// A P-256 public key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VerifyingKey([u8; 65]);

impl VerifyingKey {
    /// Reads an uncompressed point: `04`, then x, then y. A JWK or a WebAuthn
    /// key gives x and y. A point that is not on the curve is accepted here
    /// and verifies nothing.
    pub fn from_sec1(bytes: &[u8]) -> Result<VerifyingKey, Error> {
        match <[u8; 65]>::try_from(bytes) {
            Ok(point) if point[0] == 4 => Ok(VerifyingKey(point)),
            _ => Err(Error::Key("not an uncompressed P-256 point")),
        }
    }

    pub fn as_sec1(&self) -> &[u8; 65] {
        &self.0
    }

    /// Checks a signature written as `r` then `s`, as in an ES256 token.
    pub fn verify_fixed(&self, message: Message<'_>, signature: &[u8]) -> Result<(), Error> {
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &self.0)
            .verify(&message.to_bytes(), signature)
            .map_err(|_| Error::Rejected)
    }

    /// Checks a signature in DER, as hardware keys, WebAuthn and KMS give it.
    pub fn verify_der(&self, message: Message<'_>, signature: &[u8]) -> Result<(), Error> {
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, &self.0)
            .verify(&message.to_bytes(), signature)
            .map_err(|_| Error::Rejected)
    }
}
