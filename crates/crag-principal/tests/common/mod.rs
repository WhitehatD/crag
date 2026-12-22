//! Issuers for the tests: keys made here, and a web that is a table.
#![allow(dead_code)] // each test file uses its own part

pub mod spiffe;
pub mod store;
pub mod sts;

use crag_crypto::encoding::{base64url, unbase64url};
use crag_crypto::{ed25519, p256, p384, Message};
use crag_principal::server::Fetch;
use crag_principal::{KeyError, KeyStore, PublicKey};
use ring::rsa::{KeyPair, KeyPairComponents, PublicKeyComponents};
use ring::{rand::SystemRandom, signature::RSA_PKCS1_SHA256};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// The server whose tokens are checked.
pub const SERVER: &str = "https://crag.example";
pub const NOW: i64 = 1_800_000_000;

pub fn at(seconds: i64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds as u64)
}

enum Secret {
    Rsa(Box<KeyPair>),
    P256(p256::SigningKey),
    P384(p384::SigningKey),
    Ed25519(ed25519::SigningKey),
}

/// An issuer's signing key with its key id.
pub struct Key {
    pub kid: String,
    alg: &'static str,
    secret: Secret,
    public: Value,
}

impl Key {
    /// The RSA key RFC 7515 prints in appendix A.2. ring makes no RSA keys, and
    /// crag-crypto does not sign with them.
    pub fn rs256(kid: &str) -> Key {
        let rfc: Value = serde_json::from_str(include_str!("../vectors/rfc.json")).unwrap();
        let jwk = &rfc["rfc7515_a2"]["jwk"];
        let part = |name: &str| unbase64url(jwk[name].as_str().unwrap()).unwrap();
        let components = KeyPairComponents {
            public_key: PublicKeyComponents {
                n: part("n"),
                e: part("e"),
            },
            d: part("d"),
            p: part("p"),
            q: part("q"),
            dP: part("dp"),
            dQ: part("dq"),
            qInv: part("qi"),
        };
        Key {
            kid: kid.into(),
            alg: "RS256",
            secret: Secret::Rsa(Box::new(KeyPair::from_components(&components).unwrap())),
            public: json!({ "kty": "RSA", "n": jwk["n"], "e": jwk["e"] }),
        }
    }

    pub fn es256(kid: &str) -> Key {
        let key = p256::SigningKey::generate().unwrap();
        let point = *key.verifying_key().as_sec1();
        let (x, y) = (base64url(&point[1..33]), base64url(&point[33..]));
        Key {
            kid: kid.into(),
            alg: "ES256",
            secret: Secret::P256(key),
            public: json!({ "kty": "EC", "crv": "P-256", "x": x, "y": y }),
        }
    }

    /// crag-crypto reads P-384 keys and makes none.
    pub fn es384(kid: &str) -> Key {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).unwrap();
        let key = p384::SigningKey::from_pkcs8(&key.serialize_der()).unwrap();
        let point = *key.verifying_key().as_sec1();
        let (x, y) = (base64url(&point[1..49]), base64url(&point[49..]));
        Key {
            kid: kid.into(),
            alg: "ES384",
            secret: Secret::P384(key),
            public: json!({ "kty": "EC", "crv": "P-384", "x": x, "y": y }),
        }
    }

    pub fn eddsa(kid: &str) -> Key {
        let key = ed25519::SigningKey::generate().unwrap();
        let x = base64url(key.verifying_key().as_bytes());
        Key {
            kid: kid.into(),
            alg: "EdDSA",
            secret: Secret::Ed25519(key),
            public: json!({ "kty": "OKP", "crv": "Ed25519", "x": x }),
        }
    }

    /// The public key as an issuer publishes it.
    pub fn jwk(&self) -> Value {
        let mut jwk = self.public.clone();
        jwk["kid"] = self.kid.as_str().into();
        jwk["alg"] = self.alg.into();
        jwk["use"] = "sig".into();
        jwk
    }

    pub fn token(&self, claims: &Value) -> String {
        let header = json!({ "alg": self.alg, "kid": self.kid, "typ": "JWT" });
        self.token_with(&header, claims)
    }

    /// Signs whatever header and claims it is given.
    pub fn token_with(&self, header: &Value, claims: &Value) -> String {
        let encode = |value: &Value| base64url(value.to_string().as_bytes());
        let signed = format!("{}.{}", encode(header), encode(claims));
        format!("{signed}.{}", base64url(&self.sign(signed.as_bytes())))
    }

    pub fn sign(&self, signed: &[u8]) -> Vec<u8> {
        let message = Message::external(signed);
        match &self.secret {
            Secret::Rsa(key) => {
                let mut signature = vec![0; key.public().modulus_len()];
                key.sign(
                    &RSA_PKCS1_SHA256,
                    &SystemRandom::new(),
                    signed,
                    &mut signature,
                )
                .unwrap();
                signature
            }
            Secret::P256(key) => key.sign(message).unwrap().to_vec(),
            Secret::P384(key) => key.sign(message).unwrap().to_vec(),
            Secret::Ed25519(key) => key.sign(message).to_vec(),
        }
    }

    /// An RSA key as a certificate has it: `RSAPublicKey`, in DER.
    pub fn rsa_public_key(&self) -> Vec<u8> {
        match &self.secret {
            Secret::Rsa(key) => key.public().as_ref().to_vec(),
            _ => panic!("not an RSA key"),
        }
    }
}

/// An Ed25519 key that is in no file.
pub struct Memory(ed25519::SigningKey);

impl Memory {
    pub fn new() -> Memory {
        Memory(ed25519::SigningKey::generate().unwrap())
    }
}

impl KeyStore for Memory {
    fn public_key(&self) -> PublicKey {
        PublicKey::Ed25519(self.0.verifying_key())
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, KeyError> {
        Ok(self.0.sign(Message::external(message)).to_vec())
    }
}

pub fn jwks(keys: &[&Key]) -> Value {
    let keys: Vec<Value> = keys.iter().map(|key| key.jwk()).collect();
    json!({ "keys": keys })
}

/// The pages that can be fetched, and how often one was asked for.
#[derive(Clone, Default)]
pub struct Web(Arc<Mutex<Pages>>);

#[derive(Default)]
struct Pages {
    by_url: HashMap<String, String>,
    asked: usize,
}

impl Web {
    /// A web with one issuer, its metadata and its keys.
    pub fn of(iss: &str, keys: &[&Key]) -> Web {
        let web = Web::default();
        web.publish(iss, keys);
        web
    }

    pub fn publish(&self, iss: &str, keys: &[&Key]) {
        let base = iss.trim_end_matches('/');
        let url = format!("{base}/jwks");
        let metadata = json!({ "issuer": iss, "jwks_uri": url });
        self.put(
            &format!("{base}/.well-known/openid-configuration"),
            metadata,
        );
        self.put(&url, jwks(keys));
    }

    pub fn put(&self, url: &str, page: Value) {
        let mut pages = self.0.lock().unwrap();
        pages.by_url.insert(url.into(), page.to_string());
    }

    pub fn take_down(&self) {
        self.0.lock().unwrap().by_url.clear();
    }

    /// How many requests there were.
    pub fn asked(&self) -> usize {
        self.0.lock().unwrap().asked
    }
}

impl Fetch for Web {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        let mut pages = self.0.lock().unwrap();
        pages.asked += 1;
        let page = pages.by_url.get(url);
        page.map(|page| page.clone().into_bytes())
            .ok_or(format!("{url} did not answer"))
    }
}
