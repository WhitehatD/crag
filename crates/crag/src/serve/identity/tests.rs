//! Signing in to a server: what it takes for a proof, what it says of whoever has one,
//! and what somebody who was removed, or who has a proof that is not theirs, gets.

use super::super::tests::{Bed, Ledger, OWNER};
use super::super::{open_db, Who, ADMIN};
use super::*;
use crate::wire::{self, team};
use crag_core::record::Sealer;
use crag_crypto::encoding::base64url;
use crag_crypto::Message;
use crag_principal::{ChainLink, DeviceLogin, Method, Proof, TokenRequest};
use rusqlite::Connection;
use serde_json::{json, Value};
use Action::{Admin, Append, Read};

/// The key of an account service, and of a company's login.
fn service() -> SigningKey {
    SigningKey::from_seed(&[90; 32]).unwrap()
}

/// A server that signs people in, with ana's core on it.
fn bed(name: &str, trust: &str, rules: &str) -> Bed {
    let dir = std::env::temp_dir().join(format!("crag-signs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("cores.db");
    let url = for_test(&file, Some(service().verifying_key()), trust, rules);
    let bed = Bed {
        db: Connection::open(file).unwrap(),
        ana: Ledger::new(1, "acme/backend"),
        url,
        dir,
    };
    let share = bed.ana.share(OWNER, &bed.url);
    assert_eq!(bed.post("/v2/cores", ADMIN, &share), (200, json!({})));
    bed.registers(OWNER, &bed.ana.sealer());
    bed
}

/// Calls without a token, as somebody does who has none yet.
fn call(req: ureq::Request, body: Option<&Value>) -> (u16, Value) {
    let done = match body {
        Some(body) => req.send_json(body),
        None => req.call(),
    };
    match done {
        Ok(reply) | Err(ureq::Error::Status(_, reply)) => {
            (reply.status(), reply.into_json().unwrap_or_default())
        }
        Err(e) => panic!("{e}"),
    }
}

fn asks_for_challenge(bed: &Bed) -> String {
    let (status, said) = call(ureq::get(&format!("{}{}", bed.url, say::CHALLENGE)), None);
    assert_eq!(status, 200, "{said}");
    said["challenge"].as_str().unwrap().into()
}

fn login(bed: &Bed, key: &Sealer) -> Proof {
    let challenge = asks_for_challenge(bed);
    Proof::Device(DeviceLogin::new(&bed.url, &challenge, &*key.signer()).unwrap())
}

fn send(bed: &Bed, request: TokenRequest, account: Option<String>) -> (u16, Value) {
    let body = serde_json::to_value(SignIn { request, account }).unwrap();
    call(
        ureq::post(&format!("{}{}", bed.url, say::TOKEN)),
        Some(&body),
    )
}

/// Signs in with a computer's key.
fn sign_in(bed: &Bed, key: &Sealer, rights: &[Action], seat: Option<String>) -> (u16, Value) {
    let core = bed.ana.id.to_string();
    let request = TokenRequest::new(&core, rights, &login(bed, key), None);
    send(bed, request, seat)
}

fn signed_in(bed: &Bed, key: &Sealer, rights: &[Action], seat: Option<String>) -> SignedIn {
    let (status, said) = sign_in(bed, key, rights, seat);
    assert_eq!(status, 200, "{said}");
    serde_json::from_value(said).unwrap()
}

fn why(answer: &(u16, Value)) -> &str {
    answer.1["error"].as_str().unwrap_or_default()
}

/// What the account service signs.
fn signed(by: &SigningKey, payload: &Value) -> String {
    let payload = payload.to_string().into_bytes();
    let signature = by.sign(Message::external(&payload));
    format!("{}.{}", base64url(&payload), base64url(&signature))
}

fn seat(bed: &Bed, key: &Sealer, account: &str) -> Value {
    json!({
        "aud": "crag-cores", "seat": true, "core": bed.ana.id.to_string(),
        "key": text_of(key),
        "account": account, "login": format!("{account}-login"),
        "iat": seconds(SystemTime::now()), "exp": seconds(SystemTime::now()) + 300,
    })
}

/// The text of a computer's key.
fn text_of(key: &Sealer) -> String {
    PublicKey::Ed25519(key.signer().verifying_key()).to_string()
}

fn links(chain: &PrincipalChain) -> Vec<(Kind, Method, &str)> {
    let links = chain.links().iter();
    links
        .map(|link| match &link.vouch {
            Vouch::Issuer { method, .. } => (link.kind, *method, link.subject.as_str()),
            Vouch::SelfAsserted => panic!("nobody checked {link:?}"),
        })
        .collect()
}

// --- A computer

#[test]
fn a_computer_signs_in_with_the_key_it_joined_with_and_is_that_member() {
    let bed = bed("device", "", "");
    let josh = bed.member("josh-laptop", 2);
    let ana = bed.ana.sealer();

    let reply = signed_in(&bed, &josh, &[Read, Append], None);
    let key = text_of(&josh);
    assert_eq!(
        links(&reply.chain),
        [
            (Kind::Organisation, Method::EnrolledKey, "acme"),
            (Kind::Device, Method::EnrolledKey, key.as_str()),
        ]
    );
    // Nobody told this server whose it is, so it says nothing of that.
    assert!(reply.vouched.is_empty());
    assert_eq!(
        (reply.token_type.as_str(), reply.scope.as_str()),
        ("Bearer", "read append")
    );
    assert!((3000..=3600).contains(&reply.expires_in));

    // The token is that member's, as far as it asked: it reads and writes, and no more.
    let token = reply.access_token;
    assert_eq!(bed.get("/v2/keys", &token, &[]).1["label"], "josh-laptop");
    let note = bed.ana.sealed(0, 0);
    assert_eq!(bed.push(&token, &josh, &[]).0, 200);
    assert_eq!(bed.push(OWNER, &ana, &note).0, 200);
    let refused = bed.rotate(&token, 1, &[]);
    assert_eq!(
        (refused.0, why(&refused)),
        (403, "what you signed in for does not allow admin")
    );

    // A writer is granted nothing an owner has. An owner who asks for less gets less.
    let refused = sign_in(&bed, &josh, &[Admin], None);
    assert_eq!(
        (refused.0, why(&refused)),
        (403, "the rules do not allow admin")
    );
    let reads = signed_in(&bed, &ana, &[Read], None).access_token;
    assert_eq!(bed.rotate(&reads, 0, &["josh-laptop"]).0, 403);
    let owns = signed_in(&bed, &ana, &[Read, Admin], None).access_token;
    assert_eq!(bed.rotate(&owns, 0, &["josh-laptop"]).0, 200);
    // The team is theirs too: who asks is the member, and so is the key they ask with.
    let out = |token: &str| bed.get(team::OUT, token, &[]);
    assert_eq!((out(&reads).0, out(&owns).0), (403, 200));
    assert_eq!(out(&owns).1, out(OWNER).1);
}

/// Every sign-in is in the feed with what allowed it, and whoever signed in as an admin
/// of a core reads that core's.
#[test]
fn a_sign_in_is_in_the_feed_and_an_admin_of_the_core_reads_it() {
    let bed = bed("feed", "", "");
    let josh = bed.member("josh-laptop", 2);
    let ana = bed.ana.sealer();
    let his = seat(&bed, &josh, "a7");
    signed_in(&bed, &josh, &[Read], Some(signed(&service(), &his)));
    let admin = signed_in(&bed, &ana, &[Admin], None).access_token;
    let reads = signed_in(&bed, &ana, &[Read], None).access_token;

    let feed = |token: &str| {
        let req = ureq::get(&format!("{}{}", bed.url, audit::FEED));
        match req.set("authorization", &format!("Bearer {token}")).call() {
            Ok(reply) => (200, reply.into_string().unwrap()),
            Err(ureq::Error::Status(status, _)) => (status, String::new()),
            Err(why) => panic!("{why}"),
        }
    };
    assert_eq!(feed(&reads).0, 403);
    assert_eq!(feed("josh-laptop").0, 403);
    let (status, text) = feed(&admin);
    assert_eq!(status, 200);
    let events = text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap());
    let events: Vec<Value> = events
        .filter(|event| event["metadata"]["event_code"] == "sign_in")
        .filter(|event| event["unmapped"]["with"] != "invite")
        .collect();
    let with = |event: &Value| event["unmapped"]["with"].as_str().unwrap().to_string();
    let who = |event: &Value| event["actor"]["user"]["name"].as_str().unwrap().to_string();
    let seen: Vec<(String, String)> = events.iter().map(|e| (who(e), with(e))).collect();
    let text = |one: &str, other: &str| (one.to_string(), other.to_string());
    assert_eq!(
        seen,
        [
            text("a7-login", "account"),
            text("laptop", "key"),
            text("laptop", "key"),
        ]
    );
    // It names the person, and beside them the computer they used.
    assert_eq!(events[0]["src_endpoint"]["name"], "josh-laptop");
    for event in &events {
        let rules = event["unmapped"]["policies"].as_array().unwrap();
        assert!(!rules.is_empty(), "which rules allowed it: {event}");
    }
}

/// What was said of somebody's computer before they left their company signs it in no more.
#[test]
fn whoever_left_the_company_signs_in_with_nothing_from_before() {
    let bed = bed("left", "", "");
    let josh = bed.member("josh-laptop", 2);
    let sql = "INSERT INTO core_orgs (core, org) VALUES (1, 'acme');
               INSERT INTO account_ends (account, org, before) VALUES ('a7', 'acme', '2999')";
    bed.db.execute_batch(sql).unwrap();
    let his = Some(signed(&service(), &seat(&bed, &josh, "a7")));
    let refused = sign_in(&bed, &josh, &[Read], his);
    assert_eq!(refused.0, 403);
    assert!(
        why(&refused).starts_with("you left the team that acme/backend is for"),
        "{refused:?}"
    );
    assert_eq!(bed.one("SELECT COUNT(*) FROM sessions"), 0);
    let hers = Some(signed(&service(), &seat(&bed, &josh, "b2")));
    assert_eq!(sign_in(&bed, &josh, &[Read], hers).0, 200);
}

#[test]
fn whoever_was_removed_signs_in_no_more_and_what_they_had_is_over() {
    let bed = bed("removed", "", "");
    let josh = bed.member("josh-laptop", 2);
    let token = signed_in(&bed, &josh, &[Read], None).access_token;
    assert_eq!(bed.get("/v2/keys", &token, &[]).0, 200);
    let early = login(&bed, &josh);

    assert_eq!(bed.rotate(OWNER, 1, &[]).0, 200);
    assert_eq!(bed.get("/v2/keys", &token, &[]).0, 401);
    assert_eq!(bed.one("SELECT COUNT(*) FROM sessions"), 0);
    // Neither with a new login nor with one from before.
    let nobody = "nobody signs in to that core with this proof";
    let refused = sign_in(&bed, &josh, &[Read], None);
    assert_eq!((refused.0, why(&refused)), (403, nobody));
    let core = bed.ana.id.to_string();
    let refused = send(&bed, TokenRequest::new(&core, &[Read], &early, None), None);
    assert_eq!((refused.0, why(&refused)), (403, nobody));
    // A stranger, and a core that is not here, are told the same.
    let refused = sign_in(&bed, &bed.key(9), &[Read], None);
    assert_eq!((refused.0, why(&refused)), (403, nobody));
    let other = "ab".repeat(32);
    let request = TokenRequest::new(&other, &[Read], &login(&bed, &bed.ana.sealer()), None);
    let refused = send(&bed, request, None);
    assert_eq!((refused.0, why(&refused)), (403, nobody));
}

/// The old key can be in somebody else's hands: that is what a new one is for.
#[test]
fn a_computer_with_a_new_key_signs_in_with_the_old_one_no_more() {
    let bed = bed("new-key", "", "");
    let josh = bed.member("josh-laptop", 2);
    signed_in(&bed, &josh, &[Read], None);
    let new = bed.key(3);
    bed.registers("josh-laptop", &new);
    signed_in(&bed, &new, &[Read], None);
    assert_eq!(sign_in(&bed, &josh, &[Read], None).0, 403);
}

#[test]
fn a_login_is_for_one_server_and_one_time() {
    let bed = bed("once", "", "");
    let (ana, core) = (bed.ana.sealer(), bed.ana.id.to_string());
    let ask = |proof: &Proof| {
        let answer = send(&bed, TokenRequest::new(&core, &[Read], proof, None), None);
        (answer.0, why(&answer).to_string())
    };
    let once = login(&bed, &ana);
    assert_eq!(ask(&once).0, 200);
    assert_eq!(
        ask(&once),
        (403, "the token or challenge was used before".into())
    );
    // A server that ana's computer was given another address of passes its login on.
    let challenge = asks_for_challenge(&bed);
    let login = DeviceLogin::new("https://evil.example", &challenge, &*ana.signer()).unwrap();
    let why = "the signature is not by the key it should be, or is for another server";
    assert_eq!(ask(&Proof::Device(login)), (403, why.into()));
    // A challenge of one's own making.
    let login = DeviceLogin::new(&bed.url, "made-up", &*ana.signer()).unwrap();
    assert_eq!(ask(&Proof::Device(login)).0, 403);
    // What is no request at all is said to be one without a word of what was sent.
    let nonsense = json!({ "audience": core, "secret": "s3cret" });
    let answer = call(
        ureq::post(&format!("{}{}", bed.url, say::TOKEN)),
        Some(&nonsense),
    );
    assert_eq!(answer.0, 400);
    assert!(!answer.1.to_string().contains("s3cret"), "{}", answer.1);
}

// --- Whose it is

#[test]
fn an_account_is_said_to_be_behind_a_computer_on_the_services_word_alone() {
    let bed = bed("account", "", "");
    let (josh, sarah) = (bed.member("josh-laptop", 2), bed.member("sarah-laptop", 3));
    let refused = |seat: Value, by: &SigningKey| {
        let answer = sign_in(&bed, &josh, &[Read], Some(signed(by, &seat)));
        assert_eq!(answer.0, 403, "{}", answer.1);
        why(&answer).to_string()
    };
    let good = seat(&bed, &josh, "a7");
    let change = |name: &str, to: Value| {
        let mut seat = good.clone();
        seat[name] = to;
        seat
    };
    let other = SigningKey::generate().unwrap();
    assert!(refused(good.clone(), &other).ends_with("the grant's signature does not verify"));
    for (name, to, says) in [
        ("core", json!("ab".repeat(32)), "it is for another core"),
        ("exp", json!(1), "it has expired or lives too long"),
        (
            "exp",
            json!(seconds(SystemTime::now()) + 86_400),
            "it has expired or lives too long",
        ),
        (
            "aud",
            json!("something else"),
            "it is not about somebody who joins",
        ),
        ("seat", json!(false), "it is not about somebody who joins"),
        ("account", json!(""), "it is not about somebody who joins"),
    ] {
        let why = refused(change(name, to), &service());
        assert!(why.ends_with(says), "{name}: {why}");
    }
    // It is about sarah's key. Josh cannot make himself her with it.
    let answer = sign_in(
        &bed,
        &josh,
        &[Read],
        Some(signed(&service(), &seat(&bed, &sarah, "s1"))),
    );
    assert_eq!((answer.0, why(&answer)), (403, ANOTHER_KEY));
    assert_eq!(bed.one("SELECT COUNT(*) FROM member_accounts"), 0);

    // With one of his own he is who the service says, now and without it later.
    let first = signed_in(&bed, &josh, &[Read], Some(signed(&service(), &good)));
    for reply in [first, signed_in(&bed, &josh, &[Read], None)] {
        let links = links(&reply.chain);
        assert_eq!(links[1], (Kind::Person, Method::Account, "a7"));
        let [person] = &reply.vouched[..] else {
            panic!("{:?}", reply.vouched)
        };
        let person = said::of_texts(person.clone());
        let shown = said::shown(&bed.ana.id, &person).unwrap();
        assert_eq!(
            (person.kind.as_str(), person.name.as_str()),
            ("person", "a7")
        );
        assert_eq!(person.vouched.as_ref().unwrap().issuer, bed.url);
        assert_eq!(shown.of, josh.key());
        assert_eq!(shown.by.as_slice(), reply.server_key.as_bytes());
        assert_eq!(shown.said["login"], "a7-login");
    }
    assert_eq!(
        bed.one("SELECT COUNT(*) FROM member_accounts WHERE account = 'a7'"),
        1
    );
}

#[test]
fn a_member_who_joins_with_an_account_is_found_by_it() {
    let bed = bed("joins", "", "");
    let josh = bed.key(2);
    let join = |invite: &str, token: &str, seat: Option<Value>| {
        let token_hash = wire::token_hash(token);
        let body = wire::Join {
            core: bed.ana.id.0,
            token_hash,
            key: josh.key(),
            address: bed.url.clone(),
            proof: josh.prove(&bed.url, &token_hash),
            account: seat.map(|seat| signed(&service(), &seat)),
        };
        bed.post("/v2/join", invite, &body)
    };
    assert_eq!(bed.invite("josh-laptop", "an invite", 1).0, 200);
    let other = seat(&bed, &bed.key(3), "s1");
    let refused = join("an invite", "josh", Some(other));
    assert_eq!((refused.0, why(&refused)), (403, ANOTHER_KEY));
    assert_eq!(
        join("an invite", "josh", Some(seat(&bed, &josh, "a7"))).0,
        200
    );
    let account = "SELECT COUNT(*) FROM member_accounts a JOIN members m USING (token_hash)
                    WHERE a.account = 'a7' AND m.label = 'josh-laptop'";
    assert_eq!(bed.one(account), 1);
}

/// The same key signs both, and the one must not do for the other.
#[test]
fn whoever_may_join_a_core_may_not_make_one() {
    let bed = bed("grant", "", "");
    let sarah = Ledger::new(5, "sarah/notes");
    let grant = |payload: &Value| {
        let body = serde_json::to_value(sarah.share("sarah's token", &bed.url)).unwrap();
        let grant = format!("Grant {}", signed(&service(), payload));
        let req = ureq::post(&format!("{}/v2/cores", bed.url));
        call(req.set("authorization", &grant), Some(&body))
    };
    let mut payload = seat(&bed, &sarah.sealer(), "s1");
    payload["core"] = "sarah/notes".into();
    let refused = grant(&payload);
    assert_eq!(refused.0, 401);
    assert!(
        why(&refused).ends_with("the grant is for another service"),
        "{}",
        refused.1
    );
    // The grant itself says whose core it is, and so whose the computer is that made it.
    payload.as_object_mut().unwrap().remove("seat");
    payload["login"] = "sarah".into();
    assert_eq!(grant(&payload), (200, json!({})));
    let known = "SELECT COUNT(*) FROM member_accounts WHERE account = 's1' AND login = 'sarah'";
    assert_eq!(bed.one(known), 1);
}

// --- A company's login, and the rules

const LOGIN: &str = "https://login.acme.example";

/// The settings that trust tokens of the company's login, with its key in them.
fn trusts_login() -> String {
    let key = base64url(service().verifying_key().as_bytes());
    format!(
        "[[issuer]]\npreset = 'custom'\nissuer = '{LOGIN}'\nkind = 'person'\n\
         attributes = ['email']\nrequire = {{}}\n\
         jwks = '{{\"keys\":[{{\"kty\":\"OKP\",\"crv\":\"Ed25519\",\"kid\":\"k\",\"x\":\"{key}\"}}]}}'\n"
    )
}

/// A token of the company's login for somebody.
fn token_of(bed: &Bed, sub: &str) -> Proof {
    let now = seconds(SystemTime::now());
    let part = |of: Value| base64url(of.to_string().as_bytes());
    let claims = json!({
        "iss": LOGIN, "aud": bed.url, "sub": sub, "iat": now, "exp": now + 600,
        "email": format!("{sub}@acme.example"), "email_verified": true,
        "jti": hex(crag_crypto::random::<16>().unwrap().expose()),
    });
    let start = format!(
        "{}.{}",
        part(json!({"alg": "EdDSA", "kid": "k"})),
        part(claims)
    );
    let signature = service().sign(Message::external(start.as_bytes()));
    Proof::Token(format!("{start}.{}", base64url(&signature)))
}

#[test]
fn a_companys_login_says_whose_a_computer_is() {
    let bed = bed("login", &trusts_login(), "");
    let josh = bed.member("josh-laptop", 2);
    let core = bed.ana.id.to_string();
    let ask = |subject: &Proof, actor: Option<&Proof>, rights: &[Action]| {
        send(&bed, TokenRequest::new(&core, rights, subject, actor), None)
    };
    let person = token_of(&bed, "josh");
    let (status, said) = ask(&person, Some(&login(&bed, &josh)), &[Read]);
    assert_eq!(status, 200, "{said}");
    let reply: SignedIn = serde_json::from_value(said).unwrap();
    let person = said::of_texts(reply.vouched[0].clone());
    assert_eq!(person.name, "josh");
    let shown = said::shown(&bed.ana.id, &person).unwrap();
    assert_eq!(shown.said["email"], "josh@acme.example");
    assert_eq!(shown.of, josh.key());

    // Without a computer nobody's key is meant, and nothing is signed about one.
    let (status, said) = ask(&token_of(&bed, "sarah"), None, &[Read]);
    assert_eq!(status, 200, "{said}");
    let reply: SignedIn = serde_json::from_value(said).unwrap();
    assert!(reply.vouched.is_empty());
    // She reads what the server has, sealed. To write takes the key of a member.
    let token = reply.access_token;
    assert_eq!(bed.page(&token, 0).entries.len(), 0);
    let stranger = bed.key(8);
    assert_eq!(bed.push(&token, &stranger, &[]).0, 403);
}

/// The body of a request can take a minute to come, and its sender can have been removed
/// in it.
#[test]
fn whoever_was_removed_meanwhile_changes_nothing_any_more() {
    let mut bed = bed("meanwhile", "", "");
    let josh = bed.member("josh-laptop", 2);
    let who = |token: &str, is_owner| Member {
        core: 1,
        id: bed.ana.id.0,
        name: "acme/backend".into(),
        label: String::new(),
        is_owner,
        acting: None,
        only_reads: false,
        who: Who {
            token: wire::token_hash(token),
            account: String::new(),
        },
    };
    let (owner, member) = (who(OWNER, true), who("josh-laptop", false));
    let posing = who("josh-laptop", true);
    assert!(begin_as(&mut bed.db, &owner).is_ok());
    assert!(begin_as(&mut bed.db, &member).is_ok());
    assert!(begin_as(&mut bed.db, &posing).is_err());
    let removed = "UPDATE members SET revoked_at = '2026-01-01'";
    bed.db.execute(removed, []).unwrap();
    assert!(begin_as(&mut bed.db, &owner).is_err());
    assert!(begin_as(&mut bed.db, &member).is_err());
    drop(josh);
}

/// The rules let whoever signs in append, and what that takes is a key of a member. Taking
/// words away takes a seat as well: the ids are there for all to read.
#[test]
fn who_signs_in_without_a_seat_takes_no_words_away() {
    let bed = bed("no-seat", &trusts_login(), "");
    let sealer = bed.ana.sealer();
    bed.registers(OWNER, &sealer);
    let sealed = bed.ana.sealed(0, 0);
    assert_eq!(bed.push(OWNER, &sealer, &sealed).0, 200);
    let core = bed.ana.id.to_string();
    let request = TokenRequest::new(&core, &[Read, Append], &token_of(&bed, "sarah"), None);
    let (status, said) = send(&bed, request, None);
    assert_eq!(status, 200, "{said}");
    let reply: SignedIn = serde_json::from_value(said).unwrap();
    assert!(reply.scope.contains("append"), "{}", reply.scope);
    let whole = "SELECT COUNT(*) FROM entries WHERE payload IS NOT NULL";
    let before = bed.one(whole);
    assert!(before > 0);
    let forget = |token: &str| {
        let ids = sealed.iter().map(|one| wire::EntryId(one.id.0)).collect();
        let core = bed.ana.id.0;
        bed.post("/v2/forget", token, &wire::Forget { core, ids })
    };
    let refused = forget(&reply.access_token);
    assert_eq!(refused.0, 403, "{refused:?}");
    assert!(why(&refused).contains("only a member"));
    let josh = bed.key(2);
    assert_eq!(
        bed.register(&reply.access_token, &josh, &reply.access_token)
            .0,
        403
    );
    assert_eq!(bed.one(whole), before);
    // A member may.
    assert_eq!(forget(OWNER).0, 200);
    assert_eq!(bed.one(whole), 0);
}

#[test]
fn the_operators_rules_decide_who_signs_in_for_what() {
    let rules = "
        @id(\"nobody-reads-but-josh\")
        forbid (principal, action == Crag::Action::\"read\", resource)
        unless { principal in Crag::Person::\"josh\" };";
    let bed = bed("rules", &trusts_login(), rules);
    let core = bed.ana.id.to_string();
    let ask = |sub: &str| {
        let person = token_of(&bed, sub);
        send(&bed, TokenRequest::new(&core, &[Read], &person, None), None)
    };
    assert_eq!(ask("josh").0, 200);
    let refused = ask("sarah");
    assert_eq!(
        (refused.0, why(&refused)),
        (403, "the rules do not allow read")
    );
    // A member's own token is not asked: joining is what let it in.
    let josh = bed.member("laptop-2", 2);
    assert_eq!(bed.get("/v2/keys", "laptop-2", &[]).0, 200);
    assert_eq!(sign_in(&bed, &josh, &[Read], None).0, 403);
}

#[test]
fn settings_that_cannot_work_stop_the_server() {
    let dir = std::env::temp_dir().join(format!("crag-signs-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let open = |url: Option<&str>, trust: &str, rules: &str| {
        let setup = Setup {
            data: &dir,
            url,
            admin: Some(ADMIN),
        };
        Identity::with(&setup, trust, rules).map(|made| made.0.is_some())
    };
    let url = Some("https://cores.example");
    assert!(open(url, &trusts_login(), "").unwrap());
    assert!(
        !open(None, "", "").unwrap(),
        "nobody signs in, and that is no error"
    );
    for (url, trust, rules, says) in [
        (None, "x", "", "need CRAG_SERVE_URL"),
        (url, "x", "", "CRAG_SERVE_TRUST"),
        (
            url,
            "",
            "permit (principal, action, resource);",
            "CRAG_SERVE_RULES",
        ),
    ] {
        let why = format!("{:#}", open(url, trust, rules).unwrap_err());
        assert!(why.contains(says), "{why}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_server_without_an_address_signs_nobody_in() {
    let bed = Bed::new("no-address");
    let (status, said) = call(ureq::get(&format!("{}{}", bed.url, say::CHALLENGE)), None);
    assert_eq!(
        (status, &said["error"]),
        (404, &json!("nobody signs in to this server"))
    );
}

// --- One more owner

#[test]
fn an_owner_makes_the_holder_of_an_open_invite_an_owner_too() {
    let bed = bed("owners", "", "");
    bed.member("josh-laptop", 2);
    let says = |token: &str, label: &str| {
        let body = say::CoOwner {
            core: bed.ana.id.0,
            label: label.into(),
        };
        bed.post(say::OWNERS, token, &body)
    };
    // Josh cannot make himself one, or anybody.
    assert_eq!(bed.invite("desktop", "an invite", 1).0, 200);
    assert_eq!(says("josh-laptop", "desktop").0, 403);
    assert_eq!(says("an invite", "desktop").0, 401);
    // Who is in already does not become one.
    assert_eq!(says(OWNER, "josh-laptop").0, 409);
    assert_eq!(says(OWNER, "desktop").0, 200);
    assert_eq!(bed.join("an invite", "desktop", &bed.key(3)).0, 200);
    assert_eq!(bed.get("/v2/events", "desktop", &[]).0, 200);
    assert_eq!(bed.get("/v2/events", "josh-laptop", &[]).0, 403);

    // The desktop takes the first one out, which is what it is for. It cannot end itself.
    let body = wire::Rotate {
        core: bed.ana.id.0,
        envelopes: Vec::new(),
        end: vec!["laptop".into(), "desktop".into()],
    };
    assert_eq!(
        bed.post("/v2/rotate", "desktop", &body),
        (200, json!({ "removed": ["laptop"] }))
    );
    assert_eq!(bed.get("/v2/events", OWNER, &[]).0, 401);
    assert_eq!(bed.get("/v2/keys", "josh-laptop", &[]).0, 200);
}

/// What was said of an invite ends with it.
#[test]
fn a_new_invite_under_an_old_name_makes_no_owner() {
    let bed = bed("again", "", "");
    let body = say::CoOwner {
        core: bed.ana.id.0,
        label: "desktop".into(),
    };
    assert_eq!(bed.invite("desktop", "one", 1).0, 200);
    assert_eq!(bed.post(say::OWNERS, OWNER, &body).0, 200);
    // The owner takes it back, by changing the key.
    assert_eq!(bed.rotate(OWNER, 1, &[]).0, 200);
    assert_eq!(bed.invite("desktop", "two", 2).0, 200);
    assert_eq!(bed.join("two", "desktop", &bed.key(3)).0, 200);
    assert_eq!(bed.get("/v2/events", "desktop", &[]).0, 403);
}

// --- What each part of it does alone

fn acting(rights: &[Action]) -> Caller {
    let link = ChainLink::self_asserted(Kind::Person, "sarah");
    Caller::Member(Member {
        core: 1,
        id: [7; 32],
        name: "acme/backend".into(),
        label: "laptop".into(),
        is_owner: true,
        only_reads: false,
        acting: Some(Arc::new(Acting {
            chain: PrincipalChain::new(vec![link]).unwrap(),
            rights: rights.to_vec(),
            policies: vec![],
        })),
        who: Who {
            token: [1; 32],
            account: String::new(),
        },
    })
}

/// Somebody can have been taken back since they left: what they got after that
/// stands.
#[test]
fn an_accounts_members_are_found_by_when_it_got_them() {
    let mut db = open_db(std::path::Path::new(":memory:")).unwrap();
    let tx = db.transaction().unwrap();
    let start = stamp::now_micros();
    for (core, label, token) in [(1, "laptop", [1; 32]), (2, "desktop", [2; 32])] {
        tx.execute(
            "INSERT INTO members (token_hash, core, label, created_at) VALUES (?1, ?2, ?3, '')",
            params![token, core, label],
        )
        .unwrap();
        assert!(belongs_to(&tx, core, &token, ("josh", None), None).is_ok());
    }
    let later = stamp::now_micros() + 1;
    let found = |core, account: &str, before| {
        let found = members_of(&tx, core, account, before);
        found.unwrap_or_else(|why| panic!("{}", why.1))
    };
    assert_eq!(found(1, "josh", later), [([1; 32], "laptop".into())]);
    assert_eq!(found(1, "josh", start), []);
    assert_eq!(found(1, "sarah", later), []);
    // Signing in says it again, and that is no later than it was.
    assert!(belongs_to(&tx, 1, &[1; 32], ("josh", Some("josh-m")), None).is_ok());
    assert_eq!(found(1, "josh", later).len(), 1);
    // A computer that changes hands is somebody else's from then on.
    assert!(belongs_to(&tx, 1, &[1; 32], ("sarah", None), None).is_ok());
    assert_eq!(found(1, "josh", stamp::now_micros() + 1), []);
    let login = "SELECT login FROM member_accounts WHERE account = 'sarah'";
    let login: Option<String> = tx.query_row(login, [], |r| r.get(0)).unwrap();
    assert_eq!(login, None, "his name does not become hers");
    tx.execute("UPDATE members SET revoked_at = ''", [])
        .unwrap();
    assert_eq!(found(2, "josh", later), []);
}

#[test]
fn whoever_signed_in_may_do_what_was_granted_and_no_more() {
    let may = |caller: &Caller, path: &str| allows(caller, path).map_err(|why| why.0);
    let reads = acting(&[Action::Read]);
    assert_eq!(may(&reads, "/v2/pull"), Ok(()));
    for path in ["/v2/push", "/v2/cores/delete", "/v2/owners", "/v2/anything"] {
        assert_eq!(may(&reads, path), Err(StatusCode::FORBIDDEN), "{path}");
    }
    let owns = acting(&[Action::Read, Action::Append, Action::Admin]);
    assert_eq!(may(&owns, "/v2/rotate"), Ok(()));
    // What anybody may ask without a token at all they may ask with theirs.
    for path in [
        "/v2/log/about",
        "/v2/log/checkpoint",
        "/v2/challenge",
        "/v2/token",
    ] {
        assert_eq!(may(&reads, path), Ok(()), "{path}");
    }
    // A token of its own is asked by each call.
    assert_eq!(may(&Caller::Admin, "/v2/push"), Ok(()));
}
