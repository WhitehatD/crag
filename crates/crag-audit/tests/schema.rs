//! Every kind of event, checked against the definitions of OCSF.
//!
//! `tests/ocsf/` has the classes and objects that crag-audit uses, cut out of
//! what <https://schema.ocsf.io> gives for 1.5.0, the version the events name,
//! and for 1.10.0, the newest. `excerpt.py` there made them. OCSF is under the
//! Apache License 2.0, which is beside them.

use crag_audit::{page, Action, Actor, Cursor, Event, Hold, Reader, Reason, Refused, Scope};
use crag_crypto::PublicKey;
use crag_principal::{ChainLink, Kind, Method, PrincipalChain, Vouch};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::num::NonZeroU32;

fn schemas() -> [Value; 2] {
    [
        include_str!("ocsf/schema-1.5.0.json"),
        include_str!("ocsf/schema-1.10.0.json"),
    ]
    .map(|text| serde_json::from_str(text).unwrap())
}

/// Everything that is wrong with an event. It asks for what the validator of
/// schema.ocsf.io does, and also refuses what is deprecated, and a number
/// whose name beside it is another one's.
fn wrong(schema: &Value, event: &Value) -> Vec<String> {
    let classes = schema["classes"].as_object().unwrap();
    let Some(class) = classes.values().find(|c| c["uid"] == event["class_uid"]) else {
        return vec![format!("no class has the uid {}", event["class_uid"])];
    };
    let mut wrong = vec![];
    if class.get("deprecated").is_some() {
        wrong.push(format!("the class {} is deprecated", class["caption"]));
    }
    check_attributes(schema, class, event, "", &mut wrong);
    for (name, of_class) in [
        ("class_name", "caption"),
        ("category_uid", "category_uid"),
        ("category_name", "category_name"),
    ] {
        if event[name] != class[of_class] {
            wrong.push(format!(".{name} is not {}", class[of_class]));
        }
    }
    let number = |name: &str| event[name].as_u64().unwrap_or_default();
    if number("type_uid") != number("class_uid") * 100 + number("activity_id") {
        wrong.push("type_uid is not class_uid * 100 + activity_id".into());
    }
    wrong
}

/// Checks `value` as what `part` describes: a class or an object.
fn check_attributes(
    schema: &Value,
    part: &Value,
    value: &Value,
    path: &str,
    wrong: &mut Vec<String>,
) {
    let Some(given) = value.as_object() else {
        wrong.push(format!("{path} is not an object"));
        return;
    };
    let attributes = part["attributes"].as_object().unwrap();
    for (name, value) in given {
        let path = format!("{path}.{name}");
        let Some(attribute) = attributes.get(name) else {
            wrong.push(format!("{path} is unknown"));
            continue;
        };
        if attribute.get("deprecated").is_some() {
            wrong.push(format!("{path} is deprecated"));
        }
        if attribute["is_array"] != true {
            check_value(schema, attribute, value, given, &path, wrong);
        } else if let Some(items) = value.as_array() {
            for (i, item) in items.iter().enumerate() {
                let path = format!("{path}[{i}]");
                check_value(schema, attribute, item, given, &path, wrong);
            }
        } else {
            wrong.push(format!("{path} is not an array"));
        }
    }
    for (name, attribute) in attributes {
        if attribute["requirement"] == "required" && !given.contains_key(name) {
            wrong.push(format!("{path}.{name} is missing"));
        }
    }
    for (rule, names) in part["constraints"].as_object().into_iter().flatten() {
        let names = names.as_array().unwrap().iter();
        let there = names
            .filter(|name| given.contains_key(name.as_str().unwrap()))
            .count();
        let kept = match rule.as_str() {
            "at_least_one" => there >= 1,
            "just_one" => there == 1,
            _ => false,
        };
        if !kept {
            wrong.push(format!("{path} breaks {rule}"));
        }
    }
}

/// Checks one value of an attribute. `beside` has the attributes next to it.
fn check_value(
    schema: &Value,
    attribute: &Value,
    value: &Value,
    beside: &Map<String, Value>,
    path: &str,
    wrong: &mut Vec<String>,
) {
    let kind = attribute["type"].as_str().unwrap();
    if kind == "object_t" {
        let name = attribute["object_type"].as_str().unwrap();
        match schema["objects"].get(name) {
            Some(object) => check_attributes(schema, object, value, path, wrong),
            // The one that may hold anything.
            None if name == "object" && value.is_object() => {}
            None if name == "object" => wrong.push(format!("{path} is not an object")),
            None => wrong.push(format!("{path}: {name} is not in the excerpt")),
        }
        return;
    }
    let is_of_type = match schema["types"][kind].as_str() {
        Some("string_t") => value.is_string(),
        Some("integer_t") => value.as_i64().is_some_and(|n| i32::try_from(n).is_ok()),
        Some("long_t") => value.is_i64() || value.is_u64(),
        Some("boolean_t") => value.is_boolean(),
        Some("json_t") => true,
        _ => false,
    };
    if !is_of_type {
        wrong.push(format!("{path} is not of type {kind}"));
        return;
    }
    let Some(numbers) = attribute.get("enum") else {
        return;
    };
    let number = value.to_string();
    let name = attribute["sibling"].as_str().and_then(|s| beside.get(s));
    match numbers.get(&number) {
        None => wrong.push(format!("{path} has no {number}")),
        Some(_) if number == "99" => {
            if name.is_none_or(|name| name == "Other" || name == "") {
                wrong.push(format!("{path} is 99 and nothing says what"));
            }
        }
        Some(caption) => {
            if name.is_some_and(|name| name != caption) {
                wrong.push(format!("{path} is {number} and its name is not {caption}"));
            }
        }
    }
}

/// One of each kind: its code, the kind, its class and its activity there.
/// Add a new kind here, or nothing checks it.
fn kinds() -> Vec<(&'static str, Action, u32, &'static str)> {
    let josh = || "josh".to_string();
    let account = || "acct-1".to_string();
    let reason = || "Acme v. Initech".to_string();
    let later = json!({ "kind": "core.rename", "to": "acme/memos" });

    let sign_in = Action::SignIn {
        with: "token".into(),
    };
    let create = Action::CoreCreate {
        account: Some(account()),
    };
    let push = Action::Push {
        entries: 3,
        bytes: 4120,
    };
    let check = Action::Check {
        repository: "acme/web".into(),
        commit: "9fdf18f".into(),
        conclusion: "failure".into(),
    };
    let export = Action::Export {
        entries: 812,
        as_of: Some(1_797_840_000_000),
    };
    let cosign = Action::Cosign {
        size: 812,
        root: "qqqq".into(),
    };
    let place = Action::HoldPlace {
        on: Scope::Subject("payroll".into()),
        reason: reason(),
    };
    let release = Action::HoldRelease {
        on: Scope::Person(josh()),
        reason: reason(),
    };
    let keep = Action::RetentionSet {
        keep_days: NonZeroU32::new(90),
    };
    let delete_account = Action::AccountDelete {
        account: account(),
        cores: 3,
    };
    let add = Action::MemberAdd {
        member: josh(),
        reads: false,
    };
    let owner = Action::MemberOwner { member: josh() };
    let remove = Action::MemberRemove {
        member: josh(),
        why: Some("left the company".into()),
    };
    let key = Action::KeyChange { epoch: 4 };
    let pull = Action::Pull { entries: 12 };
    let delete = Action::EntriesDelete { entries: 2 };
    let other = Action::Other(later.as_object().unwrap().clone());
    let writer = Action::WriterAdd { key: key_of_josh() };
    let restore = Action::EntriesRestore {
        entries: 2,
        bytes: 900,
    };
    let own_key = Action::CompanyKeySet {
        whose: "org-1".into(),
        provider: "aws-kms".into(),
        key_id: "arn:aws:kms:eu-west-1:111122223333:key/1234abcd".into(),
        version: 2,
    };
    let no_key = Action::CompanyKeyRemove {
        whose: "org-1".into(),
    };
    let revoke = Action::AccountRevoke {
        account: account(),
        org: "org-1".into(),
        members: 2,
    };
    let call = Action::Call {
        path: "/v2/keys".into(),
    };
    vec![
        ("sign_in", sign_in, 3002, "Logon"),
        ("account.delete", delete_account, 3001, "Delete"),
        ("account.revoke", revoke, 3001, "Disable"),
        ("company_key.set", own_key, 3004, "Update"),
        ("company_key.remove", no_key, 3004, "Delete"),
        ("core.writer.add", writer, 3004, "Create"),
        ("core.entries.restore", restore, 6003, "Update"),
        ("call", call, 6003, "call"),
        ("core.create", create, 3004, "Create"),
        ("core.delete", Action::CoreDelete, 3004, "Delete"),
        ("core.member.add", add, 3004, "Create"),
        ("core.member.owner", owner, 3004, "Update"),
        ("core.member.remove", remove, 3004, "Delete"),
        ("core.key.change", key, 3004, "Update"),
        ("core.hold.place", place, 3004, "Create"),
        ("core.hold.release", release, 3004, "Delete"),
        ("core.retention.set", keep, 3004, "Update"),
        ("core.push", push, 6003, "Create"),
        ("core.pull", pull, 6003, "Read"),
        ("core.entries.delete", delete, 6003, "Delete"),
        ("core.check", check, 6003, "Read"),
        ("core.export", export, 6003, "Read"),
        ("core.cosign", cosign, 6003, "Create"),
        // What this version does not know is named by its code.
        ("core.rename", other, 6003, "core.rename"),
    ]
}

fn event(what: Action) -> Event {
    Event {
        at: 1_797_926_400_123,
        core: Some("acme/notes".into()),
        by: Actor::Member {
            label: "emily".into(),
            key: Some(key().parse().unwrap()),
            account: None,
            login: None,
        },
        from: Some("203.0.113.9".parse().unwrap()),
        what,
        policies: vec![],
        refused: None,
    }
}

fn key_of_josh() -> PublicKey {
    PublicKey::from_bytes(&[0x1c; 32]).unwrap()
}

fn key() -> String {
    format!("ed25519:{}", "4f".repeat(32))
}

/// A link that an issuer vouches for.
fn vouched(kind: Kind, subject: &str, iss: &str, method: Method) -> ChainLink {
    let vouch = Vouch::Issuer {
        iss: iss.into(),
        method,
        evidence_digest: [7; 32],
    };
    ChainLink {
        vouch,
        ..ChainLink::self_asserted(kind, subject)
    }
}

const CI: &str = "https://ci.example";
const SERVER: &str = "https://crag.example";

fn chain(links: &[ChainLink]) -> Actor {
    Actor::Granted {
        label: None,
        chain: PrincipalChain::new(links.to_vec()).unwrap(),
    }
}

/// What a collector gets of it, as event 42 of the log.
fn ocsf(event: &Event, reader: Reader) -> Value {
    let row = (42, serde_json::to_string(event).unwrap());
    let page = page(Cursor::default(), [row], reader).unwrap();
    serde_json::from_str(&page.lines).unwrap()
}

#[test]
fn every_kind_of_event_is_valid_in_the_version_it_names_and_in_the_newest() {
    let schemas = schemas();
    for (code, what, ..) in kinds() {
        let full = event(what);
        let label = "emily".to_string();
        let by_others = [
            Actor::Member {
                label,
                key: None,
                account: Some("acct-1".into()),
                login: None,
            },
            chain(&[vouched(Kind::Person, "alice", CI, Method::Oidc)]),
            chain(&[ChainLink::self_asserted(Kind::Agent, "main")]),
            Actor::Admin,
            Actor::Service("witness.example".into()),
            Actor::Unknown,
            Actor::Other(json!({ "workload": { "issuer": "ci.example" } })),
        ]
        .map(|by| Event { by, ..full.clone() });
        let hold = Hold::new(Scope::Core, "Acme v. Initech", "Sarah Lopez", 5).unwrap();
        let refused = [
            Refused::Because("not a member of this core".into()),
            Refused::held(&[Reason::Held(&hold)]),
            Refused::Other(json!({ "policy": "p7" })),
        ]
        .map(|refused| Event {
            from: Some("2001:db8::7".parse().unwrap()),
            refused: Some(refused),
            ..full.clone()
        });
        let bare = Event {
            core: None,
            from: None,
            ..full.clone()
        };
        let events = [full, bare].into_iter().chain(refused).chain(by_others);
        for (event, reader) in events.flat_map(|event| {
            let readers = [Reader::Admin, Reader::Owner];
            readers.map(|reader| (event.clone(), reader))
        }) {
            let ocsf = ocsf(&event, reader);
            assert_eq!(ocsf["metadata"]["version"], schemas[0]["version"]);
            for schema in &schemas {
                let mut wrong = wrong(schema, &ocsf);
                let version = &schema["version"];
                if code.starts_with("account.") && version == "1.10.0" {
                    // Since 1.9.0. The class that replaces it, User
                    // Management, is not in 1.5.0.
                    assert_eq!(
                        wrong.remove(0),
                        r#"the class "Account Change" is deprecated"#
                    );
                }
                assert!(wrong.is_empty(), "{code} in {version}: {wrong:?}\n{ocsf:#}");
            }
        }
    }
}

#[test]
fn every_kind_has_its_own_code() {
    let mut codes = BTreeSet::new();
    for (code, what, class, activity) in kinds() {
        let ocsf = ocsf(&event(what), Reader::Admin);
        assert_eq!(ocsf["metadata"]["event_code"], code);
        assert_eq!(ocsf["class_uid"], class, "{code}");
        assert_eq!(ocsf["activity_name"], activity, "{code}");
        assert!(codes.insert(code), "{code} twice");
    }
}

#[test]
fn a_refused_push_reads_like_this() {
    let why = "acme/notes holds 4000 of its 4096 bytes; this push would pass the quota";
    let push = Action::Push {
        entries: 3,
        bytes: 4120,
    };
    let event = Event {
        // How a server that listens on IPv6 sees an IPv4 address.
        from: Some("::ffff:203.0.113.9".parse().unwrap()),
        refused: Some(Refused::Because(why.into())),
        ..event(push)
    };
    let expected = json!({
        "class_uid": 6003,
        "class_name": "API Activity",
        "category_uid": 6,
        "category_name": "Application Activity",
        "activity_id": 1,
        "activity_name": "Create",
        "type_uid": 600301,
        "severity_id": 2,
        "severity": "Low",
        "status_id": 2,
        "status": "Failure",
        "status_detail": why,
        "time": 1_797_926_400_123_u64,
        "metadata": {
            "version": "1.5.0",
            "uid": "42-1797926400123",
            "event_code": "core.push",
            "product": {
                "name": "crag serve",
                "vendor_name": "crag",
                "version": env!("CARGO_PKG_VERSION"),
            },
        },
        "actor": {
            "user": { "type_id": 99, "type": "Core member", "name": "emily", "uid": key() },
        },
        "src_endpoint": { "ip": "203.0.113.9" },
        "api": { "operation": "core.push" },
        "resources": [{ "type": "Core", "uid": "acme/notes", "name": "acme/notes" }],
        "unmapped": { "entries": 3, "bytes": 4120, "core": "acme/notes" },
    });
    for reader in [Reader::Admin, Reader::Owner] {
        assert_eq!(ocsf(&event, reader), expected);
    }
}

#[test]
fn what_an_event_is_about_is_named() {
    let told = |code: &str| {
        let kind = kinds().into_iter().find(|kind| kind.0 == code);
        ocsf(&event(kind.unwrap().1), Reader::Admin)
    };

    let added = told("core.member.add");
    assert_eq!(
        added["entity"],
        json!({ "type_id": 99, "type": "Core member", "uid": "acme/notes#josh", "name": "josh" })
    );
    assert_eq!(added["actor"]["user"]["name"], "emily");

    let created = told("core.create");
    assert_eq!(created["entity"]["uid"], "acme/notes");
    assert_eq!(created["unmapped"]["account"], "acct-1");
    assert_eq!(told("core.key.change")["entity"]["version"], "4");

    let hold = told("core.hold.place");
    assert_eq!(
        hold["entity"],
        json!({ "type_id": 5, "type": "Policy", "uid": "acme/notes", "name": "Legal hold" })
    );
    assert_eq!(
        hold["unmapped"],
        json!({ "on": { "type": "subject", "name": "payroll" }, "reason": "Acme v. Initech", "core": "acme/notes" })
    );
    assert_eq!(told("core.retention.set")["unmapped"]["keep_days"], 90);

    let gone = told("account.delete");
    assert_eq!(gone["user"]["uid"], "acct-1");
    assert_eq!(gone["actor"]["user"]["name"], "emily");
    let signed_in = told("sign_in");
    assert_eq!(signed_in["user"], signed_in["actor"]["user"]);
    assert_eq!(signed_in["auth_protocol"], "token");

    let check = told("core.check");
    assert_eq!(check["resources"][0]["uid"], "acme/notes");
    assert_eq!(check["resources"][1]["uid"], "acme/web");
    assert_eq!(check["resources"][1]["version"], "9fdf18f");
    assert_eq!(check["unmapped"]["conclusion"], "failure");

    assert_eq!(told("core.rename")["unmapped"]["to"], "acme/memos");
}

/// A member is a computer. Whoever does not record addresses still says which.
#[test]
fn an_event_says_which_computer_it_came_from() {
    let from = |by: Actor, what: Action| {
        let event = Event {
            by,
            from: None,
            ..event(what)
        };
        ocsf(&event, Reader::Owner)
    };
    let laptop = |key, account: Option<&str>| Actor::Member {
        label: "sarahs-laptop".into(),
        key,
        account: account.map(str::to_string),
        login: None,
    };
    let read = || Action::Pull { entries: 4 };
    let told = from(laptop(Some(key_of_josh()), Some("acct-7")), read());
    let machine = json!({
        "name": "sarahs-laptop", "type_id": 99, "type": "crag machine",
        "uid": key_of_josh().to_string(),
    });
    assert_eq!(told["src_endpoint"], machine);
    assert_eq!(
        told["unmapped"],
        json!({ "entries": 4, "core": "acme/notes", "actor_account": "acct-7" })
    );
    // In every class, and not only where one is required.
    let told = from(laptop(None, None), Action::KeyChange { epoch: 4 });
    assert_eq!(told["src_endpoint"]["name"], "sarahs-laptop");
    assert_eq!(told["src_endpoint"].get("uid"), None);
    // The admin has none.
    let told = from(Actor::Admin, read());
    assert_eq!(told["src_endpoint"], json!({ "name": "not recorded" }));
    assert_eq!(
        from(Actor::Admin, Action::CoreDelete).get("src_endpoint"),
        None
    );
}

/// Of a chain it is the last link that somebody vouches for by name.
#[test]
fn whoever_signed_in_with_a_proof_is_named() {
    let read = |by: Actor| {
        let event = Event {
            by,
            policies: vec!["crag-read".into()],
            ..event(Action::Pull { entries: 1 })
        };
        let ocsf = ocsf(&event, Reader::Owner);
        assert_eq!(ocsf["unmapped"]["policies"], json!(["crag-read"]));
        let Actor::Granted { chain, .. } = &event.by else {
            unreachable!()
        };
        assert_eq!(ocsf["unmapped"]["chain"], json!(chain));
        ocsf["actor"]["user"].clone()
    };
    let claimed = |name| ChainLink::self_asserted(Kind::Agent, name);

    let organisation = vouched(Kind::Organisation, "acme", CI, Method::Oidc);
    let job = vouched(Kind::Job, "42", CI, Method::Oidc);
    assert_eq!(
        read(chain(&[organisation, job, claimed("release-manager")])),
        json!({ "type_id": 99, "type": "job", "name": "42", "uid": "https://ci.example#42" })
    );

    // The same `uid` as the member with this key.
    let device = vouched(Kind::Device, &key(), SERVER, Method::EnrolledKey);
    let of_device = read(chain(&[device.clone(), claimed("main")]));
    assert_eq!(
        of_device,
        json!({ "type_id": 99, "type": "device", "name": key(), "uid": key() })
    );
    let member = ocsf(&event(Action::CoreDelete), Reader::Owner);
    assert_eq!(member["actor"]["user"]["uid"], of_device["uid"]);

    let helper = vouched(Kind::SubAgent, "reviewer", SERVER, Method::Biscuit);
    // With what the core's owner calls it.
    let Actor::Granted { chain: of, .. } = chain(std::slice::from_ref(&device)) else {
        unreachable!()
    };
    let label = Some("emily-laptop".to_string());
    let named = read(Actor::Granted { label, chain: of });
    assert_eq!(named["name"], "emily-laptop");
    assert_eq!(named["uid"], of_device["uid"]);
    // Any agent can call another by any name.
    assert_eq!(read(chain(&[device, claimed("main"), helper])), of_device);

    let mut alice = vouched(Kind::Person, "00u1", CI, Method::Oidc);
    let email = ("email".into(), "alice@acme.example".into());
    alice.attributes.extend([email]);
    let earlier = vouched(Kind::Agent, "intern", CI, Method::PriorActor);
    assert_eq!(
        read(chain(&[alice, earlier])),
        json!({
            "type_id": 1, "type": "User", "name": "alice@acme.example",
            "uid": "https://ci.example#00u1",
            "email_addr": "alice@acme.example",
        })
    );
    assert_eq!(
        read(chain(&[claimed("main")])),
        json!({ "type_id": 99, "type": "agent", "name": "main" })
    );
}

/// A change that breaks an event, and what is said about it then.
type Break = (fn(&mut Value), &'static str);

/// A check that cannot fail says nothing about the events that pass it.
#[test]
fn the_checks_find_what_is_wrong() {
    let [_, newest] = schemas();
    let member = "josh".to_string();
    let good = ocsf(
        &event(Action::MemberAdd {
            member,
            reads: false,
        }),
        Reader::Admin,
    );
    let found = |change: fn(&mut Value)| {
        let mut event = good.clone();
        change(&mut event);
        wrong(&newest, &event).join(", ")
    };
    assert_eq!(found(|_| ()), "");

    let cases: [Break; 19] = [
        (
            |e| e["class_uid"] = 3999.into(),
            "no class has the uid 3999",
        ),
        (
            |e| drop(e.as_object_mut().unwrap().remove("class_name")),
            r#".class_name is not "Entity Management""#,
        ),
        (
            |e| e["type_uid"] = 300_403.into(),
            "type_uid is not class_uid * 100 + activity_id",
        ),
        (|e| e["what"] = 1.into(), ".what is unknown"),
        (
            |e| e["entity"]["what"] = 1.into(),
            ".entity.what is unknown",
        ),
        (
            |e| e["actor"]["app_name"] = "crag".into(),
            ".actor.app_name is deprecated",
        ),
        (
            |e| e["time"] = "now".into(),
            ".time is not of type timestamp_t",
        ),
        (
            |e| e["severity_id"] = 1.5.into(),
            ".severity_id is not of type integer_t",
        ),
        (
            |e| e["message"] = 1.into(),
            ".message is not of type string_t",
        ),
        (|e| e["severity_id"] = 7.into(), ".severity_id has no 7"),
        (
            |e| e["severity"] = "Low".into(),
            r#".severity_id is 1 and its name is not "Informational""#,
        ),
        (
            |e| e["entity"]["type"] = "Other".into(),
            ".entity.type_id is 99 and nothing says what",
        ),
        (|e| e["entity"] = "josh".into(), ".entity is not an object"),
        (|e| e["unmapped"] = 1.into(), ".unmapped is not an object"),
        (|e| e["actor"] = json!({}), ".actor breaks at_least_one"),
        (
            |e| e["actor"]["process"] = json!({}),
            ".actor.process: process is not in the excerpt",
        ),
        (
            |e| e["metadata"] = json!({ "version": "1.5.0" }),
            ".metadata.product is missing",
        ),
        (
            |e| e["enrichments"] = json!({}),
            ".enrichments is not an array",
        ),
        (
            |e| drop(e.as_object_mut().unwrap().remove("entity")),
            ".entity is missing",
        ),
    ];
    for (change, expected) in cases {
        assert_eq!(found(change), expected);
    }

    let mut call = ocsf(&event(Action::Pull { entries: 1 }), Reader::Admin);
    call["resources"][0]["what"] = 1.into();
    assert_eq!(wrong(&newest, &call), [".resources[0].what is unknown"]);
}
