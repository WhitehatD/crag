//! The cryptography OpenMLS asks for, taken from crag-crypto. OpenMLS brings
//! none of its own: it calls the trait below for every primitive.

use crate::storage::Store;
use crag_crypto::mls::{self, Hpke};
use crag_crypto::{ed25519, hmac_sha256, p256, sha256};
use crag_crypto::{KeyStore, Message, PublicKey, Secret};
use openmls::prelude::tls_codec::SecretVLBytes;
use openmls_traits::crypto::OpenMlsCrypto;
use openmls_traits::random::OpenMlsRand;
use openmls_traits::signatures::{Signer, SignerError};
use openmls_traits::types::{
    AeadType, Ciphersuite, CryptoError, ExporterSecret, HashType, HpkeAeadType, HpkeCiphertext,
    HpkeConfig, HpkeKdfType, HpkeKemType, HpkeKeyPair, KemOutput, SignatureScheme,
};
use openmls_traits::OpenMlsProvider;

/// What an OpenMLS call runs with: the state of one group or key package, and
/// the cryptography.
#[derive(Default)]
pub(crate) struct Provider {
    pub store: Store,
}

impl OpenMlsProvider for Provider {
    type CryptoProvider = Crypto;
    type RandProvider = Crypto;
    type StorageProvider = Store;

    fn storage(&self) -> &Store {
        &self.store
    }

    fn crypto(&self) -> &Crypto {
        &Crypto
    }

    fn rand(&self) -> &Crypto {
        &Crypto
    }
}

pub(crate) struct Crypto;

const SUITES: [Ciphersuite; 2] = [
    Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519,
    Ciphersuite::MLS_128_DHKEMP256_AES128GCM_SHA256_P256,
];

fn only_sha256(hash: HashType) -> Result<(), CryptoError> {
    match hash {
        HashType::Sha2_256 => Ok(()),
        _ => Err(CryptoError::UnsupportedHashAlgorithm),
    }
}

/// The key and nonce, if this is AES-128-GCM and they have its sizes.
fn aes_128_gcm<'a>(
    alg: AeadType,
    key: &'a [u8],
    nonce: &'a [u8],
) -> Result<(&'a [u8; 16], &'a [u8; 12]), CryptoError> {
    if alg != AeadType::Aes128Gcm {
        return Err(CryptoError::UnsupportedAeadAlgorithm);
    }
    let key = key.try_into().map_err(|_| CryptoError::InvalidLength)?;
    let nonce = nonce.try_into().map_err(|_| CryptoError::InvalidLength)?;
    Ok((key, nonce))
}

fn hpke(config: HpkeConfig) -> Result<Hpke, CryptoError> {
    match config {
        HpkeConfig(kem, HpkeKdfType::HkdfSha256, HpkeAeadType::AesGcm128) => match kem {
            HpkeKemType::DhKem25519 => Ok(Hpke::X25519),
            HpkeKemType::DhKemP256 => Ok(Hpke::P256),
            _ => Err(CryptoError::UnsupportedCiphersuite),
        },
        _ => Err(CryptoError::UnsupportedCiphersuite),
    }
}

impl OpenMlsCrypto for Crypto {
    fn supports(&self, suite: Ciphersuite) -> Result<(), CryptoError> {
        match SUITES.contains(&suite) {
            true => Ok(()),
            false => Err(CryptoError::UnsupportedCiphersuite),
        }
    }

    fn supported_ciphersuites(&self) -> Vec<Ciphersuite> {
        SUITES.to_vec()
    }

    fn hkdf_extract(
        &self,
        hash: HashType,
        salt: &[u8],
        ikm: &[u8],
    ) -> Result<SecretVLBytes, CryptoError> {
        only_sha256(hash)?;
        Ok(mls::hkdf_extract(salt, ikm).expose().as_slice().into())
    }

    fn hmac(
        &self,
        hash: HashType,
        key: &[u8],
        message: &[u8],
    ) -> Result<SecretVLBytes, CryptoError> {
        only_sha256(hash)?;
        let mac = hmac_sha256(key, Message::external(message));
        Ok(mac.as_slice().into())
    }

    fn hkdf_expand(
        &self,
        hash: HashType,
        prk: &[u8],
        info: &[u8],
        len: usize,
    ) -> Result<SecretVLBytes, CryptoError> {
        only_sha256(hash)?;
        let out = mls::hkdf_expand(prk, info, len);
        let out = out.map_err(|_| CryptoError::HkdfOutputLengthInvalid)?;
        Ok(out.expose().as_slice().into())
    }

    fn hash(&self, hash: HashType, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
        only_sha256(hash)?;
        Ok(sha256(Message::external(data)).to_vec())
    }

    fn aead_encrypt(
        &self,
        alg: AeadType,
        key: &[u8],
        data: &[u8],
        nonce: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let (key, nonce) = aes_128_gcm(alg, key, nonce)?;
        mls::aes_128_gcm_seal(key, nonce, aad, data).map_err(|_| CryptoError::CryptoLibraryError)
    }

    fn aead_decrypt(
        &self,
        alg: AeadType,
        key: &[u8],
        sealed: &[u8],
        nonce: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let (key, nonce) = aes_128_gcm(alg, key, nonce)?;
        let text = mls::aes_128_gcm_open(key, nonce, aad, sealed)
            .map_err(|_| CryptoError::AeadDecryptionError)?;
        Ok(text.expose().clone())
    }

    fn verify_signature(
        &self,
        alg: SignatureScheme,
        data: &[u8],
        public: &[u8],
        signature: &[u8],
    ) -> Result<(), CryptoError> {
        let message = Message::external(data);
        let verified = match alg {
            SignatureScheme::ED25519 => public
                .try_into()
                .map_err(|_| CryptoError::InvalidPublicKey)
                .map(ed25519::VerifyingKey::from_bytes)?
                .map(|key| key.verify(message, signature)),
            // RFC 9420, section 5.1.2: ECDSA signatures are in DER.
            SignatureScheme::ECDSA_SECP256R1_SHA256 => {
                p256::VerifyingKey::from_sec1(public).map(|key| key.verify_der(message, signature))
            }
            _ => return Err(CryptoError::UnsupportedSignatureScheme),
        };
        verified
            .map_err(|_| CryptoError::InvalidPublicKey)?
            .map_err(|_| CryptoError::InvalidSignature)
    }

    /// Signing goes through [`Signing`], and members bring their own keys:
    /// OpenMLS never sees a secret signature key.
    fn sign(&self, _: SignatureScheme, _: &[u8], _: &[u8]) -> Result<Vec<u8>, CryptoError> {
        Err(CryptoError::UnsupportedSignatureScheme)
    }

    fn signature_key_gen(&self, _: SignatureScheme) -> Result<(Vec<u8>, Vec<u8>), CryptoError> {
        Err(CryptoError::UnsupportedSignatureScheme)
    }

    fn hpke_seal(
        &self,
        config: HpkeConfig,
        to: &[u8],
        info: &[u8],
        aad: &[u8],
        text: &[u8],
    ) -> Result<HpkeCiphertext, CryptoError> {
        let (kem_output, ciphertext) = hpke(config)?
            .seal(to, info, aad, text)
            .map_err(|_| CryptoError::HpkeEncryptionError)?;
        Ok(HpkeCiphertext {
            kem_output: kem_output.into(),
            ciphertext: ciphertext.into(),
        })
    }

    fn hpke_open(
        &self,
        config: HpkeConfig,
        input: &HpkeCiphertext,
        secret: &[u8],
        info: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let secret = Secret::new(secret.try_into().map_err(|_| CryptoError::InvalidLength)?);
        let (encapsulated, text) = (input.kem_output.as_slice(), input.ciphertext.as_slice());
        let text = hpke(config)?
            .open(encapsulated, &secret, info, aad, text)
            .map_err(|_| CryptoError::HpkeDecryptionError)?;
        Ok(text.expose().clone())
    }

    /// MLS exports from HPKE only for an external commit, by which someone
    /// outside a group lets themselves in (RFC 9420, section 8.3). A core has
    /// no such door: members are added by members.
    fn hpke_setup_sender_and_export(
        &self,
        _: HpkeConfig,
        _: &[u8],
        _: &[u8],
        _: &[u8],
        _: usize,
    ) -> Result<(KemOutput, ExporterSecret), CryptoError> {
        Err(CryptoError::ExporterError)
    }

    fn hpke_setup_receiver_and_export(
        &self,
        _: HpkeConfig,
        _: &[u8],
        _: &[u8],
        _: &[u8],
        _: &[u8],
        _: usize,
    ) -> Result<ExporterSecret, CryptoError> {
        Err(CryptoError::ExporterError)
    }

    fn derive_hpke_keypair(
        &self,
        config: HpkeConfig,
        ikm: &[u8],
    ) -> Result<HpkeKeyPair, CryptoError> {
        let (secret, public) = hpke(config)?
            .derive_key_pair(ikm)
            .map_err(|_| CryptoError::CryptoLibraryError)?;
        Ok(HpkeKeyPair {
            private: secret.expose().as_slice().into(),
            public,
        })
    }
}

impl OpenMlsRand for Crypto {
    type Error = crag_crypto::Error;

    fn random_array<const N: usize>(&self) -> Result<[u8; N], Self::Error> {
        Ok(*crag_crypto::random::<N>()?.expose())
    }

    fn random_vec(&self, len: usize) -> Result<Vec<u8>, Self::Error> {
        let mut out = Vec::with_capacity(len + 32);
        while out.len() < len {
            out.extend_from_slice(crag_crypto::random::<32>()?.expose());
        }
        out.truncate(len);
        Ok(out)
    }
}

/// Signs for OpenMLS with a member's key.
pub(crate) struct Signing<'a> {
    pub key: &'a dyn KeyStore,
    pub suite: Ciphersuite,
}

impl Signer for Signing<'_> {
    fn sign(&self, payload: &[u8]) -> Result<Vec<u8>, SignerError> {
        // The payload opens with "MLS 1.0 " and its purpose (RFC 9420,
        // section 5.1.2), which nothing crag signs under this key does.
        let failed = SignerError::SigningError;
        let signature = self.key.sign(Message::external(payload));
        let signature = signature.map_err(|_| failed)?;
        match self.key.public_key() {
            PublicKey::P256(_) => match signature[..].try_into() {
                Ok(fixed) => Ok(p256::to_der(fixed)),
                Err(_) => Err(SignerError::SigningError),
            },
            _ => Ok(signature),
        }
    }

    fn signature_scheme(&self) -> SignatureScheme {
        self.suite.signature_algorithm()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crag_crypto::encoding::unhex;
    use serde_json::Value;

    fn get(case: &Value, field: &str) -> Vec<u8> {
        unhex(case[field].as_str().unwrap()).unwrap()
    }

    /// A vector as MLS writes one shorter than 64 bytes: its length, then it.
    fn short(bytes: &[u8]) -> Vec<u8> {
        assert!(bytes.len() < 64);
        [&[bytes.len() as u8], bytes].concat()
    }

    /// The label and content that are signed, encrypted for or hashed
    /// (RFC 9420, sections 5.1.2, 5.1.3 and 5.2).
    fn labeled(label: &str, content: &[u8]) -> Vec<u8> {
        let label = format!("MLS 1.0 {label}");
        [short(label.as_bytes()), short(content)].concat()
    }

    /// `ExpandWithLabel` (section 8).
    fn expand(secret: &[u8], label: &str, context: &[u8], len: usize) -> Vec<u8> {
        let info = [&(len as u16).to_be_bytes(), &labeled(label, context)[..]].concat();
        let out = Crypto.hkdf_expand(HashType::Sha2_256, secret, &info, len);
        out.unwrap().as_slice().to_vec()
    }

    /// The working group's crypto-basics vectors for the two suites, from the
    /// copy in OpenMLS 0.9.2 (MIT).
    #[test]
    fn crypto_basics() {
        let file = include_str!("../tests/vectors/crypto-basics.json");
        let suites: Vec<Value> = serde_json::from_str(file).unwrap();
        assert_eq!(suites.len(), SUITES.len());
        for (vectors, suite) in suites.iter().zip(SUITES) {
            assert_eq!(vectors["cipher_suite"], suite as u16);
            let label = |case: &Value| case["label"].as_str().unwrap().to_owned();

            let case = &vectors["ref_hash"];
            let input = [short(label(case).as_bytes()), short(&get(case, "value"))].concat();
            let hash = Crypto.hash(HashType::Sha2_256, &input).unwrap();
            assert_eq!(hash, get(case, "out"));

            let case = &vectors["expand_with_label"];
            let len = case["length"].as_u64().unwrap() as usize;
            let (secret, context) = (get(case, "secret"), get(case, "context"));
            assert_eq!(
                expand(&secret, &label(case), &context, len),
                get(case, "out")
            );

            let case = &vectors["derive_secret"];
            let secret = get(case, "secret");
            assert_eq!(expand(&secret, &label(case), &[], 32), get(case, "out"));

            let case = &vectors["derive_tree_secret"];
            let generation = case["generation"].as_u64().unwrap() as u32;
            let (secret, context) = (get(case, "secret"), generation.to_be_bytes());
            assert_eq!(
                expand(&secret, &label(case), &context, 32),
                get(case, "out")
            );

            let case = &vectors["sign_with_label"];
            let content = labeled(&label(case), &get(case, "content"));
            let (public, signature) = (get(case, "pub"), get(case, "signature"));
            let scheme = suite.signature_algorithm();
            let verify =
                |content: &[u8]| Crypto.verify_signature(scheme, content, &public, &signature);
            assert_eq!(verify(&content), Ok(()));
            assert_eq!(verify(&content[1..]), Err(CryptoError::InvalidSignature));

            let case = &vectors["encrypt_with_label"];
            let info = labeled(&label(case), &get(case, "context"));
            let sealed = HpkeCiphertext {
                kem_output: get(case, "kem_output").into(),
                ciphertext: get(case, "ciphertext").into(),
            };
            let (secret, public) = (get(case, "priv"), get(case, "pub"));
            let open = |sealed: &HpkeCiphertext| {
                Crypto.hpke_open(suite.hpke_config(), sealed, &secret, &info, &[])
            };
            let text = get(case, "plaintext");
            assert_eq!(open(&sealed), Ok(text.clone()));
            let ours = Crypto.hpke_seal(suite.hpke_config(), &public, &info, &[], &text);
            assert_eq!(open(&ours.unwrap()), Ok(text));
        }
    }

    #[test]
    fn a_member_signs_what_others_verify() {
        let keys: [Box<dyn KeyStore>; 2] = [
            Box::new(ed25519::SigningKey::generate().unwrap()),
            Box::new(p256::SigningKey::generate().unwrap()),
        ];
        for (key, suite) in keys.iter().zip(SUITES) {
            let signer = Signing { key: &**key, suite };
            let signature = signer.sign(b"payload").unwrap();
            let verify = |payload| {
                let scheme = signer.signature_scheme();
                let key = key.public_key();
                Crypto.verify_signature(scheme, payload, key.as_bytes(), &signature)
            };
            assert_eq!(verify(b"payload"), Ok(()));
            assert_eq!(verify(b"another"), Err(CryptoError::InvalidSignature));
        }
    }

    #[test]
    fn other_algorithms_are_refused() {
        let other = Ciphersuite::MLS_128_DHKEMX25519_CHACHA20POLY1305_SHA256_Ed25519;
        assert!(Crypto.supports(other).is_err());
        assert!(Crypto.hash(HashType::Sha2_384, b"").is_err());
        assert!(Crypto
            .derive_hpke_keypair(other.hpke_config(), &[1; 32])
            .is_err());
        assert!(Crypto
            .aead_encrypt(AeadType::Aes256Gcm, &[0; 32], b"", &[0; 12], b"")
            .is_err());
    }

    #[test]
    fn random_vectors_have_the_length_asked_for() {
        for len in [0, 1, 32, 33, 100] {
            assert_eq!(Crypto.random_vec(len).unwrap().len(), len);
        }
    }
}
