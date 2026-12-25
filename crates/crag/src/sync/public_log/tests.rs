//! The list from a device's side: with an honest server, and with one that is not.

use super::super::tests::{Bed, Machine};
use super::proof::{self, Moment};
use super::*;
use crate::serve::{for_test_with_list, Nearby};
use crag_crypto::ed25519::SigningKey;
use crag_tlog::log::{Log, MemStore};
use crag_tlog::note::Signer;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

const DAY: u64 = 86_400;
/// March 4, 2025, 14:05 UTC.
const THEN: u64 = 1_741_097_100;
const NONE: [String; 0] = [];

/// A server with a public list, and machines that sync through it.
fn with_list(name: &str, witnesses: &str, nearby: Arc<Nearby>) -> Bed {
    let dir = std::env::temp_dir().join(format!("crag-listed-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let url = for_test_with_list(&dir.join("cores.db"), witnesses, nearby);
    Bed { dir, url }
}

/// Syncs until everything sent has a proof.
fn settled(m: &Machine) {
    for _ in 0..20 {
        if m.synced().list.waiting == 0 && proofs(m) > 0 {
            return;
        }
    }
    panic!("not on the list");
}

fn proofs(m: &Machine) -> i64 {
    m.one("SELECT COUNT(*) + ?1 FROM record_proofs", 0)
}

#[track_caller]
fn why<T: std::fmt::Debug>(done: Result<T>) -> String {
    format!("{:#}", done.expect_err("it worked"))
}

fn page(m: &Machine, note: i64, on: Option<&str>) -> Result<String> {
    let on = on.map(|on| Moment::read(on).unwrap());
    Ok(proof::of_note(&m.conn, &m.install, note, on)?.0)
}

/// What a check without a network says of the core of a machine.
fn offline(m: &Machine) -> (String, Vec<String>) {
    let (text, broken) = verified(&m.conn, &m.install, m.core()).unwrap();
    (crag_core::words::one_line(&text), broken)
}

fn flat(text: &str) -> String {
    crag_core::words::one_line(text)
}

fn saying(m: &Machine, story: &str) -> i64 {
    m.one("SELECT id FROM insights WHERE content = ?1", story)
}

// --- An honest server

/// What the site says, in the order somebody would do it.
#[test]
fn a_note_can_be_shown_to_somebody_else_with_proof_of_when_it_was_there() {
    let bed = with_list("whole", "", Arc::default());
    let laptop = bed.machine("laptop", "backend");

    // On one computer nothing is published.
    let own = laptop.save("diary", "for me alone");
    let refused = why(page(&laptop, own, None));
    assert!(
        refused.contains("is in personal, which is not shared"),
        "{refused}"
    );
    let (text, broken) = verified(&laptop.conn, &laptop.install, 1).unwrap();
    assert_eq!((text.as_str(), broken.len()), ("", 0));

    // When it is shared, a code for it goes on the list.
    laptop.make();
    let refund = laptop.save("refunds", "Refunds within 30 days.");
    laptop.share(&bed.url).unwrap();
    settled(&laptop);
    assert_eq!(
        laptop.synced().list.text(),
        "",
        "there is nothing new to say"
    );
    let (text, broken) = offline(&laptop);
    assert_eq!(broken, NONE);
    assert!(
        text.contains("and the proofs hold. No witness has countersigned that list"),
        "{text}"
    );
    assert!(!text.contains("Nothing proves yet"), "{text}");

    // Somebody who has neither crag's memory nor the core is given a page.
    let shown = page(&laptop, refund, None).unwrap();
    println!("{shown}");
    for words in [
        "    Refunds within 30 days.\n",
        "Signed by           laptop, in acme/backend\n",
        "Countersigned by    nobody. No witness has countersigned that list",
        "is number",
    ] {
        assert!(shown.contains(words), "{words}\n{shown}");
    }
    let (said, code) = proof::check_page(&shown, None).unwrap();
    assert!(said.starts_with("This proof holds."), "{said}");
    assert!(
        flat(&said).contains("Anybody can make a list and call it"),
        "{said}"
    );
    assert_eq!(code, 0);
    // Mail breaks its lines and puts a greeting above it.
    let mailed = format!("Hello Jessica,\r\n\r\n{}", shown.replace('\n', "\r\n"));
    assert_eq!(proof::check_page(&mailed, None).unwrap().1, 0);
    // This machine knows the list.
    let (said, _) = proof::check_page(&shown, Some(&laptop.conn)).unwrap();
    assert!(said.contains("and it is this one"), "{said}");

    // Nobody can change it.
    let other = shown.replacen("30 days", "14 days", 1);
    let (said, code) = proof::check_page(&other, None).unwrap();
    assert!(
        said.contains("not the ones it was made with") && code == 1,
        "{said}"
    );
    assert!(
        said.contains("Refunds within 30 days."),
        "what was signed is shown"
    );

    // Josh joins, and the list came with the invite.
    let desktop = bed.member(&laptop, "desktop");
    settled(&desktop);
    let known = |m: &Machine| kept::of_server(&m.conn, &bed.url).unwrap().unwrap();
    assert_eq!(known(&desktop).key, known(&laptop).key);
    let theirs = saying(&desktop, "Refunds within 30 days.");
    assert!(page(&desktop, theirs, None).is_ok());

    // The words can go. The code stays, and says nothing.
    laptop.delete(refund);
    settled(&laptop);
    let refused = why(page(&laptop, refund, None));
    assert!(refused.contains("were erased"), "{refused}");
    assert_eq!(offline(&laptop).1, NONE);
    let (_, code) = proof::check_page(&shown, None).unwrap();
    assert_eq!(code, 0, "whoever was given the page has it");
}

/// The invite says which list it is, before the server says anything.
#[test]
fn an_invite_brings_the_list() {
    let bed = with_list("invite", "", Arc::default());
    let laptop = bed.owner();
    settled(&laptop);
    let named = about(&laptop.conn, &laptop.remote()).unwrap().unwrap();
    let desktop = bed.machine("desktop", "backend");
    pin(&desktop.conn, &bed.url, Some(&named)).unwrap();
    let list = kept::of_server(&desktop.conn, &bed.url).unwrap().unwrap();
    assert_eq!(
        (list.key.as_str(), list.checkpoint),
        (named.key.as_str(), None)
    );
    // Another one after that is refused, and so is one that proves nothing.
    let other = About {
        key: Keeper::new(9).about.key,
        ..named.clone()
    };
    let refused = why(pin(&desktop.conn, &bed.url, Some(&other)));
    assert!(
        refused.contains("names another public list of 127.0.0.1"),
        "{refused}"
    );
    let few = About {
        witnesses: ["w1.example", "w2.example"]
            .map(|name| Nearby::key(name).verifier_key().to_string())
            .to_vec(),
        quorum: 1,
        ..named
    };
    let refused = why(pin(&desktop.conn, "https://b.example", Some(&few)));
    assert!(refused.contains("not more than half"), "{refused}");
    pin(&desktop.conn, "https://b.example", None).unwrap();
    assert_eq!(kept::lists(&desktop.conn).unwrap().len(), 1);
}

#[test]
fn a_page_names_the_witnesses_that_signed() {
    let nearby = Arc::new(Nearby::default());
    let bed = with_list("signed", &Nearby::line("w1.example"), nearby.clone());
    let laptop = bed.owner();
    let note = laptop.save("s", "said once");
    // Until it signs nothing is proven, and that is no error.
    let done = laptop.synced().list;
    assert_eq!(done.proven, 0);
    assert!(
        done.text().contains("not on the public list of"),
        "{}",
        done.text()
    );
    nearby.begins("w1.example", &bed.dir);
    let text = loop {
        let text = laptop.synced().list.text();
        if !text.contains("yet") {
            break flat(&text);
        }
    };
    assert!(text.contains("Witnesses countersigned it."), "{text}");
    let shown = page(&laptop, note, None).unwrap();
    println!("{shown}");
    assert!(
        shown.contains("Countersigned by    w1.example, "),
        "{shown}"
    );
    assert!(!shown.contains("nobody"), "{shown}");
    let (said, code) = proof::check_page(&shown, None).unwrap();
    assert!(
        code == 0 && said.contains("w1.example+"),
        "whose key to compare: {said}"
    );
    let (said, _) = proof::check_page(&shown, Some(&laptop.conn)).unwrap();
    assert!(said.contains("and it is this one"), "{said}");
    let (text, _) = offline(&laptop);
    assert!(
        text.contains("Witnesses countersigned the list for each"),
        "{text}"
    );
}

/// Whoever is removed keeps what it was shown, gets nothing new, and cannot make what
/// it writes now look older.
#[test]
fn a_removed_member_keeps_its_proofs_and_gets_no_more() {
    let bed = with_list("removed", "", Arc::default());
    let laptop = bed.owner();
    laptop.save("s", "before");
    settled(&laptop);
    let desktop = bed.member(&laptop, "desktop");
    let old = desktop.save("t", "by josh, before he left");
    settled(&desktop);
    settled(&laptop);
    laptop.remove("desktop").unwrap();
    assert!(page(&desktop, old, None).is_ok(), "it asks nobody");
    let late = desktop.save("t", "by josh, after he left");
    let refused = why(page(&desktop, late, None));
    assert!(
        refused.contains("not a member of acme/backend any more"),
        "{refused}"
    );
    let asked = check(&desktop.conn, &desktop.remote()).unwrap();
    assert_eq!(asked.proven, 0);
    assert!(asked.late.unwrap().contains("not a member"));

    // An owner takes it in from a file. It is on the list from then on, and not from
    // when its writer says, and it does not count.
    settled(&laptop);
    let before: i64 = laptop.one("SELECT MAX(size) + ?1 FROM public_logs", 0);
    let file = desktop.export();
    let meant = record::Meant::default();
    record::import(&laptop.conn, std::io::Cursor::new(file), meant).unwrap();
    settled(&laptop);
    let theirs = saying(&laptop, "by josh, after he left");
    let entry = kept::entry_of_note(&laptop.conn, theirs).unwrap().unwrap();
    let kept = &kept::proofs_of(&laptop.conn, entry).unwrap()[0];
    let leaf = kept.entries.iter().find(|(n, ..)| *n == entry).unwrap().1;
    assert!(leaf >= before as u64);
    let refused = why(page(&laptop, theirs, None));
    assert!(
        refused.contains("does not count in acme/backend"),
        "{refused}"
    );
}

/// Somebody who keeps a list, and may lie. Each state is dated as it is told to.
struct Keeper {
    log: Log<MemStore>,
    codes: Vec<[u8; 32]>,
    states: Vec<(u64, String)>,
    about: About,
}

impl Keeper {
    fn new(seed: u8) -> Keeper {
        let key = SigningKey::from_seed(&[seed; 32]).unwrap();
        let signer = Signer::new("list.example/log/1", key).unwrap();
        let about = About {
            key: signer.verifier_key().to_string(),
            witnesses: Vec::new(),
            quorum: 0,
        };
        Keeper {
            log: Log::create(MemStore::default(), signer).unwrap(),
            codes: Vec::new(),
            states: Vec::new(),
            about,
        }
    }

    fn add(&mut self, codes: &[[u8; 32]], time: u64) {
        let leaves: Vec<&[u8]> = codes.iter().map(|code| &code[..]).collect();
        let (_, head) = self.log.append(&leaves).unwrap();
        self.codes.extend(codes);
        let note = self.log.dated(&head.note, time).unwrap();
        self.states.push((head.tree.size, note));
    }

    fn grew(&self, from: u64) -> Vec<Code> {
        let (last, _) = self.states.last().unwrap();
        let proof = self.log.consistency_proof(from.min(*last), *last).unwrap();
        proof.into_iter().map(Code).collect()
    }

    /// The bundle of these codes under state number `at`.
    fn bundle(&self, at: usize, codes: &[Code]) -> String {
        let place = |code: &Code| self.codes.iter().position(|c| *c == code.0).unwrap() as u64;
        let bundle = self.log.bundle(&self.states[at].1, codes.iter().map(place));
        bundle.unwrap().to_string()
    }

    /// What an honest server answers.
    fn says(&self, ask: &Prove) -> Proven {
        let mut listed = Vec::new();
        let mut from = 0;
        for (at, (size, _)) in self.states.iter().enumerate() {
            let new = &self.codes[from..*size as usize];
            from = *size as usize;
            let codes = new.iter().map(|code| Code(*code));
            let codes: Vec<Code> = codes.filter(|code| ask.codes.contains(code)).collect();
            if !codes.is_empty() {
                listed.push(Listed {
                    bundle: self.bundle(at, &codes),
                    grew: self.grew(*size),
                    codes,
                });
            }
        }
        Proven {
            about: self.about.clone(),
            checkpoint: self.states.last().map(|(_, note)| note.clone()),
            grew: match self.states.is_empty() {
                true => Vec::new(),
                false => self.grew(ask.seen),
            },
            listed,
        }
    }
}

/// The name of whoever answers in [`told`].
const LISTED: &str = "http://list.example";

/// Checks the list of a machine's core with a server that says this of it.
fn told(m: &Machine, says: impl Fn(&Prove) -> Proven + Send) -> Result<Checked> {
    asked(m, says, |r| check(&m.conn, r))
}

/// What comes of `ask` while a server says this of the list.
fn asked<T>(
    m: &Machine,
    says: impl Fn(&Prove) -> Proven + Send,
    ask: impl FnOnce(&Remote) -> T,
) -> T {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let r = Remote {
        url: format!("http://{addr}"),
        ..m.remote()
    };
    // It is always the same server, wherever it listens this time.
    let rename = |from: &str, to: &str| {
        let sql = "UPDATE public_logs SET url = ?2 WHERE url = ?1";
        m.conn.execute(sql, [from, to]).unwrap();
    };
    rename(LISTED, &r.url);
    let done = std::thread::scope(|threads| {
        threads.spawn(move || loop {
            let mut client = listener.accept().unwrap().0;
            let Some(ask) = body_of(&mut client) else {
                return;
            };
            let said = says(&serde_json::from_slice(&ask).unwrap());
            let said = serde_json::to_vec(&said).unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: {}\r\n\r\n",
                said.len()
            );
            client
                .write_all(&[head.as_bytes(), &said].concat())
                .unwrap();
        });
        let done = ask(&r);
        // Nobody asks any more.
        drop(TcpStream::connect(addr).unwrap());
        done
    });
    rename(&r.url, LISTED);
    done
}

/// The body of a request. `None` when there is none.
fn body_of(client: &mut TcpStream) -> Option<Vec<u8>> {
    let (mut all, mut piece) = (Vec::new(), vec![0; 64 << 10]);
    loop {
        let n = client.read(&mut piece).unwrap();
        if n == 0 {
            return None;
        }
        all.extend(&piece[..n]);
        let Some(at) = all.windows(4).position(|four| four == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&all[..at]).to_ascii_lowercase();
        let length = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "));
        let length: usize = length.unwrap().parse().unwrap();
        if all.len() == at + 4 + length {
            return Some(all.split_off(at + 4));
        }
    }
}

/// A machine that shares a core with two notes through a server without a list, and
/// the codes of its entries. The note about tax is the last.
fn shares(name: &str) -> (Bed, Machine, Vec<[u8; 32]>) {
    let bed = Bed::new(name);
    let laptop = bed.owner();
    laptop.save("refunds", "within 30 days");
    laptop.synced();
    laptop.save("tax", "prices include it");
    laptop.synced();
    let codes = kept::unproven(&laptop.conn, laptop.core(), 0, false, 0, 1000).unwrap();
    let codes: Vec<[u8; 32]> = codes.into_iter().map(|(_, code)| code).collect();
    assert_eq!(codes.len(), 4, "the core, its writer and the two notes");
    (bed, laptop, codes)
}

fn seen(m: &Machine) -> Option<List> {
    kept::of_server(&m.conn, LISTED).unwrap()
}

#[test]
fn a_newcomer_gets_the_first_date_of_each_entry() {
    let (_bed, laptop, codes) = shares("dates");
    let mut keeper = Keeper::new(1);
    keeper.add(&codes[..3], THEN);
    keeper.add(&codes[3..], THEN + 3 * DAY);
    keeper.add(&[[1; 32], [2; 32]], THEN + 9 * DAY);
    let done = told(&laptop, |ask| keeper.says(ask)).unwrap();
    assert_eq!((done.proven, done.waiting), (codes.len(), 0));
    let tax = saying(&laptop, "prices include it");
    let entry = kept::entry_of_note(&laptop.conn, tax).unwrap().unwrap();
    let proofs = kept::proofs_of(&laptop.conn, entry).unwrap();
    let times: Vec<u64> = proofs.iter().map(|proof| proof.time).collect();
    assert_eq!(times, [THEN + 3 * DAY]);
    let (text, broken) = offline(&laptop);
    assert_eq!(broken, NONE);
    assert!(text.contains("the first by 2025-03-04"), "{text}");
    assert!(text.contains("the last by 2025-03-07"), "{text}");

    // Asked about a day, a page says whether it was there by the end of it.
    let shown = page(&laptop, tax, Some("2025-03-07")).unwrap();
    println!("{shown}");
    let title = "A note, and proof that it was there on March 7, 2025\n";
    assert!(shown.starts_with(title), "{shown}");
    let since = "Unchanged since     March 7, 2025, 14:05 UTC\n";
    assert!(shown.contains(since), "{shown}");
    assert_eq!(proof::check_page(&shown, None).unwrap().1, 0);
    for early in ["2025-03-06", "2025-03-07T14:04Z"] {
        let refused = why(page(&laptop, tax, Some(early)));
        assert!(refused.contains("nothing shows that"), "{refused}");
        assert!(refused.contains("by March 7, 2025, 14:05 UTC"), "{refused}");
    }
    for good in [
        "2025-03-07T14:05Z",
        "2025-03-07 15:05+01:00",
        "2025-03-07T14:05:00Z",
    ] {
        let shown = page(&laptop, tax, Some(good)).unwrap();
        let title = "proof that it was there on March 7, 2025, 14:05 UTC\n";
        assert!(shown.contains(title), "{shown}");
    }
    for bad in ["yesterday", "2025-03", "2025-03-07T14", "2025-03-07T25:00Z"] {
        assert!(Moment::read(bad).is_err(), "{bad}");
    }
}

#[test]
fn what_is_not_on_the_list_yet_is_asked_for_again() {
    let (_bed, laptop, codes) = shares("again");
    let mut keeper = Keeper::new(1);
    let none = told(&laptop, |ask| keeper.says(ask)).unwrap();
    assert_eq!((none.proven, none.waiting), (0, codes.len()));
    assert!(seen(&laptop).is_some());
    keeper.add(&codes[1..], THEN);
    let some = told(&laptop, |ask| keeper.says(ask)).unwrap();
    assert_eq!((some.proven, some.waiting), (codes.len() - 1, 1));
    keeper.add(&codes[..1], THEN + 1);
    let rest = told(&laptop, |ask| {
        assert_eq!(ask.codes, [Code(codes[0])]);
        assert_eq!(ask.seen, codes.len() as u64 - 1);
        keeper.says(ask)
    });
    assert_eq!(rest.unwrap().waiting, 0);
    // And then nothing is asked for, and nothing written.
    let before: i64 = laptop.one("SELECT total_changes() + ?1", 0);
    told(&laptop, |ask| {
        assert!(ask.codes.is_empty());
        keeper.says(ask)
    })
    .unwrap();
    let written: i64 = laptop.one("SELECT total_changes() - ?1", before);
    assert_eq!(
        written, 2,
        "the test gives the server another name and back"
    );
}

// --- One that is not

#[test]
fn a_list_that_was_changed_is_caught_and_both_states_are_kept() {
    let (_bed, laptop, codes) = shares("changed");
    let mut keeper = Keeper::new(1);
    keeper.add(&codes, THEN);
    told(&laptop, |ask| keeper.says(ask)).unwrap();
    // The same key signs a list in which one code is another one.
    let mut other = Keeper::new(1);
    other.add(&[&[[9; 32]], &codes[1..], &[[8; 32]]].concat(), THEN + 1);
    let refused = why(told(&laptop, |ask| other.says(ask)));
    assert!(refused.contains("was changed"), "{refused}");
    let list = seen(&laptop).unwrap();
    assert_eq!(list.checkpoint.as_ref(), Some(&keeper.states[0].1));
    assert_eq!(list.broken.as_ref(), Some(&other.states[0].1));
    // It is said every time, also when the server shows the first one again.
    let r = Remote {
        url: LISTED.into(),
        ..laptop.remote()
    };
    let refused = why(check(&laptop.conn, &r));
    assert!(refused.contains("was changed"), "{refused}");
    let (text, broken) = offline(&laptop);
    assert!(
        text.contains("signed two states of it that do not fit together"),
        "{text}"
    );
    assert_eq!(broken, NONE, "what was proven before is as good as it was");
    // A page is told apart from one whose list is whole.
    let note = saying(&laptop, "within 30 days");
    let shown = page(&laptop, note, None).unwrap();
    let (said, code) = proof::check_page(&shown, Some(&laptop.conn)).unwrap();
    assert!(
        code == 0 && flat(&said).contains("do not rely on the time"),
        "{said}"
    );
    // An invite does not pass it on.
    assert!(about(&laptop.conn, &r).unwrap().is_none());
}

/// A server can show two people two lists for as long as nobody compares them. Two who
/// send each other a line find out.
#[test]
fn two_people_who_are_shown_two_lists_find_out() {
    let (_bed, laptop, codes) = shares("two-lists");
    let mut keeper = Keeper::new(1);
    keeper.add(&codes, THEN);
    told(&laptop, |ask| keeper.says(ask)).unwrap();
    keeper.add(&[[7; 32]], THEN + 60);
    let mut other = Keeper::new(1);
    other.add(&[&[[9; 32]], &codes[1..]].concat(), THEN + 1);
    let compare = |state: &str, key: &str| {
        let ask = |r: &Remote| {
            let line = Shown {
                url: r.url.clone(),
                key: key.into(),
                checkpoint: state.into(),
            };
            let line = base64url(&serde_json::to_vec(&line).unwrap());
            compared(&laptop.conn, r, &format!("{SHOWN}{line}")).unwrap()
        };
        let (text, is_one) = asked(&laptop, |ask| keeper.says(ask), ask);
        (flat(&text), is_one)
    };
    // The colleague saw it earlier, or later, than this computer.
    let key = &keeper.about.key;
    for (_, state) in &keeper.states {
        let (text, is_one) = compare(state, key);
        assert!(
            is_one && text.starts_with("You are both shown one list."),
            "{text}"
        );
    }
    let (text, is_one) = compare(&other.states[0].1, key);
    assert!(
        !is_one && text.starts_with("These are two lists."),
        "{text}"
    );
    let (text, is_one) = compare(&other.states[0].1, &Keeper::new(2).about.key);
    assert!(
        !is_one && text.contains("They have different keys."),
        "{text}"
    );
    // And the line as the command makes it.
    let bed = with_list("compared", "", Arc::default());
    let [emily, josh] = {
        let emily = bed.owner();
        let josh = bed.member(&emily, "josh");
        [emily, josh]
    };
    emily.save("s", "a note");
    settled(&emily);
    josh.synced();
    let line = shown(&emily.conn, emily.core()).unwrap();
    let (text, is_one) = super::compare(&josh.conn, josh.core(), &line).unwrap();
    assert!(is_one, "{text}");
    let refused = why(super::compare(&josh.conn, josh.core(), &line[..40]));
    assert!(refused.contains("the line is damaged"), "{refused}");
}

/// Each of these is something a server could try to have a device believe.
#[test]
fn nothing_is_taken_that_does_not_hold() {
    let (_bed, laptop, codes) = shares("false");
    let mut keeper = Keeper::new(1);
    keeper.add(&codes[..2], THEN);
    keeper.add(&codes[2..], THEN + DAY);
    // A list under the same key that nobody else is shown.
    let mut secret = Keeper::new(1);
    secret.add(&codes, THEN - 100 * DAY);
    let key: VerifierKey = keeper.about.key.parse().unwrap();
    let refused = |expected: &str, lie: &(dyn Fn(&mut Proven) + Sync)| {
        let done = told(&laptop, |ask| {
            let mut said = keeper.says(ask);
            lie(&mut said);
            said
        });
        let refused = why(done);
        assert!(refused.contains(expected), "{expected}: {refused}");
        assert_eq!(proofs(&laptop), 0, "{expected}");
        assert!(seen(&laptop).is_none_or(|list| list.checkpoint.is_none()));
    };
    let holds = "does not hold";

    // It proves other codes than it says, or in another order.
    refused(holds, &|said| said.listed[0].codes[0] = Code([7; 32]));
    refused(holds, &|said| said.listed[0].codes.reverse());
    refused(holds, &|said| {
        said.listed[1].bundle = said.listed[0].bundle.clone()
    });
    // The same twice, or nothing at all, which would be asked for again for ever.
    refused("not asked for", &|said| {
        let Listed {
            codes,
            bundle,
            grew,
        } = &said.listed[0];
        said.listed.push(Listed {
            codes: codes.clone(),
            bundle: bundle.clone(),
            grew: grew.clone(),
        });
    });
    refused("proves nothing", &|said| {
        said.listed[0].codes.clear();
        said.listed[0].bundle = keeper.bundle(0, &[]);
    });
    // An older time than it was, from the list that nobody else sees.
    refused(holds, &|said| {
        said.listed[0].bundle = secret.bundle(0, &said.listed[0].codes);
    });
    // A state of another list, a text that is none, and one without a time.
    refused(holds, &|said| {
        let note = said.checkpoint.as_ref().unwrap();
        let other = note.replacen("list.example/log/1", "list.example/log/2", 1);
        said.checkpoint = Some(other);
    });
    refused(holds, &|said| said.checkpoint = Some("nothing".into()));
    refused(holds, &|said| {
        said.checkpoint = Some(keeper.log.head().unwrap().note);
    });
    // Its own key as a witness, and fewer witnesses than keep it to one list.
    refused(holds, &|said| {
        said.about.witnesses = vec![key.clock().to_string()];
        said.about.quorum = 1;
    });
    refused(holds, &|said| {
        let names = ["w1.example", "w2.example"];
        let keys = names.map(|name| Nearby::key(name).verifier_key().to_string());
        said.about.witnesses = keys.to_vec();
        said.about.quorum = 1;
    });
    let done = told(&laptop, |ask| keeper.says(ask)).unwrap();
    assert_eq!(done.waiting, 0, "and the truth is taken");
}

#[test]
fn a_server_that_shows_less_or_the_future_is_late() {
    let (_bed, laptop, codes) = shares("less");
    let mut keeper = Keeper::new(1);
    keeper.add(&codes[..2], THEN);
    keeper.add(&codes[2..3], THEN + 1);
    told(&laptop, |ask| keeper.says(ask)).unwrap();
    let before = seen(&laptop);
    let mut short = Keeper::new(1);
    short.add(&codes[..2], THEN);
    let done = told(&laptop, |ask| short.says(ask)).unwrap();
    // Whoever asked for no sync is told as well.
    let text = done.trouble().unwrap();
    assert!(text.contains("less than this machine was shown"), "{text}");
    assert!(!done.text().contains("less than"), "it is said once");
    let done = told(&laptop, |ask| Proven {
        checkpoint: None,
        listed: Vec::new(),
        ..short.says(ask)
    });
    assert!(done.unwrap().trouble().is_some());
    keeper.add(&codes[3..], stamp::now().as_secs() + DAY);
    let done = told(&laptop, |ask| keeper.says(ask)).unwrap();
    let text = flat(&done.text());
    assert!(text.contains("has not come yet"), "{text}");
    assert_eq!((seen(&laptop), done.proven), (before, 0));
}

/// Where nobody else signs, the only clock is the server's, and this machine holds it
/// to what it said.
#[test]
fn the_times_of_a_list_without_witnesses_do_not_go_back() {
    let (_bed, laptop, codes) = shares("times-back");
    let mut keeper = Keeper::new(1);
    keeper.add(&codes[..2], THEN);
    told(&laptop, |ask| keeper.says(ask)).unwrap();
    // What came after that is dated before it.
    let mut other = Keeper::new(1);
    other.add(&codes[..2], THEN);
    other.add(&codes[2..3], THEN - DAY);
    other.add(&codes[3..], THEN + DAY);
    let refused = why(told(&laptop, |ask| other.says(ask)));
    assert!(refused.contains("another time before"), "{refused}");
    assert_eq!(proofs(&laptop), 2);
    // And so is the last state.
    keeper.add(&codes[2..], THEN - DAY);
    let refused = why(told(&laptop, |ask| keeper.says(ask)));
    assert!(refused.contains("was changed"), "{refused}");
}

#[test]
fn another_list_is_taken_only_when_a_person_says_so() {
    let bed = with_list("another", "", Arc::default());
    let laptop = bed.owner();
    let note = laptop.save("s", "a note");
    settled(&laptop);
    let before = page(&laptop, note, None).unwrap();
    // As if this machine had known another one.
    let theirs = kept::of_server(&laptop.conn, &bed.url).unwrap().unwrap();
    let other = Keeper::new(5).about.key;
    let sql = "UPDATE public_logs SET key = ?1";
    laptop.conn.execute(sql, [&other]).unwrap();
    let refused = laptop.synced().list.wrong.unwrap();
    assert!(
        refused.contains("keeps another public list now"),
        "{refused}"
    );
    // That is no reason to keep somebody in, or to let nobody save.
    laptop.invite("josh").unwrap();
    laptop.remove("josh").unwrap();
    assert!(laptop.synced().list.wrong.is_some());
    // A page on the server's list is then not believed here.
    let (said, code) = proof::check_page(&before, Some(&laptop.conn)).unwrap();
    assert!(
        code == 1 && flat(&said).contains("Do not trust the time in it"),
        "{said}"
    );

    let (was, now) = take(&laptop.conn, laptop.core()).unwrap();
    assert_eq!((was, now.key), (Some(other), theirs.key));
    settled(&laptop);
    assert!(page(&laptop, note, None).is_ok());
    // Taking it again changes nothing.
    take(&laptop.conn, laptop.core()).unwrap();
    assert_eq!(kept::lists(&laptop.conn).unwrap().len(), 2);
}

#[test]
fn witnesses_are_added_on_the_servers_word_and_never_taken_away() {
    let nearby = Arc::new(Nearby::default());
    let bed = with_list("added", &Nearby::line("w1.example"), nearby.clone());
    let laptop = bed.owner();
    let note = laptop.save("s", "a note");
    laptop.synced();
    nearby.begins("w1.example", &bed.dir);
    settled(&laptop);
    let list = || kept::of_server(&laptop.conn, &bed.url).unwrap().unwrap();
    let named = Rule::of(&list()).unwrap();
    assert_eq!(named.quorum, 1);
    // This machine knew the list when it had none, and has a proof from then.
    let set = |rule: &Rule| {
        let sql = "UPDATE public_logs SET policy = ?1";
        laptop.conn.execute(sql, [rule.text()]).unwrap();
    };
    set(&Rule::default());
    let sql = "UPDATE list_proofs SET witnesses = 0";
    laptop.conn.execute(sql, []).unwrap();
    settled(&laptop);
    assert_eq!(Rule::of(&list()).unwrap(), named);
    let entry = kept::entry_of_note(&laptop.conn, note).unwrap().unwrap();
    let proofs = kept::proofs_of(&laptop.conn, entry).unwrap();
    let mut witnesses: Vec<usize> = proofs.iter().map(|proof| proof.witnesses).collect();
    witnesses.sort();
    assert_eq!(witnesses, [0, 1]);
    let shown = page(&laptop, note, None).unwrap();
    assert!(
        shown.contains("Countersigned by    w1.example"),
        "what says more is shown"
    );

    // A server that names others, or none any more, is not followed.
    let theirs = Rule {
        quorum: 1,
        witnesses: vec![Nearby::key("w9.example").verifier_key().to_string()],
    };
    set(&theirs);
    laptop.save("s", "another");
    let done = laptop.synced().list;
    assert_eq!(done.proven, 0);
    let text = flat(&done.text());
    assert!(
        text.contains("0 of the witnesses this machine knows signed it"),
        "{text}"
    );
    assert_eq!(Rule::of(&list()).unwrap(), theirs);
}

#[test]
fn a_proof_that_does_not_fit_its_entry_any_more_is_named() {
    let bed = with_list("fits", "", Arc::default());
    let laptop = bed.owner();
    laptop.save("s", "a note");
    settled(&laptop);
    for change in [
        "UPDATE list_proofs SET time = time - 86400",
        "UPDATE record_proofs SET leaf = leaf + 1000",
        "UPDATE list_proofs SET bundle = replace(bundle, 'index', 'indec')",
        "UPDATE record_entries SET signature = zeroblob(64)",
    ] {
        let tx = laptop.conn.unchecked_transaction().unwrap();
        tx.execute(change, []).unwrap();
        let (_, broken) = offline(&laptop);
        assert!(!broken.is_empty(), "{change}");
        assert!(broken[0].starts_with("the proof that "), "{broken:?}");
        drop(tx);
    }
    assert_eq!(offline(&laptop).1, NONE);
}

#[test]
fn a_server_without_a_list_is_said_to_have_none() {
    let bed = Bed::new("nothing");
    let laptop = bed.owner();
    let note = laptop.save("s", "a note");
    assert_eq!(laptop.synced().list.text(), "");
    let refused = why(page(&laptop, note, None));
    assert!(refused.contains("keeps no public list"), "{refused}");
    let (text, broken) = offline(&laptop);
    assert_eq!(broken, NONE);
    assert!(text.contains("knows no public list"), "{text}");
    let refused = why(take(&laptop.conn, laptop.core()));
    assert!(refused.contains("keeps no public list"), "{refused}");
}

// --- Pages and files that are not what they were

#[test]
fn a_page_is_what_its_proof_says_or_is_refused() {
    let (_bed, laptop, codes) = shares("page");
    let mut keeper = Keeper::new(1);
    keeper.add(&codes, THEN);
    told(&laptop, |ask| keeper.says(ask)).unwrap();
    let note = saying(&laptop, "within 30 days");
    let shown = page(&laptop, note, Some("2025-03-05")).unwrap();
    // The proof alone is enough, and brings its words.
    let at = shown.find("-----BEGIN").unwrap();
    let (said, code) = proof::check_page(&shown[at..], None).unwrap();
    assert!(code == 0 && said.contains("within 30 days"), "{said}");
    // With any letter of it changed it does not hold, but for the names and the
    // address, which are said to be only that. Then the words above are not the ones
    // it makes.
    let inside = at + "-----BEGIN CRAG PROOF-----\n".len();
    let end = shown.find("-----END").unwrap();
    let mut only_names = 0;
    for i in (inside..end).step_by(7) {
        let mut other = shown.clone().into_bytes();
        if other[i] == b'\n' {
            continue;
        }
        other[i] = if other[i] == b'A' { b'B' } else { b'A' };
        let other = String::from_utf8(other).unwrap();
        if let Ok((said, code)) = proof::check_page(&other, None) {
            only_names += 1;
            assert_eq!(code, 1, "{said}");
        }
    }
    assert!(only_names < 20, "{only_names}");
    assert!(proof::check_page(&shown[..end], None).is_err());
    assert!(!proof::is_page(&shown[..at]));
}

/// The other program that checks a page was written from the formats alone.
#[test]
fn a_page_can_be_checked_without_crag() {
    let nearby = Arc::new(Nearby::default());
    let names = ["w1.example", "w2.example", "w3.example"];
    let lines: String = names.iter().map(|name| Nearby::line(name)).collect();
    let bed = with_list("python", &lines, nearby.clone());
    let laptop = bed.owner();
    let note = laptop.save("s", "Say \"no\" once.\n\nThen \u{e9}xplain why.");
    laptop.synced();
    for name in &names[..2] {
        nearby.begins(name, &bed.dir);
    }
    settled(&laptop);
    let witnessed = page(&laptop, note, None).unwrap();

    let (other, desktop, codes) = shares("python-alone");
    let mut keeper = Keeper::new(1);
    keeper.add(&codes[..1], THEN - DAY);
    keeper.add(&codes[1..], THEN);
    told(&desktop, |ask| keeper.says(ask)).unwrap();
    let alone = page(&desktop, saying(&desktop, "within 30 days"), None).unwrap();

    let program = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../crag-tlog/tests/check_page.py"
    );
    let file = other.dir.join("page.txt");
    let run = |python: &str, text: &str| {
        std::fs::write(&file, text).unwrap();
        let mut run = std::process::Command::new(python);
        let run = run.arg("-X").arg("utf8").arg(program).arg(&file).output();
        run.ok()
    };
    let has = |python: &&str| {
        let mut run = std::process::Command::new(python);
        let run = run.args(["-c", "import cryptography"]).output();
        run.is_ok_and(|done| done.status.success())
    };
    let Some(python) = ["python3", "python"].into_iter().find(has) else {
        eprintln!("skipped: check_page.py needs Python and its cryptography package");
        return;
    };
    let said = |text: &str| {
        let done = run(python, text).unwrap();
        let text = [done.stdout, done.stderr].concat();
        (done.status.success(), String::from_utf8(text).unwrap())
    };
    let (held, text) = said(&witnessed);
    assert!(held && text.contains("Then \u{e9}xplain why."), "{text}");
    assert_eq!(text.matches("countersigned by w").count(), 2, "{text}");
    let (held, text) = said(&alone);
    assert!(held && text.contains("within 30 days"), "{text}");
    assert!(
        text.contains("there by 2025-03-04 14:05 UTC, as code number"),
        "{text}"
    );
    assert!(text.contains("no witness has countersigned"), "{text}");

    // Each of them says of each changed proof what the other says.
    let start = alone.find("-----BEGIN").unwrap() + 28;
    let end = alone.find("-----END").unwrap();
    for i in (start..end).step_by(97) {
        let mut text = alone.clone().into_bytes();
        if text[i] == b'\n' {
            continue;
        }
        text[i] = if text[i] == b'A' { b'B' } else { b'A' };
        let text = String::from_utf8(text).unwrap();
        let (held, why) = said(&text);
        let holds = proof::check_page(&text, None).is_ok();
        // Only crag looks at the names, which nobody has to believe.
        assert!(held || !holds, "{i}: {why}");
    }
}

/// A subject, a session and a file are signed with the words. Whoever hands a page on
/// is told that they are in it.
#[test]
fn what_else_is_in_a_page_is_said() {
    let (_bed, laptop, codes) = shares("also");
    let mut keeper = Keeper::new(1);
    keeper.add(&codes, THEN);
    told(&laptop, |ask| keeper.says(ask)).unwrap();
    let note = saying(&laptop, "within 30 days");
    let (page, also) = proof::of_note(&laptop.conn, &laptop.install, note, None).unwrap();
    let also = flat(&also);
    for part in ["subject refunds", "project backend", "codex"] {
        assert!(also.contains(part), "{part}: {also}");
        assert!(!page.contains(part), "{part}: {page}");
    }
}

#[test]
fn a_core_can_be_shown_as_it_was_on_a_date() {
    let (bed, laptop, codes) = shares("as-of");
    let mut keeper = Keeper::new(1);
    keeper.add(&codes[..3], THEN);
    keeper.add(&codes[3..], THEN + 9 * DAY);
    told(&laptop, |ask| keeper.says(ask)).unwrap();
    let export = |at: &str| {
        let (mut out, mut proofs) = (Vec::new(), Vec::new());
        let at = Moment::read(at).unwrap();
        let done = proof::export_at(&laptop.conn, laptop.core(), &at, &mut out, &mut proofs)?;
        let texts = [out, proofs].map(|text| String::from_utf8(text).unwrap());
        Ok((done, texts))
    };
    let refused = why(export("2025-03-03"));
    assert!(
        refused.contains("nothing shows what was in acme/backend on March 3, 2025"),
        "{refused}"
    );
    let (done, [out, proofs]) = export("2025-03-06").unwrap();
    assert_eq!((done.entries, done.later), (3, 1));
    assert!(out.contains("within 30 days") && !out.contains("prices include it"));
    // It is an export like any other, and complete as far as it goes.
    let file = bed.dir.join("then.jsonl");
    std::fs::write(&file, &out).unwrap();
    let (_, found) = record::verify_file(&file, None, record::Meant::default()).unwrap();
    assert_eq!((found.damaged, found.waiting, found.entries), (0, 0, 3));
    let check =
        |out: &str, proofs: &str| proof::check_export(out.as_bytes(), proofs.as_bytes(), None);
    let (text, wrong) = check(&out, &proofs).unwrap();
    let text = flat(&text);
    assert_eq!(wrong, NONE);
    let by = "each of its 3 entries was on a public list by March 4, 2025, 14:05 UTC";
    assert!(
        text.contains(by) && text.contains("the core as of March 6, 2025, 23:59 UTC"),
        "{text}"
    );
    assert!(text.contains("No witness has countersigned"), "{text}");

    // With an entry more than is proven, with a proof less, or with one from later.
    let (_, [all, later]) = export("2025-03-20").unwrap();
    let (_, wrong) = check(&all, &proofs).unwrap();
    assert_eq!(wrong, ["1 entry in the file has no proof"]);
    // The newest entry is left out, and the proof beside it is as it was.
    let cut: Vec<&str> = all.lines().collect();
    let cut = cut[..cut.len() - 1].join("\n") + "\n";
    let (_, wrong) = check(&cut, &later).unwrap();
    assert_eq!(
        wrong,
        ["1 entry that the proof beside it is about is not in the file: it was cut"]
    );
    let lines: Vec<&str> = later.lines().collect();
    assert_eq!(lines.len(), 4, "whose it is, the list, and two proofs");
    assert_eq!(check(&all, &lines[..3].join("\n")).unwrap().1.len(), 1);
    let earlier = later.replacen(lines[0], proofs.lines().next().unwrap(), 1);
    let (_, wrong) = check(&all, &earlier).unwrap();
    assert!(wrong[0].contains("later than it says"), "{wrong:?}");
    for bad in ["", "{}", lines[1]] {
        assert!(check(&out, bad).is_err(), "{bad}");
    }
}
