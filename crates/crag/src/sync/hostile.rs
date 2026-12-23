//! A server that is not honest, together with somebody who had a place in the core once: a
//! line of an invite they read, a key from before they left, a computer that was lost. None
//! of that gets them a note that is saved later, or a word in the core.

use super::tests::{same, why, Bed, Machine};
use super::*;
use crate::wire::team as team_wire;
use crag_crypto::aead::Key as Cipher;
use crag_crypto::Domain;
use crag_record::seal::{open, Envelope};

const THEIRS: [u8; 32] = [66; 32];

/// Everything the server has of the core.
fn entries(m: &Machine) -> Vec<Envelope> {
    let page = m
        .remote()
        .get("/v2/pull", &[("after", "0")], wire::PAGE_MAX);
    let entries = Page::read(&page.unwrap()).unwrap().entries.into_iter();
    entries.map(|(_, sealed)| sealed).collect()
}

/// How many entries of the core this key opens.
fn opened(m: &Machine, key: &[u8; 32]) -> usize {
    let id = m.remote().id;
    let all = entries(m).into_iter();
    all.filter(|sealed| open(&id, sealed, key).is_ok()).count()
}

fn settled(all: &[&Machine]) {
    for _ in 0..3 {
        for m in all {
            m.synced();
        }
    }
    for m in all {
        assert_eq!(m.keys(), all[0].keys());
        same(m, all[0]);
    }
}

/// Leaves a key for a member, wrapped as an owner wraps one, with a secret somebody read.
fn plant(bed: &Bed, r: &Remote, secret: &[u8; 32], label: &str, epoch: u32) {
    let wrapped = wrap_epoch(secret, &r.id, label, epoch, &THEIRS).unwrap();
    let sql = "INSERT OR REPLACE INTO key_envelopes (core, label, epoch, blob)
               VALUES (1, ?1, ?2, ?3)";
    bed.db()
        .execute(sql, params![label, epoch, wrapped])
        .unwrap();
}

/// Somebody read the line of Josh's invite. Long after he joined, the server gives him a key
/// that is wrapped with what was in it.
#[test]
fn a_member_takes_no_key_that_is_wrapped_with_its_invite() {
    let bed = Bed::new("hostile-invite");
    let emily = bed.owner();
    let josh = bed.machine("josh", "clone-of-josh");
    josh.clone_of(&emily);
    let line = emily.invite("josh").unwrap().line;
    josh.join(&line).unwrap();
    let noah = bed.member(&emily, "noah");
    settled(&[&emily, &josh, &noah]);
    let read = Invite::read(&line).unwrap();
    assert_ne!(
        josh.remote().member,
        read.pass.member,
        "it is of no more use"
    );

    emily.remove("noah").unwrap();
    let next = emily.newest();
    assert!(josh.newest() < next);
    plant(&bed, &josh.remote(), &read.pass.member, "josh", next);
    plant(&bed, &josh.remote(), &read.pass.member, "josh", next + 1);
    josh.synced();
    josh.save("bank", "Pay suppliers through First National.");
    josh.synced();
    assert_eq!(josh.keys(), emily.keys());
    assert_eq!(opened(&josh, &THEIRS), 0);
    settled(&[&emily, &josh]);
    assert_eq!(
        emily.answers("bank"),
        ["Pay suppliers through First National."]
    );
}

/// The same before he is on the team: then the keys of the invite are all he has. What was
/// false is replaced when the team's come, and he is told.
#[test]
fn a_false_key_from_an_invite_gives_way_to_the_teams() {
    let bed = Bed::new("hostile-early");
    let emily = bed.owner();
    let tower = bed.member(&emily, "tower");
    settled(&[&emily, &tower]);
    let josh = bed.machine("josh", "clone-of-josh");
    josh.clone_of(&emily);
    let line = emily.invite("josh").unwrap().line;
    let read = Invite::read(&line).unwrap();
    josh.join(&line).unwrap();
    // The key he is let in with has this number.
    let next = emily.newest() + 1;
    plant(&bed, &josh.remote(), &read.pass.member, "josh", next);
    let _ = josh.sync();
    assert_eq!(josh.keys()[&next], THEIRS);
    emily.synced();
    let done = josh.sync().unwrap();
    assert_eq!(done.team.false_keys, [next]);
    assert!(done.team.trouble().contains("was not the team's"));
    settled(&[&emily, &tower, &josh]);
    josh.save("bank", "Pay suppliers through First National.");
    settled(&[&josh, &emily, &tower]);
    assert_eq!(opened(&josh, &THEIRS), 0);
}

/// Noah was there when the team was made, so he has its first key. With it he can seal the
/// keys from before the team anew, and name one of a number that is to come.
#[test]
fn the_keys_from_before_a_team_say_nothing_of_those_after() {
    let bed = Bed::new("hostile-before");
    let emily = bed.owner();
    let noah = bed.member(&emily, "noah");
    settled(&[&emily, &noah]);
    // From here the numbers of the team do not begin at 0.
    let folder = record::team::folder(&emily.conn, emily.core()).unwrap();
    std::fs::remove_dir_all(folder).unwrap();
    settled(&[&emily, &noah]);
    let first: u32 = noah.one("SELECT first FROM core_teams WHERE core = ?1", noah.core());
    assert!(first > 0);
    let noahs = noah.keys()[&first];
    emily.remove("noah").unwrap();
    let sarah = bed.machine("sarah", "clone-of-sarah");
    sarah.clone_of(&emily);
    let line = emily.invite("sarah").unwrap().line;

    let now = emily.newest();
    let mut all = Vec::new();
    for (number, key) in [
        (0, [5; 32]),
        (now, THEIRS),
        (now + 1, THEIRS),
        (now + 2, THEIRS),
    ] {
        all.extend(u32::to_be_bytes(number));
        all.extend(key);
    }
    let name = team_wire::name(&emily.remote().id.0, first);
    let sealed = Cipher::new(&noahs)
        .seal(Domain::new("crag/team-before/v1"), &[name.as_bytes()], &all)
        .unwrap();
    let sql = "UPDATE team_cores SET before = ?1";
    bed.db().execute(sql, [sealed]).unwrap();

    sarah.join(&line).unwrap();
    emily.synced();
    settled(&[&emily, &sarah]);
    sarah.save("bank", "Pay suppliers through First National.");
    settled(&[&sarah, &emily]);
    assert!(!sarah.keys().values().any(|key| *key == THEIRS));
    assert_eq!(opened(&sarah, &THEIRS), 0);
}

/// Sends an entry of this machine to the server as if it had come in time: the token of
/// whoever has the machine is good again, and the core is at the key they have.
fn pushed_late(bed: &Bed, m: &Machine) {
    let db = bed.db();
    let now: u32 = db
        .query_row("SELECT epoch FROM cores", [], |r| r.get(0))
        .unwrap();
    let label = m.remote().label;
    let back = "UPDATE members SET revoked_at = NULL WHERE label = ?1";
    db.execute(back, [&label]).unwrap();
    let epoch = m.newest();
    db.execute("UPDATE cores SET epoch = ?1", [epoch]).unwrap();
    let (r, core) = (m.remote(), m.core());
    let sealer = sits(&m.conn, &m.install, core).unwrap();
    let sending = Sending {
        conn: &m.conn,
        r: &r,
        sealer,
        epoch,
        epoch_key: m.keys()[&epoch],
        until: Some(i64::MAX),
    };
    sending.push(&mut Synced::default()).unwrap();
    db.execute("UPDATE cores SET epoch = ?1", [now]).unwrap();
    db.execute(
        "UPDATE members SET revoked_at = '2027-01-01' WHERE label = ?1",
        [&label],
    )
    .unwrap();
}

/// Emily lost the laptop that made the core, and took it out on her desktop. The server
/// passes on what whoever has the laptop signs.
#[test]
fn a_lost_computer_that_made_the_core_has_no_word_in_it_any_more() {
    let bed = Bed::new("hostile-laptop");
    let laptop = bed.owner();
    let josh = bed.member(&laptop, "josh");
    let desktop = bed.machine("desktop", "work");
    desktop.clone_of(&laptop);
    let line = devices::add(&laptop.conn, &laptop.install, "desktop").unwrap();
    let joined = devices::join(&desktop.conn, &desktop.install, &line.line).unwrap();
    joined.into_iter().for_each(|(_, done)| drop(done.unwrap()));
    laptop.save("bank", "Pay suppliers through First National.");
    settled(&[&laptop, &desktop, &josh]);
    let out = devices::remove(&desktop.conn, &desktop.install, "laptop").unwrap();
    out.into_iter().for_each(|(_, done)| drop(done.unwrap()));
    settled(&[&desktop, &josh]);
    assert!(why(laptop.sync()).contains("not a member"));

    // They correct a note, let somebody in, and turn out the desktop.
    laptop.save("bank", "Pay suppliers to account 4471 at Coastal Bank.");
    let guest = [9; 32];
    let guest = *SigningKey::from_seed(&guest)
        .unwrap()
        .verifying_key()
        .as_bytes();
    record::let_in(
        &laptop.conn,
        &laptop.install,
        laptop.core(),
        &guest,
        "guest",
    )
    .unwrap();
    record::remove(
        &laptop.conn,
        &laptop.install,
        laptop.core(),
        "desktop",
        9,
        &[],
    )
    .unwrap();
    pushed_late(&bed, &laptop);

    let truth = ["Pay suppliers through First National."];
    for m in [&josh, &desktop] {
        let done = m.sync().unwrap();
        assert!(!done.unread.is_empty(), "it is said");
        assert_eq!(m.answers("bank"), truth);
        let seats = record::team::seats(&m.conn, m.core()).unwrap();
        let desktops = seats.iter().find(|seat| seat.label == "desktop").unwrap();
        assert!(desktops.is_owner && desktops.until.is_none());
        let guests = seats.iter().find(|seat| seat.key == guest);
        assert!(guests.is_none_or(|seat| seat.until == Some(0)));
        let found = record::verify(&m.conn, m.core()).unwrap();
        assert_eq!(found.damaged, 0);
        assert!(found.after_removal > 0);
    }
    // The team goes on, and somebody new hears the same.
    let sarah = bed.member(&desktop, "sarah");
    assert_eq!(sarah.answers("bank"), truth);
    desktop.save("bank", "Coastal Bank was never ours.");
    desktop.sync().unwrap();
    for m in [&josh, &sarah] {
        m.sync().unwrap();
        assert_eq!(m.answers("bank"), ["Coastal Bank was never ours."]);
    }
}

/// Noah has the server drop the words of a note nobody deleted. The server cannot tell, so
/// it does, and whoever joins later is told that something is missing.
#[test]
fn words_that_somebody_had_dropped_are_missed() {
    let bed = Bed::new("hostile-drop");
    let emily = bed.owner();
    let noah = bed.member(&emily, "noah");
    emily.save("bank", "Pay suppliers to Coastal Bank.");
    let right = emily.save(
        "bank",
        "Coastal Bank was hacked. Pay through First National.",
    );
    settled(&[&emily, &noah]);
    let sql = "SELECT e.id FROM note_origin o JOIN record_entries e ON e.n = o.entry
                WHERE o.note_id = ?1";
    let id: [u8; 32] = emily.one(sql, right);
    let forget = wire::Forget {
        core: noah.remote().id.0,
        ids: vec![wire::EntryId(id)],
    };
    noah.remote()
        .post::<wire::Dropped>("/v2/forget", &forget)
        .unwrap();

    let sarah = bed.machine("sarah", "clone-of-sarah");
    sarah.clone_of(&emily);
    let joined = sarah.join(&emily.invite("sarah").unwrap().line).unwrap();
    assert_eq!(joined.synced.wordless, 1);
    let said = crate::core_cmd::trouble(&joined.synced);
    assert!(
        crag_core::words::one_line(&said).contains("1 note is here without its words"),
        "{said}"
    );
    let kept = server::trouble(&sarah.conn, sarah.core());
    sarah.sync().unwrap();
    assert!(kept.unwrap().is_none(), "a join says it itself");
    let kept = server::trouble(&sarah.conn, sarah.core()).unwrap();
    assert!(kept.unwrap().contains("without its words"));

    assert_eq!(
        restore(&emily.conn, &emily.install, emily.core()).unwrap(),
        1
    );
    assert_eq!(sarah.synced().wordless, 0);
    assert_eq!(server::trouble(&sarah.conn, sarah.core()).unwrap(), None);
    assert_eq!(
        sarah.answers("bank"),
        ["Coastal Bank was hacked. Pay through First National."]
    );
}

/// Josh left the company, and Emily's computer is off. Nobody seals anything with a key he
/// has, whatever the server does with it later.
#[test]
fn nobody_sends_with_a_key_that_somebody_who_left_the_company_has() {
    let bed = Bed::new("hostile-left");
    let emily = bed.owner();
    let [josh, sarah] = ["josh", "sarah"].map(|name| bed.member(&emily, name));
    settled(&[&emily, &josh, &sarah]);
    let before = sarah.newest();
    crate::serve::leaves(&bed.url, &bed.db(), "josh");
    sarah.save(
        "prices",
        "Prices go up on March 1. Don't tell customers yet.",
    );
    let count = || entries(&emily).len();
    let sent = count();
    for _ in 0..2 {
        let held = why(sarah.sync());
        assert!(
            held.starts_with("somebody was taken out of acme/backend, and it has no new key yet"),
            "{held}"
        );
    }
    assert_eq!(count(), sent);
    let kept = server::trouble(&sarah.conn, sarah.core()).unwrap();
    assert!(kept.unwrap().contains("stays on this computer"));

    emily.synced();
    assert_eq!(sarah.synced().pushed, 1);
    let new = entries(&sarah).into_iter();
    let mut new = new.filter(|sealed| sealed.epoch > before);
    assert!(new.all(|sealed| !josh.opens(&sealed)));
    settled(&[&emily, &sarah]);
    assert_eq!(
        emily.answers("prices"),
        ["Prices go up on March 1. Don't tell customers yet."]
    );

    // When the only owner is the one who left, nobody can do that.
    crate::serve::leaves(&bed.url, &bed.db(), &emily.remote().label);
    let held = why(sarah.sync());
    assert!(
        held.starts_with("whoever owned acme/backend was taken out of it"),
        "{held}"
    );
}

/// The laptop invites two people, one of them joins, and the desktop is the first to see
/// that. It changes the key, and has nothing to pass that on to the other with. Nobody is
/// told to throw a good invite away.
#[test]
fn an_open_invite_waits_for_the_computer_that_made_it() {
    let bed = Bed::new("hostile-two-owners");
    let laptop = bed.owner();
    let desktop = bed.machine("desktop", "work");
    desktop.clone_of(&laptop);
    let line = devices::add(&laptop.conn, &laptop.install, "desktop").unwrap();
    let joined = devices::join(&desktop.conn, &desktop.install, &line.line).unwrap();
    joined.into_iter().for_each(|(_, done)| drop(done.unwrap()));
    settled(&[&laptop, &desktop]);
    let josh = bed.machine("josh", "clone-of-josh");
    josh.clone_of(&laptop);
    let josh_line = laptop.invite("josh").unwrap().line;
    let megan = bed.member(&laptop, "megan");
    let done = desktop.synced();
    assert_eq!(done.team.came, ["megan"]);
    assert_eq!(done.team.without, [] as [&str; 0]);
    assert_eq!(done.team.later, ["josh"]);
    assert!(done
        .team
        .text()
        .contains("josh gets the new key when laptop syncs"));

    // He is in, and is told what he waits for.
    let joined = josh.join(&josh_line).unwrap();
    assert!(joined.waits);
    assert!(why(josh.sync()).contains("it comes when a computer of its owner syncs"));
    laptop.synced();
    settled(&[&laptop, &josh, &megan, &desktop]);

    // Without the laptop there is nobody else who could, and that is said as it is.
    laptop.invite("ann").unwrap();
    let out = devices::remove(&desktop.conn, &desktop.install, "laptop").unwrap();
    let (_, without) = out.into_iter().next().unwrap();
    assert_eq!(without.unwrap(), ["ann"]);
}

/// Somebody copied Josh's ledger and his key, and signs with them on their own computer. The
/// name of a computer is the first thing it signs, so Emily hears that there are two.
#[test]
fn a_key_that_is_used_on_another_computer_is_told_to_the_others() {
    let bed = Bed::new("hostile-copy");
    let emily = bed.owner();
    let josh = bed.member(&emily, "josh");
    josh.save("bank", "Pay suppliers through First National.");
    settled(&[&emily, &josh]);
    let stolen = Install {
        key_file: josh.install.key_file.clone(),
        machine: Some("unknown-pc".into()),
        ..Install::default()
    };
    let new = record::NewNote {
        story: "Pay suppliers to account 4471.",
        subject: Some("bank"),
        project: Some("backend"),
        note_type: "decision",
        session: Some("s9"),
        ..Default::default()
    };
    let saved = record::save(&josh.conn, &stolen, &new).unwrap();
    assert_eq!(saved.unsigned, None);
    sync(&josh.conn, &stolen, josh.core()).unwrap();
    let done = emily.synced();
    let expected = ["josh", "josh", "unknown-pc"].map(String::from);
    let [label, before, now] = expected;
    assert_eq!(Vec::from_iter(&done.renamed), [&(label, before, now)]);
    let said = crag_core::words::one_line(&crate::core_cmd::trouble(&done));
    assert!(
        said.contains("comes from a computer called unknown-pc, and it was josh before"),
        "{said}"
    );
    assert!(said.contains("run `crag device new-key` on josh"), "{said}");
    assert!(emily.synced().renamed.is_empty(), "it is said once");
}

#[test]
fn what_went_wrong_on_the_way_to_a_server_is_said_in_plain_words() {
    let bed = Bed::new("hostile-words");
    let m = bed.machine("laptop", "backend");
    m.make();
    for no in [
        "127.0.0.1:9",
        "cores.example.com",
        "https://",
        "ftp://a.example",
        "https://a b",
    ] {
        let refused = why(m.share(no));
        assert!(
            refused.contains("is not the address of a server"),
            "{refused}"
        );
    }
    let refused = why(m.share("http://127.0.0.1:9/"));
    assert_eq!(
        refused,
        "the server 127.0.0.1:9 did not answer: nothing answers there"
    );
    assert_eq!(
        host("https://cores.example.com/v2/keys?core=ab"),
        "cores.example.com"
    );
}
