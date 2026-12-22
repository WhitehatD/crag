//! A key of whichever kind, by its public half, and what signs with it.

use crate::{ed25519, encoding, p256, p384, Error, Message};
use std::fmt;
use std::str::FromStr;

/// The public half of a signing key, whatever its algorithm.
///
/// Its text is the algorithm and the key in hex: `ed25519:3b6a27bc...`, and
/// for the others the uncompressed point. In JSON it is that text. The hex is
/// what the record shows of the same key, so a person can compare the two.
///
/// As bytes it is the key alone. No two algorithms have keys of one length, so
/// [`PublicKey::from_bytes`] knows which it is: 32 bytes for Ed25519, 65 for
/// P-256 and 97 for P-384.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PublicKey {
    /// What crag signs its own data with.
    Ed25519(ed25519::VerifyingKey),
    /// ECDSA with SHA-256, which is what security hardware signs with.
    P256(p256::VerifyingKey),
    /// ECDSA with SHA-384.
    P384(p384::VerifyingKey),
}

impl PublicKey {
    /// Refuses what the key type of that length refuses.
    pub fn from_bytes(bytes: &[u8]) -> Result<PublicKey, Error> {
        match bytes.len() {
            32 => {
                let bytes = bytes.try_into().expect("32 bytes");
                ed25519::VerifyingKey::from_bytes(bytes).map(PublicKey::Ed25519)
            }
            65 => p256::VerifyingKey::from_sec1(bytes).map(PublicKey::P256),
            97 => p384::VerifyingKey::from_sec1(bytes).map(PublicKey::P384),
            _ => Err(Error::Key("not the length of a public key")),
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        match self {
            PublicKey::Ed25519(key) => key.as_bytes(),
            PublicKey::P256(key) => key.as_sec1(),
            PublicKey::P384(key) => key.as_sec1(),
        }
    }

    /// Checks a signature in the form [`KeyStore::sign`] gives it.
    pub fn verify(&self, message: Message<'_>, signature: &[u8]) -> Result<(), Error> {
        match self {
            PublicKey::Ed25519(key) => key.verify(message, signature),
            PublicKey::P256(key) => key.verify_fixed(message, signature),
            PublicKey::P384(key) => key.verify_fixed(message, signature),
        }
    }

    fn algorithm(&self) -> &'static str {
        match self {
            PublicKey::Ed25519(_) => "ed25519",
            PublicKey::P256(_) => "p256",
            PublicKey::P384(_) => "p384",
        }
    }
}

impl fmt::Display for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.algorithm(), encoding::hex(self.as_bytes()))
    }
}

impl FromStr for PublicKey {
    type Err = Error;

    /// Exactly what `Display` writes.
    fn from_str(text: &str) -> Result<PublicKey, Error> {
        let wrong = Error::Encoding("the text of a public key");
        let (algorithm, key) = text.split_once(':').ok_or(wrong)?;
        let bytes = encoding::unhex(key).map_err(|_| wrong)?;
        let key = PublicKey::from_bytes(&bytes)?;
        match key.algorithm() == algorithm {
            true => Ok(key),
            false => Err(wrong),
        }
    }
}

/// The text in JSON, and the bytes in a format that people do not read.
#[cfg(feature = "serde")]
impl serde::Serialize for PublicKey {
    fn serialize<S: serde::Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        match out.is_human_readable() {
            true => out.collect_str(self),
            false => out.serialize_bytes(self.as_bytes()),
        }
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for PublicKey {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<PublicKey, D::Error> {
        let key = match from.is_human_readable() {
            true => String::deserialize(from)?.parse(),
            false => PublicKey::from_bytes(&Vec::deserialize(from)?),
        };
        key.map_err(serde::de::Error::custom)
    }
}

/// Why a key could not sign: hardware that is busy, locked or gone. The keys
/// of this crate give their [`Error`] here.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the key cannot be used: {0}")]
pub struct KeyError(pub String);

impl From<Error> for KeyError {
    fn from(error: Error) -> KeyError {
        KeyError(error.to_string())
    }
}

/// A key pair, wherever its secret half is. What a device signs in with and
/// what makes it a member of a team are asked of this, so a key in hardware
/// takes one implementation of it and changes nothing else.
///
/// - **The key of the ledger**, which signs what a device writes: an
///   [`ed25519::SigningKey`]. It is the device's one key, and is what a device
///   without hardware gives here too.
/// - **Secure Enclave.** It "works only with NIST P-256 elliptic curve keys",
///   so the key is a [`PublicKey::P256`]. CryptoKit's
///   `SecureEnclave.P256.Signing.PrivateKey` hashes the message itself; its
///   signature's `rawRepresentation` is what [`sign`](Self::sign) returns.
/// - **TPM 2.0**, with `TPM2_Sign`, or on Windows `NCryptSignHash` and the
///   Microsoft Platform Crypto Provider. Both take the message's SHA-256.
///   `TPM2_Sign` returns `r` and `s` apart and may leave out leading zeros:
///   pad each to 32 bytes.
/// - **An SVID's key**, as the SPIFFE Workload API hands it over: a
///   [`p256::SigningKey`] or [`p384::SigningKey`].
pub trait KeyStore {
    fn public_key(&self) -> PublicKey;

    /// Signs the message, whose bytes are [`Message::to_bytes`]: 64 bytes for
    /// Ed25519, and for ECDSA `r` then `s`, big-endian and each as long as the
    /// curve's numbers.
    fn sign(&self, message: Message<'_>) -> Result<Vec<u8>, KeyError>;
}

impl KeyStore for ed25519::SigningKey {
    fn public_key(&self) -> PublicKey {
        PublicKey::Ed25519(self.verifying_key())
    }

    fn sign(&self, message: Message<'_>) -> Result<Vec<u8>, KeyError> {
        Ok(self.sign(message).to_vec())
    }
}

impl KeyStore for p256::SigningKey {
    fn public_key(&self) -> PublicKey {
        PublicKey::P256(self.verifying_key())
    }

    fn sign(&self, message: Message<'_>) -> Result<Vec<u8>, KeyError> {
        Ok(self.sign(message)?.to_vec())
    }
}

impl KeyStore for p384::SigningKey {
    fn public_key(&self) -> PublicKey {
        PublicKey::P384(self.verifying_key())
    }

    fn sign(&self, message: Message<'_>) -> Result<Vec<u8>, KeyError> {
        Ok(self.sign(message)?.to_vec())
    }
}

/// So that one key can be in two places, such as a device's logins and its
/// team keys.
impl<K: KeyStore + ?Sized> KeyStore for std::sync::Arc<K> {
    fn public_key(&self) -> PublicKey {
        (**self).public_key()
    }

    fn sign(&self, message: Message<'_>) -> Result<Vec<u8>, KeyError> {
        (**self).sign(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Domain;

    /// Test 1 of RFC 8032, section 7.1, and the key of RFC 6979, appendix
    /// A.2.5.
    const ED25519: &str =
        "ed25519:d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
    const P256: &str = "p256:04\
        60fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb6\
        7903fe1008b8bc99a41ae9e95628bc64f2f1b20c2d7e9f5177a3c294d4462299";

    fn keys() -> [Box<dyn KeyStore>; 2] {
        [
            Box::new(ed25519::SigningKey::generate().unwrap()),
            Box::new(p256::SigningKey::generate().unwrap()),
        ]
    }

    #[test]
    fn a_public_key_has_one_text_and_one_form_as_bytes() {
        for (text, length) in [(ED25519, 32), (P256, 65)] {
            let key: PublicKey = text.parse().unwrap();
            assert_eq!(key.to_string(), text);
            assert_eq!(key.as_bytes().len(), length);
            assert_eq!(PublicKey::from_bytes(key.as_bytes()), Ok(key));
        }
        let small_order = format!("ed25519:{}", "00".repeat(32));
        for bad in [
            &ED25519[8..],
            &ED25519.to_uppercase(),
            &ED25519.replace("ed25519", "p256"),
            &ED25519.replace("ed25519", "ed448"),
            &format!("{ED25519} "),
            &format!(" {ED25519}"),
            &format!("{ED25519}00"),
            &ED25519[..70],
            &small_order,
            "ed25519:",
            "",
        ] {
            assert!(bad.parse::<PublicKey>().is_err(), "{bad}");
        }
        for length in [0, 31, 33, 64, 66, 96] {
            assert!(PublicKey::from_bytes(&vec![4; length]).is_err());
        }
    }

    #[test]
    fn every_key_signs_what_its_public_half_verifies() {
        const A: Domain = Domain::new("crag-crypto/test-key-store/v1");
        let mut signed = Vec::new();
        for key in keys() {
            let public = key.public_key();
            let signature = key.sign(A.over(&[b"m"])).unwrap();
            assert_eq!(public.verify(A.over(&[b"m"]), &signature), Ok(()));
            for other in [A.over(&[b"n"]), Message::external(b"m")] {
                assert_eq!(public.verify(other, &signature), Err(Error::Rejected));
            }
            signed.push((public, signature));
        }
        // Neither key takes the other's signature.
        let refused = signed[0].0.verify(A.over(&[b"m"]), &signed[1].1);
        assert_eq!(refused, Err(Error::Rejected));
        let refused = signed[1].0.verify(A.over(&[b"m"]), &signed[0].1);
        assert_eq!(refused, Err(Error::Rejected));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn it_is_its_text_in_json() {
        for text in [ED25519, P256] {
            let key: PublicKey = text.parse().unwrap();
            let json = serde_json::to_string(&key).unwrap();
            assert_eq!(json, format!("\"{text}\""));
            assert_eq!(serde_json::from_str::<PublicKey>(&json).unwrap(), key);
        }
        assert!(serde_json::from_str::<PublicKey>("\"ed25519:00\"").is_err());
    }
}
