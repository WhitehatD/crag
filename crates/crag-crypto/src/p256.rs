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
use crate::{Error, Message, Secret};

/// What stands before the secret number in the PKCS#8 form this crate reads:
/// the curve, and no second mention of it inside the key.
const BEFORE_SECRET: &[u8] = b"\x30\x81\x87\x02\x01\x00\x30\x13\
    \x06\x07\x2a\x86\x48\xce\x3d\x02\x01\x06\x08\x2a\x86\x48\xce\x3d\x03\x01\x07\
    \x04\x6d\x30\x6b\x02\x01\x01\x04\x20";

/// What stands between the secret number and the public key, which ends the
/// document. The `04` is that key's own first byte: it is not compressed.
const BEFORE_POINT: &[u8] = b"\xa1\x44\x03\x42\x00\x04";

/// A P-256 secret key held in software, wiped when dropped. Like the Ed25519
/// one it cannot be printed or cloned:
///
/// ```compile_fail,E0277
/// let key = crag_crypto::p256::SigningKey::generate().unwrap();
/// println!("{key:?}");
/// ```
pub struct SigningKey {
    pkcs8: Secret<Vec<u8>>,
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

    /// Reads an unencrypted PKCS#8 document in DER, in the form OpenSSL, Go,
    /// ring and AWS-LC write: with the public key, and with neither
    /// attributes nor the curve named twice. `openssl ec`, then
    /// `openssl pkcs8 -topk8 -nocrypt`, turns another form into it.
    ///
    /// Each backend also reads some other forms, and not the same ones. They
    /// are refused here and not left to it, so a stored key opens on both.
    pub fn from_pkcs8(der: &[u8]) -> Result<SigningKey, Error> {
        let refused = Error::Key("not a P-256 key in PKCS#8 with its public key");
        let after_secret = der
            .strip_prefix(BEFORE_SECRET)
            .and_then(|rest| rest.get(32..));
        let point = after_secret.and_then(|rest| rest.strip_prefix(BEFORE_POINT));
        if point.is_none_or(|point| point.len() != 64) {
            return Err(refused);
        }
        let pair = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            der,
            #[cfg(not(feature = "fips"))]
            &SystemRandom::new(),
        )
        .map_err(|_| refused)?;
        Ok(SigningKey {
            pkcs8: Secret::new(der.to_vec()),
            pair: Wiped::new(pair),
        })
    }

    /// The PKCS#8 document, to store where secrets are stored.
    pub fn expose_pkcs8(&self) -> &[u8] {
        self.pkcs8.expose()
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

    /// The same in DER, the form TLS, MLS and X.509 use (RFC 3279, section
    /// 2.2.3).
    pub fn sign_der(&self, message: Message<'_>) -> Result<Vec<u8>, Error> {
        Ok(to_der(&self.sign(message)?))
    }
}

/// `r` then `s` as a SEQUENCE of two INTEGERs. An INTEGER has no more leading
/// zeros than it takes to keep its first bit clear.
fn to_der(fixed: &[u8; 64]) -> Vec<u8> {
    let mut body = Vec::with_capacity(70);
    for number in fixed.as_chunks::<32>().0 {
        let zeros = number.iter().take_while(|byte| **byte == 0).count().min(31);
        let digits = &number[zeros..];
        let sign = usize::from(digits[0] >= 0x80);
        body.extend([2, (sign + digits.len()) as u8]);
        body.extend(&[0][..sign]);
        body.extend(digits);
    }
    let mut der = vec![0x30, body.len() as u8];
    der.append(&mut body);
    der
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn der_integers_are_minimal() {
        let mut fixed = [0; 64];
        fixed[31] = 0x80;
        fixed[62] = 0x7f;
        assert_eq!(to_der(&fixed), b"\x30\x08\x02\x02\x00\x80\x02\x02\x7f\x00");
        assert_eq!(to_der(&[0; 64]), b"\x30\x06\x02\x01\x00\x02\x01\x00");
        let der = to_der(&[0xff; 64]);
        assert_eq!(der[..5], *b"\x30\x46\x02\x21\x00");
        assert_eq!(der.len(), 72);
    }

    #[test]
    fn a_der_signature_verifies() {
        let key = SigningKey::generate().unwrap();
        let public = key.verifying_key();
        // Enough signatures to meet numbers with leading zeros.
        for i in 0..600u32 {
            let bytes = i.to_be_bytes();
            let signature = key.sign_der(Message::external(&bytes)).unwrap();
            let verify = |message| public.verify_der(Message::external(message), &signature);
            assert_eq!(verify(&bytes), Ok(()));
            assert_eq!(verify(b"other"), Err(Error::Rejected));
        }
    }
}
