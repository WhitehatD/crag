//! The verifier: every check of a token in one place, in one order.

use super::keys::KeyCache;
use super::once::{Challenges, Used};
use super::token::{time, Jws};
use super::trust::{Organisation, LONGEST_LIFETIME};
use super::{at, lock, since_1970, Error, Fetch};
use crate::{evidence_digest, PrincipalChain};
use crag_crypto::{sha256, Domain};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

const TOKEN_ID: Domain = Domain::new("crag-principal/token-id/v1");

/// How far the issuer's clock may be from this one. RFC 7519, section 4.1.4:
/// "usually no more than a few minutes".
const LEEWAY: i64 = 60;

/// An issuer nobody has used for this long is forgotten. By then every token
/// it was remembered for has expired.
const KEEP: i64 = 2 * LONGEST_LIFETIME;

/// How often old keys and forgotten issuers are cleared out.
const CLEAR: i64 = 60;

/// Checks tokens and logins for one server. It keeps the issuers' keys and
/// which tokens and challenges were used, all in memory, so a server has one
/// and shares it.
///
/// [`verify`](Self::verify) blocks while it fetches keys, with [`Https`] for up
/// to 20 seconds: an async server calls it where blocking is allowed.
///
/// [`Https`]: super::Https
pub struct Verifier {
    pub(super) audience: String,
    pub(super) fetch: Box<dyn Fetch>,
    pub(super) challenges: Challenges,
    issuers: Mutex<Issuers>,
}

#[derive(Default)]
struct Issuers {
    by_id: HashMap<[u8; 32], Arc<Issuer>>,
    last_cleared: i64,
}

/// What is remembered about an issuer, for all organisations that trust it.
#[derive(Default)]
pub(super) struct Issuer {
    pub keys: KeyCache,
    used: Used,
    last_asked: AtomicI64,
}

/// A token or a login that passed every check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    /// Whom it speaks for. Every link is vouched for by its issuer.
    pub chain: PrincipalChain,
    /// When what is granted for it should end, or soon after. A token has its
    /// own time. A login lasts an hour, or what the settings allow a token,
    /// and never longer than its certificate.
    pub expires_at: SystemTime,
}

impl Verifier {
    /// `audience` is this server's own URL. It is what a token's `aud` must
    /// be, and what a client must have signed, letter for letter.
    ///
    /// Panics when the system has no random bytes to give.
    pub fn new(audience: impl Into<String>, fetch: impl Fetch + 'static) -> Verifier {
        Verifier {
            audience: audience.into(),
            fetch: Box::new(fetch),
            challenges: Challenges::new(),
            issuers: Mutex::default(),
        }
    }

    /// Checks a token that was presented to an organisation, and uses it up
    /// where its platform gives a new one each time. The module's front page
    /// lists the checks.
    pub fn verify(
        &self,
        organisation: &Organisation,
        token: &str,
        now: SystemTime,
    ) -> Result<Verified, Error> {
        let now = since_1970(now);
        let token = Jws::parse(token)?;
        let claims = token.claims()?;
        let trusted = organisation.issuer(&claims)?;
        if !trusted.algorithms.contains(&token.algorithm) {
            return Err(Error::Algorithm);
        }
        let issuer = self.issuer(trusted.id, now);
        issuer.keys.check(
            now,
            |keys| keys.verify(&token),
            || trusted.fetch_keys(&*self.fetch),
        )?;

        // From here on the claims are the issuer's own words.
        let expires = check_times(&claims, trusted.longest_lifetime, now)?;
        self.check_audience(&claims)?;
        trusted.check_required(&claims)?;
        let digest = evidence_digest(token.signed.as_bytes());
        let chain = trusted.chain(&claims, trusted.method(), digest)?;
        // Last, so a token that fails is not used up.
        if trusted.single_use {
            // RFC 7519, section 4.1.7. Without a `jti` it is the signed text
            // that is new each time. It is never the signature: an ES256 one
            // can be rewritten into a second that is valid too.
            let id = match claims.get("jti").and_then(Value::as_str) {
                Some(jti) => sha256(TOKEN_ID.over(&[jti.as_bytes()])),
                None => digest,
            };
            issuer.used.once(id, expires + LEEWAY, now)?;
        }
        Ok(Verified {
            chain,
            expires_at: at(expires),
        })
    }

    /// RFC 7519, section 4.1.3, and stricter: a token for someone else as well
    /// is refused, because they could present it here (JWT-SVID, section 7.2;
    /// OpenID Connect Core 1.0, section 3.1.3.7).
    fn check_audience(&self, claims: &Map<String, Value>) -> Result<(), Error> {
        let only = match claims.get("aud") {
            Some(Value::Array(all)) if all.len() == 1 => all[0].as_str(),
            Some(one) => one.as_str(),
            None => None,
        };
        if only != Some(&self.audience) {
            return Err(Error::Audience(self.audience.clone()));
        }
        Ok(())
    }

    pub(super) fn issuer(&self, id: [u8; 32], now: i64) -> Arc<Issuer> {
        let mut issuers = lock(&self.issuers);
        if now.abs_diff(issuers.last_cleared) >= CLEAR as u64 {
            issuers.last_cleared = now;
            issuers.by_id.retain(|_, issuer| {
                issuer.keys.forget_old(now);
                now.abs_diff(issuer.last_asked.load(Relaxed)) < KEEP as u64
            });
        }
        let issuer = issuers.by_id.entry(id).or_default();
        issuer.last_asked.store(now, Relaxed);
        issuer.clone()
    }
}

/// RFC 7519, sections 4.1.4 to 4.1.6. Gives the time the token expires.
fn check_times(claims: &Map<String, Value>, longest: i64, now: i64) -> Result<i64, Error> {
    let expires = time(claims, "exp")?.ok_or(Error::Malformed("it never expires"))?;
    let issued = time(claims, "iat")?;
    let not_before = time(claims, "nbf")?;
    if now >= expires.saturating_add(LEEWAY) {
        return Err(Error::Expired);
    }
    if [issued, not_before]
        .iter()
        .flatten()
        .any(|at| *at > now + LEEWAY)
    {
        return Err(Error::NotYetValid);
    }
    // Without the time it was issued, it is taken to be issued now.
    if expires.saturating_sub(issued.unwrap_or(now)) > longest {
        return Err(Error::Lifetime(longest));
    }
    Ok(expires)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crag_crypto::encoding::base64url;

    const NOW: i64 = 1_800_000_000;

    /// Answers every request with one key.
    struct Web;

    impl Fetch for Web {
        fn get(&self, _: &str) -> Result<Vec<u8>, String> {
            let rfc = include_str!("../../tests/vectors/rfc.json");
            let rfc: Value = serde_json::from_str(rfc).unwrap();
            Ok(serde_json::json!({ "keys": [rfc["rfc7515_a3"]["jwk"]] })
                .to_string()
                .into_bytes())
        }
    }

    /// A token that nobody signed is enough to have an issuer's keys fetched.
    #[test]
    fn keys_that_are_too_old_to_use_take_no_memory() {
        let server = Verifier::new("https://crag.example", Web);
        let ask = |issuer: &str, now: i64| {
            let settings = format!(
                "[[issuer]]\npreset = 'custom'\nkind = 'human'\nrequire = {{}}\n\
                 issuer = '{issuer}'\njwks_url = '{issuer}'"
            );
            let organisation = Organisation::from_toml(&settings).unwrap();
            let part = |json: &str| base64url(json.as_bytes());
            let claims = part(&format!(r#"{{"iss":"{issuer}"}}"#));
            let unsigned = format!("{}.{claims}.", part(r#"{"alg":"ES256"}"#));
            let result = server.verify(&organisation, &unsigned, at(now));
            assert_eq!(result, Err(Error::Signature));
            // How many are remembered, and of how many the keys are there.
            let issuers = lock(&server.issuers);
            let with_keys = |issuer: &&Arc<Issuer>| !issuer.keys.is_empty();
            let with_keys = issuers.by_id.values().filter(with_keys).count();
            (issuers.by_id.len(), with_keys)
        };
        assert_eq!(ask("https://a.example", NOW), (1, 1));
        assert_eq!(ask("https://b.example", NOW + 3000), (2, 2));
        // An hour is how long they are good for.
        assert_eq!(ask("https://b.example", NOW + 3600), (2, 2));
        assert_eq!(ask("https://b.example", NOW + 3660), (2, 1));
        assert_eq!(ask("https://b.example", NOW + KEEP - 1), (2, 1));
        assert_eq!(ask("https://b.example", NOW + KEEP + CLEAR), (1, 1));
        // It can come back.
        assert_eq!(ask("https://a.example", NOW + KEEP + CLEAR), (2, 2));
    }
}
