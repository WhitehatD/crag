//! Enrolling a device with a join token, and signing in with its key.

mod common;

use common::store::Store;
use common::{at, Memory, Web, NOW, SERVER};
use crag_crypto::p256;
use crag_principal::server::{
    join_token, Core, Device, Error, JoinGrant, Policies, Scope, Verified, Verifier,
};
use crag_principal::{
    evidence_digest, Action, ChainLink, DeviceLogin, Enrollment, FileKey, KeyError, KeyStore, Kind,
    Method, PublicKey, Vouch,
};
use serde_json::{json, Value};

fn scope() -> Scope {
    Scope {
        organisation: "acme".into(),
        core: "backend".into(),
        role: "writer".into(),
    }
}

/// A server, its store, and a way to hand out join tokens.
struct Setup {
    server: Verifier,
    store: Store,
}

fn setup() -> Setup {
    Setup {
        server: Verifier::new(SERVER, Web::default()),
        store: Store::default(),
    }
}

impl Setup {
    /// A join token that is good for ten minutes.
    fn token(&self, needs_approval: bool) -> String {
        let (text, id) = join_token().unwrap();
        let grant = JoinGrant {
            scope: scope(),
            expires_at: at(NOW + 600),
            needs_approval,
        };
        self.store.add_grant(id, &grant);
        text
    }

    fn enroll(&self, request: &Enrollment) -> Result<Device, Error> {
        self.server.enroll(&self.store, request, at(NOW))
    }

    fn enrolled(&self, key: &dyn KeyStore) -> Device {
        let request = Enrollment::new(SERVER, &self.token(false), "laptop", key).unwrap();
        self.enroll(&request).unwrap()
    }

    fn sign_in(&self, key: &dyn KeyStore) -> Result<Verified, Error> {
        let challenge = self.server.challenge(at(NOW)).unwrap();
        self.verify(&DeviceLogin::new(SERVER, &challenge, key).unwrap())
    }

    fn verify(&self, login: &DeviceLogin) -> Result<Verified, Error> {
        self.server.verify_device(&self.store, login, at(NOW))
    }
}

/// A key as a security chip has one: P-256, and only its public half is known
/// outside.
struct Chip(p256::SigningKey);

impl KeyStore for Chip {
    fn public_key(&self) -> PublicKey {
        PublicKey::P256(self.0.verifying_key())
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, KeyError> {
        let signature = self.0.sign(crag_crypto::Message::external(message));
        Ok(signature.unwrap().to_vec())
    }
}

#[test]
fn a_device_enrolls_once_and_signs_in_from_then_on() {
    let folder =
        std::env::temp_dir().join(format!("crag-principal-devices-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let file = FileKey::open_or_create(&folder.join("device.key")).unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    let chip = Chip(p256::SigningKey::generate().unwrap());

    for key in [&file as &dyn KeyStore, &chip] {
        let s = setup();
        let request = Enrollment::new(SERVER, &s.token(false), "alice-laptop", key).unwrap();
        // As it goes over the wire.
        let json = serde_json::to_string(&request).unwrap();
        let device = s.enroll(&serde_json::from_str(&json).unwrap()).unwrap();
        let expected = Device {
            key: key.public_key(),
            name: "alice-laptop".into(),
            scope: scope(),
            approved: true,
        };
        assert_eq!(device, expected);
        assert_eq!(s.store.count(), (0, 1));

        for _ in 0..2 {
            let verified = s.sign_in(key).unwrap();
            assert_eq!(verified.expires_at, at(NOW + 3600));
            let [organisation, device] = verified.chain.links() else {
                panic!("{:?}", verified.chain)
            };
            assert_eq!(organisation.kind, Kind::Organisation);
            assert_eq!(organisation.subject, "acme");
            assert_eq!(device.kind, Kind::Device);
            assert_eq!(device.subject, key.public_key().to_string());
            let attributes: Vec<_> = device.attributes.iter().collect();
            let expected = [("core", "backend"), ("role", "writer")];
            assert!(attributes
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .eq(expected));
            for link in [organisation, device] {
                let Vouch::Issuer { iss, method, .. } = &link.vouch else {
                    panic!("{link:?}")
                };
                assert_eq!((iss.as_str(), *method), (SERVER, Method::EnrolledKey));
            }
        }
    }
}

#[test]
fn a_join_token_works_once() {
    let s = setup();
    let token = s.token(false);
    let request = |key: &dyn KeyStore| Enrollment::new(SERVER, &token, "a", key).unwrap();
    let first = Memory::new();
    s.enroll(&request(&first)).unwrap();
    assert_eq!(s.enroll(&request(&first)), Err(Error::JoinToken));
    assert_eq!(s.enroll(&request(&Memory::new())), Err(Error::JoinToken));
    assert_eq!(s.store.count(), (0, 1));
    // The device that lost the answer finds that it is enrolled.
    assert!(s.sign_in(&first).is_ok());
}

#[test]
fn of_devices_that_race_for_a_join_token_one_gets_in() {
    let s = setup();
    let token = s.token(false);
    let start = std::sync::Barrier::new(8);
    let enrolled: Vec<bool> = std::thread::scope(|scope| {
        let race = || {
            let request = Enrollment::new(SERVER, &token, "a", &Memory::new()).unwrap();
            start.wait();
            s.enroll(&request).is_ok()
        };
        let threads: Vec<_> = (0..8).map(|_| scope.spawn(race)).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(enrolled.iter().filter(|won| **won).count(), 1);
    assert_eq!(s.store.count(), (0, 1));
}

#[test]
fn a_token_that_is_not_one_enrolls_nobody() {
    let s = setup();
    let token = s.token(false);
    let key = Memory::new();
    let with = |token: &str, now: i64| {
        let request = Enrollment::new(SERVER, token, "a", &key).unwrap();
        s.server.enroll(&s.store, &request, at(now))
    };
    let (unknown, id) = join_token().unwrap();
    // What the store has does not enroll anything.
    let stolen = format!("crag-join-{}", crag_crypto::encoding::base64url(&id));
    let bare = &token["crag-join-".len()..];
    for bad in [&unknown, &stolen, bare, "crag-join-", "", &token[..40]] {
        assert_eq!(with(bad, NOW), Err(Error::JoinToken), "{bad}");
    }
    assert_eq!(with(&token, NOW + 600), Err(Error::JoinToken), "expired");
    assert_eq!(s.store.count(), (1, 0));
    assert!(with(&token, NOW + 599).is_ok());
}

#[test]
fn a_join_token_is_32_random_bytes_and_is_not_stored() {
    let s = setup();
    let token = s.token(false);
    let bytes = token.strip_prefix("crag-join-").unwrap();
    let bytes = crag_crypto::encoding::unbase64url(bytes).unwrap();
    assert_eq!(bytes.len(), 32);
    assert_ne!(token, s.token(false));
    let tables = s.store.0.lock().unwrap();
    for (id, grant) in &tables.grants {
        assert_ne!(id.as_slice(), bytes);
        assert!(!grant.contains(&token[10..]));
    }
}

#[test]
fn a_device_shows_that_it_has_the_key_it_enrolls() {
    let s = setup();
    let token = s.token(false);
    let (own, victims) = (Memory::new(), Memory::new());
    let good = Enrollment::new(SERVER, &token, "a", &own).unwrap();
    let good = serde_json::to_value(good).unwrap();
    let with = |name: &str, value: Value| {
        let mut request = good.clone();
        request[name] = value;
        let request = serde_json::from_value(request).map_err(|e| e.to_string());
        request.map(|request| s.enroll(&request))
    };
    let someone_else = json!(victims.public_key());
    assert_eq!(with("key", someone_else), Ok(Err(Error::Signature)));
    assert_eq!(with("name", json!("b")), Ok(Err(Error::Signature)));
    assert_eq!(with("signature", json!("")), Ok(Err(Error::Signature)));
    // The scope is the token's. A device has no way to ask for another.
    assert!(with("role", json!("owner")).unwrap_err().contains("role"));

    // Signed for a server in the middle, which passes it on.
    let relayed = Enrollment::new("https://evil.example", &token, "a", &own).unwrap();
    assert_eq!(s.enroll(&relayed), Err(Error::Signature));

    // None of that used the token up.
    assert_eq!(s.store.count(), (1, 0));
    assert!(s.enroll(&serde_json::from_value(good).unwrap()).is_ok());
}

#[test]
fn a_name_that_no_chain_can_hold_is_refused() {
    let s = setup();
    let token = s.token(false);
    let long = "x".repeat(17 << 10);
    for name in ["", "a\nb", "a\u{202e}b", &long] {
        let request = Enrollment::new(SERVER, &token, name, &Memory::new()).unwrap();
        assert!(matches!(s.enroll(&request), Err(Error::Chain(_))));
    }
    assert_eq!(s.store.count(), (1, 0));
}

/// Any device may call itself like one that a rule trusts.
#[test]
fn the_name_a_device_gives_itself_opens_nothing() {
    let s = setup();
    let key = Memory::new();
    let request = Enrollment::new(SERVER, &s.token(false), "release-box", &key).unwrap();
    let mut device = s.enroll(&request).unwrap();
    device.scope.role = "reader".into();
    s.store.put_device(&device);
    let chain = s.sign_in(&key).unwrap().chain;

    let core = Core {
        name: "backend".into(),
        organisation: "acme".into(),
        personal: false,
    };
    let appends = |own: &str, chain| {
        let policies = Policies::from_cedar(own).unwrap();
        let decision = policies.evaluate(chain, Action::Append, &core, at(NOW));
        decision.unwrap().allowed
    };
    let tagged = |tag: &str, value: &str| {
        format!(
            r#"@id("a") permit (principal, action, resource) when {{
                 principal has vouched.device &&
                 principal.vouched.device.hasTag("{tag}") &&
                 principal.vouched.device.getTag("{tag}") == "{value}" }};"#
        )
    };
    let named = |name: &str| {
        format!(r#"@id("a") permit (principal in Crag::Device::"{name}", action, resource);"#)
    };
    // It can put the name in the record, as its own word.
    let claimed = ChainLink::self_asserted(Kind::Device, &device.name);
    let with_name = chain.clone().with(claimed).unwrap();
    assert!(with_name.extends(&chain));
    for chain in [&chain, &with_name] {
        assert!(!appends(&tagged("name", "release-box"), chain));
        assert!(!appends(&named("release-box"), chain));
        // What the administrator set, and the key it signed in with, do count.
        assert!(appends(&tagged("role", "reader"), chain));
        assert!(appends(&named(&key.public_key().to_string()), chain));
    }
}

/// `exchange` refuses it before the rules are asked. A server that asks them
/// itself, with the chain of a session, gets the same answer.
#[test]
fn a_device_gets_nothing_in_a_core_it_was_not_enrolled_for() {
    use Action::{Admin, Append, Check, Export, Read};
    let s = setup();
    let key = Memory::new();
    let mut device = s.enrolled(&key);
    device.scope.role = "admin".into();
    s.store.put_device(&device);
    let chain = s.sign_in(&key).unwrap().chain;

    let all = r#"@id("all") permit (principal, action, resource);"#;
    for own in ["", all] {
        let policies = Policies::from_cedar(own).unwrap();
        for (name, organisation, is_its_own) in [
            ("backend", "acme", true),
            ("notes", "acme", false),
            ("backend", "other", false),
        ] {
            for personal in [false, true] {
                let core = Core {
                    name: name.into(),
                    organisation: organisation.into(),
                    personal,
                };
                for action in [Read, Append, Admin, Check, Export] {
                    let decision = policies.evaluate(&chain, action, &core, at(NOW)).unwrap();
                    assert_eq!(decision.allowed, is_its_own, "{action} in {core:?}");
                    let forbidden = decision.policies == ["crag-device-core"];
                    assert_eq!(forbidden, !is_its_own, "{decision:?}");
                }
            }
        }
    }
}

#[test]
fn a_device_waits_for_approval_where_the_token_says_so() {
    let s = setup();
    let key = Memory::new();
    let request = Enrollment::new(SERVER, &s.token(true), "a", &key).unwrap();
    let mut device = s.enroll(&request).unwrap();
    assert!(!device.approved);
    assert_eq!(s.sign_in(&key), Err(Error::NotApproved));

    device.approved = true;
    s.store.put_device(&device);
    assert!(s.sign_in(&key).is_ok());
}

#[test]
fn a_key_is_enrolled_once() {
    let s = setup();
    let key = Memory::new();
    s.enrolled(&key);
    let again = Enrollment::new(SERVER, &s.token(false), "b", &key).unwrap();
    assert_eq!(s.enroll(&again), Err(Error::JoinToken));
    assert_eq!(s.store.count(), (1, 1), "the token is still good");
}

#[test]
fn a_login_is_new_for_this_server_and_by_an_enrolled_key() {
    let s = setup();
    let key = Memory::new();
    s.enrolled(&key);
    assert_eq!(s.sign_in(&Memory::new()), Err(Error::NotEnrolled));

    let challenge = s.server.challenge(at(NOW)).unwrap();
    let login = DeviceLogin::new(SERVER, &challenge, &key).unwrap();
    let relayed = DeviceLogin::new("https://evil.example", &challenge, &key).unwrap();
    assert_eq!(s.verify(&relayed), Err(Error::Signature));

    let good = serde_json::to_value(&login).unwrap();
    let with = |name: &str, value: Value| {
        let mut login = good.clone();
        login[name] = value;
        s.verify(&serde_json::from_value(login).unwrap())
    };
    let another = s.server.challenge(at(NOW)).unwrap();
    assert_eq!(with("challenge", another.into()), Err(Error::Signature));
    // Without the key nobody learns whether it is enrolled.
    let stranger = json!(Memory::new().public_key());
    assert_eq!(with("key", stranger), Err(Error::Signature));
    let foreign = setup().server.challenge(at(NOW)).unwrap();
    let foreign = DeviceLogin::new(SERVER, &foreign, &key).unwrap();
    assert_eq!(s.verify(&foreign), Err(Error::Challenge));

    let later = |after| {
        let verified = s.server.verify_device(&s.store, &login, at(NOW + after));
        verified.map(|_| ())
    };
    assert_eq!(later(300), Err(Error::Challenge));
    assert_eq!(later(299), Ok(()));
    assert_eq!(later(299), Err(Error::Replayed));
}

/// What a device signs to enroll is no login, and the other way round.
#[test]
fn a_signature_for_one_purpose_is_none_for_the_other() {
    let s = setup();
    let key = Memory::new();
    let enrollment = Enrollment::new(SERVER, &s.token(false), "a", &key).unwrap();
    s.enroll(&enrollment).unwrap();
    let challenge = s.server.challenge(at(NOW)).unwrap();
    let login = DeviceLogin::new(SERVER, &challenge, &key).unwrap();
    let mut login = serde_json::to_value(login).unwrap();
    login["signature"] = serde_json::to_value(&enrollment).unwrap()["signature"].clone();
    let login = serde_json::from_value(login).unwrap();
    assert_eq!(s.verify(&login), Err(Error::Signature));
}

/// The message is signed by keys in hardware and by programs of other
/// versions, so it may not change.
#[test]
fn the_message_a_login_signs_stays_as_it_is() {
    let s = setup();
    let key = Memory::new();
    s.enrolled(&key);
    let challenge = s.server.challenge(at(NOW)).unwrap();
    let mut message = b"crag\0\x1ecrag-principal/device-login/v1".to_vec();
    for part in [SERVER, &challenge, &key.public_key().to_string()] {
        message.extend((part.len() as u64).to_be_bytes());
        message.extend(part.as_bytes());
    }
    let signature = crag_crypto::encoding::base64url(&key.sign(&message).unwrap());
    let login = json!({ "challenge": challenge, "key": key.public_key(), "signature": signature });
    let verified = s.verify(&serde_json::from_value(login).unwrap()).unwrap();
    let Vouch::Issuer {
        evidence_digest: digest,
        ..
    } = &verified.chain.links()[1].vouch
    else {
        panic!()
    };
    assert_eq!(*digest, evidence_digest(&message));
}

#[test]
fn a_device_that_was_deleted_is_out_and_a_new_role_counts_from_the_next_login() {
    let s = setup();
    let key = Memory::new();
    let mut device = s.enrolled(&key);
    device.scope.role = "reader".into();
    s.store.put_device(&device);
    let verified = s.sign_in(&key).unwrap();
    assert_eq!(verified.chain.links()[1].attributes["role"], "reader");

    s.store.0.lock().unwrap().devices.clear();
    assert_eq!(s.sign_in(&key), Err(Error::NotEnrolled));
}

#[test]
fn a_store_that_fails_lets_nobody_in() {
    let s = setup();
    let key = Memory::new();
    s.enrolled(&key);
    let request = Enrollment::new(SERVER, &s.token(false), "b", &Memory::new()).unwrap();
    let failed = Error::Store("the disk is full".into());
    s.store.0.lock().unwrap().broken = true;
    assert_eq!(s.sign_in(&key), Err(failed.clone()));
    assert_eq!(s.enroll(&request), Err(failed));
    s.store.0.lock().unwrap().broken = false;
    assert!(s.sign_in(&key).is_ok() && s.enroll(&request).is_ok());
}
