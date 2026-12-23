//! The whole of it at once, as a company has it: a shared core whose entries say who they
//! are from, are sealed with the team's keys, are on the public list, and are locked by a
//! key the company holds, with an event in the feed for each thing that happens.
//!
//! Emily has a laptop and a desktop, and Josh has a laptop. The server is honest for as
//! long as nothing else is said.

use super::public_log::proof;
use super::tests::{same, why, Bed, Between, Machine};
use super::*;
use crate::account::{Linked, FOR_TEST};
use crate::serve::{Cloud, Nearby, Whole, ADMIN, AWS};
use crag_core::record::WriterSeen;
use crag_core::words::one_line;
use crag_crypto::encoding::base64url;
use crag_crypto::Message;
use crag_record::seal::Envelope;
use std::io::Write as _;
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};

const EMILY: &str = "crag_m_emily";
const JOSH: &str = "crag_m_josh";

// --- crag.sh

/// The account service, as far as a machine or a server asks it something. A machine's
/// token says whose it is.
struct CragSh {
    url: String,
    said: Arc<Said>,
}

struct Said {
    /// Where cores are shared.
    server: Mutex<String>,
    /// Whether the company's plan runs.
    is_paid: Mutex<bool>,
    /// Who left the company. It says nothing of their computers any more.
    left: Mutex<Vec<&'static str>>,
    /// What the server told it.
    news: Mutex<Vec<Value>>,
}

fn crag_shs_key() -> SigningKey {
    SigningKey::from_seed(&[90; 32]).unwrap()
}

/// `<payload>.<signature>`, as a grant and a seat are.
fn signed(mut said: Value) -> String {
    let now = stamp::now_micros() / 1_000_000;
    said["aud"] = "crag-cores".into();
    said["iat"] = now.into();
    said["exp"] = (now + 300).into();
    let said = said.to_string().into_bytes();
    let signature = crag_shs_key().sign(Message::external(&said));
    format!("{}.{}", base64url(&said), base64url(&signature))
}

impl CragSh {
    fn new(server: &str) -> CragSh {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let said = Arc::new(Said {
            server: Mutex::new(server.into()),
            is_paid: Mutex::new(true),
            left: Mutex::default(),
            news: Mutex::default(),
        });
        let says = said.clone();
        std::thread::spawn(move || {
            for asked in listener.incoming() {
                let says = says.clone();
                std::thread::spawn(move || says.answer(asked.unwrap()));
            }
        });
        CragSh { url, said }
    }

    /// Runs `f` on a machine that somebody has linked to their account.
    fn on<T>(&self, whose: &str, f: impl FnOnce() -> T) -> T {
        FOR_TEST.set(Some(Linked {
            api: self.url.clone(),
            token: whose.into(),
            ..Linked::default()
        }));
        let done = f();
        FOR_TEST.set(None);
        done
    }

    /// What it was told, each in a few words.
    fn heard(&self) -> Vec<String> {
        let news = self.said.news.lock().unwrap();
        let words = |event: &Value| {
            let text = |key: &str| event[key].as_str().unwrap_or("-").to_string();
            ["action", "member", "by"].map(text).join(" ")
        };
        news.iter().map(words).collect()
    }
}

impl Said {
    fn answer(&self, mut asked: TcpStream) -> Option<()> {
        let (mut all, mut piece) = (Vec::new(), [0; 64 << 10]);
        let (head, body) = loop {
            let n = asked.read(&mut piece).ok().filter(|n| *n > 0)?;
            all.extend(&piece[..n]);
            let text = String::from_utf8_lossy(&all).into_owned();
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            let head = head.to_string();
            let mut lines = head.lines().map(str::to_ascii_lowercase);
            let length = lines.find_map(|line| Some(line.strip_prefix("content-length: ")?.into()));
            let length = length.map_or(0, |n: String| n.parse().unwrap());
            if body.len() >= length {
                break (head, serde_json::from_str(body).unwrap_or(Value::Null));
            }
        };
        let said = self.say(&head, body).to_string();
        let head = "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: ";
        let reply = format!("{head}{}\r\n\r\n{said}", said.len());
        asked.write_all(reply.as_bytes()).ok()
    }

    fn say(&self, head: &str, body: Value) -> Value {
        let call = head.split(" HTTP/").next().unwrap();
        let token = head.lines().find_map(|line| {
            let (name, value) = line.split_once(": ")?;
            name.eq_ignore_ascii_case("authorization").then_some(value)
        });
        let token = token.unwrap().strip_prefix("Bearer ").unwrap();
        let (account, login) = match token {
            EMILY => ("a-1", "emily-carter"),
            JOSH => ("a-2", "josh-miller"),
            _ => {
                assert_eq!(token, ADMIN, "the server shows that it is the one");
                ("", "")
            }
        };
        match call {
            "POST /v1/machine/core-grant" => json!({
                "grant": signed(json!({
                    "core": body["core"], "account": account, "login": login, "org": "acme",
                    "quota_bytes": 0,
                })),
                "server": *self.server.lock().unwrap(),
            }),
            "POST /v1/machine/core-seat" if self.left.lock().unwrap().contains(&account) => {
                json!({ "error": "You are not in Acme any more." })
            }
            "POST /v1/machine/core-seat" => json!({
                "seat": signed(json!({
                    "seat": true, "core": body["core"], "key": body["key"], "account": account,
                    "login": login,
                })),
            }),
            "POST /v1/cores/events" => {
                self.news.lock().unwrap().push(body);
                json!({ "ok": true })
            }
            call => {
                assert!(call.starts_with("GET /v1/cores/covered/"), "{call}");
                match *self.is_paid.lock().unwrap() {
                    true => json!({ "covered": true, "seats": true }),
                    false => json!({ "covered": false, "error": "The plan of Acme has ended." }),
                }
            }
        }
    }
}

// --- The server, and what it has

/// Everything a server wrote, in every file of its folder.
fn files(folder: &Path) -> Vec<u8> {
    let mut all = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => all.extend(files(&path)),
            false => all.extend(std::fs::read(path).unwrap_or_default()),
        }
    }
    all
}

fn has(all: &[u8], word: &str) -> bool {
    all.windows(word.len()).any(|at| at == word.as_bytes())
}

fn as_admin(server: &str, method: &str, path: &str, body: Option<Value>) -> String {
    let asked = ureq::request(method, &format!("{server}{path}"))
        .set("authorization", &format!("Bearer {ADMIN}"));
    let done = match body {
        Some(body) => asked.send_json(body),
        None => asked.call(),
    };
    match done {
        Ok(reply) => reply.into_string().unwrap(),
        Err(ureq::Error::Status(status, reply)) => {
            panic!("{path}: {status} {}", reply.into_string().unwrap())
        }
        Err(why) => panic!("{path}: {why}"),
    }
}

/// The feed of the company: the code of each event, the computer it came from, or who it is
/// by when that is none, and whose account that is.
struct Feed {
    text: String,
    events: Vec<(String, String, String)>,
}

impl Feed {
    fn of(server: &str) -> Feed {
        let text = as_admin(server, "GET", "/v1/audit?org=acme", None);
        let read = |line: &str| {
            let event: Value = serde_json::from_str(line).unwrap();
            let text = |at: &str| event.pointer(at).and_then(Value::as_str).unwrap_or("-");
            let (computer, who) = (text("/src_endpoint/name"), text("/actor/user/name"));
            let account = text("/unmapped/actor_account");
            // It is the person who is named, for the events of an account.
            match account {
                "a-1" => assert_eq!(who, "emily-carter", "{line}"),
                "a-2" => assert_eq!(who, "josh-miller", "{line}"),
                _ => {}
            }
            let by = if computer == "-" { who } else { computer };
            (
                text("/metadata/event_code").to_string(),
                by.to_string(),
                account.to_string(),
            )
        };
        let events = text.lines().map(read).collect();
        Feed { text, events }
    }

    fn has(&self, code: &str, by: &str, account: &str) -> bool {
        let is_it = |(c, b, a): &(String, String, String)| c == code && b == by && a == account;
        self.events.iter().any(is_it)
    }
}

// --- The people

struct Computer {
    m: Machine,
    whose: &'static str,
}

struct Story {
    crag_sh: CragSh,
}

impl Story {
    fn synced(&self, of: &Computer) -> Synced {
        self.crag_sh.on(of.whose, || of.m.synced())
    }

    fn sync(&self, of: &Computer) -> Result<Synced> {
        self.crag_sh.on(of.whose, || of.m.sync())
    }

    /// Everybody syncs until nobody hears anything new, and everything has its proof.
    fn all_in_step(&self, all: &[&Computer]) {
        for round in 0.. {
            assert!(round < 100, "they do not come to rest");
            let mut is_news = false;
            for of in all {
                let done = self.synced(of);
                is_news |= done.pulled + done.pushed + done.new_keys + done.list.waiting > 0;
                is_news |= !done.team.came.is_empty() || !done.team.left.is_empty();
            }
            if !is_news {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        for of in all {
            assert_eq!(of.m.keys(), all[0].m.keys());
            same(&of.m, &all[0].m);
            of.m.assert_verifies();
        }
    }
}

fn seen(m: &Machine, label: &str) -> WriterSeen {
    let seats = record::writers(&m.conn, m.core()).unwrap().seats;
    let mut called = seats.into_iter().filter(|seat| seat.label == label);
    called.next_back().unwrap()
}

fn on_the_team(bed: &Bed, m: &Machine) -> Vec<String> {
    let (id, db) = (m.remote().id, bed.db());
    let first = "SELECT first FROM team_cores WHERE core = 1";
    let first = db.query_row(first, [], |r| r.get(0)).unwrap();
    let team = wire::team::name(&id.0, first);
    let members = crag_mls::server::members(&db, &team).unwrap().into_iter();
    let mut labels: Vec<String> = members.map(|member| member.name).collect();
    labels.sort();
    labels
}

/// Everything the server gives to whoever has the token in `r`.
fn given(r: &Remote) -> Vec<Envelope> {
    let page = r.get("/v2/pull", &[("after", "0")], wire::PAGE_MAX);
    let entries = Page::read(&page.unwrap()).unwrap().entries.into_iter();
    entries.map(|(_, sealed)| sealed).collect()
}

/// Another server has the database of this one, and none of its keys.
fn stolen(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    let db = Connection::open(from.join("cores.db")).unwrap();
    let to = to.join("cores.db");
    db.execute("VACUUM INTO ?1", [to.to_string_lossy()])
        .unwrap();
}

#[test]
fn a_companys_team_from_its_first_note_to_the_day_somebody_leaves() {
    // The address everybody knows the server by. Which one answers there can change.
    let way = Between::new("http://127.0.0.1:9");
    let folder = std::env::temp_dir().join(format!("crag-whole-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let data = folder.join("server");
    std::fs::create_dir_all(&data).unwrap();
    let story = Story {
        crag_sh: CragSh::new(&way.url),
    };
    let names = ["w1.example", "w2.example", "w3.example"];
    let witnesses = names.map(Nearby::line).concat();
    let (nearby, cloud) = (Arc::new(Nearby::default()), Arc::new(Cloud::default()));
    let start = |data: &Path| {
        let whole = Whole {
            data,
            url: &way.url,
            accounts: (&story.crag_sh.url, crag_shs_key().verifying_key()),
            witnesses: &witnesses,
            nearby: nearby.clone(),
            cloud: cloud.clone(),
        };
        whole.start()
    };
    let server = start(&data);
    way.leads_to(&server);
    for name in names {
        nearby.begins(name, &data);
    }
    let people = Bed {
        dir: folder.join("people"),
        url: way.url.clone(),
    };
    let computer = |name: &str, whose| Computer {
        m: people.machine(name, &format!("clone-of-{name}")),
        whose,
    };
    let bed = Bed {
        dir: data.clone(),
        url: way.url.clone(),
    };

    // --- A company's core

    // Emily has run `crag login`. She shares the core of a repository for her company.
    let laptop = computer("emily-laptop", EMILY);
    laptop.m.make();
    laptop.m.save("prices.tax", "Prices include tax.");
    story.crag_sh.on(EMILY, || {
        let (grant, at) = grant_from_account("acme/backend").unwrap();
        let (m, core) = (&laptop.m, laptop.m.core());
        share(&m.conn, &m.install, core, &at, &grant).unwrap();
    });
    // The company names the key in its own cloud, and what is there comes under it.
    let key = json!({ "org": "acme", "key": { "aws": AWS } });
    as_admin(&server, "PUT", "/v1/admin/company-key", Some(key));

    // Her desktop comes in with one line, and owns the core too.
    let desktop = computer("emily-desktop", EMILY);
    desktop.m.clone_of(&laptop.m);
    let line = story.crag_sh.on(EMILY, || {
        let m = &laptop.m;
        devices::add(&m.conn, &m.install, "emily-desktop").unwrap()
    });
    assert_eq!(line.not, []);
    story.crag_sh.on(EMILY, || {
        let m = &desktop.m;
        for (core, done) in devices::join(&m.conn, &m.install, &line.line).unwrap() {
            done.unwrap_or_else(|why| panic!("{core}: {why:#}"));
        }
    });

    // Josh gets an invite. A computer comes into a company's core with an account.
    let josh = computer("josh-laptop", JOSH);
    josh.m.clone_of(&laptop.m);
    let invited = laptop.m.invite("josh-laptop").unwrap();
    let refused = why(josh.m.join(&invited.line));
    assert!(refused.contains("run `crag login` first"), "{refused}");
    story
        .crag_sh
        .on(JOSH, || josh.m.join(&invited.line))
        .unwrap();
    assert_eq!(josh.m.answers("prices.tax"), ["Prices include tax."]);
    let refunds = josh.m.save("refunds", "Refunds take 30 days.");
    let everybody = [&laptop, &desktop, &josh];
    story.all_in_step(&everybody);
    for of in everybody {
        assert_eq!(of.m.answers("refunds"), ["Refunds take 30 days."]);
    }

    // --- Who it is from

    // A server vouches for the account behind each computer, and that Emily's two are one
    // person's both of them say themselves.
    let hers = seen(&josh.m, "emily-laptop");
    assert_eq!(hers.person.name.as_deref(), Some("emily-carter"));
    assert_eq!(hers.person.named_by.as_deref(), Some(way.url.as_str()));
    assert_eq!(hers.person.also, ["emily-desktop"]);
    assert!(hers.unproven.is_empty() && seen(&josh.m, "emily-desktop").is_owner);
    let said = "SELECT id FROM insights WHERE content = ?1";
    let at_emilys: i64 = desktop.m.one(said, "Refunds take 30 days.");
    let signed = record::about(&desktop.m.conn, at_emilys).unwrap().signed;
    let signed = signed.unwrap();
    assert_eq!(signed.label.as_deref(), Some("josh-laptop"));
    assert_eq!(signed.person.unwrap().name.as_deref(), Some("josh-miller"));
    let told = record::told(&desktop.m.conn, at_emilys).unwrap();
    assert_eq!(
        told.as_deref(),
        Some("written by codex for josh-miller on josh-laptop"),
        "her agents know whom to ask"
    );

    // --- What the server has of it

    let team = ["emily-desktop", "emily-laptop", "josh-laptop"];
    assert_eq!(on_the_team(&bed, &laptop.m), team);
    let count = |sql: &str| -> i64 { bed.db().query_row(sql, [], |r| r.get(0)).unwrap() };
    let wrapped = "SELECT COUNT(*) FROM key_envelopes WHERE label = 'josh-laptop'";
    assert_eq!(count(wrapped), 0, "his keys come from the team");
    let unlocked = "SELECT COUNT(*) FROM entries e LEFT JOIN entry_locks l USING (seq)
                     WHERE e.payload IS NOT NULL AND l.seq IS NULL";
    assert_eq!(
        count(unlocked),
        0,
        "each is under the company's key as well"
    );
    let secret = [
        "Prices include",
        "prices.tax",
        "Refunds take",
        "refunds",
        "codex",
        "decision",
    ];
    let all = files(&data);
    for word in secret {
        assert!(!has(&all, word), "{word}");
    }
    assert!(has(&all, "josh-laptop"), "what a computer is called it has");

    // --- The public list

    let (text, broken) =
        public_log::verified(&josh.m.conn, &josh.m.install, josh.m.core()).unwrap();
    assert_eq!(broken, [] as [String; 0]);
    let text = one_line(&text);
    assert!(
        text.contains("Witnesses countersigned the list for each of them."),
        "{text}"
    );
    assert!(!text.contains("Nothing proves"), "{text}");
    // Whoever is given a page checks it without crag's memory, and without the server.
    let (page, _) = proof::of_note(&josh.m.conn, &josh.m.install, refunds, None).unwrap();
    assert!(page.contains("josh-laptop, in acme/backend"), "{page}");
    let (_, code) = proof::check_page(&page, None).unwrap();
    assert_eq!(code, 0);
    let changed = page.replacen("30 days", "14 days", 1);
    assert_eq!(proof::check_page(&changed, None).unwrap().1, 1);

    // --- The company takes its key away

    // There is a note for each of Emily's to get, and one of Josh's to send.
    josh.m.save("orders", "Orders ship on Mondays.");
    story.synced(&josh);
    cloud.off(AWS);
    josh.m.save("orders", "Orders ship on Tuesdays.");
    for of in everybody {
        let refused = why(story.sync(of));
        assert!(
            refused.contains("the key of acme/backend cannot be used now"),
            "{refused}"
        );
    }
    assert_eq!(desktop.m.answers("orders"), [] as [&str; 0]);
    assert_eq!(josh.m.answers("orders"), ["Orders ship on Tuesdays."]);
    cloud.on(AWS);
    story.all_in_step(&everybody);
    assert_eq!(desktop.m.answers("orders"), ["Orders ship on Tuesdays."]);

    // --- A server that is not honest

    // Somebody has its database, and answers in its place. They have none of its keys, so
    // nobody takes their list for the same one, or their word for whose a computer is.
    let theirs = folder.join("theirs");
    stolen(&data, &theirs);
    way.leads_to(&start(&theirs));
    for of in everybody {
        record::identity::ask_again(&of.m.conn).unwrap();
        let wrong = story.sync(of).unwrap().list.wrong.unwrap();
        assert!(
            wrong.contains("keeps another public list now, with another key"),
            "{wrong}"
        );
        let trouble = devices::trouble(&of.m.conn, &of.m.remote()).unwrap();
        let trouble = trouble.unwrap();
        assert!(
            trouble.contains("vouches with another key than before"),
            "{trouble}"
        );
        assert_eq!(seen(&of.m, "emily-laptop").person, hers.person);
    }
    way.leads_to(&server);

    // It puts somebody of its own among the members, as an owner. They get what it has,
    // which nobody can read, and no key: who is on the team is what its owners signed.
    let mallory = Remote {
        token: "mallory".into(),
        label: "mallory".into(),
        ..josh.m.remote()
    };
    let puts = "INSERT INTO members (token_hash, core, label, owner, created_at)
                VALUES (?1, 1, 'mallory', 1, '')";
    let hash = token_hash(&mallory.token);
    bed.db().execute(puts, [hash]).unwrap();
    assert!(!given(&mallory).is_empty());
    laptop
        .m
        .save("stock", "The warehouse in Reno closes in May.");
    story.all_in_step(&everybody);
    assert_eq!(on_the_team(&bed, &laptop.m), team);
    let keys = "SELECT COUNT(*) FROM key_envelopes WHERE label = 'mallory'";
    assert_eq!(count(keys), 0);

    // It says that an older key is the one to seal with.
    desktop.m.save("stock", "The warehouse in Reno stays open.");
    let says = |epoch: u32| {
        let sql = "UPDATE cores SET epoch = ?1";
        bed.db().execute(sql, [epoch]).unwrap();
    };
    let (newest, sent) = (
        desktop.m.newest(),
        count("SELECT COALESCE(MAX(seq), 0) FROM entries"),
    );
    assert!(newest > 0);
    says(newest - 1);
    assert!(story.sync(&desktop).is_err());
    assert_eq!(
        count("SELECT COALESCE(MAX(seq), 0) FROM entries"),
        sent,
        "nothing is sent for it"
    );
    says(newest);
    story.all_in_step(&everybody);

    // --- Emily loses her laptop, which made the core

    let (before, left) = (
        laptop.m.newest(),
        story.crag_sh.on(EMILY, || {
            let m = &desktop.m;
            devices::remove(&m.conn, &m.install, "emily-laptop").unwrap()
        }),
    );
    assert_eq!(left.len(), 1);
    let nobody: Vec<String> = Vec::new();
    assert_eq!(left.into_iter().next().unwrap().1.unwrap(), nobody);
    let refused = why(story.sync(&laptop));
    assert!(
        refused.contains("not a member of acme/backend any more"),
        "{refused}"
    );
    desktop.m.save("prices.tax", "Tax is added at checkout.");
    story.all_in_step(&[&desktop, &josh]);
    assert_eq!(
        on_the_team(&bed, &desktop.m),
        ["emily-desktop", "josh-laptop"]
    );
    assert_eq!(josh.m.answers("prices.tax"), ["Tax is added at checkout."]);
    assert!(seen(&josh.m, "emily-laptop").is_out);
    let new = |of: &Machine, before: u32| -> Vec<Envelope> {
        let all = given(&of.remote()).into_iter();
        all.filter(|sealed| sealed.epoch > before).collect()
    };
    let after = new(&josh.m, before);
    assert!(!after.is_empty() && !after.iter().any(|sealed| laptop.m.opens(sealed)));

    // --- Josh leaves the company

    let unopened = desktop.m.invite("josh-tablet").unwrap();
    let before = josh.m.newest();
    story.crag_sh.said.left.lock().unwrap().push("a-2");
    let left = json!({ "account": "a-2", "org": "acme", "before": stamp::utcnow_iso() });
    let said = as_admin(&server, "POST", "/v1/admin/revoke-account", Some(left));
    let said: Value = serde_json::from_str(&said).unwrap();
    assert_eq!(
        said["removed"],
        json!([{ "core": "acme/backend", "label": "josh-laptop" }])
    );
    assert_eq!(said["without_owner"], json!([]));
    assert!(why(story.sync(&josh)).contains("not a member"));
    // An invite he never opened is no way back in.
    let tablet = computer("josh-tablet", JOSH);
    tablet.m.clone_of(&desktop.m);
    let refused = story.crag_sh.on(JOSH, || tablet.m.join(&unopened.line));
    let refused = why(refused);
    assert!(refused.contains("run `crag login` first"), "{refused}");

    // The team gets a new key when Emily's desktop syncs, and he is off it.
    let done = story.synced(&desktop);
    assert_eq!(done.team.left, ["josh-laptop"]);
    desktop.m.save("refunds", "Refunds take 14 days.");
    story.all_in_step(&[&desktop]);
    assert_eq!(on_the_team(&bed, &desktop.m), ["emily-desktop"]);

    // The server lets him in again behind her back. He gets what it has, and can open
    // nothing that was saved after he left. What he signs does not count.
    let back = "UPDATE members SET revoked_at = NULL WHERE label = 'josh-laptop'";
    assert_eq!(bed.db().execute(back, []).unwrap(), 1);
    let after = new(&josh.m, before);
    assert!(!after.is_empty() && !after.iter().any(|sealed| josh.m.opens(sealed)));
    josh.m.save("refunds", "Refunds take a year.");
    assert!(story.sync(&josh).is_err());
    let theirs = std::io::Cursor::new(josh.m.export());
    record::import(&desktop.m.conn, theirs, record::Meant::default()).unwrap();
    assert_eq!(desktop.m.answers("refunds"), ["Refunds take 14 days."]);
    desktop.m.assert_verifies();

    // --- The feed

    let feed = Feed::of(&server);
    for (code, by, account) in [
        ("core.create", "emily-laptop", "a-1"),
        ("company_key.set", "admin", "-"),
        ("core.member.add", "emily-laptop", "a-1"),
        ("core.member.owner", "emily-laptop", "a-1"),
        ("sign_in", "josh-laptop", "a-2"),
        ("sign_in", "josh-laptop", "-"),
        ("core.writer.add", "josh-laptop", "a-2"),
        ("core.push", "josh-laptop", "a-2"),
        ("core.pull", "josh-laptop", "a-2"),
        ("core.key.change", "emily-desktop", "a-1"),
        ("core.member.remove", "emily-desktop", "a-1"),
        ("core.member.remove", "admin", "-"),
        ("account.revoke", "admin", "-"),
    ] {
        assert!(feed.has(code, by, account), "{code} {by} {account}");
    }
    for word in secret.iter().chain(&["Reno", "stock"]) {
        assert!(
            !feed.text.contains(word),
            "never the words of a note: {word}"
        );
    }
    let heard = story.crag_sh.heard();
    for news in [
        "created - emily-laptop",
        "invited josh-laptop emily-laptop",
        "removed emily-laptop emily-desktop",
    ] {
        assert!(heard.iter().any(|said| said == news), "{news}: {heard:?}");
    }

    // --- The plan ends

    *story.crag_sh.said.is_paid.lock().unwrap() = false;
    let refused = why(story.sync(&desktop));
    assert!(refused.contains("The plan of Acme has ended."), "{refused}");
    assert_eq!(desktop.m.answers("refunds"), ["Refunds take 14 days."]);

    let all = files(&data);
    for word in secret.iter().chain(&["Reno", "Tax is added"]) {
        assert!(!has(&all, word), "{word}");
    }
    let _ = std::fs::remove_dir_all(folder);
}
