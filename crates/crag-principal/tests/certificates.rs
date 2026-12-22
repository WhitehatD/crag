//! Signing in with a SPIFFE certificate, against a trust domain made here.

mod common;

use common::{at, Key, Memory, Web, NOW, SERVER};
use crag_crypto::encoding::base64;
use crag_crypto::{p256, p384};
use crag_principal::server::{Error, Organisation, Verified, Verifier};
use crag_principal::{evidence_digest, CertificateLogin, KeyStore, Kind, Method, PublicKey, Vouch};
use rcgen::{
    BasicConstraints, CertificateParams, CustomExtension, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, PublicKeyData, SanType, SignatureAlgorithm, SigningKey,
    PKCS_ECDSA_P256_SHA256, PKCS_ECDSA_P384_SHA384, PKCS_ED25519, PKCS_RSA_SHA256,
};
use serde_json::{json, Value};

const DOMAIN: &str = "spiffe://prod.example";
const BUNDLE: &str = "https://spire.example/bundle";
const ID: &str = "spiffe://prod.example/agents/builder";

/// A public key as rcgen puts it into a certificate.
struct Public(Vec<u8>, &'static SignatureAlgorithm);

impl PublicKeyData for Public {
    fn der_bytes(&self) -> &[u8] {
        &self.0
    }

    fn algorithm(&self) -> &'static SignatureAlgorithm {
        self.1
    }
}

fn public(key: &dyn KeyStore) -> Public {
    match key.public_key() {
        PublicKey::Ed25519(key) => Public(key.as_bytes().to_vec(), &PKCS_ED25519),
        PublicKey::P256(key) => Public(key.as_sec1().to_vec(), &PKCS_ECDSA_P256_SHA256),
        PublicKey::P384(key) => Public(key.as_sec1().to_vec(), &PKCS_ECDSA_P384_SHA384),
    }
}

/// The RSA key of the token tests, as an authority's.
struct Rsa(Key, Vec<u8>);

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
struct Signer {
    params: CertificateParams,
    key: Box<dyn SigningKey>,
    der: Vec<u8>,
}

/// `&dyn SigningKey` as rcgen wants it.
struct Of<'a>(&'a dyn SigningKey);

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

fn authority_params(name: &str) -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    valid(&mut params, -86_400, 86_400);
    params
}

/// Good from and until this many seconds from now.
fn valid(params: &mut CertificateParams, from: i64, until: i64) {
    params.not_before = at(NOW + from).into();
    params.not_after = at(NOW + until).into();
}

impl Signer {
    /// An authority that signed its own certificate.
    fn root(params: CertificateParams, key: impl SigningKey + 'static) -> Signer {
        let key: Box<dyn SigningKey> = Box::new(key);
        let der = params.self_signed(&Of(&*key)).unwrap().der().to_vec();
        Signer { params, key, der }
    }

    fn new(algorithm: &'static SignatureAlgorithm) -> Signer {
        let key = KeyPair::generate_for(algorithm).unwrap();
        Signer::root(authority_params("prod authority"), key)
    }

    fn sign(&self, params: &CertificateParams, key: &impl PublicKeyData) -> Vec<u8> {
        let issuer = Issuer::from_params(&self.params, Of(&*self.key));
        params.signed_by(key, &issuer).unwrap().der().to_vec()
    }

    /// An authority below this one.
    fn below(&self, change: impl FnOnce(&mut CertificateParams)) -> Signer {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let mut params = authority_params("prod intermediate");
        change(&mut params);
        let der = self.sign(&params, &key);
        let key = Box::new(key);
        Signer { params, key, der }
    }

    /// A workload's certificate as SPIRE makes it, with a change.
    fn issue(&self, key: &dyn KeyStore, change: impl FnOnce(&mut CertificateParams)) -> Vec<u8> {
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

fn uri(text: &str) -> SanType {
    SanType::URI(text.try_into().unwrap())
}

/// The bundle a trust domain publishes for these authorities.
fn bundle(authorities: &[&Signer]) -> Value {
    let entry = |a: &&Signer| json!({ "kty": "EC", "use": "x509-svid", "x5c": [base64(&a.der)] });
    json!({ "keys": authorities.iter().map(entry).collect::<Vec<_>>() })
}

fn p384_key() -> p384::SigningKey {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
    p384::SigningKey::from_pkcs8(&key.serialize_der()).unwrap()
}

fn trusting(more: &str) -> Organisation {
    let settings = format!(
        "[[issuer]]\npreset = 'spiffe'\nissuer = '{DOMAIN}'\njwks_url = '{BUNDLE}'\n{more}"
    );
    Organisation::from_toml(&settings).unwrap()
}

/// One trust domain, one workload's key, and the server.
struct Setup {
    authority: Signer,
    key: p384::SigningKey,
    web: Web,
    server: Verifier,
}

fn setup() -> Setup {
    let authority = Signer::new(&PKCS_ECDSA_P384_SHA384);
    let web = Web::default();
    web.put(BUNDLE, bundle(&[&authority]));
    Setup {
        authority,
        key: p384_key(),
        server: Verifier::new(SERVER, web.clone()),
        web,
    }
}

impl Setup {
    fn verify(&self, chain: &[Vec<u8>]) -> Result<Verified, Error> {
        self.verify_for(&trusting("require = {}"), chain)
    }

    fn verify_for(&self, who: &Organisation, chain: &[Vec<u8>]) -> Result<Verified, Error> {
        let challenge = self.server.challenge(at(NOW)).unwrap();
        let login = CertificateLogin::new(SERVER, &challenge, chain, &self.key).unwrap();
        self.server.verify_certificate(who, &login, at(NOW))
    }

    /// Signs in with a certificate that is not quite SPIRE's.
    fn verify_changed(
        &self,
        change: impl FnOnce(&mut CertificateParams),
    ) -> Result<Verified, Error> {
        self.verify(&[self.authority.issue(&self.key, change)])
    }
}

fn refused(result: Result<Verified, Error>) -> String {
    match result {
        Err(Error::Certificate(why)) => why,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_workload_signs_in_whatever_the_algorithms_of_its_authority_and_key() {
    let rsa = Key::rs256("");
    let der = rsa.rsa_public_key();
    let authorities = [
        Signer::new(&PKCS_ECDSA_P384_SHA384),
        Signer::new(&PKCS_ECDSA_P256_SHA256),
        Signer::new(&PKCS_ED25519),
        Signer::root(authority_params("rsa"), Rsa(rsa, der)),
    ];
    let keys: [Box<dyn KeyStore>; 3] = [
        Box::new(p384_key()),
        Box::new(p256::SigningKey::generate().unwrap()),
        Box::new(Memory::new()),
    ];
    let web = Web::default();
    web.put(BUNDLE, bundle(&authorities.each_ref()));
    let server = Verifier::new(SERVER, web);
    for authority in &authorities {
        for key in &keys {
            let certificate = authority.issue(&**key, |_| {});
            let challenge = server.challenge(at(NOW)).unwrap();
            let login = CertificateLogin::new(SERVER, &challenge, &[certificate], &**key).unwrap();
            // As it goes over the wire.
            let json = serde_json::to_string(&login).unwrap();
            let login: CertificateLogin = serde_json::from_str(&json).unwrap();
            let organisation = trusting("require = { sub = 'spiffe://prod.example/agents/*' }");
            let verified = server
                .verify_certificate(&organisation, &login, at(NOW))
                .unwrap();
            assert_eq!(verified.expires_at, at(NOW + 3600));
            let [link] = verified.chain.links() else {
                panic!("{:?}", verified.chain)
            };
            assert_eq!((link.kind, link.subject.as_str()), (Kind::Workload, ID));
            let Vouch::Issuer { iss, method, .. } = &link.vouch else {
                panic!("{link:?}")
            };
            assert_eq!((iss.as_str(), *method), (DOMAIN, Method::X509Svid));
        }
    }
}

/// An auditor who has the login can find it from the chain.
#[test]
fn the_evidence_is_the_message_that_was_signed() {
    let s = setup();
    let certificate = s.authority.issue(&s.key, |_| {});
    let challenge = s.server.challenge(at(NOW)).unwrap();
    let chain = [certificate.clone()];
    let login = CertificateLogin::new(SERVER, &challenge, &chain, &s.key).unwrap();
    let verified = s
        .server
        .verify_certificate(&trusting("require = {}"), &login, at(NOW))
        .unwrap();
    let mut message = b"crag\0\x23crag-principal/certificate-login/v1".to_vec();
    for part in [SERVER.as_bytes(), challenge.as_bytes(), &certificate] {
        message.extend((part.len() as u64).to_be_bytes());
        message.extend(part);
    }
    let Vouch::Issuer {
        evidence_digest: digest,
        ..
    } = &verified.chain.links()[0].vouch
    else {
        panic!()
    };
    assert_eq!(*digest, evidence_digest(&message));
}

#[test]
fn intermediates_lead_to_the_authority_if_they_may_sign() {
    let s = setup();
    let issue = |signer: &Signer| signer.issue(&s.key, |_| {});
    let one = s.authority.below(|_| {});
    let two = one.below(|p| p.distinguished_name.push(DnType::CommonName, "second"));
    assert!(s.verify(&[issue(&one), one.der.clone()]).is_ok());
    let path = [issue(&two), two.der.clone(), one.der.clone()];
    assert!(s.verify(&path).is_ok());
    assert_eq!(s.verify(&path[..2]), Err(Error::UnknownKey));
    assert_eq!(s.verify(&path[..1]), Err(Error::UnknownKey));

    // A workload that signs for another one.
    let workload = s.authority.below(|p| p.is_ca = IsCa::ExplicitNoCa);
    let why = refused(s.verify(&[issue(&workload), workload.der.clone()]));
    assert_eq!(why, "EndEntityUsedAsCa");
    // A CA whose key is not for certificates: webpki alone would take it.
    let no_sign = s
        .authority
        .below(|p| p.key_usages = vec![KeyUsagePurpose::CrlSign]);
    let why = refused(s.verify(&[issue(&no_sign), no_sign.der.clone()]));
    assert_eq!(why, "EndEntityUsedAsCa");
    // RFC 5280 asks for that only when it limits its usage at all.
    let no_limit = s.authority.below(|p| p.key_usages = vec![]);
    assert!(s.verify(&[issue(&no_limit), no_limit.der.clone()]).is_ok());

    let last = s
        .authority
        .below(|p| p.is_ca = IsCa::Ca(BasicConstraints::Constrained(0)));
    let under = last.below(|p| p.distinguished_name.push(DnType::CommonName, "under"));
    let why = refused(s.verify(&[issue(&under), under.der.clone(), last.der.clone()]));
    assert_eq!(why, "PathLenConstraintViolated");

    let expired = s.authority.below(|p| valid(p, -200, -100));
    let path = [issue(&expired), expired.der.clone()];
    assert_eq!(s.verify(&path), Err(Error::Expired));
}

/// X.509-SVID, sections 2, 4 and 5.2.
#[test]
fn a_certificate_that_is_not_a_workloads_is_refused() {
    let s = setup();
    use KeyUsagePurpose::{CrlSign, DigitalSignature, KeyCertSign, KeyEncipherment};
    for usages in [
        vec![DigitalSignature, KeyCertSign],
        vec![DigitalSignature, CrlSign],
    ] {
        let why = refused(s.verify_changed(|p| p.key_usages = usages));
        assert_eq!(why, "it is an authority's and not a workload's");
    }
    for usages in [vec![], vec![KeyEncipherment]] {
        let why = refused(s.verify_changed(|p| p.key_usages = usages));
        assert_eq!(why, "its key is not for signatures");
    }
    assert!(s
        .verify_changed(|p| p.key_usages = vec![DigitalSignature])
        .is_ok());
    let ca = |p: &mut CertificateParams| p.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    let why = refused(s.verify_changed(ca));
    assert_eq!(why, "it is an authority's and not a workload's");
    // Leaving the extension out says the same as `cA` false.
    assert!(s.verify_changed(|p| p.is_ca = IsCa::NoCa).is_ok());

    let names = |names: Vec<SanType>| s.verify_changed(|p| p.subject_alt_names = names);
    let dns = SanType::DnsName("builder.example".try_into().unwrap());
    for wrong in [
        vec![],
        vec![dns.clone()],
        vec![uri(ID), uri("spiffe://prod.example/agents/other")],
        vec![uri(ID), uri(ID)],
        vec![uri(ID), uri("https://builder.example")],
    ] {
        assert_eq!(refused(names(wrong)), "it does not have exactly one URI");
    }
    assert!(names(vec![dns, uri(ID)]).is_ok());
    for elsewhere in [
        "spiffe://prod.example",
        "spiffe://prod.example/",
        "spiffe://prod.example/a/",
        "spiffe://prod.example//a",
        "spiffe://prod.example/a/../b",
        "spiffe://prod.example/a%2fb",
        "spiffe://prod.example/a?b",
        "spiffe://staging.example/agents/builder",
        "spiffe://prod.example.evil/agents/builder",
        "spiffe://prod.example:443/agents/builder",
        "SPIFFE://prod.example/agents/builder",
        "https://prod.example/agents/builder",
    ] {
        let result = names(vec![uri(elsewhere)]);
        assert_eq!(result, Err(Error::Issuer), "{elsewhere}");
    }

    let purposes = |list: Vec<_>| s.verify_changed(|p| p.extended_key_usages = list);
    let why = refused(purposes(vec![ExtendedKeyUsagePurpose::ServerAuth]));
    assert!(why.starts_with("RequiredEkuNotFound"), "{why}");
    assert!(purposes(vec![]).is_ok());

    let mut unknown = CustomExtension::from_oid_content(&[1, 3, 6, 1, 4, 1, 1], vec![5, 0]);
    unknown.set_criticality(true);
    let why = refused(s.verify_changed(|p| p.custom_extensions = vec![unknown]));
    assert_eq!(why, "UnsupportedCriticalExtension");
}

#[test]
fn every_certificate_has_to_be_good_now() {
    let s = setup();
    let between = |from, until| s.verify_changed(|p| valid(p, from, until));
    // The last and the first second. There is no leeway.
    let last = between(-10, 0).unwrap();
    assert_eq!(last.expires_at, at(NOW));
    assert_eq!(between(-10, -1), Err(Error::Expired));
    assert!(between(0, 10).is_ok());
    assert_eq!(between(1, 10), Err(Error::NotYetValid));
    // What is granted ends with the certificate, and after an hour at most.
    assert_eq!(between(-10, 60).unwrap().expires_at, at(NOW + 60));
    let month = |p: &mut CertificateParams| valid(p, -10, 30 * 86_400);
    let certificate = [s.authority.issue(&s.key, month)];
    let expires = |settings: &str| s.verify_for(&trusting(settings), &certificate);
    let hour = expires("require = {}").unwrap().expires_at;
    assert_eq!(hour, at(NOW + 3600));
    let day = expires("require = {}\nlongest_lifetime_seconds = 86400");
    assert_eq!(day.unwrap().expires_at, at(NOW + 86_400));

    // An authority that has expired and is still in the bundle.
    let mut params = authority_params("prod authority");
    valid(&mut params, -200, -100);
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let old = Signer::root(params, key);
    s.web.put(BUNDLE, bundle(&[&old]));
    let server = Verifier::new(SERVER, s.web.clone());
    let challenge = server.challenge(at(NOW)).unwrap();
    let chain = [old.issue(&s.key, |_| {})];
    let login = CertificateLogin::new(SERVER, &challenge, &chain, &s.key).unwrap();
    let result = server.verify_certificate(&trusting("require = {}"), &login, at(NOW));
    assert_eq!(result, Err(Error::UnknownKey));
}

#[test]
fn an_authority_that_is_not_in_the_bundle_is_no_authority() {
    let s = setup();
    // The same name and another key.
    let impostor = Signer::new(&PKCS_ECDSA_P384_SHA384);
    let forged = [impostor.issue(&s.key, |_| {})];
    assert_eq!(s.verify(&forged), Err(Error::Signature));
    let with_root = [forged[0].clone(), impostor.der.clone()];
    assert_eq!(s.verify(&with_root), Err(Error::Signature));

    let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
    let stranger = Signer::root(authority_params("stranger"), key);
    let forged = [stranger.issue(&s.key, |_| {}), stranger.der.clone()];
    assert_eq!(s.verify(&forged), Err(Error::UnknownKey));

    // The authority of a trust domain signs for that one alone, even where
    // both are trusted.
    let staging = format!(
        "[[issuer]]\npreset = 'spiffe'\nissuer = 'spiffe://staging.example'\n\
         require = {{}}\njwks = '{}'\n\
         [[issuer]]\npreset = 'spiffe'\nissuer = '{DOMAIN}'\nrequire = {{}}\njwks_url = '{BUNDLE}'",
        bundle(&[&stranger])
    );
    let both = Organisation::from_toml(&staging).unwrap();
    assert_eq!(s.verify_for(&both, &forged), Err(Error::UnknownKey));
    let own = |p: &mut CertificateParams| {
        p.subject_alt_names = vec![uri("spiffe://staging.example/builder")];
    };
    assert!(s.verify_for(&both, &[stranger.issue(&s.key, own)]).is_ok());
}

/// X.509-SVID, section 6.2: `use` says what an entry is for.
#[test]
fn a_certificate_that_the_bundle_has_for_something_else_is_no_authority() {
    let s = setup();
    let certificate = [s.authority.issue(&s.key, |_| {})];
    for usage in [json!("jwt-svid"), json!("X509-SVID"), json!(null)] {
        let mut other = bundle(&[&s.authority]);
        other["keys"][0]["use"] = usage;
        s.web.put(BUNDLE, other);
        let server = Verifier::new(SERVER, s.web.clone());
        let challenge = server.challenge(at(NOW)).unwrap();
        let login = CertificateLogin::new(SERVER, &challenge, &certificate, &s.key).unwrap();
        let result = server.verify_certificate(&trusting("require = {}"), &login, at(NOW));
        assert_eq!(result, Err(Error::UnknownKey));
    }
}

#[test]
fn an_authority_that_is_new_in_the_bundle_is_found_and_one_that_left_is_not() {
    let s = setup();
    let certificate = [s.authority.issue(&s.key, |_| {})];
    assert!(s.verify(&certificate).is_ok());
    assert_eq!(s.web.asked(), 1);

    let next = Signer::root(
        authority_params("next"),
        KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap(),
    );
    s.web.put(BUNDLE, bundle(&[&next]));
    let later = |seconds: i64, certificate: &[Vec<u8>]| {
        let now = at(NOW + seconds);
        let challenge = s.server.challenge(now).unwrap();
        let login = CertificateLogin::new(SERVER, &challenge, certificate, &s.key).unwrap();
        let who = trusting("require = {}");
        s.server.verify_certificate(&who, &login, now).map(|_| ())
    };
    let new = [next.issue(&s.key, |_| {})];
    assert_eq!(later(29, &new), Err(Error::UnknownKey), "asked just now");
    assert_eq!(later(30, &new), Ok(()));
    assert_eq!(s.web.asked(), 2);
    assert_eq!(later(60, &certificate), Err(Error::UnknownKey));

    // An empty bundle takes everything back.
    s.web.put(BUNDLE, json!({ "keys": [] }));
    assert_eq!(later(361, &new), Err(Error::UnknownKey));
    // And one that cannot be had is the server's trouble.
    s.web.take_down();
    assert!(matches!(later(3962, &new), Err(Error::Keys(_))));
}

#[test]
fn having_the_certificate_is_not_enough() {
    let s = setup();
    let certificate = [s.authority.issue(&s.key, |_| {})];
    let who = trusting("require = {}");
    let challenge = s.server.challenge(at(NOW)).unwrap();
    let check = |login: &CertificateLogin| {
        s.server
            .verify_certificate(&who, login, at(NOW))
            .map(|_| ())
    };
    let sign = |server: &str, challenge: &str, key: &dyn KeyStore| {
        CertificateLogin::new(server, challenge, &certificate, key).unwrap()
    };

    assert_eq!(
        check(&sign(SERVER, &challenge, &p384_key())),
        Err(Error::Signature)
    );
    // A server in the middle passes on what was signed for itself.
    let relayed = sign("https://evil.example", &challenge, &s.key);
    assert_eq!(check(&relayed), Err(Error::Signature));
    // A challenge this server never gave, though it was signed.
    let elsewhere = Verifier::new(SERVER, Web::default())
        .challenge(at(NOW))
        .unwrap();
    let foreign = sign(SERVER, &elsewhere, &s.key);
    assert_eq!(check(&foreign), Err(Error::Challenge));

    // Another challenge, or another certificate for the same key, put in.
    let good = serde_json::to_value(sign(SERVER, &challenge, &s.key)).unwrap();
    let with = |name: &str, value: Value| {
        let mut login = good.clone();
        login[name] = value;
        check(&serde_json::from_value(login).unwrap())
    };
    let next = s.server.challenge(at(NOW)).unwrap();
    assert_eq!(with("challenge", next.into()), Err(Error::Signature));
    let same_key = s.authority.issue(&s.key, |p| {
        p.subject_alt_names = vec![uri("spiffe://prod.example/admin")];
    });
    let swapped = json!([base64(&same_key)]);
    assert_eq!(with("certificates", swapped), Err(Error::Signature));

    // None of that used the challenge up.
    let login: CertificateLogin = serde_json::from_value(good).unwrap();
    assert_eq!(check(&login), Ok(()));
    assert_eq!(check(&login), Err(Error::Replayed));
}

#[test]
fn the_settings_decide_who_and_which_algorithms() {
    let s = setup();
    let certificate = [s.authority.issue(&s.key, |_| {})];
    let with = |settings: &str| {
        s.verify_for(&trusting(settings), &certificate)
            .map(|v| v.chain.links().len())
    };
    assert_eq!(with(&format!("require = {{ sub = '{ID}' }}")), Ok(1));
    let others = "require = { sub = 'spiffe://prod.example/admins/*' }";
    assert_eq!(with(others), Err(Error::Claim("sub".into())));
    // A certificate has no claims but its name.
    let claim = "require = { sub = 'spiffe://prod.example/agents/*', team = 'a' }";
    assert_eq!(with(claim), Err(Error::Claim("team".into())));

    assert_eq!(with("require = {}\nalgorithms = ['ES384']"), Ok(1));
    let narrow = "require = {}\nalgorithms = ['ES256']";
    assert_eq!(with(narrow), Err(Error::Algorithm));
    // A key that is allowed, from an authority whose algorithm is not, and the
    // other way round.
    let p256 = p256::SigningKey::generate().unwrap();
    let other = Signer::new(&PKCS_ECDSA_P256_SHA256);
    s.web.put(BUNDLE, bundle(&[&s.authority, &other]));
    let server = Verifier::new(SERVER, s.web.clone());
    for (authority, key, allowed) in [
        (&s.authority, &p256 as &dyn KeyStore, false),
        (&other, &s.key, false),
        (&other, &p256, true),
    ] {
        let challenge = server.challenge(at(NOW)).unwrap();
        let chain = [authority.issue(key, |_| {})];
        let login = CertificateLogin::new(SERVER, &challenge, &chain, key).unwrap();
        let result = server.verify_certificate(&trusting(narrow), &login, at(NOW));
        match allowed {
            true => assert!(result.is_ok(), "{result:?}"),
            false => assert_eq!(result, Err(Error::Algorithm)),
        }
    }

    let nobody = Organisation::from_toml("").unwrap();
    assert_eq!(s.verify_for(&nobody, &certificate), Err(Error::Issuer));

    // An issuer of tokens is not a trust domain, whatever its name.
    let custom = "[[issuer]]\npreset = 'custom'\nissuer = 'https://prod.example'\n\
                  kind = 'workload'\nrequire = {}";
    let custom = Organisation::from_toml(custom).unwrap();
    assert_eq!(s.verify_for(&custom, &certificate), Err(Error::Issuer));
    let https = [s.authority.issue(&s.key, |p| {
        p.subject_alt_names = vec![uri("https://prod.example/agents/builder")];
    })];
    assert_eq!(s.verify_for(&custom, &https), Err(Error::Issuer));
}

#[test]
fn a_login_that_holds_no_certificate_is_refused() {
    let s = setup();
    assert!(CertificateLogin::new(SERVER, "", &[], &s.key).is_err());
    let certificate = s.authority.issue(&s.key, |_| {});
    assert_eq!(
        refused(s.verify(&[b"not one".to_vec()])),
        "it cannot be read"
    );
    let longer = [certificate.as_slice(), &[0]].concat();
    assert!(refused(s.verify(&[longer])).contains("TrailingData"));
    // Beside it, one that is not a certificate is of no use and no harm.
    let beside = [certificate.clone(), b"not one".to_vec()];
    assert!(s.verify(&beside).is_ok());
    let many = vec![certificate; 60];
    assert_eq!(
        refused(s.verify(&many)),
        "there are more than 16 KiB of them"
    );
    let check = |certificates: Value| {
        let challenge = s.server.challenge(at(NOW)).unwrap();
        let login =
            json!({ "challenge": challenge, "certificates": certificates, "signature": "" });
        let login = serde_json::from_value(login).unwrap();
        refused(
            s.server
                .verify_certificate(&trusting("require = {}"), &login, at(NOW)),
        )
    };
    assert_eq!(check(json!([])), "there is none");
    assert_eq!(check(json!(["MII-"])), "it is not base64");
    assert_eq!(s.web.asked(), 1);
}

/// webpki does not know constraints on URIs, and refuses what it does not
/// know. The specification allows that (X.509-SVID, section 4.2).
#[test]
fn an_authority_limited_to_some_uris_is_refused() {
    let s = setup();
    let host = b"prod.example";
    // NameConstraints { permittedSubtrees [0] { { [6] "prod.example" } } }
    let length = host.len() as u8;
    let head = [
        0x30,
        length + 6,
        0xa0,
        length + 4,
        0x30,
        length + 2,
        0x86,
        length,
    ];
    let limits = [&head[..], host].concat();
    let limited = s.authority.below(|p| {
        let mut limits = CustomExtension::from_oid_content(&[2, 5, 29, 30], limits);
        limits.set_criticality(true);
        p.custom_extensions = vec![limits];
    });
    let path = [limited.issue(&s.key, |_| {}), limited.der.clone()];
    assert_eq!(refused(s.verify(&path)), "NameConstraintViolation");
}
