//! Reading a signed token: JWS in compact form (RFC 7515) with JWT claims
//! (RFC 7519). Nothing here checks who signed it.

use super::Error;
use crag_crypto::encoding::unbase64url;
use crag_crypto::PublicKey;
use serde::Deserialize;
use serde_json::{Map, Value};

/// Longer than any platform's token, and about what an HTTP header may be.
pub(super) const MAX_TOKEN: usize = 16 << 10;

/// A signature algorithm a token may use. RFC 8725, section 3.1: no other
/// one is ever run, whatever the token's header asks for. None of them takes a
/// shared secret, so a public key cannot be passed off as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub(crate) enum Algorithm {
    #[serde(rename = "RS256")]
    Rs256,
    #[serde(rename = "ES256")]
    Es256,
    #[serde(rename = "ES384")]
    Es384,
    /// With an Ed25519 key (RFC 8037, section 3.1); Ed448 is not read.
    #[serde(rename = "EdDSA")]
    EdDsa,
}

impl Algorithm {
    /// The one algorithm a key of this kind is used with (RFC 8725, section
    /// 3.1).
    pub fn of(key: &PublicKey) -> Algorithm {
        match key {
            PublicKey::Ed25519(_) => Algorithm::EdDsa,
            PublicKey::P256(_) => Algorithm::Es256,
            PublicKey::P384(_) => Algorithm::Es384,
        }
    }
}

/// A token taken apart, with its signature not checked yet.
pub(crate) struct Jws<'a> {
    pub algorithm: Algorithm,
    pub kid: Option<String>,
    /// The header and the payload as they were signed.
    pub signed: &'a str,
    pub payload: Vec<u8>,
    pub signature: Vec<u8>,
}

impl Jws<'_> {
    pub fn parse(token: &str) -> Result<Jws<'_>, Error> {
        if token.len() > MAX_TOKEN {
            return Err(Error::Malformed("it is longer than 16 KiB"));
        }
        let malformed = Error::Malformed("it is not three parts of URL-safe base64");
        let mut parts = token.split('.');
        let (Some(header), Some(payload), Some(signature), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(malformed);
        };
        let decode = |part| unbase64url(part).map_err(|_| malformed.clone());
        let fields = object(&decode(header)?)?;

        let algorithm = fields.get("alg").ok_or(Error::Algorithm)?;
        let algorithm = Algorithm::deserialize(algorithm).map_err(|_| Error::Algorithm)?;
        // RFC 7515, section 4.1.11: a token with an extension that is not
        // understood is invalid, and none is understood here.
        if fields.contains_key("crit") {
            return Err(Error::Malformed("it needs an extension of the format"));
        }
        // RFC 8725, section 3.11: a token that says it is another kind, such as
        // `at+jwt` or `logout+jwt`, is not an identity. JWT-SVID, section 2.3:
        // it is `JWT` or `JOSE` when it is set.
        let is_jwt = |typ: &str| ["JWT", "JOSE"].iter().any(|t| typ.eq_ignore_ascii_case(t));
        if !fields
            .get("typ")
            .is_none_or(|t| t.as_str().is_some_and(is_jwt))
        {
            return Err(Error::Malformed("it is another type of token"));
        }
        // Headers that bring or point at a key (`jwk`, `jku`, `x5c`, `x5u`)
        // are never looked at: section 3.10.
        let kid = match fields.get("kid") {
            None => None,
            Some(Value::String(kid)) => Some(kid.clone()),
            Some(_) => return Err(Error::Malformed("its key id is not text")),
        };
        Ok(Jws {
            algorithm,
            kid,
            signed: &token[..header.len() + 1 + payload.len()],
            payload: decode(payload)?,
            signature: decode(signature)?,
        })
    }

    pub fn claims(&self) -> Result<Map<String, Value>, Error> {
        object(&self.payload)
    }
}

/// Of a name that comes twice the last is kept, as RFC 7519 section 4 allows.
fn object(json: &[u8]) -> Result<Map<String, Value>, Error> {
    serde_json::from_slice(json).map_err(|_| Error::Malformed("it does not hold a JSON object"))
}

/// The seconds in a claim that is a time, when it is there. RFC 7519, section
/// 2: a number, and not always a whole one.
pub(crate) fn time(claims: &Map<String, Value>, name: &str) -> Result<Option<i64>, Error> {
    let Some(value) = claims.get(name) else {
        return Ok(None);
    };
    let seconds = value
        .as_i64()
        .or_else(|| value.as_f64().map(|seconds| seconds as i64));
    seconds
        .map(Some)
        .ok_or(Error::Malformed("a time in it is not a number"))
}
