//! Whose a computer is said to be, from the login to what the others are shown, and
//! what a server or a member gets by lying about it.

use super::super::tests::{Bed, Machine};
use super::*;
use crate::account::{Linked, FOR_TEST};
use crate::serve::signs_in_for_test;
use crate::sync::devices;
use crag_core::record::{self, WriterSeen};
use crag_crypto::encoding::base64url;
use crag_crypto::Message;
use rusqlite::params;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

fn service() -> SigningKey {
    SigningKey::from_seed(&[90; 32]).unwrap()
}

/// A server that signs people in and works with the account service.
fn signs_in(name: &str) -> Bed {
    let dir = std::env::temp_dir().join(format!("crag-who-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let accounts = Some(service().verifying_key());
    let url = signs_in_for_test(&dir.join("cores.db"), accounts, "", "");
    Bed { dir, url }
}

/// An account service that says of every computer that it is the one account's.
struct Accounts {
    url: String,
    asked: Arc<Mutex<Vec<Value>>>,
}

/// The head and the body of what was sent, all of it: a server that leaves some unread
/// resets the connection, and its reply may be lost on the way.
fn request(stream: &mut std::net::TcpStream) -> (String, String) {
    let mut said = Vec::new();
    loop {
        let mut part = [0; 4096];
        let n = stream.read(&mut part).unwrap();
        assert!(n > 0, "it hung up");
        said.extend_from_slice(&part[..n]);
        let text = String::from_utf8_lossy(&said).into_owned();
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let length = head.to_ascii_lowercase();
        let length = length.split("content-length: ").nth(1).unwrap();
        let length: usize = length.lines().next().unwrap().trim().parse().unwrap();
        if body.len() >= length {
            return (head.to_string(), body.to_string());
        }
    }
}

impl Accounts {
    fn new(account: &str, login: &str) -> Accounts {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let asked: Arc<Mutex<Vec<Value>>> = Default::default();
        let (seen, account, login) = (asked.clone(), account.to_string(), login.to_string());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let (head, body) = request(&mut stream);
                assert!(head.starts_with("POST /v1/machine/core-seat "), "{head}");
                assert!(head.contains("Bearer crag_m_test"), "{head}");
                let body: Value = serde_json::from_str(&body).unwrap();
                let now = stamp::now_micros() / 1_000_000;
                let payload = json!({
                    "aud": "crag-cores", "seat": true, "core": body["core"], "key": body["key"],
                    "account": account, "login": login, "iat": now, "exp": now + 300,
                });
                seen.lock().unwrap().push(body);
                let payload = payload.to_string().into_bytes();
                let signature = service().sign(Message::external(&payload));
                let seat = format!("{}.{}", base64url(&payload), base64url(&signature));
                let reply = json!({ "seat": seat }).to_string();
                let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", reply.len());
                stream.write_all((head + &reply).as_bytes()).unwrap();
            }
        });
        Accounts { url, asked }
    }

    /// Runs `f` on a machine that is linked to it, as `crag login` leaves one.
    fn linked<T>(&self, f: impl FnOnce() -> T) -> T {
        let linked = Linked {
            api: self.url.clone(),
            token: "crag_m_test".into(),
            ..Linked::default()
        };
        FOR_TEST.set(Some(linked));
        let done = f();
        FOR_TEST.set(None);
        done
    }
}

/// Syncs as if the hour since the last sign-in was over.
fn sync_later(m: &Machine) {
    identity::ask_again(&m.conn).unwrap();
    m.synced();
}

fn identities(m: &Machine) -> i64 {
    m.one(
        "SELECT COUNT(*) FROM record_entries WHERE core = ?1 AND kind = 6",
        m.core(),
    )
}

/// What the holder of a seat is shown as.
pub(in crate::sync) fn seen(m: &Machine, label: &str) -> WriterSeen {
    let seats = crag_core::record::writers(&m.conn, m.core()).unwrap().seats;
    let mut called = seats.into_iter().filter(|seat| seat.label == label);
    called
        .next()
        .unwrap_or_else(|| panic!("nobody is called {label}"))
}

fn links(m: &Machine) -> Vec<Link> {
    let last = identity::sign_in_of(&m.conn, m.core(), &m.remote().url);
    last.unwrap().unwrap().links
}

#[test]
fn a_ledger_from_before_says_whose_it_is_by_itself_and_only_once() {
    let bed = signs_in("before");
    let mut laptop = bed.owner();
    let desktop = bed.member(&laptop, "desktop");
    laptop.synced();
    let before = seen(&desktop, "laptop");
    assert_eq!((before.person.name, before.person.known_by), (None, None));
    let said = identities(&laptop);

    // Emily runs `crag login`, and that is all she does.
    let service = Accounts::new("a7", "emily-c");
    laptop.install.person = Some("emily-c".into());
    service.linked(|| sync_later(&laptop));
    desktop.synced();
    let person = seen(&desktop, "laptop").person;
    assert_eq!(person.name.as_deref(), Some("emily-c"));
    assert_eq!(person.named_by.as_deref(), Some(bed.url.as_str()));
    assert_eq!(person.known_by.as_deref(), Some(bed.url.as_str()));
    assert_eq!(identities(&laptop), said + 1);
    // The service was asked about this core and this key.
    let asked = service.asked.lock().unwrap().clone();
    let key = laptop.remote().key.unwrap();
    let key = format!("ed25519:{}", crag_crypto::encoding::hex(&key));
    assert_eq!(
        asked,
        [json!({ "core": laptop.remote().id.to_string(), "key": key })]
    );

    // Each sign-in proves it anew, and the record says it once.
    for _ in 0..3 {
        service.linked(|| sync_later(&laptop));
    }
    assert_eq!(service.asked.lock().unwrap().len(), 4);
    assert_eq!(identities(&laptop), said + 1);

    // Her other computer is linked to the same account: the server says so of both.
    service.linked(|| sync_later(&desktop));
    laptop.synced();
    let person = seen(&laptop, "desktop").person;
    assert_eq!(person.also_says_server, ["laptop"]);
    assert_eq!(
        person.also,
        [] as [String; 0],
        "neither said so of the other"
    );

    // Somebody else gets the desktop.
    let other = Accounts::new("s1", "sarah");
    other.linked(|| sync_later(&desktop));
    laptop.synced();
    let person = seen(&laptop, "desktop").person;
    assert_eq!(person.name.as_deref(), Some("sarah"));
    assert_eq!(person.also_says_server, [] as [String; 0]);
    laptop.assert_verifies();
}

/// Whoever is to be asked first is a person, so that is who the others are told. Where
/// only they say the name, the one the owner gave their computer stands beside it.
#[test]
fn whoever_asks_to_be_asked_first_is_called_by_their_name() {
    let bed = signs_in("asks-first");
    let laptop = bed.owner();
    let desktop = bed.member(&laptop, "desktop");
    let words = "Prices include tax.";
    let new = record::NewAsk {
        note: laptop.save("tax", words),
        first: true,
        how: Some("typed"),
        harness: None,
        session: None,
        words: None,
    };
    record::ask(&laptop.conn, &laptop.install, &new).unwrap();
    laptop.synced();
    desktop.synced();
    let note = desktop.one("SELECT id FROM insights WHERE content = ?1", words);
    let asks = |m: &Machine, note: i64| {
        let found = record::asked_first(&m.conn, &[note]).unwrap();
        let who = found[&note].iter().map(|asker| asker.shown().to_string());
        who.collect::<Vec<_>>()
    };
    assert_eq!(asks(&desktop, note), ["laptop"]);

    identity::call_me(&laptop.conn, Some("Emily Carter")).unwrap();
    laptop.save("other", "Something else.");
    laptop.synced();
    desktop.synced();
    assert_eq!(asks(&desktop, note), ["Emily Carter (laptop)"]);

    let service = Accounts::new("a7", "emily-c");
    service.linked(|| sync_later(&laptop));
    desktop.synced();
    assert_eq!(asks(&desktop, note), ["emily-c"]);
    let login = seen(&desktop, "laptop").person.login;
    assert_eq!(login.as_deref(), Some("emily-c"));
    // On her own computer it is hers, and nobody looks for her name.
    let own = &record::asked_first(&laptop.conn, &[new.note]).unwrap()[&new.note][0];
    assert!(own.own && own.person.is_none(), "{own:?}");

    // An owner can have nobody named.
    let core = laptop.remote().id;
    identity::show_people(&laptop.conn, &core, false).unwrap();
    laptop.save("other", "And something else.");
    laptop.synced();
    desktop.synced();
    assert_eq!(asks(&desktop, note), ["laptop"]);
}

#[test]
fn between_two_sign_ins_a_sync_asks_nobody() {
    let bed = signs_in("hour");
    let laptop = bed.owner();
    let service = Accounts::new("a7", "emily-c");
    service.linked(|| {
        for _ in 0..4 {
            laptop.synced();
        }
    });
    assert_eq!(service.asked.lock().unwrap().len(), 1);
    let last = identity::sign_in_of(&laptop.conn, laptop.core(), &bed.url);
    let last = last.unwrap().unwrap();
    let key = laptop.remote().key.unwrap();
    assert!(!last.is_due(&key) && last.is_due(&[0; 32]));
    // A clock that was a year ahead when it was written keeps nobody waiting for a year.
    let mut wrong = last;
    wrong.next_at = stamp::iso_of_micros(stamp::now_micros() + 365 * 86_400_000_000);
    assert!(wrong.is_due(&key));
}

/// A company runs a server that signs nobody in. Everything else works, and it is not
/// asked at every sync.
#[test]
fn a_server_that_signs_nobody_in_takes_nothing_away() {
    let bed = Bed::new("nobody");
    let laptop = bed.owner();
    laptop.synced();
    let last = identity::sign_in_of(&laptop.conn, laptop.core(), &bed.url);
    let last = last.unwrap().unwrap();
    assert_eq!((last.links.len(), last.why), (0, None));
    let in_20_hours = stamp::iso_of_micros(stamp::now_micros() + 20 * 3_600_000_000);
    assert!(last.next_at > in_20_hours);
}

// --- What is not believed

#[test]
fn a_server_that_changes_its_key_is_not_believed() {
    let bed = signs_in("pinned");
    let laptop = bed.owner();
    let service = Accounts::new("a7", "emily-c");
    service.linked(|| laptop.synced());
    let before = links(&laptop);
    assert_eq!(before.len(), 1);
    // The laptop saw another key first: whoever answers now is not that server.
    let sql = "UPDATE core_sign_ins SET server_key = ?1";
    laptop.conn.execute(sql, [[7u8; 32]]).unwrap();
    service.linked(|| sync_later(&laptop));
    assert_eq!(links(&laptop), before, "what it had stays");
    let why = devices::trouble(&laptop.conn, &laptop.remote())
        .unwrap()
        .unwrap();
    assert!(
        why.contains("vouches with another key than before"),
        "{why}"
    );
    // The one who runs it had lost the key, and told her so. She says that this one is it.
    let remote = laptop.remote();
    identity::take_server_key(&laptop.conn, laptop.core(), &remote.url).unwrap();
    service.linked(|| laptop.synced());
    let last = identity::sign_in_of(&laptop.conn, laptop.core(), &remote.url);
    let last = last.unwrap().unwrap();
    assert!(last.server_key.is_some_and(|key| key != [7; 32]));
    assert_eq!((last.links.len(), last.why), (1, None));
    assert_eq!(devices::trouble(&laptop.conn, &remote).unwrap(), None);
}

/// A member signs what it likes as its identity. Only what it can show counts.
#[test]
fn a_member_cannot_say_that_a_server_vouches_for_it() {
    let bed = signs_in("forged");
    let laptop = bed.owner();
    let josh = bed.member(&laptop, "josh");
    let service = Accounts::new("a7", "emily-c");
    service.linked(|| sync_later(&laptop));
    let id = laptop.remote().id;

    // The proof is of a key josh made and calls the server's.
    let forger = SigningKey::generate().unwrap();
    let claim = identity::Claim {
        kind: "person",
        name: "a7",
        issuer: &bed.url,
        how: identity::ACCOUNT,
        said: &BTreeMap::from([("login".into(), "emily-c".into())]),
        digest: [0; 32],
    };
    let forged = identity::vouch(&id, &josh.remote().key.unwrap(), &claim, &forger).unwrap();
    // The other is the real one of emily's laptop.
    let hers = links(&laptop).remove(0);
    for link in [forged, hers] {
        let texts = serde_json::to_string(&[identity::as_texts(&link)]).unwrap();
        let sql = "UPDATE core_sign_ins SET links = ?1, next_at = ?2";
        let later = stamp::iso_of_micros(stamp::now_micros() + 12 * 3_600_000_000);
        josh.conn.execute(sql, [texts, later]).unwrap();
        josh.synced();
        laptop.synced();
        let shown = seen(&laptop, "josh");
        assert_eq!(shown.unproven, [link]);
        assert_eq!((shown.person.name, shown.person.known_by), (None, None));
        assert_eq!(shown.person.also_says_server, [] as [String; 0]);
        assert_eq!(
            seen(&laptop, "laptop").person.also_says_server,
            [] as [String; 0]
        );
    }
}

/// The server cannot be kept from lying about whose a computer is. It is shown as its
/// word, beside the name the owner gave, and never as what the computers say themselves.
#[test]
fn a_server_that_lies_is_shown_as_the_one_who_says_it() {
    let bed = signs_in("lies");
    let laptop = bed.owner();
    let josh = bed.member(&laptop, "josh");
    let service = Accounts::new("a7", "emily-c");
    service.linked(|| sync_later(&laptop));
    let sql = "INSERT INTO member_accounts (token_hash, core, account, since, login)
               SELECT token_hash, core, 'a7', '', 'emily-c' FROM members WHERE label = ?1";
    bed.db().execute(sql, params!["josh"]).unwrap();
    sync_later(&josh);
    laptop.synced();
    let shown = seen(&laptop, "josh");
    assert_eq!(shown.label, "josh");
    assert_eq!(shown.person.named_by.as_deref(), Some(bed.url.as_str()));
    assert_eq!(shown.person.also, [] as [String; 0]);
    assert_eq!(shown.person.also_says_server, ["laptop"]);
}

/// Whoever was removed keeps what they had and says nothing new.
#[test]
fn a_removed_member_is_vouched_for_no_more() {
    let bed = signs_in("gone");
    let laptop = bed.owner();
    let josh = bed.member(&laptop, "josh");
    laptop.remove("josh").unwrap();
    let service = Accounts::new("a7", "emily-c");
    identity::ask_again(&josh.conn).unwrap();
    assert!(service.linked(|| josh.sync()).is_err());
    laptop.synced();
    assert!(seen(&laptop, "josh").is_removed);
    assert_eq!(seen(&laptop, "josh").person.known_by, None);
    let sessions = "SELECT COUNT(*) FROM sessions s JOIN members m ON m.token_hash = s.member
                     WHERE m.label = 'josh'";
    let sessions: i64 = bed.db().query_row(sessions, [], |r| r.get(0)).unwrap();
    assert_eq!(sessions, 0);
}

/// Whoever runs a server would sign in with it at the one it was made for.
#[test]
fn a_company_token_is_shown_only_to_the_server_it_names() {
    let token = |aud: Value| {
        let claims = json!({ "iss": "https://login.acme.example", "aud": aud });
        format!("e30.{}.c2ln", base64url(claims.to_string().as_bytes()))
    };
    let (ours, other) = ("https://cores.acme.example", "https://cores.evil.example");
    assert!(is_for(&token(json!(ours)), ours));
    assert!(is_for(&token(json!([other, format!("{ours}/")])), ours));
    for aud in [
        json!(other),
        json!([other]),
        json!(null),
        json!([]),
        json!({}),
    ] {
        assert!(!is_for(&token(aud), ours));
    }
    assert!(!is_for("no token at all", ours) && !is_for("a.b.c", ours));
}

/// Somebody who is logged in and is not in the team is told that, and not to log in.
#[test]
fn whoever_the_account_service_refuses_reads_its_reason() {
    let answers = |status: &'static str, body: &'static str| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap().0;
            request(&mut stream);
            let length = body.len();
            let reply = format!("HTTP/1.1 {status}\r\ncontent-length: {length}\r\n\r\n{body}");
            stream.write_all(reply.as_bytes()).unwrap();
        });
        ask_for_seat(&url, "t", "c", "k")
    };
    let why = "these notes belong to Harbor, and you are not in that team";
    let refused = answers(
        "403 Forbidden",
        r#"{"error":"these notes belong to Harbor, and you are not in that team"}"#,
    );
    let refused = format!("{:#}", refused.unwrap_err());
    assert!(refused.contains(why), "{refused}");
    // A service that has a bad day, or knows nothing of the core, is no refusal.
    for status in ["500 Internal Server Error", "404 Not Found"] {
        assert_eq!(answers(status, "{}").unwrap(), None, "{status}");
    }
    let seat = answers("200 OK", r#"{"seat":"s"}"#).unwrap();
    assert_eq!(seat.as_deref(), Some("s"));
}
