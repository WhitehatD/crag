//! Who has a seat in a core, as every device has to read it from the record.

use super::super::identity;
use super::super::team::{called, folder, has_seat, is_unsent, own_keys, remove_key, seats, Seat};
use super::enter::assert_verifies;
use super::*;
use crag_crypto::ed25519::SigningKey;

fn of(m: &Machine) -> Vec<Seat> {
    seats(&m.conn, m.core).unwrap()
}

/// What two copies have to agree on: everything but the numbers an entry has here.
fn agreed(m: &Machine) -> Vec<Seat> {
    let mut seats = of(m);
    for seat in &mut seats {
        seat.let_in = 0;
        seat.removed = seat.removed.map(|_| 0);
    }
    seats.sort_by_key(|seat| seat.key);
    seats
}

fn invite(m: &Machine, key: u8, label: &str) {
    let_in(&m.conn, &m.install, m.core, &public(key), label).unwrap();
}

/// A ledger with a file of its own that takes the seat of an invite.
fn joins(folder: &Folder, name: &str, from: &Machine, key: u8) -> Machine {
    let m = Machine::on_disk(name, &folder.0.join(format!("{name}.db")));
    m.pull(from);
    let invite = SigningKey::from_seed(&[key; 32]).unwrap();
    take_seat(&m.conn, &m.install, m.core, invite).unwrap();
    m
}

#[test]
fn a_seat_is_every_key_it_had_and_outlives_its_end() {
    let dir = Folder::new();
    let ana = Machine::new("laptop", 1);
    ana.open();
    invite(&ana, 5, "ben");
    let ben = joins(&dir, "desktop", &ana, 5);
    ana.pull(&ben);

    let [owner, line, bens] = &of(&ana)[..] else {
        panic!("{:?}", of(&ana))
    };
    assert_eq!((owner.key, owner.label.as_str()), (public(1), "laptop"));
    assert!(owner.is_owner && !owner.is_invite && owner.from.is_none());
    assert_eq!((line.key, line.label.as_str()), (public(5), "ben"));
    assert!(line.is_invite && !line.is_owner && line.from.is_none());
    assert_eq!((bens.from, bens.label.as_str()), (Some(public(5)), "ben"));
    assert!(!bens.is_invite && !bens.is_owner && bens.until.is_none());
    assert!(owner.let_in < line.let_in && line.let_in < bens.let_in);
    assert_eq!(agreed(&ana), agreed(&ben));

    // Somebody else of that name comes, and only the one whose key it is goes.
    invite(&ana, 6, "ben");
    let key = bens.key;
    let end =
        |key: &[u8; 32], epoch| remove_key(&ana.conn, &ana.install, ana.core, key, epoch).unwrap();
    assert!(end(&key, 3));
    assert!(!end(&key, 4), "it has ended");
    assert!(!end(&public(9), 4), "nobody has that key");
    assert!(
        !end(&public(1), 4),
        "and nobody can remove whoever made a core"
    );
    let until: Vec<Option<u32>> = of(&ana).iter().map(|seat| seat.until).collect();
    assert_eq!(until, [None, Some(3), Some(3), None]);
    let removed: Vec<bool> = of(&ana).iter().map(|s| s.removed.is_some()).collect();
    assert_eq!(removed, [false, true, true, false]);
    ben.pull(&ana);
    assert_eq!(agreed(&ana), agreed(&ben));
    let floor = "SELECT epoch_floor FROM cores WHERE n = ?1";
    assert_eq!(ben.one::<u32>(floor, ben.core), 3);

    // A removal that is said again counts from the later key on.
    let made = ana.one::<[u8; 32]>(
        "SELECT e.id FROM record_seats s JOIN record_entries e ON e.n = s.n
          WHERE s.label = 'ben' AND s.cut = ?1",
        1,
    );
    ana.write(|conn, writer| {
        let payload = Payload::WriterRemoved(crag_record::Removed {
            seat: Id(made),
            epoch: 7,
        });
        let next = Next {
            parents: vec![Id(made)],
            ..Next::now(&payload)
        };
        writer.write(conn, next)
    });
    assert_eq!(of(&ana)[2].until, Some(7));
    for m in [&ana, &ben] {
        assert_verifies(m);
    }
}

/// No removal can name the seat of whoever made a core. The computer it was made on can
/// be lost all the same, and then another one of the same person takes it off the team.
#[test]
fn the_computer_that_made_a_core_is_taken_out_by_another_of_the_same_person() {
    let ana = Machine::new("laptop", 1);
    ana.open();
    ana.let_in(public(2), "desktop", Role::Owner);
    ana.let_in(public(3), "sarah", Role::Owner);
    ana.let_in(public(4), "ben", Role::Writer);
    let [desktop, sarah, ben] = [("desktop", 2), ("sarah", 3), ("ben", 4)].map(|(name, key)| {
        let m = Machine::new(name, key);
        m.pull(&ana);
        m.open();
        m
    });
    let take_out = |m: &Machine| remove(&m.conn, &m.install, m.core, "laptop", 4, &[]);
    let why = |done: Result<usize>| format!("{:#}", done.unwrap_err());

    // That it is theirs is for the laptop to say. A desktop that says it alone is nobody's.
    let core = ana.id();
    identity::same_person(&desktop.conn, &core, &public(1)).unwrap();
    assert!(why(take_out(&desktop)).contains("nobody can remove whoever made a core"));
    identity::same_person(&ana.conn, &core, &public(2)).unwrap();
    ana.open();
    for m in [&desktop, &sarah, &ben] {
        m.pull(&ana);
    }
    assert!(why(take_out(&sarah)).contains("Another computer of the same person can"));
    let none = |m: &Machine| of(m).iter().all(|seat| seat.until.is_none());
    assert!(none(&sarah) && none(&desktop));
    // Nor when their programs say it all the same: nobody takes it from them.
    for m in [&sarah, &ben] {
        let says = "INSERT INTO core_said (core_id, kind, name) VALUES (?1, 'out', ?2)";
        let out = format!("ed25519:{} 4 {core}", hex(&public(1)));
        m.conn.execute(says, params![core.0, out]).unwrap();
        m.open();
        desktop.pull(m);
        ben.pull(m);
        let mut own = writers(&m.conn, m.core).unwrap().seats.into_iter();
        assert!(own.all(|seat| !seat.is_out) && none(m));
    }
    assert!(none(&desktop) && none(&ben));

    assert_eq!(take_out(&desktop).unwrap(), 1);
    assert_eq!(take_out(&desktop).unwrap(), 0, "it is out");
    assert!(!has_seat(&desktop.conn, desktop.core, "laptop").unwrap());
    assert!(has_seat(&desktop.conn, desktop.core, "ben").unwrap());
    let laptop = |m: &Machine| of(m).into_iter().find(|seat| seat.key == public(1));
    let out = laptop(&desktop).unwrap();
    assert_eq!((out.until, out.is_owner), (Some(4), true));
    assert!(is_unsent(&desktop.conn, out.removed.unwrap()).unwrap());

    // Whoever has it writes a note and lets somebody in, and the desktop had not seen that.
    // Neither counts, on any copy, whichever of the two it hears first. Whom it let in
    // before stays.
    let bank = ben.save("bank", "Pay suppliers through First National.", &[]);
    ana.pull(&ben);
    ana.save("bank", "Pay suppliers at Coastal Bank.", &[]);
    ana.let_in(public(5), "thief", Role::Writer);
    for (m, first, second) in [
        (&desktop, &ana, &ben),
        (&sarah, &ana, &desktop),
        (&ben, &desktop, &ana),
    ] {
        for other in [first, second, &desktop] {
            m.pull(other);
        }
        let until: Vec<Option<u32>> = of(m).iter().map(|seat| seat.until).collect();
        assert_eq!(until, [Some(4), None, None, None, Some(0)]);
        let seats = writers(&m.conn, m.core).unwrap().seats;
        let out: Vec<bool> = seats.iter().map(|seat| seat.is_out).collect();
        assert_eq!(out, [true, false, false, false, false]);
        let removed: Vec<bool> = seats.iter().map(|seat| seat.is_removed).collect();
        assert_eq!(removed, [false, false, false, false, true]);
        assert_eq!(seats[0].uncounted, 2);
        let found = crate::record::verify(&m.conn, m.core).unwrap();
        assert_eq!((found.after_removal, found.damaged), (2, 0));
        assert_eq!(m.snapshot().heads["bank"], BTreeSet::from([bank]));
        assert_verifies(m);
    }
    assert_eq!(agreed(&sarah), agreed(&desktop));
    assert_eq!(agreed(&ben), agreed(&desktop));

    // It is found again, and comes back with a seat of its own.
    desktop.let_in(public(6), "laptop", Role::Owner);
    assert!(has_seat(&desktop.conn, desktop.core, "laptop").unwrap());
    assert_eq!(laptop(&desktop).unwrap().until, Some(4));
    assert_eq!(
        remove(
            &desktop.conn,
            &desktop.install,
            desktop.core,
            "laptop",
            9,
            &[]
        )
        .unwrap(),
        1
    );
    assert_eq!(
        laptop(&desktop).unwrap().until,
        Some(4),
        "only the new seat ends"
    );
}

/// A ledger that hands over to a new key is another member of the team, and the old one
/// is to be taken off it. Until that is done it has both.
#[test]
fn a_ledger_that_hands_over_has_two_keys_in_one_seat() {
    let ana = Machine::new("laptop", 1);
    invite(&ana, 2, "ben");
    let own = |m: &Machine| -> Vec<[u8; 32]> {
        let keys = own_keys(&m.conn, &m.install, m.core).unwrap();
        keys.iter()
            .map(|key| *key.verifying_key().as_bytes())
            .collect()
    };
    let ben = Machine::new("desktop", 2);
    ben.pull(&ana);
    ben.save("s", "with the key he has", &[]);
    assert_eq!((own(&ana), own(&ben)), (vec![public(1)], vec![public(2)]));

    let keys = format!("{} {}", seed(3), seed(2));
    let ben = Machine {
        install: install("desktop", Some(keys), None),
        ..ben
    };
    assert_eq!(own(&ben), [public(2)], "the other is in no core yet");
    ben.save("s", "with the next one", &[]);
    assert_eq!(own(&ben), [public(3), public(2)]);
    let seats = of(&ben);
    let [.., old, new] = &seats[..] else {
        panic!("{seats:?}")
    };
    assert_eq!((old.key, new.key), (public(2), public(3)));
    assert_eq!((new.from, new.label.as_str()), (Some(old.key), "ben"));

    // What signs with a key somebody else has too can take another before any entry
    // shows that.
    let dir = Folder::new();
    let cleo = Machine::on_disk("tower", &dir.0.join("tower.db"));
    cleo.open();
    let before = own(&cleo);
    new_key(&cleo.conn, &cleo.install, cleo.core).unwrap();
    let after = own(&cleo);
    assert_eq!((after.len(), after[1]), (2, before[0]));
    cleo.save("s", "with the new one", &[]);
    assert_eq!(own(&cleo), after);
    assert_verifies(&cleo);

    let newest = new.let_in;
    assert!(is_unsent(&ben.conn, newest).unwrap());
    super::super::server::on_server(&ben.conn, newest, 1).unwrap();
    assert!(!is_unsent(&ben.conn, newest).unwrap());
}

#[test]
fn a_place_on_a_team_is_beside_the_ledger_and_known_by_the_core() {
    let dir = Folder::new();
    let ana = Machine::on_disk("laptop", &dir.0.join("engine.db"));
    ana.open();
    let place = folder(&ana.conn, ana.core).unwrap();
    assert_eq!(
        place.file_name().unwrap().to_str(),
        Some(&*ana.id().to_string())
    );
    let beside = place.parent().unwrap();
    assert_eq!(beside.file_name().unwrap(), "engine.db.team");
    assert_eq!(
        beside.parent().unwrap(),
        file_of(&dir.0.join("engine.db")).parent().unwrap()
    );
    let nowhere = Machine::new("laptop", 1);
    nowhere.open();
    assert!(folder(&nowhere.conn, nowhere.core).is_err());

    assert_eq!(called("  Emily's laptop "), "Emily's laptop");
    for none in ["", "two\nlines", &"x".repeat(65)] {
        assert_eq!(called(none), "owner");
    }
}
