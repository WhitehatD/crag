//! Whom an organisation trusts, and for what: its settings in TOML.

use super::keys::{KeySet, KeySource};
use super::platforms::{Platform, Preset, PRESETS};
use super::token::Algorithm;
use super::{act, Error, Fetch};
use crate::{ChainLink, Kind, Method, PrincipalChain, Vouch};
use crag_crypto::{sha256, Domain};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

const ISSUER: Domain = Domain::new("crag-principal/issuer/v1");

/// The most a token's lifetime may be set to: a day.
pub(crate) const LONGEST_LIFETIME: i64 = 24 * 60 * 60;

/// What Google, Kubernetes and CircleCI give a token. One from GitLab lasts as
/// long as its job may run, which can be longer.
/// A login, which has no time of its own, is good for as long.
pub(super) const USUAL_LIFETIME: i64 = 60 * 60;

/// The most issuers an organisation can trust. What is remembered about each
/// takes the server's memory.
const MAX_ISSUERS: usize = 50;

/// The issuers an organisation trusts. The README has the settings with an
/// example for each platform.
#[derive(Debug, Clone)]
pub struct Organisation {
    issuers: Vec<TrustedIssuer>,
}

#[derive(Debug, Clone)]
pub(crate) struct TrustedIssuer {
    /// Names the issuer and where its keys come from. Organisations that agree
    /// on both share what is remembered about it.
    pub id: [u8; 32],
    /// The token's `iss`, or `spiffe://` and a trust domain.
    pub iss: String,
    platform: &'static Platform,
    source: KeySource,
    pub algorithms: Vec<Algorithm>,
    pub longest_lifetime: i64,
    pub single_use: bool,
    /// Claims and the values each may have. A token must meet all of them.
    require: BTreeMap<String, Vec<String>>,
    custom: Option<Custom>,
}

/// What the settings say about an issuer that has no preset.
#[derive(Debug, Clone)]
struct Custom {
    subject: Kind,
    actor: Option<Kind>,
    attributes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default)]
    issuer: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    preset: Preset,
    issuer: Option<String>,
    require: Option<BTreeMap<String, OneOrMore>>,
    algorithms: Option<Vec<Algorithm>>,
    jwks_url: Option<String>,
    jwks: Option<String>,
    longest_lifetime_seconds: Option<i64>,
    single_use: Option<bool>,
    kind: Option<Kind>,
    actor_kind: Option<Kind>,
    attributes: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(untagged, expecting = "a value is text in quotes, or a list of those")]
enum OneOrMore {
    One(String),
    More(Vec<String>),
}

impl Organisation {
    /// Reads the settings, and refuses those that would trust more than they
    /// say: an issuer everyone shares without the organisation's own name, a
    /// pattern that is not one, a setting that does not exist.
    pub fn from_toml(settings: &str) -> Result<Organisation, Error> {
        let settings: Settings =
            toml::from_str(settings).map_err(|e| Error::Settings(e.to_string()))?;
        if settings.issuer.len() > MAX_ISSUERS {
            let why = format!("there are more than {MAX_ISSUERS} issuers");
            return Err(Error::Settings(why));
        }
        let mut issuers: Vec<TrustedIssuer> = Vec::new();
        for (i, entry) in settings.issuer.into_iter().enumerate() {
            let named = entry.issuer.clone();
            let issuer = entry.check().map_err(|why| {
                let name = named.unwrap_or_else(|| format!("number {}", i + 1));
                Error::Settings(format!("issuer {name}: {why}"))
            })?;
            if issuers.iter().any(|other| other.iss == issuer.iss) {
                let why = format!("issuer {}: it is there twice", issuer.iss);
                return Err(Error::Settings(why));
            }
            issuers.push(issuer);
        }
        Ok(Organisation { issuers })
    }

    /// The issuer that must have signed a token with these claims. They are not
    /// verified yet, and choose nothing but the keys the token is checked with.
    pub(crate) fn issuer(&self, claims: &Map<String, Value>) -> Result<&TrustedIssuer, Error> {
        let text = |name| claims.get(name).and_then(Value::as_str);
        let (iss, sub) = (text("iss"), text("sub"));
        let is_theirs = |issuer: &&TrustedIssuer| match issuer.platform.method {
            // A JWT-SVID need not have an `iss`: "validators must choose the
            // bundle corresponding to the trust domain that the SVID resides
            // in" (SPIFFE Trust Domain and Bundle, section 3).
            Method::JwtSvid => sub.is_some_and(|sub| is_spiffe_id(sub, &issuer.iss)),
            Method::Oidc => iss == Some(&issuer.iss),
            _ => false,
        };
        self.issuers.iter().find(is_theirs).ok_or(Error::Issuer)
    }

    /// The trust domain that a workload with this SPIFFE ID is in.
    pub(super) fn trust_domain_of(&self, id: &str) -> Result<&TrustedIssuer, Error> {
        let is_theirs = |issuer: &&TrustedIssuer| {
            issuer.platform.method == Method::JwtSvid && is_spiffe_id(id, &issuer.iss)
        };
        self.issuers.iter().find(is_theirs).ok_or(Error::Issuer)
    }

    /// AWS, for an organisation that trusts identities from there.
    pub(super) fn aws(&self) -> Result<&TrustedIssuer, Error> {
        let is_aws = |issuer: &&TrustedIssuer| issuer.platform.method == Method::AwsSts;
        self.issuers.iter().find(is_aws).ok_or(Error::Issuer)
    }
}

impl Entry {
    fn check(self) -> Result<TrustedIssuer, String> {
        let platform = self.preset.platform();
        let of_tokens = self.issuer.is_some()
            || self.jwks_url.is_some()
            || self.jwks.is_some()
            || self.algorithms.is_some()
            || self.single_use.is_some();
        if self.preset == Preset::Aws && of_tokens {
            return Err(
                "AWS gives no tokens here, so of the settings it has only `require` and \
                 `longest_lifetime_seconds`"
                    .into(),
            );
        }
        let svid = self.preset == Preset::Spiffe;
        let given = self.issuer.or(platform.issuer.map(String::from));
        let iss = given.ok_or("it needs `issuer`, the `iss` of its tokens")?;
        if svid {
            check_trust_domain(&iss)?;
        } else {
            check_url(&iss)?;
        }
        // An issuer everyone shares is safe only with the conditions its own
        // preset asks for.
        let shared = PRESETS.map(Preset::platform);
        let own = shared.iter().find(|p| p.issuer == Some(&iss));
        if own.is_some_and(|own| !std::ptr::eq(*own, platform)) {
            return Err("this platform has a preset of its own".into());
        }
        if self.preset == Preset::Circleci && !iss.contains("/org/") {
            return Err("it needs your organisation's own issuer, which ends in /org/ID".into());
        }

        let require = self.require.ok_or(
            "it needs `require`, the claims a token must have; \
             `require = {}` takes every token the issuer signs for this server",
        )?;
        let owners = platform.owners;
        if !owners.is_empty() && !owners.iter().any(|claim| require.contains_key(*claim)) {
            return Err(format!(
                "it signs tokens for everyone, so `require` must have one of {}",
                owners.join(", ")
            ));
        }
        let require = requirements(require)?;

        let text = |field: &Option<String>| field.clone().unwrap_or_default();
        let (url, keys) = (text(&self.jwks_url), text(&self.jwks));
        let id = sha256(ISSUER.over(&[iss.as_bytes(), url.as_bytes(), keys.as_bytes()]));
        let source = key_source(self.jwks_url, self.jwks, svid)?;

        let algorithms = self.algorithms.unwrap_or(vec![
            Algorithm::Rs256,
            Algorithm::Es256,
            Algorithm::Es384,
            Algorithm::EdDsa,
        ]);
        if algorithms.is_empty() {
            return Err("`algorithms` allows none".into());
        }
        let longest_lifetime = self.longest_lifetime_seconds.unwrap_or(USUAL_LIFETIME);
        if !(1..=LONGEST_LIFETIME).contains(&longest_lifetime) {
            return Err(format!(
                "`longest_lifetime_seconds` is from 1 to {LONGEST_LIFETIME}"
            ));
        }
        let custom = match (self.preset, self.kind) {
            (Preset::Custom, None) => {
                return Err("a custom issuer needs `kind`, what its `sub` is".into())
            }
            (Preset::Custom, Some(subject)) => Some(Custom {
                subject,
                actor: self.actor_kind,
                attributes: self.attributes.unwrap_or_default(),
            }),
            (_, None) if self.actor_kind.is_none() && self.attributes.is_none() => None,
            _ => {
                return Err(
                    "`kind`, `actor_kind` and `attributes` are for custom issuers alone".into(),
                )
            }
        };
        Ok(TrustedIssuer {
            id,
            iss,
            platform,
            source,
            algorithms,
            longest_lifetime,
            single_use: self.single_use.unwrap_or(platform.single_use),
            require,
            custom,
        })
    }
}

/// The values each claim may have. `*` is a pattern only in `/*` at the end:
/// anything else that has one would not do what it seems to.
fn requirements(
    require: BTreeMap<String, OneOrMore>,
) -> Result<BTreeMap<String, Vec<String>>, String> {
    let check = |(claim, values)| {
        let values = match values {
            OneOrMore::One(value) => vec![value],
            OneOrMore::More(values) => values,
        };
        if values.is_empty() {
            return Err(format!("`require` has no value for {claim}"));
        }
        for value in &values {
            let fixed = value.strip_suffix("/*").unwrap_or(value);
            if fixed.is_empty() || fixed.contains('*') {
                return Err(format!(
                    "{claim} = {value:?} is not a value, or one that ends in /*"
                ));
            }
        }
        Ok((claim, values))
    };
    require.into_iter().map(check).collect()
}

fn key_source(url: Option<String>, json: Option<String>, svid: bool) -> Result<KeySource, String> {
    match (url, json) {
        (None, None) if svid => Err("a trust domain needs `jwks_url` or `jwks`, its bundle".into()),
        (None, None) => Ok(KeySource::Discovery),
        (Some(url), None) => {
            // SPIFFE Federation, section 5.2.1.1: https, no user, and a query is
            // allowed.
            let parsed = url::Url::parse(&url).map_err(|_| "`jwks_url` is not a URL")?;
            if parsed.scheme() != "https" || !parsed.username().is_empty() {
                return Err("`jwks_url` is not an https URL without a user".into());
            }
            Ok(KeySource::Url(url))
        }
        (None, Some(json)) => {
            let keys =
                KeySet::parse(json.as_bytes(), svid).map_err(|why| format!("`jwks`: {why}"))?;
            if keys.is_empty() {
                return Err("`jwks` has no key that can sign its tokens or certificates".into());
            }
            Ok(KeySource::Fixed(keys))
        }
        (Some(_), Some(_)) => Err("it has both `jwks_url` and `jwks`".into()),
    }
}

impl TrustedIssuer {
    pub fn fetch_keys(&self, web: &dyn Fetch) -> Result<KeySet, String> {
        let svid = self.platform.method == Method::JwtSvid;
        self.source.fetch(&self.iss, svid, web)
    }

    /// How this issuer vouches with a token.
    pub fn method(&self) -> Method {
        self.platform.method
    }

    /// Whether the settings say what this claim must be.
    pub fn requires(&self, claim: &str) -> bool {
        self.require.contains_key(claim)
    }

    /// Whether the token is one the organisation takes from this issuer.
    pub fn check_required(&self, claims: &Map<String, Value>) -> Result<(), Error> {
        for (name, allowed) in &self.require {
            let values = match claim(claims, name) {
                Some(Value::Array(values)) => values.iter().filter_map(text).collect(),
                Some(value) => Vec::from_iter(text(value)),
                None => Vec::new(),
            };
            let meets = |value: &String| allowed.iter().any(|allowed| is_within(value, allowed));
            if !values.iter().any(meets) {
                return Err(Error::Claim(name.clone()));
            }
        }
        Ok(())
    }

    /// The links this token makes, all vouched for by its issuer.
    pub fn chain(
        &self,
        claims: &Map<String, Value>,
        method: Method,
        evidence_digest: [u8; 32],
    ) -> Result<PrincipalChain, Error> {
        let link = |method, kind, subject, attributes| ChainLink {
            kind,
            subject,
            attributes,
            vouch: Vouch::Issuer {
                iss: self.iss.clone(),
                method,
                evidence_digest,
            },
        };
        let get = |name: &str| claim(claims, name).and_then(text);

        let mut links = Vec::new();
        for map in self.platform.links {
            let subject = map.subject.iter().find_map(|name| get(name));
            let subject = subject.ok_or_else(|| Error::Claim(map.subject.join(" or ")))?;
            let mut attributes = BTreeMap::new();
            for (name, claim) in map.attributes {
                if let (false, Some(value)) = (attributes.contains_key(*name), get(claim)) {
                    attributes.insert(name.to_string(), value);
                }
            }
            links.push(link(method, map.kind, subject, attributes));
        }

        // RFC 8693, section 4.1: a token with an `act` was given to someone who
        // acts for its subject. To leave that out would record the subject as
        // the one who acted, so a token whose actors have no kind is refused.
        let nodes = act::nodes(claims)?;
        let (_, actors) = nodes.split_first().expect("the token's claims are first");
        if let Some(custom) = &self.custom {
            let attributes = custom.attributes.iter();
            let attributes = attributes.filter_map(|name| Some((name.clone(), get(name)?)));
            let subject = get("sub").ok_or_else(|| Error::Claim("sub".into()))?;
            links.push(link(method, custom.subject, subject, attributes.collect()));
        }
        let kind = self.custom.as_ref().and_then(|custom| custom.actor);
        for (i, actor) in actors.iter().enumerate() {
            let kind = kind.ok_or_else(|| Error::Claim("act".into()))?;
            let method = match i + 1 == actors.len() {
                true => method,
                false => Method::PriorActor,
            };
            let iss = actor.get("iss").and_then(text);
            let attributes = iss.map(|iss| ("iss".to_string(), iss)).into_iter();
            links.push(link(
                method,
                kind,
                act::subject(actor)?.into(),
                attributes.collect(),
            ));
        }
        Ok(PrincipalChain::new(links)?)
    }
}

/// A claim by its name, or by a JSON pointer (RFC 6901) that starts with `/`.
///
/// An `email` counts only when the issuer says it checked it (OpenID Connect
/// Core 1.0, section 5.1): at many issuers people can type in any address.
fn claim<'a>(claims: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    let (first, rest) = match name.strip_prefix('/') {
        None => (name.to_string(), String::new()),
        Some(path) => {
            let (first, rest) = path
                .split_once('/')
                .map_or((path, None), |(f, r)| (f, Some(r)));
            let first = first.replace("~1", "/").replace("~0", "~");
            (first, rest.map_or(String::new(), |rest| format!("/{rest}")))
        }
    };
    let verified = || text(claims.get("email_verified")?);
    if first == "email" && verified().as_deref() != Some("true") {
        return None;
    }
    claims.get(&first)?.pointer(&rest)
}

/// A claim's value as text. Nothing, an empty text and a list are no value.
fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(yes) => Some(yes.to_string()),
        _ => None,
    }
}

/// Whether a value is the allowed one, or below it when that ends in `/*`.
fn is_within(value: &str, allowed: &str) -> bool {
    match allowed.strip_suffix('*') {
        Some(above) => value
            .strip_prefix(above)
            .is_some_and(|rest| !rest.is_empty()),
        None => value == allowed,
    }
}

/// OpenID Connect Discovery 1.0, section 3: an issuer is a URL "using the https
/// scheme with no query or fragment components".
fn check_url(iss: &str) -> Result<(), String> {
    let url = url::Url::parse(iss).map_err(|_| "`issuer` is not a URL")?;
    let plain = url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none();
    if url.scheme() != "https" || !plain {
        return Err("`issuer` is not an https URL without a user, a query or a fragment".into());
    }
    Ok(())
}

/// SPIFFE ID, section 2.1.
fn check_trust_domain(iss: &str) -> Result<(), String> {
    let name = iss.strip_prefix("spiffe://").unwrap_or_default();
    let allowed = |c: u8| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_');
    if name.is_empty() || name.len() > 255 || !name.bytes().all(allowed) {
        return Err("`issuer` is not spiffe:// and the name of a trust domain".into());
    }
    Ok(())
}

/// SPIFFE ID, sections 2.2 and 2.3: whether this is the name of a workload in
/// the trust domain. A name without a path is the domain's own.
fn is_spiffe_id(sub: &str, trust_domain: &str) -> bool {
    let allowed = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_');
    let segment = |s: &str| !s.is_empty() && s != "." && s != ".." && s.bytes().all(allowed);
    let path = sub.strip_prefix(trust_domain);
    let path = path.and_then(|path| path.strip_prefix('/'));
    sub.len() <= 2048 && path.is_some_and(|path| path.split('/').all(segment))
}
