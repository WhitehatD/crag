//! Letting machines in and ending their seats, the notes that waited for a core,
//! and what a server has of it.

use super::enter::{assert_verifies, place_of, words_of};
use super::*;
use crate::cores::Named;
use crag_crypto::ed25519::SigningKey;
use crag_record::seal::{self, Envelope};

fn key(of: u8) -> SigningKey {
    SigningKey::from_seed(&[of; 32]).unwrap()
}

/// A ledger with a key file of its own, that has the core but no seat in it.
fn newcomer_on_disk(folder: &Folder, name: &str, from: &Machine) -> Machine {
    let m = Machine::on_disk(name, &folder.0.join(format!("{name}.db")));
    m.pull(from);
    m
}

fn why<T>(done: Result<T>) -> String {
    format!("{:#}", done.err().expect("it worked"))
}

fn may_write_there(m: &Machine) -> bool {
    crate::cores::open_to(&m.conn, &m.named()).unwrap().is_ok()
}

fn invited(m: &Machine, key: u8, label: &str) {
    let_in(&m.conn, &m.install, m.core, &public(key), label).unwrap();
}

fn joins(m: &Machine, invite: u8) -> Result<()> {
    take_seat(&m.conn, &m.install, m.core, key(invite))
}

// --- Seats

#[test]
fn an_invite_gives_its_seat_to_one_machine_and_no_owner_has_to_be_there() {
    let folder = Folder::new();
    let ana = Machine::new("laptop", 1);
    ana.open();
    let ben = newcomer_on_disk(&folder, "desktop", &ana);
    let refused = why(joins(&ben, 5));
    assert!(
        refused.contains("does not know this invite yet"),
        "{refused}"
    );

    invited(&ana, 5, " ben ");
    let before = ana.export();
    invited(&ana, 5, "somebody else");
    assert_eq!(ana.export(), before, "the key is in");
    assert!(why(let_in(
        &ana.conn,
        &ana.install,
        ana.core,
        &public(6),
        "a\nb"
    ))
    .contains("one line"));

    ben.pull(&ana);
    assert!(!may_write_there(&ben));
    joins(&ben, 5).unwrap();
    assert!(may_write_there(&ben));
    let export = ben.export();
    joins(&ben, 5).unwrap();
    assert_eq!(ben.export(), export, "a run that was cut short goes on");
    ben.save("s", "by ben", &[]);
    ana.pull(&ben);
    let Writers { seats, .. } = writers(&ana.conn, ana.core).unwrap();
    assert_eq!(seats.len(), 2);
    assert_eq!((seats[1].label.as_str(), seats[1].is_owner), ("ben", false));
    assert_eq!((seats[1].entries, seats[1].uncounted), (3, 0));

    // The line in somebody else's hands, once the core shows that it was used.
    let cleo = newcomer_on_disk(&folder, "tower", &ana);
    let refused = why(joins(&cleo, 5));
    assert!(
        refused.contains("this invite was used already"),
        "{refused}"
    );
    assert!(!may_write_there(&cleo));
    // An owner took one back before anybody came.
    invited(&ana, 6, "cleo");
    assert_eq!(
        remove(&ana.conn, &ana.install, ana.core, "cleo", 1, &[]).unwrap(),
        1
    );
    cleo.pull(&ana);
    assert!(why(joins(&cleo, 6)).contains("took this invite back"));
    for m in [&ana, &cleo] {
        assert_verifies(m);
        assert_the_program_agrees(m);
    }
}

/// Neither machine knew of the other. Both count, and nobody is told that a
/// machine's own key was stolen.
#[test]
fn an_invite_used_on_two_machines_is_shown_as_that_on_each() {
    let folder = Folder::new();
    let ana = Machine::new("laptop", 1);
    invited(&ana, 5, "ben");
    let two = ["desktop", "tower"].map(|name| newcomer_on_disk(&folder, name, &ana));
    for m in &two {
        joins(m, 5).unwrap();
    }
    two[0].pull(&two[1]);
    two[1].pull(&two[0]);
    ana.pull(&two[0]);
    for m in [&two[0], &two[1], &ana] {
        let seat = writers(&m.conn, m.core).unwrap().seats.swap_remove(1);
        let [twice] = &seat.twice[..] else {
            panic!("{:?}", seat.twice)
        };
        assert!(twice.is_invite && !twice.is_elsewhere, "{twice:?}");
        assert_eq!(seat.uncounted, 0);
        assert_verifies(m);
    }
    assert_eq!(own_keys_used_twice(&two[0].conn).unwrap().len(), 1);
}

/// A ledger that says nothing of itself has written there too, and its notes go
/// to the core.
#[test]
fn a_machine_without_a_name_can_write_once_it_has_its_seat() {
    let ana = Machine::new("laptop", 1);
    invited(&ana, 5, "ben");
    let nobody = Install {
        given: Some(seed(2)),
        ..Install::default()
    };
    let ben = Machine::over(ledger(), nobody);
    ben.pull(&ana);
    joins(&ben, 5).unwrap();
    assert!(may_write_there(&ben));
    let saved = ben.save("s", "by ben", &[]);
    assert_eq!(ben.state(saved), State::Counts);
}

#[test]
fn a_machine_that_was_removed_comes_back_with_a_new_key() {
    let folder = Folder::new();
    let ana = Machine::new("laptop", 1);
    invited(&ana, 5, "ben");
    let ben = newcomer_on_disk(&folder, "desktop", &ana);
    let first = newcomer(&ben.conn, &ben.install, ben.core).unwrap().key();
    let again = newcomer(&ben.conn, &ben.install, ben.core).unwrap().key();
    assert_eq!(first, again, "the key it has, as long as it can use that");
    joins(&ben, 5).unwrap();
    let kept = ben.save("s", "before", &[]);
    ana.pull(&ben);
    let lost = ben.save("s", "nobody held it", &[]);
    assert_eq!(
        remove(&ana.conn, &ana.install, ana.core, "ben", 1, &[]).unwrap(),
        1
    );

    invited(&ana, 6, "ben");
    ben.pull(&ana);
    assert!(!may_write_there(&ben));
    joins(&ben, 6).unwrap();
    let after = ben.save("s", "after", &[]);
    ana.pull(&ben);
    let key: [u8; 32] = ana.one(
        "SELECT w.key FROM record_entries e JOIN record_writers w ON w.w = e.writer WHERE e.id = ?1",
        after.0,
    );
    assert_ne!(key, first);
    for m in [&ana, &ben] {
        let states = [kept, lost, after].map(|id| m.state(id));
        assert_eq!(states, [State::Counts, State::AfterRemoval, State::Counts]);
        assert!(m
            .marks()
            .iter()
            .all(|(_, fork, elsewhere)| fork.or(*elsewhere).is_none()));
        assert_verifies(m);
    }
    assert_the_program_agrees(&ana);

    // Where crag may not add a key, it says what to do.
    let given = Machine {
        install: install("desktop", Some(seed(1)), None),
        ..ana
    };
    let refused = why(newcomer(&given.conn, &given.install, given.core));
    assert!(refused.contains("put a new seed in front"), "{refused}");
}

#[test]
fn a_removal_keeps_every_branch_the_owner_holds_or_what_it_is_told_to() {
    let folder = Folder::new();
    let ana = Machine::new("laptop", 1);
    ana.let_in(public(2), "ben", Role::Writer);
    let ben = Machine::new("desktop", 2);
    ben.pull(&ana);
    let first = ben.save("s", "the first", &[]);
    // A copy of his ledger goes on beside it, and both end with a note.
    let copy = ben.copy(&folder);
    let ends = [
        ben.save("s", "one end", &[]),
        copy.save("s", "the other", &[]),
    ];
    // The second also has an entry nobody understands after its last note.
    let (_, strange) = strange(&copy, ends[1], 2);
    for m in [&ben, &copy] {
        ana.pull(m);
    }
    ana.take(&strange);
    let conn = &ana.conn;
    let end = |last: &[Id]| remove(conn, &ana.install, ana.core, "ben", 1, last);
    assert!(why(end(&[ana.id()])).contains("ben did not sign entry"));
    let states = |ids: &[Id]| -> Vec<State> { ids.iter().map(|id| ana.state(*id)).collect() };

    // As far as it holds them now.
    {
        let undone = conn.unchecked_transaction().unwrap();
        assert_eq!(end(&[]).unwrap(), 1);
        assert_eq!(states(&ends), [State::Counts; 2]);
        let strange = crag_record::id_of(&strange.header);
        assert_eq!(states(&[strange]), [State::NotUnderstood]);
        undone.rollback().unwrap();
    }
    // Up to the last good one.
    assert_eq!(end(&[first]).unwrap(), 1);
    assert_eq!(states(&[first]), [State::Counts]);
    assert_eq!(states(&ends), [State::AfterRemoval; 2]);
    let floor: u32 = ana.one("SELECT epoch_floor FROM cores WHERE n = ?1", ana.core);
    assert_eq!(floor, 1);
    assert_eq!(
        end(&[]).unwrap(),
        0,
        "there is nobody of that name any more"
    );
    let refused = why(remove(conn, &ana.install, ana.core, "laptop", 2, &[]));
    assert!(
        refused.contains("nobody can remove whoever made a core"),
        "{refused}"
    );
    assert_verifies(&ana);
    assert_the_program_agrees(&ana);
}

#[test]
fn two_seats_of_one_name_end_together() {
    let ana = Machine::new("laptop", 1);
    for key in [2, 3, 5] {
        ana.let_in(public(key), "ben", Role::Writer);
    }
    let two = [2, 3].map(|key| {
        let m = Machine::new("desktop", key);
        m.pull(&ana);
        let last = [m.save("s", "a note", &[]), m.save("s", "another", &[])];
        (m, last)
    });
    for (m, _) in &two {
        ana.pull(m);
    }
    let end = |last: &[Id]| remove(&ana.conn, &ana.install, ana.core, "ben", 4, last);
    let [(_, one), (_, other)] = &two;
    let refused = why(end(&one[..1]));
    assert!(refused.contains("more than one seat"), "{refused}");
    assert_eq!(
        end(&[one[0], other[1]]).unwrap(),
        3,
        "and the one nobody took"
    );
    let states = [one[0], one[1], other[0], other[1]].map(|id| ana.state(id));
    let [kept, lost] = [State::Counts, State::AfterRemoval];
    assert_eq!(states, [kept, lost, kept, kept]);
    let cut: i64 = ana.one(
        "SELECT SUM(cut) FROM record_seats WHERE core = ?1",
        ana.core,
    );
    assert_eq!(cut, 3);
    assert_verifies(&ana);
}

#[test]
fn an_entry_is_named_by_its_id_the_start_of_that_or_its_note() {
    let ana = Machine::new("laptop", 1);
    let id = ana.save("s", "a note", &[]);
    let named = |word: &str| entry_named(&ana.conn, ana.core, word);
    let text = id.to_string();
    for word in [
        &text,
        &text[..8],
        &text[..31],
        &format!("#{}", ana.number(id)),
    ] {
        assert_eq!(named(word).unwrap(), id, "{word}");
    }
    for word in [
        "",
        "#",
        "#99",
        &text[..7],
        &text.to_uppercase(),
        "zzzzzzzz",
        "%%%%%%%%",
    ] {
        assert!(
            why(named(word)).starts_with("acme/backend has no entry"),
            "{word}"
        );
    }
    let personal = entry_named(&ana.conn, 1, &text);
    assert!(why(personal).starts_with("personal has no entry"));
}

// --- Notes that waited for a core

/// Two of them on a subject the core has as well, one that names another, one
/// whose repository gave no id, one of another core and one that is deleted.
#[test]
fn notes_that_waited_for_a_core_go_there_and_link_only_to_each_other() {
    let ana = Machine::new("laptop", 1);
    let hers = ana.save("deploy.key", "in the vault", &[]);
    invited(&ana, 5, "ben");
    let mut ben = Machine::over(ledger(), install("desktop", Some(seed(2)), None));
    ben.conn
        .execute("DELETE FROM cores WHERE n = ?1", [ben.core])
        .unwrap();
    let naming = |id: Option<Id>| Named {
        name: "acme/backend".into(),
        id,
        project: Some("p".into()),
        file: PathBuf::new(),
    };
    let save_in = |named: &Named, subject: &str, story: &str, refs: &[Ref]| {
        let new = NewNote {
            named: Some(named),
            // What this machine calls the folder.
            project: Some("p-2"),
            refs,
            ..note_on(subject, story)
        };
        save(&ben.conn, &ben.install, &new).unwrap().id
    };
    let this = naming(Some(ana.id()));
    let first = save_in(&this, "deploy.key", "in 1Password", &[]);
    // One of his own is between the two.
    let own = NewNote {
        project: Some("p-2"),
        ..note_on("deploy.key", "his own")
    };
    let own = save(&ben.conn, &ben.install, &own).unwrap().id;
    let relation = Relation::BuildsOn;
    let refs = [Ref {
        relation,
        id: first,
    }];
    let second = save_in(&this, "deploy.key", "and rotated", &refs);
    let unsure = save_in(
        &naming(None),
        "deploy.key",
        "in a repository without an id",
        &[],
    );
    let other = save_in(&naming(Some(Id([7; 32]))), "s", "of another core", &[]);
    let gone = save_in(&this, "s", "deleted since", &[]);
    delete(&ben.conn, &ben.install, gone).unwrap();
    assert_eq!(place_of(&ben, second), (vec![first, own], None));

    let core = crate::cores::arrive(&ben.conn, &ana.id(), "acme/backend").unwrap();
    ben.core = core;
    let nothing = put_wanted(&ben.conn, &ben.install, core).unwrap();
    assert_eq!(nothing.moved, [] as [i64; 0], "it may not write there yet");
    assert_eq!(nothing.stayed.len(), 2);
    ben.pull(&ana);
    joins(&ben, 5).unwrap();
    let done = put_wanted(&ben.conn, &ben.install, core).unwrap();
    assert_eq!((done.moved, done.stayed), (vec![first, second], vec![]));
    assert_eq!(place_of(&ben, first), (vec![], None));
    assert_eq!(place_of(&ben, second), (vec![first], None));
    let words = words_of(&ben, second);
    assert_eq!(
        words.project.as_deref(),
        Some("p"),
        "what the core calls it"
    );
    assert_eq!(words.entered, Some(Late::Moved));
    assert_eq!(words.refs.len(), 1);
    assert_eq!(ben.heads("deploy.key"), [hers, ben.entry(second)].into());

    let wanted = |name| crate::cores::wanted_by_name(&ben.conn, name).unwrap();
    assert_eq!(wanted("acme/backend"), [unsure]);
    assert_eq!(wanted("acme/other"), [] as [i64; 0]);
    for id in [own, unsure, other] {
        let of = crate::cores::of(&ben.conn, id).unwrap();
        assert_eq!(of.as_deref(), Some("personal"), "#{id}");
    }
    let again = put_wanted(&ben.conn, &ben.install, core).unwrap();
    assert_eq!(again, Wanted::default());
    ana.pull(&ben);
    assert_eq!(ana.heads("deploy.key"), ben.heads("deploy.key"));
    for m in [&ana, &ben] {
        assert_verifies(m);
        assert_the_program_agrees(m);
    }
    ben.core = 1;
    assert_verifies(&ben);
}

// --- What a server has

const EPOCH_KEY: [u8; 32] = [4; 32];

/// What this machine would send of an entry.
fn sealed(m: &Machine, id: Id) -> Envelope {
    let tx = begin(&m.conn).unwrap();
    let sealer = writer(&tx, &m.install, m.core).unwrap().sealer();
    tx.commit().unwrap();
    let envelope = sealer.seal(&find(m, id), 0, &EPOCH_KEY).unwrap();
    assert_eq!(envelope.check(&m.id(), &sealer.key()), Ok(()));
    envelope
}

fn take_sealed(m: &Machine, sealed: &Envelope) -> (Taken, Option<Kind>) {
    let tx = begin(&m.conn).unwrap();
    let taken = server::accept_sealed(&tx, m.core, sealed, &[EPOCH_KEY]).unwrap();
    tx.commit().unwrap();
    taken
}

fn on_server(m: &Machine, id: Id) -> u8 {
    m.one("SELECT on_server FROM record_entries WHERE id = ?1", id.0)
}

#[test]
fn what_a_sealed_entry_says_of_the_server_is_kept() {
    let ana = Machine::new("laptop", 1);
    let id = ana.save("s", "the words", &[]);
    let deletion_of = ana.save("t", "to be deleted", &[]);
    let deletion = ana.delete(deletion_of);
    let reader = Machine::new("reader", 9);
    reader.name_core(ana.id());
    for entry in ana.entries() {
        let of = crag_record::id_of(&entry.header);
        if of != id {
            reader.take(&entry);
        }
    }
    let whole = sealed(&ana, id);
    let mut dropped = whole.clone();
    dropped.drop_payload();
    let wordless = {
        let before = find(&ana, id);
        let sealer = maker(&ana.conn, &ana.install, ana.core).unwrap().sealer;
        sealer.seal(&without_words(&before), 0, &EPOCH_KEY).unwrap()
    };
    let note = Some(Kind::Note);
    assert_eq!(take_sealed(&reader, &wordless), (Taken::New, note));
    assert_eq!(on_server(&reader, id), server::WORDLESS);
    assert_eq!(take_sealed(&reader, &dropped), (Taken::Known, note));
    assert_eq!(on_server(&reader, id), server::DROPPED);
    assert!(find(&reader, id).body.is_none());
    assert_eq!(take_sealed(&reader, &whole), (Taken::Known, note));
    assert_eq!(on_server(&reader, id), server::WHOLE);
    assert_eq!(find(&reader, id), find(&ana, id));
    assert_eq!(reader.status(id), "active");
    // The words of a deletion are not where a server could drop them.
    let mut deletion = sealed(&ana, deletion);
    deletion.drop_payload();
    let taken = take_sealed(&reader, &deletion);
    assert_eq!(taken, (Taken::Known, Some(Kind::Deletion)));

    let other = Envelope {
        id: deletion_of,
        ..whole
    };
    let (Taken::Refused(why), None) = take_sealed(&reader, &other) else {
        panic!("it was taken")
    };
    assert!(why.contains("does not open"), "{why}");
}

#[test]
fn a_ledger_knows_what_a_server_lacks_and_what_it_should_drop() {
    let ana = Machine::new("laptop", 1);
    let [kept, gone] = ["one", "two"].map(|story| ana.save("s", story, &[]));
    let n = |id: Id| number(&ana.conn, &id).unwrap().unwrap();
    let (conn, core) = (&ana.conn, ana.core);
    let all = server::unsent(conn, core, 0, 9).unwrap();
    assert_eq!(all.len(), 4, "the first entry, who this is, and the notes");
    assert_eq!(server::unsent(conn, core, all[1], 1).unwrap(), [n(kept)]);
    assert_eq!(server::unsent(conn, 1, 0, 9).unwrap(), [] as [i64; 0]);
    for n in &all {
        server::on_server(conn, *n, server::WHOLE).unwrap();
    }
    let last = *all.last().unwrap();
    assert!(!server::has_news(conn, core, last).unwrap());
    assert!(server::has_whole(conn, &gone).unwrap());

    let deletion = ana.delete(gone);
    assert!(server::has_news(conn, core, last).unwrap());
    assert_eq!(server::unsent(conn, core, last, 9).unwrap(), [n(deletion)]);
    server::on_server(conn, n(deletion), server::WHOLE).unwrap();
    assert_eq!(server::to_forget(conn, core).unwrap(), [(n(gone), gone)]);
    assert!(server::has_news(conn, core, last).unwrap());
    server::on_server(conn, n(gone), server::DROPPED).unwrap();
    assert!(!server::has_news(conn, core, last).unwrap());

    // The server lacks words that are here. Those of a deleted note are not.
    for id in [kept, gone] {
        server::on_server(conn, n(id), server::WORDLESS).unwrap();
    }
    assert_eq!(server::unsent_words(conn, core).unwrap(), [n(kept)]);
    assert!(server::has_news(conn, core, last).unwrap());
    let ids = [gone, kept, Id([7; 32])];
    assert_eq!(server::with_words(conn, core, &ids).unwrap(), [n(kept)]);
    assert_eq!(server::with_words(conn, 1, &ids).unwrap(), [] as [i64; 0]);

    server::no_server(conn, core).unwrap();
    assert_eq!(server::unsent(conn, core, 0, 9).unwrap().len(), 5);
    assert!(server::has_first(conn, core).unwrap());
    assert!(server::is_let_in(conn, core, &public(1)).unwrap());
    assert!(!server::is_let_in(conn, core, &public(2)).unwrap());
}

#[test]
fn only_the_ledger_that_made_a_core_can_prove_it() {
    let ana = Machine::new("laptop", 1);
    ana.open();
    let Maker {
        header,
        label,
        sealer,
    } = maker(&ana.conn, &ana.install, ana.core).unwrap();
    assert_eq!((label.as_str(), sealer.key()), ("laptop", public(1)));
    let (token, address) = ([3; 32], "https://crag.example");
    let proof = sealer.prove_share("acme/backend", address, &token);
    let shown = seal::check_share(&header, &proof, "acme/backend", address, &token);
    assert_eq!(shown, Ok((ana.id(), public(1))));
    let proof = sealer.prove(address, &token);
    assert_eq!(
        seal::check_key(&public(1), &proof, &ana.id(), address, &token),
        Ok(())
    );

    ana.let_in(public(2), "ben", Role::Owner);
    let ben = Machine::new("desktop", 2);
    ben.pull(&ana);
    ben.open();
    let refused = why(maker(&ben.conn, &ben.install, ben.core));
    assert_eq!(
        refused,
        "only the ledger that made acme/backend can share it"
    );
}
