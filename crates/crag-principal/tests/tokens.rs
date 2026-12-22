//! What a token has to be, whichever platform it is from.

mod common;

use common::{at, jwks, Key, Web, NOW, SERVER};
use crag_crypto::encoding::{base64url, unbase64url};
use crag_crypto::{hmac_sha256, Message};
use crag_principal::server::{Core, Error, Fetch, Organisation, Policies, Verified, Verifier};
use crag_principal::{evidence_digest, Action, Kind, Method, Vouch};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const ISSUER: &str = "https://login.example/acme";

fn acme(more: &str) -> Organisation {
    let settings = format!(
        "[[issuer]]\npreset = 'custom'\nissuer = '{ISSUER}'\nkind = 'workload'\nrequire = {{}}\n{more}"
    );
    Organisation::from_toml(&settings).unwrap()
}

fn claims() -> Value {
    json!({
        "iss": ISSUER,
        "sub": "builder",
        "aud": SERVER,
        "iat": NOW,
        "nbf": NOW,
        "exp": NOW + 600,
    })
}

fn claims_with(name: &str, value: Value) -> Value {
    let mut claims = claims();
    claims[name] = value;
    claims
}

/// One issuer with one key, and the server that checks its tokens.
struct Setup {
    key: Key,
    web: Web,
    server: Verifier,
}

fn setup() -> Setup {
    let key = Key::es256("one");
    let web = Web::of(ISSUER, &[&key]);
    let server = Verifier::new(SERVER, web.clone());
    Setup { key, web, server }
}

impl Setup {
    fn verify(&self, token: &str) -> Result<Verified, Error> {
        self.server.verify(&acme(""), token, at(NOW))
    }

    fn verify_claims(&self, claims: &Value) -> Result<Verified, Error> {
        self.verify(&self.key.token(claims))
    }
}

#[test]
fn a_good_token_gives_a_vouched_chain_whatever_its_algorithm() {
    for key in [
        Key::rs256("k"),
        Key::es256("k"),
        Key::es384("k"),
        Key::eddsa("k"),
    ] {
        let server = Verifier::new(SERVER, Web::of(ISSUER, &[&key]));
        let token = key.token(&claims());
        let verified = server.verify(&acme(""), &token, at(NOW)).unwrap();
        assert_eq!(verified.expires_at, at(NOW + 600));
        let [link] = verified.chain.links() else {
            panic!("{:?}", verified.chain)
        };
        assert_eq!(
            (link.kind, link.subject.as_str()),
            (Kind::Workload, "builder")
        );
        let (signed, _) = token.rsplit_once('.').unwrap();
        let vouch = Vouch::Issuer {
            iss: ISSUER.into(),
            method: Method::Oidc,
            evidence_digest: evidence_digest(signed.as_bytes()),
        };
        assert_eq!(link.vouch, vouch);
    }
}

#[test]
fn times_are_kept_to_with_a_minute_of_leeway() {
    let s = setup();
    let old = |exp: i64| {
        let mut claims = claims_with("exp", exp.into());
        claims["iat"] = (NOW - 1000).into();
        s.verify_claims(&claims)
    };
    assert_eq!(old(NOW - 60), Err(Error::Expired));
    assert!(old(NOW - 59).is_ok());
    for name in ["iat", "nbf"] {
        let from_later = |by: i64| s.verify_claims(&claims_with(name, (NOW + by).into()));
        assert_eq!(from_later(61), Err(Error::NotYetValid), "{name}");
        assert!(from_later(60).is_ok(), "{name}");
    }
    // RFC 7519, section 2: "non-integer values can be represented".
    assert!(s
        .verify_claims(&claims_with("exp", json!(NOW as f64 + 9.5)))
        .is_ok());
    assert_eq!(
        s.verify_claims(&claims_with("exp", json!(1e300))),
        Err(Error::Lifetime(3600))
    );
    for bad in [json!("1800000600"), json!(null)] {
        let result = s.verify_claims(&claims_with("exp", bad));
        assert!(matches!(result, Err(Error::Malformed(_))));
    }
    let mut endless = claims();
    endless.as_object_mut().unwrap().remove("exp");
    assert!(matches!(
        s.verify_claims(&endless),
        Err(Error::Malformed(_))
    ));
}

#[test]
fn a_token_that_is_good_for_too_long_is_refused() {
    let s = setup();
    assert!(s
        .verify_claims(&claims_with("exp", (NOW + 3600).into()))
        .is_ok());
    let day = s.key.token(&claims_with("exp", (NOW + 86_400).into()));
    assert_eq!(s.verify(&day), Err(Error::Lifetime(3600)));
    let patient = acme("longest_lifetime_seconds = 86400");
    assert!(s.server.verify(&patient, &day, at(NOW)).is_ok());

    // It does not help to leave out when it was issued.
    let mut claims = claims_with("exp", (NOW + 86_400).into());
    claims.as_object_mut().unwrap().remove("iat");
    assert_eq!(s.verify_claims(&claims), Err(Error::Lifetime(3600)));
}

#[test]
fn a_token_for_someone_else_is_refused() {
    let s = setup();
    let wrong = Err(Error::Audience(SERVER.into()));
    for aud in [
        json!("https://other.example"),
        json!(""),
        json!([]),
        json!([SERVER, "https://other.example"]),
        json!(format!("{SERVER}/")),
        json!({ "aud": SERVER }),
        json!(null),
    ] {
        assert_eq!(
            s.verify_claims(&claims_with("aud", aud.clone())),
            wrong,
            "{aud}"
        );
    }
    let mut without = claims();
    without.as_object_mut().unwrap().remove("aud");
    assert_eq!(s.verify_claims(&without), wrong);
    assert!(s
        .verify_claims(&claims_with("aud", json!([SERVER])))
        .is_ok());
}

#[test]
fn an_issuer_the_organisation_does_not_trust_is_refused_and_not_asked() {
    let s = setup();
    for iss in [
        json!("https://evil.example"),
        json!(format!("{ISSUER}/")),
        json!(null),
    ] {
        assert_eq!(
            s.verify_claims(&claims_with("iss", iss)),
            Err(Error::Issuer)
        );
    }
    let nobody = Organisation::from_toml("").unwrap();
    let token = s.key.token(&claims());
    assert_eq!(
        s.server.verify(&nobody, &token, at(NOW)),
        Err(Error::Issuer)
    );
    assert_eq!(s.web.asked(), 0);
}

#[test]
fn a_key_the_issuer_does_not_have_is_refused() {
    let s = setup();
    let unknown = Key::es256("two").token(&claims());
    assert_eq!(s.verify(&unknown), Err(Error::UnknownKey));
    let impostor = Key::es256("one").token(&claims());
    assert_eq!(s.verify(&impostor), Err(Error::Signature));
}

#[test]
fn an_algorithm_is_never_the_tokens_choice() {
    let key = Key::rs256("rsa");
    let web = Web::of(ISSUER, &[&key, &Key::es256("ec")]);
    let server = Verifier::new(SERVER, web.clone());
    let verify = |token: &str| server.verify(&acme(""), token, at(NOW));

    let encode = |value: Value| base64url(value.to_string().as_bytes());
    for alg in [
        "none", "None", "NONE", "nOnE", "", "rs256", "RS384", "PS256",
    ] {
        let header = json!({ "alg": alg, "kid": "rsa" });
        let unsigned = format!("{}.{}.", encode(header.clone()), encode(claims()));
        assert_eq!(verify(&unsigned), Err(Error::Algorithm), "{alg}");
        let signed = key.token_with(&header, &claims());
        assert_eq!(verify(&signed), Err(Error::Algorithm), "{alg}");
    }
    let nothing = key.token_with(&json!({ "kid": "rsa" }), &claims());
    assert_eq!(verify(&nothing), Err(Error::Algorithm));

    // The public key as if it were the secret of an HMAC.
    let n = key.jwk()["n"].as_str().unwrap().to_string();
    for secret in [n.clone().into_bytes(), unbase64url(&n).unwrap()] {
        let header = json!({ "alg": "HS256", "kid": "rsa" });
        let signed = format!("{}.{}", encode(header), encode(claims()));
        let mac = hmac_sha256(&secret, Message::external(signed.as_bytes()));
        let forged = format!("{signed}.{}", base64url(&mac));
        assert_eq!(verify(&forged), Err(Error::Algorithm));
    }
    assert_eq!(web.asked(), 0);

    // A key of one type under the algorithm of another.
    let crossed = key.token_with(&json!({ "alg": "ES256", "kid": "rsa" }), &claims());
    assert_eq!(verify(&crossed), Err(Error::UnknownKey));
    let crossed = key.token_with(&json!({ "alg": "RS256", "kid": "ec" }), &claims());
    assert_eq!(verify(&crossed), Err(Error::UnknownKey));

    let narrow = acme("algorithms = ['ES256']");
    let refused = server.verify(&narrow, &key.token(&claims()), at(NOW));
    assert_eq!(refused, Err(Error::Algorithm));
}

#[test]
fn a_key_that_comes_with_the_token_is_not_used() {
    let s = setup();
    let own = Key::es256("one");
    let header = json!({
        "alg": "ES256",
        "kid": "one",
        "jwk": own.jwk(),
        "jku": "https://evil.example/jwks",
        "x5u": "https://evil.example/cert",
    });
    assert_eq!(
        s.verify(&own.token_with(&header, &claims())),
        Err(Error::Signature)
    );
    assert_eq!(s.web.asked(), 2, "the issuer's metadata and its keys");
}

#[test]
fn a_token_that_is_not_in_the_one_form_is_refused() {
    let s = setup();
    let good = s.key.token(&claims());
    let parts: Vec<&str> = good.split('.').collect();
    let (header, payload, signature) = (parts[0], parts[1], parts[2]);
    let list = base64url(b"[1]");
    for bad in [
        String::new(),
        "...".into(),
        format!("{header}.{payload}"),
        format!("{good}."),
        format!("{good}.{signature}"),
        format!("{good}="),
        format!(" {good}"),
        format!("{good}\n"),
        format!("{header}.{list}.{signature}"),
        format!("{list}.{payload}.{signature}"),
        // JSON serialisation (RFC 7515, section 7.2).
        json!({ "protected": header, "payload": payload, "signature": signature }).to_string(),
    ] {
        assert!(matches!(s.verify(&bad), Err(Error::Malformed(_))), "{bad}");
    }
    for (name, value) in [
        ("crit", json!(["exp"])),
        ("crit", json!([])),
        ("kid", json!(1)),
        ("typ", json!("at+jwt")),
        ("typ", json!("logout+jwt")),
        ("typ", json!(null)),
    ] {
        let mut header = json!({ "alg": "ES256", "kid": "one" });
        header[name] = value;
        let token = s.key.token_with(&header, &claims());
        assert!(
            matches!(s.verify(&token), Err(Error::Malformed(_))),
            "{header}"
        );
    }
    assert_eq!(s.web.asked(), 0);
    for typ in ["JWT", "jwt", "JOSE"] {
        let header = json!({ "alg": "ES256", "kid": "one", "typ": typ });
        assert!(s.verify(&s.key.token_with(&header, &claims())).is_ok());
    }
}

#[test]
fn a_token_longer_than_16_kib_is_refused_unread() {
    let s = setup();
    let padded = |length: usize| s.key.token(&claims_with("pad", "x".repeat(length).into()));
    let long = padded(13_000);
    assert!(long.len() > 16 << 10);
    assert!(matches!(s.verify(&long), Err(Error::Malformed(_))));
    let short = padded(11_000);
    assert!(short.len() < 16 << 10);
    assert!(s.verify(&short).is_ok());
}

/// The last character of a part of base64 can hold bits that mean nothing.
/// They must be zero, or one token would have several spellings.
#[test]
fn any_change_to_a_token_makes_it_invalid() {
    for key in [
        Key::rs256("k"),
        Key::es256("k"),
        Key::es384("k"),
        Key::eddsa("k"),
    ] {
        let server = Verifier::new(SERVER, Web::of(ISSUER, &[&key]));
        let organisation = acme("single_use = false");
        let good = key.token(&claims());
        assert!(server.verify(&organisation, &good, at(NOW)).is_ok());
        for i in 0..good.len() {
            let mut bad = good.clone().into_bytes();
            bad[i] = if bad[i] == b'A' { b'B' } else { b'A' };
            let bad = String::from_utf8(bad).unwrap();
            assert!(server.verify(&organisation, &bad, at(NOW)).is_err(), "{i}");
        }
    }
}

#[test]
fn a_token_is_taken_once() {
    let s = setup();
    let token = s.key.token(&claims_with("jti", "a".into()));
    assert!(s.verify(&token).is_ok());
    assert_eq!(s.verify(&token), Err(Error::Replayed));
    // Until the very last second in which it would have been good.
    let late = s.server.verify(&acme(""), &token, at(NOW + 659));
    assert_eq!(late, Err(Error::Replayed));
    let over = s.server.verify(&acme(""), &token, at(NOW + 660));
    assert_eq!(over, Err(Error::Expired));

    let mut same_id = claims_with("jti", "a".into());
    same_id["sub"] = "other".into();
    assert_eq!(s.verify_claims(&same_id), Err(Error::Replayed));
    assert!(s.verify_claims(&claims_with("jti", "b".into())).is_ok());
}

#[test]
fn a_token_without_an_id_is_taken_once_too() {
    let s = setup();
    let token = s.key.token(&claims());
    assert!(s.verify(&token).is_ok());
    assert_eq!(s.verify(&token), Err(Error::Replayed));

    // For a signature (r, s), (r, n - s) is valid too.
    const N: &str = "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551";
    let n = crag_crypto::encoding::unhex(N).unwrap();
    let (signed, signature) = token.rsplit_once('.').unwrap();
    let mut second = unbase64url(signature).unwrap();
    let mut borrow = 0;
    for i in (0..32).rev() {
        let digit = i32::from(n[i]) - i32::from(second[32 + i]) - borrow;
        borrow = i32::from(digit < 0);
        second[32 + i] = digit.rem_euclid(256) as u8;
    }
    let second = format!("{signed}.{}", base64url(&second));
    assert_ne!(second, token);
    assert_eq!(s.verify(&second), Err(Error::Replayed));
}

#[test]
fn a_platform_that_repeats_its_tokens_may_do_so() {
    let s = setup();
    let token = s.key.token(&claims_with("jti", "a".into()));
    let relaxed = acme("single_use = false");
    for _ in 0..3 {
        assert!(s.server.verify(&relaxed, &token, at(NOW)).is_ok());
    }
}

#[test]
fn a_token_is_used_up_by_success_alone_and_for_every_organisation() {
    let s = setup();
    let token = s.key.token(&claims());
    let other = Organisation::from_toml(&format!(
        "[[issuer]]\npreset = 'custom'\nissuer = '{ISSUER}'\nkind = 'workload'\nrequire = {{ sub = 'deployer' }}"
    ))
    .unwrap();
    let refused = s.server.verify(&other, &token, at(NOW));
    assert_eq!(refused, Err(Error::Claim("sub".into())));
    assert!(s.verify(&token).is_ok());
    assert_eq!(
        s.server.verify(&acme(""), &token, at(NOW)),
        Err(Error::Replayed)
    );
}

#[test]
fn a_token_that_does_not_say_who_acts_for_its_subject_is_refused() {
    let s = setup();
    // RFC 8693, figure 6.
    let act =
        json!({ "sub": "service16", "act": { "sub": "service77", "iss": "https://a.example" } });
    let token = s.key.token(&claims_with("act", act));
    assert_eq!(s.verify(&token), Err(Error::Claim("act".into())));

    let organisation = acme("actor_kind = 'agent'");
    let chain = s
        .server
        .verify(&organisation, &token, at(NOW))
        .unwrap()
        .chain;
    let links: Vec<_> = chain
        .links()
        .iter()
        .map(|l| (l.kind, l.subject.as_str()))
        .collect();
    let expected = [
        (Kind::Workload, "builder"),
        (Kind::Agent, "service77"),
        (Kind::Agent, "service16"),
    ];
    assert_eq!(links, expected);
    assert_eq!(chain.links()[1].attributes["iss"], "https://a.example");
    let methods = chain.links().iter().map(|link| match &link.vouch {
        Vouch::Issuer { method, .. } => *method,
        Vouch::SelfAsserted => panic!("{link:?}"),
    });
    let expected = [Method::Oidc, Method::PriorActor, Method::Oidc];
    assert!(methods.eq(expected));

    let nobody = s
        .key
        .token(&claims_with("act", json!({ "client_id": "x" })));
    assert!(matches!(
        s.server.verify(&organisation, &nobody, at(NOW)),
        Err(Error::Chain(_))
    ));
}

/// RFC 8693, section 4.1: earlier actors "are informational only and are not to
/// be considered in access control decisions".
#[test]
fn an_actor_gets_nothing_for_who_acted_before() {
    let s = setup();
    let organisation = acme("actor_kind = 'agent'");
    let own = r#"
        @id("by-name") permit (principal in Crag::Agent::"deploy-bot",
                               action == Crag::Action::"admin", resource);
        @id("by-link") permit (principal, action == Crag::Action::"admin", resource)
        when { principal has vouched.agent && principal.vouched.agent.subject == "deploy-bot" };
        @id("not-for-interns") forbid (principal in Crag::Agent::"intern", action, resource);
    "#;
    let policies = Policies::from_cedar(own).unwrap();
    let core = Core {
        id: "9f2c41d7".into(),
        name: "acme/notes".into(),
        organisation: "acme".into(),
        personal: false,
    };
    // Whoever acts now is first, as the token has them.
    let may = |actors: &[&str], action| {
        let act = actors.iter().rev().fold(json!(null), |before, sub| {
            let mut act = json!({ "sub": sub });
            if !before.is_null() {
                act["act"] = before;
            }
            act
        });
        let mut claims = claims_with("act", act);
        claims["jti"] = format!("{actors:?} {action}").into();
        let verified = s
            .server
            .verify(&organisation, &s.key.token(&claims), at(NOW));
        let chain = verified.unwrap().chain;
        assert_eq!(
            chain.links().len(),
            1 + actors.len(),
            "all are in the record"
        );
        let decision = policies.evaluate(&chain, action, &core, at(NOW));
        decision.unwrap().allowed
    };
    assert!(may(&["deploy-bot"], Action::Admin));
    assert!(may(&["deploy-bot", "helper"], Action::Admin));
    assert!(!may(&["helper", "deploy-bot"], Action::Admin));
    assert!(!may(&["helper", "helper", "deploy-bot"], Action::Admin));
    assert!(may(&["helper", "deploy-bot"], Action::Read));
    // Nor does it lose anything.
    assert!(!may(&["intern"], Action::Read));
    assert!(may(&["helper", "intern"], Action::Read));
}

#[test]
fn keys_are_fetched_once_and_then_every_five_minutes() {
    let s = setup();
    let organisation = acme("single_use = false\nlongest_lifetime_seconds = 86400");
    let token = s.key.token(&claims_with("exp", (NOW + 86_000).into()));
    let verify = |now: i64| s.server.verify(&organisation, &token, at(now));
    assert_eq!(s.web.asked(), 0);
    for later in [0, 1, 299, 300] {
        assert!(verify(NOW + later).is_ok());
        assert_eq!(s.web.asked(), 2);
    }
    assert!(verify(NOW + 301).is_ok());
    assert_eq!(s.web.asked(), 4);
}

#[test]
fn a_new_key_is_found_and_a_withdrawn_one_forgotten() {
    let s = setup();
    let old = s.key.token(&claims());
    assert!(s.verify(&old).is_ok());

    let two = Key::es256("two");
    s.web.publish(ISSUER, &[&two]);
    let new = two.token(&claims());
    let verify = |token: &str, now: i64| {
        let organisation = acme("single_use = false");
        s.server.verify(&organisation, token, at(now))
    };
    // The keys were fetched a moment ago, so the new one has to wait.
    assert_eq!(verify(&new, NOW + 29), Err(Error::UnknownKey));
    assert_eq!(s.web.asked(), 2);
    assert!(verify(&new, NOW + 30).is_ok());
    assert_eq!(s.web.asked(), 4);
    assert_eq!(verify(&old, NOW + 31), Err(Error::UnknownKey));
}

#[test]
fn tokens_with_made_up_keys_cannot_make_the_server_hammer_an_issuer() {
    let s = setup();
    for i in 0..200 {
        let made_up = Key::eddsa(&format!("made up {i}")).token(&claims());
        assert_eq!(s.verify(&made_up), Err(Error::UnknownKey));
    }
    assert_eq!(s.web.asked(), 2);
    assert!(s.verify_claims(&claims()).is_ok());
}

#[test]
fn an_issuer_out_of_reach_is_trusted_for_an_hour() {
    let s = setup();
    let organisation = acme("single_use = false\nlongest_lifetime_seconds = 86400");
    let token = s.key.token(&claims_with("exp", (NOW + 86_000).into()));
    let verify = |now: i64| s.server.verify(&organisation, &token, at(now));
    assert!(verify(NOW).is_ok());

    s.web.take_down();
    assert!(verify(NOW + 3600).is_ok());
    let Err(Error::Keys(why)) = verify(NOW + 3601) else {
        panic!("its keys are more than an hour old")
    };
    assert!(why.contains("did not answer"), "{why}");
    // A clock that is set back does not make them new.
    assert!(matches!(verify(NOW - 3601), Err(Error::Keys(_))));

    s.web.publish(ISSUER, &[&s.key]);
    assert!(verify(NOW + 3700).is_ok());
}

#[test]
fn an_issuer_with_the_wrong_answers_is_not_used() {
    let metadata = format!("{ISSUER}/.well-known/openid-configuration");
    let keys = format!("{ISSUER}/jwks");
    let key = Key::es256("one");
    let too_many = json!({ "keys": vec![key.jwk(); 101] });
    for (url, page) in [
        (
            &metadata,
            json!({ "issuer": "https://evil.example", "jwks_uri": keys }),
        ),
        (
            &metadata,
            json!({ "issuer": format!("{ISSUER}/"), "jwks_uri": keys }),
        ),
        (
            &metadata,
            json!({ "issuer": ISSUER, "jwks_uri": "http://login.example/acme/jwks" }),
        ),
        (&metadata, json!({ "issuer": ISSUER })),
        (&metadata, json!("hello")),
        (&keys, json!({ "keys": 1 })),
        (&keys, json!([])),
        (&keys, too_many),
    ] {
        let web = Web::of(ISSUER, &[&key]);
        web.put("http://login.example/acme/jwks", jwks(&[&key]));
        web.put(url, page.clone());
        let server = Verifier::new(SERVER, web);
        let result = server.verify(&acme(""), &key.token(&claims()), at(NOW));
        assert!(matches!(result, Err(Error::Keys(_))), "{page}: {result:?}");
    }
}

#[test]
fn keys_that_may_not_sign_tokens_are_passed_over() {
    let key = Key::es256("one");
    let change = |name: &str, value: Value| {
        let mut jwk = key.jwk();
        jwk[name] = value;
        jwk
    };
    for bad in [
        change("use", "enc".into()),
        change("use", "jwt-svid".into()),
        change("key_ops", json!(["encrypt"])),
        change("alg", "ES384".into()),
        change("crv", "P-384".into()),
        change("kty", "OKP".into()),
        change("x", "AAAA".into()),
        change("kid", "other".into()),
        change("kid", 1.into()),
        json!("not a key"),
    ] {
        let web = Web::of(ISSUER, &[]);
        web.put(&format!("{ISSUER}/jwks"), json!({ "keys": [bad] }));
        let server = Verifier::new(SERVER, web.clone());
        let token = key.token(&claims());
        let result = server.verify(&acme(""), &token, at(NOW));
        assert_eq!(result, Err(Error::UnknownKey), "{bad}");
        // It does not spoil the keys beside it.
        web.put(
            &format!("{ISSUER}/jwks"),
            json!({ "keys": [bad, key.jwk()] }),
        );
        let server = Verifier::new(SERVER, web);
        assert!(server.verify(&acme(""), &token, at(NOW)).is_ok(), "{bad}");
    }
}

#[test]
fn a_key_with_a_name_too_long_to_keep_is_passed_over() {
    for (length, expected) in [(256, Ok(())), (257, Err(Error::UnknownKey))] {
        let key = Key::es256(&"k".repeat(length));
        let server = Verifier::new(SERVER, Web::of(ISSUER, &[&key]));
        let result = server.verify(&acme(""), &key.token(&claims()), at(NOW));
        assert_eq!(result.map(|_| ()), expected, "{length}");
    }
}

#[test]
fn a_token_without_a_key_id_is_tried_with_every_key() {
    let (one, two) = (Key::es256("one"), Key::es256("two"));
    let server = Verifier::new(SERVER, Web::of(ISSUER, &[&Key::rs256("rsa"), &one, &two]));
    let header = json!({ "alg": "ES256" });
    let token = two.token_with(&header, &claims());
    assert!(server.verify(&acme(""), &token, at(NOW)).is_ok());
    let other = Key::es256("one").token_with(&header, &claims());
    assert_eq!(
        server.verify(&acme(""), &other, at(NOW)),
        Err(Error::Signature)
    );
}

/// Answers slowly, and panics the first time when it is told to.
struct Slow {
    web: Web,
    calls: Arc<AtomicUsize>,
    panics: bool,
}

impl Fetch for Slow {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        let calls = self.calls.fetch_add(1, Ordering::SeqCst);
        assert!(calls > 0 || !self.panics, "a fault in the fetcher");
        std::thread::sleep(std::time::Duration::from_millis(20));
        self.web.get(url)
    }
}

#[test]
fn many_tokens_at_once_make_one_fetch_and_one_of_a_kind_passes() {
    let key = Key::es256("one");
    let calls = Arc::new(AtomicUsize::new(0));
    let web = Web::of(ISSUER, &[&key]);
    let slow = Slow {
        web,
        calls: calls.clone(),
        panics: false,
    };
    let server = Verifier::new(SERVER, slow);
    let organisation = acme("");
    let same = key.token(&claims());
    let taken = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..16)
            .map(|_| scope.spawn(|| server.verify(&organisation, &same, at(NOW)).is_ok()))
            .collect();
        let results = threads.into_iter().map(|t| t.join().unwrap());
        results.filter(|taken| *taken).count()
    });
    assert_eq!(taken, 1);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn a_fault_in_the_fetcher_does_not_lock_an_issuer_out() {
    let key = Key::es256("one");
    let web = Web::of(ISSUER, &[&key]);
    let slow = Slow {
        web,
        calls: Arc::default(),
        panics: true,
    };
    let server = Verifier::new(SERVER, slow);
    let organisation = acme("");
    let token = key.token(&claims());
    std::thread::scope(|scope| {
        let first = scope.spawn(|| server.verify(&organisation, &token, at(NOW)));
        assert!(first.join().is_err());
    });
    assert!(server.verify(&organisation, &token, at(NOW + 30)).is_ok());
}

#[test]
fn no_error_repeats_the_token() {
    let s = setup();
    let token = s.key.token(&claims_with("sub", "s3cret".into()));
    let signature = token.rsplit('.').next().unwrap();
    let narrow = acme("algorithms = ['RS256']");
    let none = Organisation::from_toml("").unwrap();
    for organisation in [&narrow, &none] {
        let error = s.server.verify(organisation, &token, at(NOW)).unwrap_err();
        let shown = format!("{error} {error:?}");
        assert!(
            !shown.contains("s3cret") && !shown.contains(signature),
            "{shown}"
        );
    }
}

#[test]
fn keys_in_the_settings_are_used_without_the_network() {
    let key = Key::eddsa("one");
    let organisation = acme(&format!("jwks = '{}'", jwks(&[&key])));
    let web = Web::default();
    let server = Verifier::new(SERVER, web.clone());
    assert!(server
        .verify(&organisation, &key.token(&claims()), at(NOW))
        .is_ok());
    let other = Key::eddsa("two").token(&claims());
    assert_eq!(
        server.verify(&organisation, &other, at(NOW)),
        Err(Error::UnknownKey)
    );
    assert_eq!(web.asked(), 0);

    // The same issuer with other keys is another issuer.
    let theirs = acme(&format!("jwks = '{}'", jwks(&[&Key::eddsa("one")])));
    let result = server.verify(&theirs, &key.token(&claims()), at(NOW));
    assert_eq!(result, Err(Error::Signature));
}
