//! AES-256-GCM.
//!
//! A sealed text is a 12-byte random nonce, the ciphertext, then a 16-byte
//! tag. The nonce is made here and never asked for, because two texts sealed
//! with one key and one nonce give both away. Random nonces put a limit on a
//! key: replace it before it has sealed 2^32 texts, counting every machine
//! that uses it (NIST SP 800-38D).

use crate::backend::aead::{Aad, Nonce, AES_256_GCM, NONCE_LEN};
use crate::wiped::Wiped;
use crate::{Domain, Error, Message, Secret};

#[cfg(feature = "fips")]
use crate::backend::aead::RandomizedNonceKey as Cipher;
#[cfg(not(feature = "fips"))]
use crate::backend::aead::{LessSafeKey as Cipher, UnboundKey};

const TAG_LEN: usize = 16;

/// An AES-256-GCM key, wiped when dropped. It cannot be printed or cloned:
///
/// ```compile_fail,E0277
/// println!("{:?}", crag_crypto::aead::Key::new(&[0; 32]));
/// ```
pub struct Key(Wiped<Cipher>);

impl Key {
    /// A key from 32 bytes of [`crate::random`] or [`crate::hkdf_sha256`].
    pub fn new(bytes: &[u8; 32]) -> Key {
        #[cfg(not(feature = "fips"))]
        let cipher = UnboundKey::new(&AES_256_GCM, bytes).map(Cipher::new);
        #[cfg(feature = "fips")]
        let cipher = Cipher::new(&AES_256_GCM, bytes);
        Key(Wiped::new(cipher.expect("an AES-256 key is 32 bytes")))
    }

    /// Encrypts `plaintext` and binds it to `domain` and `aad`: what the text
    /// is and where it belongs, such as a core's name and the key's number.
    /// `aad` is not secret, is not stored in the result, and must be given
    /// again to open it.
    pub fn seal(&self, domain: Domain, aad: &[&[u8]], plaintext: &[u8]) -> Result<Vec<u8>, Error> {
        self.seal_message(domain.over(aad), plaintext)
    }

    /// The text sealed with this key for the same `domain` and `aad`.
    pub fn open(
        &self,
        domain: Domain,
        aad: &[&[u8]],
        sealed: &[u8],
    ) -> Result<Secret<Vec<u8>>, Error> {
        self.open_message(domain.over(aad), sealed)
    }

    fn seal_message(&self, aad: Message<'_>, plaintext: &[u8]) -> Result<Vec<u8>, Error> {
        let aad = Aad::from(aad.to_bytes());
        // Encrypted where it lies, so no other copy of the plaintext is made.
        let mut text = Vec::with_capacity(plaintext.len() + TAG_LEN);
        text.extend_from_slice(plaintext);
        #[cfg(not(feature = "fips"))]
        let nonce = {
            let nonce = *crate::random::<NONCE_LEN>()?.expose();
            let once = Nonce::assume_unique_for_key(nonce);
            let sealed = self.0.seal_in_place_append_tag(once, aad, &mut text);
            sealed.map(|()| nonce)
        };
        // The module draws the nonce itself: sealing with one from outside is
        // not an approved service.
        #[cfg(feature = "fips")]
        let nonce = self
            .0
            .seal_in_place_append_tag(aad, &mut text)
            .map(|nonce| -> [u8; NONCE_LEN] { *nonce.as_ref() });
        let nonce = nonce.map_err(|_| Error::Backend)?;
        Ok([nonce.as_slice(), &text].concat())
    }

    fn open_message(&self, aad: Message<'_>, sealed: &[u8]) -> Result<Secret<Vec<u8>>, Error> {
        let (nonce, text) = sealed
            .split_first_chunk::<NONCE_LEN>()
            .ok_or(Error::Rejected)?;
        let mut text = Secret::new(text.to_vec());
        let length = self
            .0
            .open_in_place(
                Nonce::assume_unique_for_key(*nonce),
                Aad::from(aad.to_bytes()),
                text.expose_mut(),
            )
            .map_err(|_| Error::Rejected)?
            .len();
        text.expose_mut().truncate(length);
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::unhex;

    fn open(key: &str, iv: &str, aad: &str, ct: &str, tag: &str) -> Result<Vec<u8>, Error> {
        let key = Key::new(&unhex(key).unwrap().try_into().unwrap());
        let sealed = unhex(&[iv, ct, tag].concat()).unwrap();
        key.open_message(Message::external(&unhex(aad).unwrap()), &sealed)
            .map(|text| text.expose().to_vec())
    }

    #[test]
    fn nist_cavp_vectors() {
        let file = include_str!("../tests/vectors/nist_gcmDecrypt256_excerpt.rsp");
        let (mut passed, mut failed) = (0, 0);
        for case in file.split("Count = ").skip(1) {
            let field = |name: &str| {
                let line = case.lines().find_map(|l| l.strip_prefix(name));
                line.and_then(|v| v.trim().strip_prefix('=')).map(str::trim)
            };
            let get = |name| field(name).unwrap();
            let opened = open(get("Key"), get("IV"), get("AAD"), get("CT"), get("Tag"));
            match field("PT") {
                Some(text) => {
                    assert_eq!(opened.unwrap(), unhex(text).unwrap(), "{case}");
                    passed += 1;
                }
                None => {
                    assert!(case.contains("FAIL"));
                    assert_eq!(opened, Err(Error::Rejected), "{case}");
                    failed += 1;
                }
            }
        }
        assert_eq!((passed, failed), (19, 26));
    }

    #[test]
    fn wycheproof_vectors() {
        let file: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/vectors/wycheproof_aes_gcm_test.json"
        ))
        .unwrap();
        let mut seen = 0;
        for group in file["testGroups"].as_array().unwrap() {
            if group["keySize"] != 256 || group["ivSize"] != 96 || group["tagSize"] != 128 {
                continue;
            }
            for case in group["tests"].as_array().unwrap() {
                let get = |name: &str| case[name].as_str().unwrap();
                let opened = open(get("key"), get("iv"), get("aad"), get("ct"), get("tag"));
                match get("result") {
                    "valid" => assert_eq!(opened.unwrap(), unhex(get("msg")).unwrap(), "{case}"),
                    _ => assert_eq!(opened, Err(Error::Rejected), "{case}"),
                }
                seen += 1;
            }
        }
        assert_eq!(seen, 66);
    }

    const NOTE: Domain = Domain::new("crag-crypto/test-note/v1");
    const KEY: Domain = Domain::new("crag-crypto/test-key/v1");

    #[test]
    fn a_sealed_text_opens_only_where_it_belongs() {
        let key = Key::new(&[7; 32]);
        let sealed = key.seal(NOTE, &[b"core", b"0"], b"hello").unwrap();
        assert_eq!(sealed.len(), NONCE_LEN + 5 + TAG_LEN);
        let open = |key: &Key, domain, aad: &[&[u8]], sealed: &[u8]| {
            key.open(domain, aad, sealed)
                .map(|text| text.expose().to_vec())
        };
        assert_eq!(
            open(&key, NOTE, &[b"core", b"0"], &sealed).unwrap(),
            b"hello"
        );

        let no = Err(Error::Rejected);
        assert_eq!(open(&key, NOTE, &[b"core", b"1"], &sealed), no);
        assert_eq!(open(&key, NOTE, &[b"core0"], &sealed), no);
        assert_eq!(open(&key, NOTE, &[], &sealed), no);
        assert_eq!(open(&key, KEY, &[b"core", b"0"], &sealed), no);
        let other = Key::new(&[8; 32]);
        assert_eq!(open(&other, NOTE, &[b"core", b"0"], &sealed), no);
        for i in 0..sealed.len() {
            let mut changed = sealed.clone();
            changed[i] ^= 1;
            assert_eq!(open(&key, NOTE, &[b"core", b"0"], &changed), no, "byte {i}");
            assert_eq!(open(&key, NOTE, &[b"core", b"0"], &sealed[..i]), no);
        }
    }

    #[test]
    fn every_seal_has_a_nonce_of_its_own() {
        let key = Key::new(&[7; 32]);
        let nonces: std::collections::HashSet<_> = (0..1000)
            .map(|_| key.seal(NOTE, &[], b"").unwrap()[..NONCE_LEN].to_vec())
            .collect();
        assert_eq!(nonces.len(), 1000);
    }
}
