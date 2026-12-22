//! An issuer's keys: a JWK Set (RFC 7517), where it comes from and how long it
//! is good for.

use super::token::{Algorithm, Jws};
use super::x509::Authority;
use super::{lock, Error, Fetch};
use crag_crypto::encoding::{unbase64, unbase64url};
use crag_crypto::{ed25519, p256, p384, rsa, Message};
use serde::Deserialize;
use serde_json::Value;
use std::sync::{Arc, Mutex};

/// Keys are fetched again when they are older than this. It is what the SPIFFE
/// bundle specification (section 6.1) recommends without a hint, and how long
/// a key an issuer withdrew goes on working.
const REFRESH: i64 = 5 * 60;

/// When an issuer cannot be reached, its last keys are used until they are
/// this old and then not at all.
const MAX_STALENESS: i64 = 60 * 60;

/// The least time between two fetches for one issuer, whatever tokens ask for.
const MIN_INTERVAL: i64 = 30;

/// Many more than any issuer has. A token without a key id is tried with each.
const MAX_KEYS: usize = 100;

/// The most bytes of a key id. Platforms have a hash there, or a key's URL.
const MAX_KEY_ID: usize = 256;

/// The most characters that are kept of why a fetch failed. It can name a URL
/// that the issuer chose.
const MAX_REASON: usize = 500;

#[derive(Debug, Clone)]
enum PublicKey {
    Rsa(rsa::VerifyingKey),
    P256(p256::VerifyingKey),
    P384(p384::VerifyingKey),
    Ed25519(ed25519::VerifyingKey),
}

impl PublicKey {
    /// A key is used with one algorithm only (RFC 8725, section 3.1), which
    /// its type decides.
    fn algorithm(&self) -> Algorithm {
        match self {
            PublicKey::Rsa(_) => Algorithm::Rs256,
            PublicKey::P256(_) => Algorithm::Es256,
            PublicKey::P384(_) => Algorithm::Es384,
            PublicKey::Ed25519(_) => Algorithm::EdDsa,
        }
    }

    fn verifies(&self, signed: &str, signature: &[u8]) -> bool {
        let message = Message::external(signed.as_bytes());
        let result = match self {
            PublicKey::Rsa(key) => key.verify(message, signature),
            PublicKey::P256(key) => key.verify_fixed(message, signature),
            PublicKey::P384(key) => key.verify_fixed(message, signature),
            PublicKey::Ed25519(key) => key.verify(message, signature),
        };
        result.is_ok()
    }
}

/// The members of a JWK that are read (RFC 7517 section 4, RFC 7518 section 6,
/// RFC 8037 section 2).
#[derive(Deserialize)]
struct Jwk {
    kty: String,
    #[serde(rename = "use")]
    usage: Option<String>,
    key_ops: Option<Vec<String>>,
    alg: Option<String>,
    kid: Option<String>,
    crv: Option<String>,
    n: Option<String>,
    e: Option<String>,
    x: Option<String>,
    y: Option<String>,
    x5c: Option<Vec<String>>,
}

impl Jwk {
    /// The key, when it is one that may sign tokens of this kind.
    fn public_key(&self, svid: bool) -> Option<PublicKey> {
        let usage = self.usage.as_deref();
        // A SPIFFE bundle also holds keys for other kinds of identity and says
        // which is which (JWT-SVID, section 6.2). Elsewhere `use` is optional.
        let for_tokens = match svid {
            true => usage == Some("jwt-svid"),
            false => usage.is_none_or(|usage| usage == "sig"),
        };
        let ops = self.key_ops.as_ref();
        if !for_tokens || !ops.is_none_or(|ops| ops.iter().any(|op| op == "verify")) {
            return None;
        }
        let bytes = |field: &Option<String>| unbase64url(field.as_deref()?).ok();
        let (key, alg) = match (self.kty.as_str(), self.crv.as_deref()) {
            ("RSA", _) => {
                let key = rsa::VerifyingKey::from_components(&bytes(&self.n)?, &bytes(&self.e)?);
                (PublicKey::Rsa(key.ok()?), "RS256")
            }
            ("EC", Some("P-256")) => {
                let key = p256::VerifyingKey::from_sec1(&self.point(32)?);
                (PublicKey::P256(key.ok()?), "ES256")
            }
            ("EC", Some("P-384")) => {
                let key = p384::VerifyingKey::from_sec1(&self.point(48)?);
                (PublicKey::P384(key.ok()?), "ES384")
            }
            // JWT-SVID, section 2.1, lists the algorithms, and EdDSA is not one.
            ("OKP", Some("Ed25519")) if !svid => {
                let x = bytes(&self.x)?.try_into().ok()?;
                let key = ed25519::VerifyingKey::from_bytes(&x);
                (PublicKey::Ed25519(key.ok()?), "EdDSA")
            }
            _ => return None,
        };
        let same = self.alg.as_deref().is_none_or(|named| named == alg);
        same.then_some(key)
    }

    /// The point of a curve whose numbers have this length, uncompressed. RFC
    /// 7518, section 6.2.1.2: each is written in full.
    fn point(&self, length: usize) -> Option<Vec<u8>> {
        let number = |field: &Option<String>| {
            let bytes = unbase64url(field.as_deref()?).ok()?;
            (bytes.len() == length).then_some(bytes)
        };
        Some([vec![4], number(&self.x)?, number(&self.y)?].concat())
    }

    /// The authority for certificates a SPIFFE bundle's entry stands for: the
    /// first certificate in it, whatever the entry says of its key (X.509-SVID,
    /// section 6.2).
    fn authority(&self) -> Option<Authority> {
        if self.usage.as_deref() != Some("x509-svid") {
            return None;
        }
        Authority::read(&unbase64(self.x5c.as_ref()?.first()?).ok()?)
    }
}

/// The keys of an issuer that can sign its tokens, and for a SPIFFE trust
/// domain the authorities that can sign its certificates.
#[derive(Debug, Clone)]
pub(crate) struct KeySet {
    tokens: Vec<(Option<String>, PublicKey)>,
    pub(super) authorities: Vec<Authority>,
}

impl KeySet {
    /// Reads a JWK Set, or a SPIFFE bundle when `svid` is set. Keys of other
    /// types and for other uses are passed over (RFC 7517, section 5), and so
    /// are those too large to keep. No key at all is an answer too: the issuer
    /// has withdrawn them.
    pub fn parse(json: &[u8], svid: bool) -> Result<KeySet, String> {
        #[derive(Deserialize)]
        struct Set {
            keys: Vec<Value>,
        }
        let set: Set = serde_json::from_slice(json).map_err(|_| "that is not a JWK Set")?;
        if set.keys.len() > MAX_KEYS {
            return Err(format!("a JWK Set of more than {MAX_KEYS} keys"));
        }
        let mut keys = KeySet {
            tokens: Vec::new(),
            authorities: Vec::new(),
        };
        for jwk in &set.keys {
            let Ok(jwk) = Jwk::deserialize(jwk) else {
                continue;
            };
            if jwk.kid.as_ref().is_some_and(|kid| kid.len() > MAX_KEY_ID) {
                continue;
            }
            if svid {
                keys.authorities.extend(jwk.authority());
            }
            if let Some(key) = jwk.public_key(svid) {
                keys.tokens.push((jwk.kid, key));
            }
        }
        Ok(keys)
    }

    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty() && self.authorities.is_empty()
    }

    /// Checks a token's signature with the key it names. The key id is optional
    /// in a token (RFC 7515 section 4.1.4, JWT-SVID section 2.2); without one,
    /// every key of its algorithm is tried.
    pub fn verify(&self, token: &Jws<'_>) -> Result<(), Error> {
        let mut found = false;
        for (kid, key) in &self.tokens {
            if key.algorithm() == token.algorithm && (token.kid.is_none() || token.kid == *kid) {
                found = true;
                if key.verifies(token.signed, &token.signature) {
                    return Ok(());
                }
            }
        }
        Err(if found {
            Error::Signature
        } else {
            Error::UnknownKey
        })
    }
}

/// Where an issuer's keys come from.
#[derive(Debug, Clone)]
pub(crate) enum KeySource {
    /// Its OpenID Connect metadata.
    Discovery,
    /// This JWK Set or SPIFFE bundle.
    Url(String),
    /// The trust settings themselves.
    Fixed(KeySet),
}

impl KeySource {
    pub fn fetch(&self, iss: &str, svid: bool, web: &dyn Fetch) -> Result<KeySet, String> {
        let url = match self {
            KeySource::Fixed(keys) => return Ok(keys.clone()),
            KeySource::Url(url) => url.clone(),
            KeySource::Discovery => {
                #[derive(Deserialize)]
                struct Metadata {
                    issuer: String,
                    jwks_uri: String,
                }
                // OpenID Connect Discovery 1.0, section 4.1.
                let base = iss.trim_end_matches('/');
                let json = web.get(&format!("{base}/.well-known/openid-configuration"))?;
                let metadata: Metadata = serde_json::from_slice(&json)
                    .map_err(|_| "that is not OpenID Connect metadata")?;
                // Section 4.3: identical, or it is another issuer's.
                if metadata.issuer != iss {
                    return Err("its metadata names another issuer".into());
                }
                // Section 3: it "MUST use the https scheme".
                if !metadata.jwks_uri.starts_with("https://") {
                    return Err("its metadata names keys that are not at an https URL".into());
                }
                metadata.jwks_uri
            }
        };
        KeySet::parse(&web.get(&url)?, svid)
    }
}

/// The keys of one issuer as they were last fetched.
#[derive(Default)]
pub(crate) struct KeyCache {
    keys: Mutex<Option<(Arc<KeySet>, i64)>>,
    /// When a fetch was last tried and what went wrong. It is held during a
    /// fetch, so there is one at a time and the others wait for its result.
    tried: Mutex<Option<(i64, String)>>,
}

impl KeyCache {
    /// Checks something against the keys, and fetches them when there are
    /// none, when they are old or when it fails: an issuer that changes its key
    /// starts to sign with one that was never seen here.
    pub fn check(
        &self,
        now: i64,
        check: impl Fn(&KeySet) -> Result<(), Error>,
        fetch: impl FnOnce() -> Result<KeySet, String>,
    ) -> Result<(), Error> {
        if let Some(keys) = self.not_older_than(REFRESH, now) {
            if check(&keys).is_ok() {
                return Ok(());
            }
        }
        let why = {
            let mut tried = lock(&self.tried);
            let due = |(at, _): &(i64, String)| now.abs_diff(*at) >= MIN_INTERVAL as u64;
            if tried.as_ref().is_none_or(due) {
                *tried = Some((now, "the last fetch did not finish".into()));
                match fetch() {
                    Ok(keys) => *lock(&self.keys) = Some((Arc::new(keys), now)),
                    Err(why) => *tried = Some((now, why.chars().take(MAX_REASON).collect())),
                }
            }
            tried.as_ref().map(|(_, why)| why.clone())
        };
        match self.not_older_than(MAX_STALENESS, now) {
            Some(keys) => check(&keys),
            None => Err(Error::Keys(why.unwrap_or_default())),
        }
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        lock(&self.keys).is_none()
    }

    /// Lets go of keys that are too old to be used.
    pub fn forget_old(&self, now: i64) {
        lock(&self.keys).take_if(|(_, at)| now.abs_diff(*at) > MAX_STALENESS as u64);
    }

    /// Ages are absolute: a clock that was set back does not make keys last.
    fn not_older_than(&self, age: i64, now: i64) -> Option<Arc<KeySet>> {
        let held = lock(&self.keys);
        let (keys, at) = held.as_ref()?;
        (now.abs_diff(*at) <= age as u64).then(|| keys.clone())
    }
}

/// Published vectors, of the signature alone: most are not identity tokens.
/// The README says where each file is from.
#[cfg(test)]
mod tests {
    use super::*;

    const RFC: &str = include_str!("../../tests/vectors/rfc.json");
    const SIGNATURES: &str =
        include_str!("../../tests/vectors/wycheproof_json_web_signature_test.json");
    const KEYS: &str = include_str!("../../tests/vectors/wycheproof_json_web_key_test.json");

    fn verify(token: &str, keys: &Value) -> Result<(), Error> {
        let keys = KeySet::parse(keys.to_string().as_bytes(), false).unwrap();
        keys.verify(&Jws::parse(token)?)
    }

    /// An issuer's metadata can name a URL of a megabyte, which does not answer.
    #[test]
    fn little_is_kept_of_a_long_reason() {
        let cache = KeyCache::default();
        let result = cache.check(0, |_| Ok(()), || Err("é".repeat(1 << 20)));
        assert_eq!(result, Err(Error::Keys("é".repeat(MAX_REASON))));
        let kept = lock(&cache.tried).clone().unwrap().1;
        assert!(kept.capacity() <= 4 * MAX_REASON, "{}", kept.capacity());
    }

    #[test]
    fn the_rfc_examples() {
        let rfc: Value = serde_json::from_str(RFC).unwrap();
        for name in ["rfc7515_a2", "rfc7515_a3", "rfc8037_a4"] {
            let keys = serde_json::json!({ "keys": [rfc[name]["jwk"]] });
            let token = rfc[name]["jws"].as_str().unwrap();
            assert_eq!(verify(token, &keys), Ok(()), "{name}");
        }
        let keys = serde_json::json!({ "keys": [rfc["rfc7515_a2"]["jwk"]] });
        let unsecured = rfc["rfc7515_a5"]["jws"].as_str().unwrap();
        assert_eq!(verify(unsecured, &keys), Err(Error::Algorithm));
    }

    /// The numbers of the cases in a Wycheproof file that pass.
    fn wycheproof(file: &str) -> Vec<u64> {
        let file: Value = serde_json::from_str(file).unwrap();
        let mut seen = 0;
        let mut passed = Vec::new();
        for group in file["testGroups"].as_array().unwrap() {
            let public = [&group["public"], &group["private"]];
            let key = public.into_iter().find(|key| !key.is_null()).unwrap();
            let keys = match key.get("keys") {
                Some(_) => key.clone(),
                None => serde_json::json!({ "keys": [key] }),
            };
            for case in group["tests"].as_array().unwrap() {
                seen += 1;
                if verify(case["jws"].as_str().unwrap(), &keys).is_ok() {
                    passed.push(case["tcId"].as_u64().unwrap());
                }
            }
        }
        assert_eq!(file["numberOfTests"], seen);
        passed
    }

    /// go-spiffe's bundles: one with keys to pass over, and one whose entry has
    /// two certificates, of which the first counts.
    #[test]
    fn a_spiffe_bundle_has_keys_for_tokens_and_authorities_for_certificates() {
        for bundle in [
            include_str!("../../tests/vectors/go-spiffe/spiffebundle_ignored_keys.json"),
            include_str!("../../tests/vectors/go-spiffe/spiffebundle_multiple_x509.json"),
        ] {
            let keys = KeySet::parse(bundle.as_bytes(), true).unwrap();
            assert_eq!((keys.tokens.len(), keys.authorities.len()), (1, 1));
            // To an issuer of other tokens they are nothing.
            let keys = KeySet::parse(bundle.as_bytes(), false).unwrap();
            assert!(keys.authorities.is_empty());
        }
        let with = |entry: Value| {
            let set = serde_json::json!({ "keys": [entry] }).to_string();
            KeySet::parse(set.as_bytes(), true).unwrap()
        };
        for x5c in [
            Value::Null,
            serde_json::json!([]),
            serde_json::json!(["MA=="]),
        ] {
            let entry = serde_json::json!({ "kty": "EC", "use": "x509-svid", "x5c": x5c });
            assert!(with(entry).is_empty());
        }
    }

    /// Every RS256 and ES256 token the file calls valid, and nothing else. The
    /// other valid ones have algorithms that are not read here.
    #[test]
    fn wycheproof_signatures() {
        let valid = [18, 33, 259, 260, 261, 262, 263, 345, 349, 378];
        assert_eq!(wycheproof(SIGNATURES), valid);
    }

    /// Case 5 is valid. Case 7 is not: its RSA key is one a faulty chip made
    /// (ROCA, CVE-2017-15361), which looks like any other. Nothing here can
    /// tell, so an issuer with such a key is as weak as the key.
    #[test]
    fn wycheproof_keys() {
        assert_eq!(wycheproof(KEYS), [5, 7]);
    }
}
