//! A SPIFFE trust domain made here.

use super::{at, Key, NOW};
use crag_crypto::encoding::base64;
use crag_crypto::p384;
use crag_principal::server::Organisation;
use crag_principal::{KeyStore, PublicKey};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, PublicKeyData, SanType, SignatureAlgorithm, SigningKey,
    PKCS_ECDSA_P256_SHA256, PKCS_ECDSA_P384_SHA384, PKCS_ED25519, PKCS_RSA_SHA256,
};
use serde_json::{json, Value};

pub const DOMAIN: &str = "spiffe://prod.example";
pub const BUNDLE: &str = "https://spire.example/bundle";
pub const ID: &str = "spiffe://prod.example/agents/builder";

/// A public key as rcgen puts it into a certificate.
pub struct Public(pub Vec<u8>, pub &'static SignatureAlgorithm);

impl PublicKeyData for Public {
    fn der_bytes(&self) -> &[u8] {
        &self.0
    }

    fn algorithm(&self) -> &'static SignatureAlgorithm {
        self.1
    }
}

pub fn public(key: &dyn KeyStore) -> Public {
    match key.public_key() {
        PublicKey::Ed25519(key) => Public(key.as_bytes().to_vec(), &PKCS_ED25519),
        PublicKey::P256(key) => Public(key.as_sec1().to_vec(), &PKCS_ECDSA_P256_SHA256),
        PublicKey::P384(key) => Public(key.as_sec1().to_vec(), &PKCS_ECDSA_P384_SHA384),
    }
}

/// The RSA key of the token tests, as an authority's.
pub struct Rsa(pub Key, pub Vec<u8>);

impl PublicKeyData for Rsa {
    fn der_bytes(&self) -> &[u8] {
        &self.1
    }

    fn algorithm(&self) -> &'static SignatureAlgorithm {
        &PKCS_RSA_SHA256
    }
}

impl SigningKey for Rsa {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, rcgen::Error> {
        Ok(self.0.sign(message))
    }
}

/// Whoever signs certificates: the trust domain's authority, or one below it.
pub struct Signer {
    pub params: CertificateParams,
    pub key: Box<dyn SigningKey>,
    pub der: Vec<u8>,
}

/// `&dyn SigningKey` as rcgen wants it.
pub struct Of<'a>(&'a dyn SigningKey);

impl PublicKeyData for Of<'_> {
    fn der_bytes(&self) -> &[u8] {
        self.0.der_bytes()
    }

    fn algorithm(&self) -> &'static SignatureAlgorithm {
        self.0.algorithm()
    }
}

impl SigningKey for Of<'_> {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, rcgen::Error> {
        self.0.sign(message)
    }
}

pub fn authority_params(name: &str) -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    valid(&mut params, -86_400, 86_400);
    params
}

/// Good from and until this many seconds from now.
pub fn valid(params: &mut CertificateParams, from: i64, until: i64) {
    params.not_before = at(NOW + from).into();
    params.not_after = at(NOW + until).into();
}

impl Signer {
    /// An authority that signed its own certificate.
    pub fn root(params: CertificateParams, key: impl SigningKey + 'static) -> Signer {
        let key: Box<dyn SigningKey> = Box::new(key);
        let der = params.self_signed(&Of(&*key)).unwrap().der().to_vec();
        Signer { params, key, der }
    }

    pub fn new(algorithm: &'static SignatureAlgorithm) -> Signer {
        let key = KeyPair::generate_for(algorithm).unwrap();
        Signer::root(authority_params("prod authority"), key)
    }

    pub fn sign(&self, params: &CertificateParams, key: &impl PublicKeyData) -> Vec<u8> {
        let issuer = Issuer::from_params(&self.params, Of(&*self.key));
        params.signed_by(key, &issuer).unwrap().der().to_vec()
    }

    /// An authority below this one.
    pub fn below(&self, change: impl FnOnce(&mut CertificateParams)) -> Signer {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let mut params = authority_params("prod intermediate");
        change(&mut params);
        let der = self.sign(&params, &key);
        let key = Box::new(key);
        Signer { params, key, der }
    }

    /// A workload's certificate as SPIRE makes it, with a change.
    pub fn issue(
        &self,
        key: &dyn KeyStore,
        change: impl FnOnce(&mut CertificateParams),
    ) -> Vec<u8> {
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::ExplicitNoCa;
        params.subject_alt_names = vec![uri(ID)];
        params.key_usages = vec![
            KeyUsagePurpose::DigitalSignature,
            KeyUsagePurpose::KeyEncipherment,
            KeyUsagePurpose::KeyAgreement,
        ];
        params.extended_key_usages = vec![
            ExtendedKeyUsagePurpose::ServerAuth,
            ExtendedKeyUsagePurpose::ClientAuth,
        ];
        valid(&mut params, -10, 3600);
        change(&mut params);
        self.sign(&params, &public(key))
    }
}

pub fn uri(text: &str) -> SanType {
    SanType::URI(text.try_into().unwrap())
}

/// The bundle a trust domain publishes for these authorities.
pub fn bundle(authorities: &[&Signer]) -> Value {
    let entry = |a: &&Signer| json!({ "kty": "EC", "use": "x509-svid", "x5c": [base64(&a.der)] });
    json!({ "keys": authorities.iter().map(entry).collect::<Vec<_>>() })
}

pub fn p384_key() -> p384::SigningKey {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
    p384::SigningKey::from_pkcs8(&key.serialize_der()).unwrap()
}

pub fn trusting(more: &str) -> Organisation {
    let settings = format!(
        "[[issuer]]\npreset = 'spiffe'\nissuer = '{DOMAIN}'\njwks_url = '{BUNDLE}'\n{more}"
    );
    Organisation::from_toml(&settings).unwrap()
}
