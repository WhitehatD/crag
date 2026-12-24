//! A person's computers, in the order they would do it: a second one, saying that two
//! are theirs, a new key, and one that is lost.

use super::super::identity::tests::seen;
use super::super::tests::{Bed, Machine};
use super::*;

const NONE: [String; 0] = [];

fn done<T>(each: Each<T>) -> Vec<(String, T)> {
    let each = each.into_iter();
    each.map(|(name, done)| match done {
        Ok(done) => (name, done),
        Err(why) => panic!("{name}: {why:#}"),
    })
    .collect()
}

fn why<T>(done: Result<T>) -> String {
    format!("{:#}", done.err().expect("it worked"))
}

/// Emily's desktop, let in by her laptop with one line.
fn second(bed: &Bed, laptop: &Machine) -> Machine {
    let desktop = bed.machine("desktop", "work-on-backend");
    desktop.clone_of(laptop);
    let added = add(&laptop.conn, &laptop.install, "desktop").unwrap();
    assert_eq!(added.not, []);
    let joined = done(join(&desktop.conn, &desktop.install, &added.line).unwrap());
    assert_eq!(joined.len(), added.cores.len());
    desktop
}

#[test]
fn a_second_computer_comes_into_every_core_with_one_line() {
    let bed = Bed::new("second");
    let laptop = bed.owner();
    laptop.save("prices.tax", "prices include tax");
    identity::call_me(&laptop.conn, Some("Emily Carter")).unwrap();
    // A second core, and one that is not shared.
    let (other, _) = cores::make(&laptop.conn, &laptop.install, "acme/site").unwrap();
    let grant = super::super::Grant::Admin(crate::serve::ADMIN.into());
    super::super::share(&laptop.conn, &laptop.install, other, &bed.url, &grant).unwrap();
    cores::make(&laptop.conn, &laptop.install, "acme/alone").unwrap();

    let desktop = bed.machine("desktop", "work-on-backend");
    desktop.clone_of(&laptop);
    let added = add(&laptop.conn, &laptop.install, "desktop").unwrap();
    assert_eq!(added.cores, ["acme/backend", "acme/site"]);
    let damaged = join(&desktop.conn, &desktop.install, &added.line[..60]);
    assert_eq!(why(damaged), "the line is damaged: copy all of it");
    let joined = done(join(&desktop.conn, &desktop.install, &added.line).unwrap());
    let names: Vec<&str> = joined.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["acme/backend", "acme/site"]);
    assert_eq!(desktop.answers("prices.tax"), ["prices include tax"]);

    // Both are one person's, on both computers, and each has a key of its own.
    laptop.synced();
    for m in [&laptop, &desktop] {
        let (one, other) = (seen(m, "laptop"), seen(m, "desktop"));
        assert_eq!(one.person.also, ["desktop"]);
        assert_eq!(other.person.also, ["laptop"]);
        assert_eq!(other.person.name.as_deref(), Some("Emily Carter"));
        assert_eq!(other.person.named_by, None, "nobody else says that name");
        assert!(other.is_owner && one.key != other.key);
    }
    // It lets others in, which only an owner can.
    let josh = bed.machine("josh", "clone-of-josh");
    josh.clone_of(&laptop);
    josh.join(&desktop.invite("josh").unwrap().line).unwrap();
    josh.save("orders.table", "the reports read it");
    josh.synced();
    laptop.synced();
    assert_eq!(laptop.answers("orders.table"), ["the reports read it"]);

    // The line let one computer in, and lets in no other. Used again on the same one it
    // changes nothing.
    done(join(&desktop.conn, &desktop.install, &added.line).unwrap());
    let thief = bed.machine("thief", "clone-of-thief");
    for (_, tried) in join(&thief.conn, &thief.install, &added.line).unwrap() {
        assert!(why(tried).contains("was used already"));
    }
    let again = why(add(&laptop.conn, &laptop.install, "desktop").map(|added| added.line));
    assert!(again.contains("desktop is in it already"), "{again}");
    for m in [&laptop, &desktop, &josh] {
        m.assert_verifies();
    }
}

/// Josh is in Emily's core. That his two computers are his is for them to say, and he
/// cannot say it of hers.
#[test]
fn two_computers_are_one_persons_once_both_say_so() {
    let bed = Bed::new("both");
    let laptop = bed.owner();
    let josh = bed.member(&laptop, "josh");
    let tower = bed.member(&laptop, "josh-tower");
    let added = why(add(&josh.conn, &josh.install, "another").map(|added| added.line));
    assert!(added.contains("somebody else owns it"), "{added}");

    done(same(&josh.conn, &josh.install, "josh-tower").unwrap());
    tower.synced();
    laptop.synced();
    assert_eq!(
        seen(&laptop, "josh").person.also,
        NONE,
        "one side alone is no more than a claim"
    );
    done(same(&tower.conn, &tower.install, "josh").unwrap());
    laptop.synced();
    assert_eq!(seen(&laptop, "josh").person.also, ["josh-tower"]);

    // He says it of her laptop too, and nothing comes of it.
    done(same(&josh.conn, &josh.install, "laptop").unwrap());
    identity::call_me(&josh.conn, Some("emily")).unwrap();
    josh.synced();
    laptop.synced();
    assert_eq!(seen(&laptop, "laptop").person.also, NONE);
    assert_eq!(seen(&laptop, "josh").person.also, ["josh-tower"]);

    let nobody = why(same(&josh.conn, &josh.install, "sarah").map(drop));
    assert!(
        nobody.starts_with("no other computer is called sarah"),
        "{nobody}"
    );
    assert!(
        same(&josh.conn, &josh.install, "josh").is_err(),
        "it is itself"
    );
}

/// The laptop made the core, and nobody can take that seat. Emily's desktop turns it out
/// all the same, and nobody else is locked out by that: neither who came before the
/// desktop nor who came after it.
#[test]
fn a_lost_computer_is_taken_out_from_another_one_though_it_made_the_core() {
    let bed = Bed::new("lost-device");
    let laptop = bed.owner();
    let josh = bed.member(&laptop, "josh");
    let desktop = second(&bed, &laptop);
    let late = bed.member(&laptop, "late");
    laptop.synced();
    desktop.synced();
    laptop.invite("open").unwrap();

    let mut itself = remove(&desktop.conn, &desktop.install, "desktop").unwrap();
    assert!(why(itself.remove(0).1).contains("desktop is this computer"));
    // The desktop has no secret of an invite the laptop gave out after it came, and says
    // whose that was.
    let out = done(remove(&desktop.conn, &desktop.install, "laptop").unwrap());
    assert_eq!(
        out,
        [("acme/backend".to_string(), vec!["open".to_string()])]
    );
    assert!(why(laptop.sync()).contains("this machine is not a member of acme/backend any more"));
    let out = seen(&desktop, "laptop");
    assert!(out.is_out && !out.is_removed);

    // Those who stay go on, and what is new is under a key the laptop never had.
    desktop.save("prices.tax", "tax is added at checkout");
    desktop.synced();
    for m in [&josh, &late] {
        m.synced();
        assert_eq!(m.answers("prices.tax"), ["tax is added at checkout"]);
        assert_eq!(m.keys(), desktop.keys());
        assert_eq!(m.floor(), desktop.floor());
    }
    let sealed: i64 = bed
        .db()
        .query_row("SELECT MAX(epoch) FROM entries", [], |r| r.get(0))
        .unwrap();
    assert!(!laptop.keys().contains_key(&u32::try_from(sealed).unwrap()));

    // It stays out: its seat is still there, and the team does not take it for one.
    let on = |label: &str| {
        let name = crate::wire::team::name(&desktop.remote().id.0, 0);
        let members = crag_mls::server::members(&bed.db(), &name).unwrap();
        members.iter().any(|member| member.name == label)
    };
    for m in [&desktop, &josh, &desktop] {
        m.synced();
    }
    assert!(on("desktop") && on("josh") && on("late") && !on("laptop"));
    let done = remove(&desktop.conn, &desktop.install, "laptop").map(drop);
    assert!(why(done).starts_with("no computer is called laptop"));

    // It was behind the sofa. It comes back like any other computer.
    let added = add(&desktop.conn, &desktop.install, "laptop").unwrap();
    super::tests::done(join(&laptop.conn, &laptop.install, &added.line).unwrap());
    desktop.synced();
    laptop.save("prices.region", "each region has its own");
    for m in [&laptop, &desktop, &josh] {
        m.synced();
    }
    assert!(on("laptop"));
    assert_eq!(josh.answers("prices.region"), ["each region has its own"]);
    assert_eq!(laptop.answers("prices.tax"), ["tax is added at checkout"]);

    let nobody = why(remove(&desktop.conn, &desktop.install, "tablet").map(drop));
    assert!(
        nobody.starts_with("no computer is called tablet"),
        "{nobody}"
    );
    desktop.assert_verifies();
}

#[test]
fn a_computer_that_was_taken_out_comes_back_with_a_new_line() {
    let bed = Bed::new("back-device");
    let laptop = bed.owner();
    let desktop = second(&bed, &laptop);
    done(remove(&laptop.conn, &laptop.install, "desktop").unwrap());
    assert!(desktop.sync().is_err());
    laptop.synced();
    assert!(seen(&laptop, "desktop").is_removed);

    let added = add(&laptop.conn, &laptop.install, "desktop").unwrap();
    done(join(&desktop.conn, &desktop.install, &added.line).unwrap());
    laptop.save("prices.tax", "prices include tax");
    laptop.synced();
    desktop.synced();
    assert_eq!(desktop.answers("prices.tax"), ["prices include tax"]);
    assert!(desktop.remote().is_owner);
    assert_eq!(seen(&laptop, "laptop").person.also, ["desktop"]);
}

/// The line was in a message somebody else can read later. With what the server has it
/// opens nothing: a computer that owns the core wraps the core's keys for itself with a
/// secret nobody was ever sent.
#[test]
fn a_line_that_was_used_opens_nothing() {
    let bed = Bed::new("used-line");
    let laptop = bed.owner();
    laptop.save("prices.tax", "prices include tax");
    let desktop = bed.machine("desktop", "work-on-backend");
    desktop.clone_of(&laptop);
    let added = add(&laptop.conn, &laptop.install, "desktop").unwrap();
    done(join(&desktop.conn, &desktop.install, &added.line).unwrap());
    let text = unbase64url(added.line.strip_prefix(PREFIX).unwrap()).unwrap();
    let line: Line = serde_json::from_slice(&text).unwrap();
    let sent = Invite::read(&line.cores[0].invite).unwrap().pass.member;
    let mut in_line = line.cores[0].members.values();
    let hers = hex(&laptop.remote().member);
    assert!(
        in_line.all(|secret| *secret != hers),
        "nor that of the laptop"
    );

    for m in [&laptop, &desktop, &laptop, &desktop] {
        m.synced();
    }
    let r = desktop.remote();
    let given: crate::wire::Keys = r.get_json("/v2/keys", &[]).unwrap();
    assert_eq!(given.envelopes.len(), desktop.keys().len());
    for kept in given.envelopes {
        let open = |secret: &[u8; 32]| {
            crag_record::seal::open_epoch(secret, &r.id, "desktop", kept.epoch, &kept.key)
        };
        assert!(open(&sent).is_err() && open(&r.member).is_ok());
    }
}

/// A reply was lost, so nobody has the line. The same command goes on.
#[test]
fn adding_goes_on_where_it_was_cut_short() {
    let bed = Bed::new("cut");
    let laptop = bed.owner();
    let r = laptop.remote();
    let first = begun(&laptop.conn, &r, "desktop").unwrap();
    let key = SigningKey::from_seed(&first.seed).unwrap();
    let key = *key.verifying_key().as_bytes();
    not_begun(&laptop.conn, r.core, "desktop").unwrap();
    identity::let_in_owner(&laptop.conn, &laptop.install, r.core, &key, "desktop").unwrap();
    // It is not given to somebody else, who would own the core with it.
    let refused = why(not_begun(&laptop.conn, r.core, "desktop"));
    assert!(refused.contains("desktop would own the core"), "{refused}");
    not_begun(&laptop.conn, r.core, "josh").unwrap();

    let desktop = second(&bed, &laptop);
    laptop.synced();
    assert!(seen(&laptop, "desktop").is_owner && desktop.remote().is_owner);
    let seats = "SELECT COUNT(*) FROM record_seats WHERE label = ?1";
    assert_eq!(laptop.one::<i64>(seats, "desktop"), 1);
}

/// An invite for somebody else was cut short. Its holder does not become an owner.
#[test]
fn somebody_elses_invite_does_not_become_an_owners() {
    let bed = Bed::new("theirs");
    let laptop = bed.owner();
    let r = laptop.remote();
    let begun = begun(&laptop.conn, &r, "josh").unwrap();
    let key = SigningKey::from_seed(&begun.seed).unwrap();
    let key = *key.verifying_key().as_bytes();
    record::let_in(&laptop.conn, &laptop.install, r.core, &key, "josh").unwrap();
    let refused = why(add(&laptop.conn, &laptop.install, "josh").map(|added| added.line));
    assert!(
        refused.contains("an invite for josh was cut short"),
        "{refused}"
    );
    let josh = bed.machine("josh", "clone-of-josh");
    josh.clone_of(&laptop);
    not_begun(&laptop.conn, r.core, "josh").unwrap();
    josh.join(&laptop.invite("josh").unwrap().line).unwrap();
    laptop.synced();
    assert!(!seen(&laptop, "josh").is_owner && !josh.remote().is_owner);
}

#[test]
fn a_new_key_takes_over_everywhere_and_the_old_one_is_done() {
    let bed = Bed::new("new-key");
    let laptop = bed.owner();
    let desktop = second(&bed, &laptop);
    laptop.save("prices.tax", "prices include tax");
    laptop.synced();
    let before = seen(&laptop, "laptop").key;

    let (new, told) = new_key(&laptop.conn, &laptop.install).unwrap();
    done(told);
    assert_eq!(
        (new.cores, new.not),
        (vec!["acme/backend".to_string()], vec![])
    );
    assert_ne!(before.as_deref(), Some(new.key.as_str()));
    laptop.save("prices.tax", "tax is added at checkout");
    laptop.synced();
    desktop.synced();
    let shown = seen(&desktop, "laptop");
    assert_eq!(shown.key.as_deref(), Some(new.key.as_str()));
    assert!(shown.twice.is_empty() && shown.is_owner);
    // It is still hers, and both say so.
    assert_eq!(shown.person.also, ["desktop"]);
    assert_eq!(desktop.answers("prices.tax"), ["tax is added at checkout"]);
    // The server has the new one from the same member.
    let keys: i64 = bed
        .db()
        .query_row(
            "SELECT COUNT(*) FROM member_keys k JOIN members m USING (token_hash)
              WHERE m.label = 'laptop'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(keys, 2);
    for m in [&laptop, &desktop] {
        m.assert_verifies();
    }
}
