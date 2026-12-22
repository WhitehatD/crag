//! The primitives of MLS cipher suites 1 and 2 (RFC 9420, section 17.1), for
//! crag-mls, the one crate that runs MLS. Behind the `mls` feature.
//!
//! The two rules of this crate cannot hold here. MLS has a key schedule of
//! its own: it says which nonce goes with which text, and it writes the
//! purpose into what it derives. So a nonce is a parameter below, and inputs
//! are plain bytes. Nothing that is crag's own format should be built on it.

use crate::backend::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_128_GCM};
use crate::backend::hkdf;
use crate::wiped::Wiped;
use crate::{hmac_sha256, Error, Message, Secret};

/// HKDF-Extract with SHA-256, which is an HMAC keyed with the salt (RFC 5869,
/// section 2.2).
pub fn hkdf_extract(salt: &[u8], secret: &[u8]) -> Secret<[u8; 32]> {
    Secret::new(hmac_sha256(salt, Message::external(secret)))
}

/// HKDF-Expand with SHA-256 (RFC 5869, section 2.3), for up to 8,160 bytes.
pub fn hkdf_expand(prk: &[u8], info: &[u8], len: usize) -> Result<Secret<Vec<u8>>, Error> {
    struct Len(usize);
    impl hkdf::KeyType for Len {
        fn len(&self) -> usize {
            self.0
        }
    }

    let mut out = Secret::new(vec![0; len]);
    hkdf::Prk::new_less_safe(hkdf::HKDF_SHA256, prk)
        .expand(&[info], Len(len))
        .and_then(|okm| okm.fill(out.expose_mut()))
        .map_err(|_| Error::Backend)?;
    Ok(out)
}

/// AES-128-GCM: the ciphertext, then a 16-byte tag. One key must never see
/// the same nonce twice; MLS derives both so that it does not.
pub fn aes_128_gcm_seal(
    key: &[u8; 16],
    nonce: &[u8; 12],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, Error> {
    // Encrypted where it lies, so no other copy of the plaintext is made.
    let mut text = Vec::with_capacity(plaintext.len() + AES_128_GCM.tag_len());
    text.extend_from_slice(plaintext);
    let nonce = Nonce::assume_unique_for_key(*nonce);
    aes_128_gcm(key)
        .seal_in_place_append_tag(nonce, Aad::from(aad), &mut text)
        .map_err(|_| Error::Backend)?;
    Ok(text)
}

/// Opens what [`aes_128_gcm_seal`] made with the same key, nonce and `aad`.
pub fn aes_128_gcm_open(
    key: &[u8; 16],
    nonce: &[u8; 12],
    aad: &[u8],
    sealed: &[u8],
) -> Result<Secret<Vec<u8>>, Error> {
    let mut text = Secret::new(sealed.to_vec());
    let nonce = Nonce::assume_unique_for_key(*nonce);
    let length = aes_128_gcm(key)
        .open_in_place(nonce, Aad::from(aad), text.expose_mut())
        .map_err(|_| Error::Rejected)?
        .len();
    text.expose_mut().truncate(length);
    Ok(text)
}

fn aes_128_gcm(key: &[u8; 16]) -> Wiped<LessSafeKey> {
    let key = UnboundKey::new(&AES_128_GCM, key).expect("an AES-128 key is 16 bytes");
    Wiped::new(LessSafeKey::new(key))
}

/// HPKE (RFC 9180) in base mode, for one message at a time, with HKDF-SHA256,
/// AES-128-GCM and key agreement on the named curve. MLS uses no other mode,
/// and never a second message under one context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hpke {
    /// DHKEM(X25519, HKDF-SHA256). A public key is 32 bytes.
    X25519,
    /// DHKEM(P-256, HKDF-SHA256). A public key is an uncompressed point.
    P256,
}

impl Hpke {
    /// `DeriveKeyPair` (section 7.1.3): the secret and the public key that
    /// `ikm`, at least 32 bytes of secret, stands for.
    pub fn derive_key_pair(self, ikm: &[u8]) -> Result<(Secret<[u8; 32]>, Vec<u8>), Error> {
        let kem = self.kem();
        let prk = kem.extract(&[], "dkp_prk", ikm);
        match self {
            Hpke::X25519 => {
                let secret = kem.expand::<32>(&prk, "sk", &[])?;
                let public = self.public_key(&secret)?;
                Ok((secret, public))
            }
            // A candidate is a P-256 key unless it is zero or not below the
            // curve's order, which `public_key` refuses: about 1 in 2^32.
            Hpke::P256 => (0..=u8::MAX)
                .find_map(|counter| {
                    let secret = kem.expand::<32>(&prk, "candidate", &[counter]).ok()?;
                    let public = self.public_key(&secret).ok()?;
                    Some((secret, public))
                })
                .ok_or(Error::Backend),
        }
    }

    /// `SealBase` (section 6.1): encrypts to the holder of the public key
    /// `to`. Gives the encapsulated key, then the ciphertext.
    pub fn seal(
        self,
        to: &[u8],
        info: &[u8],
        aad: &[u8],
        plaintext: &[u8],
    ) -> Result<(Vec<u8>, Vec<u8>), Error> {
        let ephemeral = self.derive_key_pair(crate::random::<32>()?.expose())?;
        self.seal_from(ephemeral, to, info, aad, plaintext)
    }

    /// `OpenBase` (section 6.1): opens a ciphertext made for `secret`.
    pub fn open(
        self,
        encapsulated: &[u8],
        secret: &Secret<[u8; 32]>,
        info: &[u8],
        aad: &[u8],
        ciphertext: &[u8],
    ) -> Result<Secret<Vec<u8>>, Error> {
        let shared = self.agree(secret, encapsulated)?;
        let context = [encapsulated, &self.public_key(secret)?].concat();
        let (key, nonce) = self.schedule(&shared, &context, info)?;
        aes_128_gcm_open(key.expose(), nonce.expose(), aad, ciphertext)
    }

    fn seal_from(
        self,
        (secret, encapsulated): (Secret<[u8; 32]>, Vec<u8>),
        to: &[u8],
        info: &[u8],
        aad: &[u8],
        plaintext: &[u8],
    ) -> Result<(Vec<u8>, Vec<u8>), Error> {
        let shared = self.agree(&secret, to)?;
        let context = [&encapsulated, to].concat();
        let (key, nonce) = self.schedule(&shared, &context, info)?;
        let ciphertext = aes_128_gcm_seal(key.expose(), nonce.expose(), aad, plaintext)?;
        Ok((encapsulated, ciphertext))
    }

    /// `ExtractAndExpand` (section 4.1), then `KeySchedule` in base mode
    /// (section 5.1): the key and the nonce of the first message.
    #[allow(clippy::type_complexity)]
    fn schedule(
        self,
        agreed: &Secret<[u8; 32]>,
        kem_context: &[u8],
        info: &[u8],
    ) -> Result<(Secret<[u8; 16]>, Secret<[u8; 12]>), Error> {
        let kem = self.kem();
        let prk = kem.extract(&[], "eae_prk", agreed.expose());
        let shared = kem.expand::<32>(&prk, "shared_secret", kem_context)?;

        let suite = self.suite();
        let mut context = vec![0]; // mode_base
        context.extend(suite.extract(&[], "psk_id_hash", &[]).expose());
        context.extend(suite.extract(&[], "info_hash", info).expose());
        let secret = suite.extract(shared.expose(), "secret", &[]);
        Ok((
            suite.expand(&secret, "key", &context)?,
            suite.expand(&secret, "base_nonce", &context)?,
        ))
    }

    /// The `suite_id` of the KEM's own derivations (section 4.1).
    fn kem(self) -> Labeled {
        Labeled([b"KEM".as_slice(), &self.kem_id()].concat())
    }

    /// The `suite_id` of the rest (section 5.1): the KEM, then HKDF-SHA256
    /// and AES-128-GCM, which are both 1.
    fn suite(self) -> Labeled {
        Labeled([b"HPKE".as_slice(), &self.kem_id(), &[0, 1, 0, 1]].concat())
    }

    fn kem_id(self) -> [u8; 2] {
        match self {
            Hpke::X25519 => [0, 0x20],
            Hpke::P256 => [0, 0x10],
        }
    }

    /// Refuses a P-256 secret that is zero or not below the curve's order.
    fn public_key(self, secret: &Secret<[u8; 32]>) -> Result<Vec<u8>, Error> {
        dh::public_key(self, secret.expose()).ok_or(Error::Key("not an HPKE secret key"))
    }

    /// The Diffie-Hellman value, refused where section 7.1.4 says: a P-256
    /// key that is no point of the curve, and an X25519 result of zero.
    fn agree(self, secret: &Secret<[u8; 32]>, public: &[u8]) -> Result<Secret<[u8; 32]>, Error> {
        let uncompressed = public.len() == 65 && public[0] == 4;
        if self == Hpke::P256 && !uncompressed {
            return Err(Error::Rejected);
        }
        let agreed = dh::agree(self, secret.expose(), public).ok_or(Error::Rejected)?;
        if crate::ct_eq(agreed.expose(), &[0; 32]) {
            return Err(Error::Rejected);
        }
        Ok(agreed)
    }
}

/// `LabeledExtract` and `LabeledExpand` (section 4), under one `suite_id`.
struct Labeled(Vec<u8>);

impl Labeled {
    fn extract(&self, salt: &[u8], label: &str, ikm: &[u8]) -> Secret<[u8; 32]> {
        let labeled = Secret::new([b"HPKE-v1", self.0.as_slice(), label.as_bytes(), ikm].concat());
        hkdf_extract(salt, labeled.expose())
    }

    fn expand<const N: usize>(
        &self,
        prk: &Secret<[u8; 32]>,
        label: &str,
        info: &[u8],
    ) -> Result<Secret<[u8; N]>, Error> {
        let len = (N as u16).to_be_bytes();
        let labeled = [
            &len[..],
            b"HPKE-v1",
            self.0.as_slice(),
            label.as_bytes(),
            info,
        ]
        .concat();
        let mut out = Secret::new([0; N]);
        out.expose_mut()
            .copy_from_slice(hkdf_expand(prk.expose(), &labeled, N)?.expose());
        Ok(out)
    }
}

/// ring makes a new key for every agreement and cannot use a stored one, so
/// this step alone is x25519-dalek and RustCrypto's p256.
#[cfg(not(feature = "fips"))]
mod dh {
    use super::{Hpke, Secret};
    use p256::{PublicKey, SecretKey};
    use x25519_dalek::{x25519, X25519_BASEPOINT_BYTES};

    pub fn public_key(hpke: Hpke, secret: &[u8; 32]) -> Option<Vec<u8>> {
        Some(match hpke {
            Hpke::X25519 => x25519(*secret, X25519_BASEPOINT_BYTES).to_vec(),
            Hpke::P256 => {
                let public = SecretKey::from_slice(secret).ok()?.public_key();
                p256::Sec1Point::from(public).as_bytes().to_vec()
            }
        })
    }

    pub fn agree(hpke: Hpke, secret: &[u8; 32], public: &[u8]) -> Option<Secret<[u8; 32]>> {
        Some(Secret::new(match hpke {
            Hpke::X25519 => x25519(*secret, public.try_into().ok()?),
            Hpke::P256 => {
                let public = PublicKey::from_sec1_bytes(public).ok()?;
                let secret = SecretKey::from_slice(secret).ok()?;
                let agreed = secret.diffie_hellman(&public);
                (*agreed.raw_secret_bytes()).into()
            }
        }))
    }
}

#[cfg(feature = "fips")]
mod dh {
    use super::{Hpke, Secret};
    use aws_lc_rs::agreement::{agree as dh, PrivateKey, UnparsedPublicKey, ECDH_P256, X25519};

    fn key(hpke: Hpke, secret: &[u8; 32]) -> Option<PrivateKey> {
        let curve = match hpke {
            Hpke::X25519 => &X25519,
            Hpke::P256 => &ECDH_P256,
        };
        PrivateKey::from_private_key(curve, secret).ok()
    }

    pub fn public_key(hpke: Hpke, secret: &[u8; 32]) -> Option<Vec<u8>> {
        let public = key(hpke, secret)?.compute_public_key().ok()?;
        Some(public.as_ref().to_vec())
    }

    pub fn agree(hpke: Hpke, secret: &[u8; 32], public: &[u8]) -> Option<Secret<[u8; 32]>> {
        let secret = key(hpke, secret)?;
        let public = UnparsedPublicKey::new(secret.algorithm(), public);
        dh(&secret, public, (), |agreed| {
            agreed.try_into().map(Secret::new).map_err(|_| ())
        })
        .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::unhex;
    use serde_json::Value;

    fn json(text: &str) -> Vec<Value> {
        serde_json::from_str(text).unwrap()
    }

    fn get(case: &Value, field: &str) -> Vec<u8> {
        unhex(case[field].as_str().unwrap()).unwrap()
    }

    fn vectors() -> [(Hpke, Value); 2] {
        let mut cases = json(include_str!("../tests/vectors/rfc9180.json"));
        let p256 = cases.pop().unwrap();
        let x25519 = cases.pop().unwrap();
        assert_eq!(
            (&x25519["kem_id"], &p256["kem_id"]),
            (&32.into(), &16.into())
        );
        [(Hpke::X25519, x25519), (Hpke::P256, p256)]
    }

    #[test]
    fn rfc_9180_base_mode() {
        for (hpke, case) in vectors() {
            let pair = |ikm, sk, pk| {
                let (secret, public) = hpke.derive_key_pair(&get(&case, ikm)).unwrap();
                assert_eq!(secret.expose().to_vec(), get(&case, sk));
                assert_eq!(public, get(&case, pk));
                (secret, public)
            };
            let ephemeral = pair("ikmE", "skEm", "pkEm");
            let (receiver, to) = pair("ikmR", "skRm", "pkRm");

            let agreed = hpke.agree(&receiver, &get(&case, "enc")).unwrap();
            let context = [get(&case, "enc"), to.clone()].concat();
            let (key, nonce) = hpke
                .schedule(&agreed, &context, &get(&case, "info"))
                .unwrap();
            assert_eq!(key.expose().to_vec(), get(&case, "key"));
            assert_eq!(nonce.expose().to_vec(), get(&case, "base_nonce"));

            let (info, aad) = (get(&case, "info"), get(&case, "aad"));
            let (enc, ct) = hpke
                .seal_from(ephemeral, &to, &info, &aad, &get(&case, "pt"))
                .unwrap();
            assert_eq!((&enc, &ct), (&get(&case, "enc"), &get(&case, "ct")));
            let opened = hpke.open(&enc, &receiver, &info, &aad, &ct).unwrap();
            assert_eq!(opened.expose(), &get(&case, "pt"));
        }
    }

    #[test]
    fn hpke_opens_only_what_was_sealed_for_the_key() {
        for hpke in [Hpke::X25519, Hpke::P256] {
            let (secret, to) = hpke.derive_key_pair(&[1; 32]).unwrap();
            let (other, _) = hpke.derive_key_pair(&[2; 32]).unwrap();
            let (enc, ct) = hpke.seal(&to, b"info", b"aad", b"hello").unwrap();
            let open = |enc: &[u8], key, info: &[u8], aad: &[u8], ct: &[u8]| {
                hpke.open(enc, key, info, aad, ct)
                    .map(|text| text.expose().to_vec())
            };
            let no = Err(Error::Rejected);
            assert_eq!(open(&enc, &secret, b"info", b"aad", &ct).unwrap(), b"hello");
            assert_eq!(open(&enc, &other, b"info", b"aad", &ct), no);
            assert_eq!(open(&enc, &secret, b"other", b"aad", &ct), no);
            assert_eq!(open(&enc, &secret, b"info", b"other", &ct), no);
            assert_eq!(open(&enc, &secret, b"info", b"aad", &ct[1..]), no);
            assert_eq!(open(&enc[1..], &secret, b"info", b"aad", &ct), no);
            assert_ne!(hpke.seal(&to, b"info", b"aad", b"hello").unwrap().0, enc);
        }
    }

    /// Section 7.1.4.
    #[test]
    fn hpke_refuses_keys_that_agree_on_nothing() {
        let sealed = |hpke: Hpke, to: &[u8]| hpke.seal(to, b"", b"", b"").map(|_| ());
        assert_eq!(sealed(Hpke::X25519, &[0; 32]), Err(Error::Rejected));

        let (_, point) = Hpke::P256.derive_key_pair(&[1; 32]).unwrap();
        assert_eq!(sealed(Hpke::P256, &point), Ok(()));
        let mut off_curve = point.clone();
        off_curve[64] ^= 1;
        assert_eq!(sealed(Hpke::P256, &off_curve), Err(Error::Rejected));
        assert_eq!(sealed(Hpke::P256, &[0]), Err(Error::Rejected));
        let compressed = [&[2 + (point[64] & 1)], &point[1..33]].concat();
        assert_eq!(sealed(Hpke::P256, &compressed), Err(Error::Rejected));

        // A P-256 secret is above zero and below the order.
        for bytes in [[0; 32], [0xff; 32]] {
            assert!(Hpke::P256.public_key(&Secret::new(bytes)).is_err());
        }
    }

    #[test]
    fn rfc_5869_extract_then_expand() {
        let file: Value = serde_json::from_str(include_str!("../tests/vectors/rfc.json")).unwrap();
        for case in file["rfc5869_hkdf_sha256"].as_array().unwrap() {
            let prk = hkdf_extract(&get(case, "salt"), &get(case, "ikm"));
            let okm = get(case, "okm");
            let ours = hkdf_expand(prk.expose(), &get(case, "info"), okm.len()).unwrap();
            assert_eq!(ours.expose(), &okm);
        }
        assert_eq!(
            hkdf_expand(&[1; 32], b"x", 8160).unwrap().expose().len(),
            8160
        );
        assert!(hkdf_expand(&[1; 32], b"x", 8161).is_err());
    }

    #[test]
    fn wycheproof_aes_128_gcm() {
        let file: Value = serde_json::from_str(include_str!(
            "../tests/vectors/wycheproof_aes_gcm_test.json"
        ))
        .unwrap();
        let mut seen = 0;
        for group in file["testGroups"].as_array().unwrap() {
            if (&group["keySize"], &group["ivSize"]) != (&128.into(), &96.into()) {
                continue;
            }
            for case in group["tests"].as_array().unwrap() {
                let key = get(case, "key").try_into().unwrap();
                let nonce = get(case, "iv").try_into().unwrap();
                let (aad, message) = (get(case, "aad"), get(case, "msg"));
                let sealed = [get(case, "ct"), get(case, "tag")].concat();
                let opened = aes_128_gcm_open(&key, &nonce, &aad, &sealed);
                let opened = opened.map(|text| text.expose().to_vec());
                if case["result"] == "valid" {
                    assert_eq!(opened.as_ref(), Ok(&message), "{case}");
                    let ours = aes_128_gcm_seal(&key, &nonce, &aad, &message);
                    assert_eq!(ours.unwrap(), sealed, "{case}");
                } else {
                    assert_eq!(opened, Err(Error::Rejected), "{case}");
                }
                seen += 1;
            }
        }
        assert_eq!(seen, 67);
    }
}
