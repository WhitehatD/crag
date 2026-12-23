use super::enter::{assert_verifies, entry_number, link, numbers, place_of, words_of};
use super::*;
use crate::cores::{self, Named};
use crate::files::Declared;

/// Saves a note where `.crag/core` names this machine's core.
fn save_as(m: &Machine, new: NewNote) -> Saved {
    let named = m.named();
    let named = Some(&named);
    save(&m.conn, &m.install, &NewNote { named, ..new }).unwrap()
}

/// What a repository says that names a core so.
fn naming(name: &str, id: Option<Id>) -> Named {
    Named {
        name: name.into(),
        id,
        project: None,
        file: PathBuf::new(),
    }
}

fn is_signed(m: &Machine, id: i64) -> bool {
    m.one(
        "SELECT entry IS NOT NULL FROM note_origin WHERE note_id = ?1",
        id,
    )
}

#[test]
fn a_note_is_saved_with_all_there_is_to_know_and_signed_at_once() {
    use Relation::{BuildsOn, Supersedes};
    let m = Machine::new("laptop", 1);
    let old = save_as(&m, note_on("deploy.key", "in the vault")).id;
    let other = save_as(&m, note_on("region", "eu-west")).id;
    let file = |path: &str, repo: Option<&str>| Declared {
        path: path.into(),
        repo: repo.map(PathBuf::from),
        rel: repo.map(|_| "deploy/key.md".into()),
        sha256: None,
        commit_at: None,
    };
    let saved = save_as(
        &m,
        NewNote {
            headline: Some("the key moved"),
            tags: Some("ci, keys"),
            refs: &[
                Ref {
                    relation: Supersedes,
                    id: old,
                },
                Ref {
                    relation: BuildsOn,
                    id: other,
                },
            ],
            files: &[
                file("deploy/key.md", Some("C:/w/p")),
                file("C:/n.txt", None),
            ],
            harness: Some("codex"),
            session: Some("s1"),
            session_follows: true,
            ..note_on("deploy.key", "in the CI variables")
        },
    );
    let Saved { id, .. } = saved;
    let expected = Saved {
        id,
        core: "acme/backend".into(),
        wanted: None,
        was_open: vec![],
        closes: true,
        unsigned: None,
        hidden: vec![],
    };
    assert_eq!(saved, expected);
    let words = words_of(&m, id);
    assert_eq!(words.headline.as_deref(), Some("the key moved"));
    assert_eq!(words.tags.as_deref(), Some("ci, keys"));
    assert_eq!(words.chain, [link("agent", "codex"), link("session", "s1")]);
    assert_eq!((words.entered, words.saved_at), (None, None));
    assert_eq!(words.files.len(), 1, "a file outside a repository stays");
    assert_eq!(crate::files::of_note(&m.conn, id).unwrap().len(), 2);
    assert_eq!(words.refs.len(), 2);
    assert_eq!(place_of(&m, id), (vec![old, other], None));
    let kept: (Option<String>, Option<String>, Option<String>) = m
        .conn
        .query_row(
            "SELECT held, harness, session_id FROM note_origin WHERE note_id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(kept, (None, None, None), "they are in what is signed");
    let by = "SELECT superseded_by FROM insights WHERE id = ?1";
    assert_eq!(m.one::<i64>(by, old), id);
    let unstated = "SELECT ref_id FROM note_refs WHERE entry IS NULL";
    assert_eq!(numbers(&m, unstated), [] as [i64; 0]);
    assert_verifies(&m);
    assert_the_program_agrees(&m);
}

/// Another repository has a file of the same path. What is signed is read by people who
/// have only this one, and they would take it for theirs.
#[test]
fn a_file_of_another_repository_is_not_signed_as_one_of_this() {
    let m = Machine::new("laptop", 1);
    let file = |path: &str, repo: &str| Declared {
        path: path.into(),
        repo: Some(repo.into()),
        rel: Some("package.json".into()),
        sha256: None,
        commit_at: None,
    };
    let of_both = [
        file("package.json", "C:/w/shop"),
        file("C:/w/website/package.json", "C:/w/website"),
    ];
    let save = |files: &[Declared], subject: &str| {
        let note = NewNote {
            files,
            ..note_on(subject, "stay on version 4")
        };
        save_as(&m, note).id
    };
    let both = save(&of_both, "both");
    assert_eq!(words_of(&m, both).files.len(), 1);
    let other = save(&of_both[1..], "other");
    assert_eq!(words_of(&m, other).files, []);
    // This machine knows of both, and says no more of them than anybody else.
    assert_eq!(crate::files::of_note(&m.conn, other).unwrap().len(), 1);
    let found = decisions(&m.conn, m.core, Some("p"), &|_| true).unwrap();
    let about: Vec<(i64, usize)> = found
        .notes
        .iter()
        .map(|note| (note.note, note.files.len()))
        .collect();
    assert_eq!(about, [(both, 1)]);
    let topics = topics(&m.conn, m.core, Some("p")).unwrap();
    assert_eq!((topics.all.len(), topics.without_files), (1, 1));
}

#[test]
fn the_next_save_on_its_subject_signs_a_note_that_waits_for_its_session() {
    let m = Machine::new("laptop", 1);
    let waits = NewNote {
        harness: Some("codex"),
        session_follows: true,
        ..note_on("s", "the first")
    };
    let first = save_as(&m, waits.clone());
    assert_eq!(first.unsigned, None, "it is only not signed yet");
    let elsewhere = save_as(
        &m,
        NewNote {
            subject: Some("t"),
            ..waits
        },
    )
    .id;
    assert!(!is_signed(&m, first.id));
    assert!(waits_for_a_session(&m.conn).unwrap());
    assert_eq!(enter(&m.conn, &m.install, Scope::All, 9).unwrap().signed, 0);

    let next = save_as(&m, note_on("s", "the second")).id;
    assert_eq!(place_of(&m, next), (vec![first.id], None));
    assert_eq!(words_of(&m, first.id).chain, [link("agent", "codex")]);
    assert!(!is_signed(&m, elsewhere), "nothing links to that one");
    // It is signed with its session once that is known.
    crate::origin::record_session(&m.conn, elsewhere, "s1").unwrap();
    assert!(!waits_for_a_session(&m.conn).unwrap());
    assert_eq!(m.enter(), 1);
    let chain = words_of(&m, elsewhere).chain;
    assert_eq!(chain, [link("agent", "codex"), link("session", "s1")]);
    assert_verifies(&m);
}

#[test]
fn a_note_saved_over_an_open_subject_closes_it_and_names_the_answers() {
    let ana = Machine::new("laptop", 1);
    ana.let_in(public(2), "ben", Role::Writer);
    let ours = ana.number(ana.save("deploy.key", "in the vault", &[]));
    let ben = Machine::new("desktop", 2);
    ben.pull(&ana);
    // As if he had not had hers when he saved his.
    let theirs = ben.save_unsigned("deploy.key", "in 1Password", &[]);
    let alone = "UPDATE note_origin SET held = '[]' WHERE note_id = ?1";
    ben.conn.execute(alone, [theirs]).unwrap();
    let theirs = ben.sign(theirs);
    ana.pull(&ben);
    let theirs = ana.number(theirs);
    let asks = NewNote {
        session_follows: true,
        ..note_on("deploy.key", "1Password holds it")
    };
    let saved = save_as(&ana, asks);
    assert_eq!(
        saved.was_open,
        [theirs, ours],
        "also while it is not signed"
    );
    assert!(saved.closes);
    assert_eq!(heads(&ana, "deploy.key"), [saved.id]);
    let next = save_as(&ana, note_on("deploy.key", "it still does"));
    assert_eq!(next.was_open, [] as [i64; 0]);
    assert_eq!(place_of(&ana, saved.id), (vec![ours, theirs], None));
}

/// A header holds 255 links. Whoever saves is told when that was not enough.
#[test]
fn a_note_saved_over_more_answers_than_it_can_link_to_closes_nothing() {
    let m = Machine::new("laptop", 1);
    let root = save_as(&m, note_on("s", "before all of them")).id;
    for _ in 0..260 {
        super::cost::answer(&m, root);
    }
    let first = save_as(&m, note_on("s", "this one"));
    assert_eq!((first.was_open.len(), first.closes), (260, false));
    assert_eq!(heads(&m, "s").len(), 6);
    let second = save_as(&m, note_on("s", "really this one"));
    assert_eq!((second.was_open.len(), second.closes), (6, true));
    assert_eq!(heads(&m, "s"), [second.id]);
}

/// What a note of another core is said to replace is not shown here any more. The
/// core never hears of that, so whatever is written there next has to be written
/// over it, or everybody else would see an open subject.
#[test]
fn a_note_replaced_only_here_is_among_those_the_next_one_is_saved_over() {
    use Relation::Supersedes;
    let ana = Machine::new("laptop", 1);
    ana.let_in(public(2), "ben", Role::Writer);
    let ben = Machine::new("desktop", 2);
    let agree = |id: i64| {
        assert_eq!(heads(&ana, "deploy.key"), [id]);
        assert_the_program_agrees(&ana);
        ben.pull(&ana);
        assert_eq!(ben.heads("deploy.key"), [ana.entry(id)].into());
        assert_verifies(&ana);
    };
    let first = save_as(&ana, note_on("deploy.key", "in the vault")).id;
    agree(first);
    let replaces = |id| Ref {
        relation: Supersedes,
        id,
    };
    // Said by a note that is in the first core, about a note of the other.
    let own = NewNote {
        refs: &[replaces(first)],
        ..note_on("deploy.key", "on my own stick")
    };
    let own = save(&ana.conn, &ana.install, &own).unwrap();
    assert_eq!((&own.core[..], &own.was_open[..]), ("personal", &[][..]));
    assert_eq!(heads(&ana, "deploy.key"), [] as [i64; 0]);
    let second = save_as(&ana, note_on("deploy.key", "in the CI variables"));
    assert_eq!(second.was_open, [] as [i64; 0], "it was not open");
    assert_eq!(place_of(&ana, second.id), (vec![first], None));
    agree(second.id);

    // Said by a note that was in it, and is taken out.
    let third = NewNote {
        refs: &[replaces(second.id)],
        ..note_on("deploy.key", "in 1Password")
    };
    let third = save_as(&ana, third).id;
    agree(third);
    let moved = put(&ana.conn, &ana.install, third, 1).unwrap();
    assert_eq!((moved.left, moved.stands_again), (None, vec![second.id]));
    let fourth = save_as(&ana, note_on("deploy.key", "nobody knows")).id;
    assert_eq!(place_of(&ana, fourth), (vec![second.id], None));
    agree(fourth);

    // One of two that replace each other, and with it both.
    let one = save_as(&ana, note_on("region", "eu-west")).id;
    let two = save_as(&ana, note_on("region", "eu-central")).id;
    for (id, to) in [(one, two), (two, one)] {
        declare(&ana.conn, &ana.install, id, &[replaces(to)]).unwrap();
    }
    assert_eq!(heads(&ana, "region").len(), 1);
    declare(&ana.conn, &ana.install, own.id, &[replaces(one)]).unwrap();
    assert_eq!(heads(&ana, "region"), [] as [i64; 0]);
    let last = save_as(&ana, note_on("region", "both")).id;
    assert_eq!(place_of(&ana, last), (vec![two], None));
    assert_the_program_agrees(&ana);

    // And one that is put there later, by its date.
    let late = NewNote {
        refs: &[replaces(last)],
        ..note_on("t", "says so of a note of the other core")
    };
    save(&ana.conn, &ana.install, &late).unwrap();
    let later = save(&ana.conn, &ana.install, &note_on("region", "us-east")).unwrap();
    put(&ana.conn, &ana.install, later.id, ana.core).unwrap();
    assert_eq!(place_of(&ana, later.id), (vec![last], None));
    assert_the_program_agrees(&ana);
}

/// The same for one that is said to be replaced by a note nobody else ever gets,
/// because it cannot be signed.
#[test]
fn a_note_replaced_by_one_that_cannot_be_signed_is_saved_over_too() {
    let m = Machine::new("laptop", 1);
    let first = save_as(&m, note_on("s", "the first")).id;
    let story = "x".repeat(2 << 20);
    let refs = [Ref {
        relation: Relation::Supersedes,
        id: first,
    }];
    let long = NewNote {
        refs: &refs,
        ..note_on("t", &story)
    };
    assert!(save_as(&m, long).unsigned.is_some());
    assert_eq!(heads(&m, "s"), [] as [i64; 0]);
    let next = save_as(&m, note_on("s", "the next")).id;
    assert_eq!(place_of(&m, next), (vec![first], None));
    if let Some((_, _, heads)) = program(&m.export()) {
        let next = m.entry(next).short();
        assert_eq!(heads, [("s".to_string(), [next].into())].into());
    }
}

/// Whatever was said and moved before: a note that is saved on a subject is the
/// one answer it has, for everybody who has the core.
#[test]
fn the_last_note_saved_on_a_subject_settles_it_for_everybody() {
    for seed in 0..30 {
        let mut dice = Dice(seed);
        let m = Machine::new("laptop", 1);
        let shared = m.core;
        let save_in = |core: i64, subject: &str, refs: &[Ref], waits: bool| {
            let named = m.named();
            let new = NewNote {
                refs,
                named: (core == shared).then_some(&named),
                harness: Some("codex"),
                session_follows: waits,
                ..note_on(subject, "a note")
            };
            let saved = save(&m.conn, &m.install, &new).unwrap();
            assert_eq!(saved.wanted, None);
            saved.id
        };
        let subjects = ["a", "b", "c"];
        for step in 0..40 {
            let any = "SELECT id FROM insights WHERE status IS NOT 'deleted' ORDER BY id";
            let any = numbers(&m, any);
            let pick = |dice: &mut Dice| any[dice.roll(any.len().max(1))];
            let core = [1, shared][dice.roll(2)];
            let subject = subjects[dice.roll(3)];
            let relation = Relation::ALL[dice.roll(4)];
            let kind = if any.is_empty() { 0 } else { dice.roll(12) };
            match kind {
                0..=3 => {
                    let mut refs = Vec::new();
                    if !any.is_empty() && dice.roll(2) == 0 {
                        let id = pick(&mut dice);
                        refs.push(Ref { relation, id });
                    }
                    save_in(core, subject, &refs, dice.roll(3) == 0);
                }
                4..=6 => {
                    let (id, to) = (pick(&mut dice), pick(&mut dice));
                    let refs = [Ref {
                        relation: [relation, Relation::Supersedes][dice.roll(2)],
                        id: to,
                    }];
                    let declared = declare(&m.conn, &m.install, id, &refs);
                    assert_eq!(declared.is_ok(), id != to, "seed {seed}, step {step}");
                }
                7..=9 => {
                    let id = pick(&mut dice);
                    if crate::cores::of(&m.conn, id).unwrap()
                        != Some(core_name(&m.conn, core).unwrap())
                    {
                        put(&m.conn, &m.install, id, core).unwrap();
                    }
                }
                10 => drop(delete(&m.conn, &m.install, pick(&mut dice)).unwrap()),
                _ => drop(enter(&m.conn, &m.install, Scope::Core(core), 2).unwrap()),
            }
        }
        let folder = Folder::new();
        for core in [1, shared] {
            let last = subjects.map(|subject| save_in(core, subject, &[], false));
            let m = Machine {
                core,
                conn: m.copy(&folder).conn,
                install: install("laptop", Some(super::seed(1)), None),
            };
            m.enter();
            let expected: BTreeMap<String, BTreeSet<String>> = subjects
                .iter()
                .zip(last)
                .map(|(subject, id)| (subject.to_string(), [m.entry(id).short()].into()))
                .collect();
            let export = m.export();
            if let Some((_, _, heads)) = program(&export) {
                assert_eq!(heads, expected, "seed {seed}, core {core} in\n{export}");
            }
            for (subject, id) in subjects.iter().zip(last) {
                assert_eq!(super::heads_by_number(&m, subject), [id], "seed {seed}");
            }
            assert_verifies(&m);
        }
    }
}

fn heads(m: &Machine, subject: &str) -> Vec<i64> {
    crate::subject::heads(&m.conn, m.core, Some("p"), subject).unwrap()
}

/// Whatever is wrong with the key, the core or the record itself, the note is
/// kept, says why it is not signed, and is signed at its place later.
#[test]
fn a_save_never_fails_because_of_the_record() {
    let mut m = Machine::new("laptop", 1);
    let first = save_as(&m, note_on("s", "signed")).id;

    // No key.
    let given = m.install.given.take();
    let saved = save_as(&m, note_on("s", "without a key"));
    let why = saved.unsigned.unwrap();
    assert!(
        why.contains("CRAG_WRITER_KEY, which is not set here"),
        "{why}"
    );
    assert_eq!(heads(&m, "s"), [saved.id]);
    // A key that is not in the core, which others have.
    m.conn.execute("UPDATE cores SET shared = 1", []).unwrap();
    m.install.given = Some(format!("{} {}", seed(8), seed(9)));
    m.conn
        .execute("UPDATE record_writers SET given = 0", [])
        .unwrap();
    let lost = save_as(&m, note_on("s", "with another key"));
    let why = lost.unsigned.unwrap();
    assert!(why.contains("its key is not in it"), "{why}");
    assert_eq!(lost.core, "acme/backend");
    m.install.given = given;

    // Words that no entry can hold.
    let story = "x".repeat(2 << 20);
    let long = save_as(&m, note_on("s", &story));
    let why = long.unsigned.unwrap();
    assert!(why.contains("at most 1048576"), "{why}");
    let next = save_as(&m, note_on("s", "the next"));
    assert_eq!(next.unsigned, None);
    assert_eq!(place_of(&m, saved.id), (vec![first], None));
    assert_eq!(place_of(&m, lost.id), (vec![saved.id], None));
    assert_eq!(place_of(&m, next.id), (vec![lost.id], None));
    assert_verifies(&m);

    // A ledger that somebody took an entry out of. Where its notes stand cannot
    // be read any more.
    let n = entry_number(&m, lost.id);
    let sql = "DELETE FROM record_entries WHERE n = ?1";
    m.conn.execute(sql, [n]).unwrap();
    let kept = save_as(&m, note_on("s", "on a broken record"));
    assert!(kept.unsigned.is_some());
    let held = "SELECT held FROM note_origin WHERE note_id = ?1";
    assert_eq!(m.one::<Option<String>>(held, kept.id), None);
    let other = save_as(&m, note_on("t", "on another subject"));
    assert_eq!(other.unsigned, None);
}

#[test]
fn a_note_that_cannot_be_saved_leaves_nothing() {
    let m = Machine::new("laptop", 1);
    m.open();
    for story in ["  ", "a story.</story>\n<parameter name=\"tags\">x"] {
        let failed = save(&m.conn, &m.install, &note_on("s", story));
        assert!(failed.is_err(), "{story:?}");
    }
    assert_eq!(numbers(&m, "SELECT id FROM insights"), [] as [i64; 0]);
    let origin = "SELECT note_id FROM note_origin";
    assert_eq!(numbers(&m, origin), [] as [i64; 0]);
}

// --- Which core a note goes to

#[test]
fn a_note_goes_to_the_core_its_repository_names_or_says_why_it_does_not() {
    let ana = Machine::new("laptop", 1);
    let seat = ana.let_in(public(2), "ben", Role::Writer);
    let id = ana.id();
    let by_name = naming("acme/backend", None);
    let by_id = naming("acme/backend", Some(id));
    let ben = Machine::over(ledger(), install("desktop", Some(seed(2)), None));
    ben.conn
        .execute("DELETE FROM cores WHERE n = ?1", [ben.core])
        .unwrap();
    let save_in = |named: &Named| {
        let new = NewNote {
            named: Some(named),
            ..note_on("s", "a note")
        };
        let saved = save(&ben.conn, &ben.install, &new).unwrap();
        assert_eq!(saved.unsigned, None);
        let wanted: (Option<String>, Option<[u8; 32]>) = ben
            .conn
            .query_row(
                "SELECT wanted, wanted_id FROM note_origin WHERE note_id = ?1",
                [saved.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let expected = saved.wanted.as_ref().map(|(name, _)| name.clone());
        assert_eq!(wanted.0, expected);
        assert_eq!(
            wanted.1,
            named.id.map(|id| id.0).filter(|_| expected.is_some())
        );
        (saved.core, saved.wanted.map(|(_, why)| why))
    };
    let kept = |why: &str| ("personal".to_string(), Some(why.to_string()));
    let missing = "is not on this machine: the note is in personal until crag core join adds it";
    assert_eq!(save_in(&by_name), kept(missing));
    assert_eq!(save_in(&by_id), kept(missing));
    assert_eq!(
        save_in(&naming("personal", None)),
        ("personal".into(), None)
    );

    // It came in a file: a name proves nothing, and an id opens nothing.
    let n = cores::arrive(&ben.conn, &id, "acme/backend").unwrap();
    let ben = Machine { core: n, ..ben };
    let came = "came in a file, and .crag/core does not say which core it means: run crag core \
                use acme/backend";
    let never = "was never opened to this machine: ask its owner for an invite";
    let save_in = |named: &Named| {
        let new = NewNote {
            named: Some(named),
            ..note_on("s", "a note")
        };
        let saved = save(&ben.conn, &ben.install, &new).unwrap();
        (saved.core, saved.wanted.map(|(_, why)| why))
    };
    assert_eq!(save_in(&by_name), kept(came));
    ben.pull(&ana);
    assert_eq!(save_in(&by_id), kept(never));
    cores::confirm(&ben.conn, n).unwrap();
    assert_eq!(save_in(&by_name), kept(never));

    // Joining writes to it. From then on notes go there, until he is removed.
    ben.open();
    assert_eq!(save_in(&by_name), ("acme/backend".into(), None));
    assert_eq!(save_in(&by_id), ("acme/backend".into(), None));
    ana.pull(&ben);
    ana.remove(seat, None);
    ben.pull(&ana);
    let removed = kept("has removed this machine");
    assert_eq!(save_in(&by_id), removed);
    // No key is needed to know any of it.
    let nobody = NewNote {
        named: Some(&by_id),
        ..note_on("s", "a note")
    };
    let saved = save(&ben.conn, &Install::default(), &nobody).unwrap();
    assert_eq!((saved.core, saved.wanted.map(|(_, why)| why)), removed);
    // One that was made here and has nothing signed yet is this ledger's.
    cores::add(&ben.conn, "mine").unwrap();
    assert_eq!(save_in(&naming("mine", None)), ("mine".into(), None));
    assert_verifies(&ben);
}

// --- Notes that do not count

#[test]
fn a_note_that_does_not_count_says_so_and_no_other_can_name_it() {
    let ana = Machine::new("laptop", 1);
    let seat = ana.let_in(public(2), "ben", Role::Writer);
    let ben = Machine::new("desktop", 2);
    ben.pull(&ana);
    let first = ben.save("s", "the first", &[]);
    ana.pull(&ben);
    ana.remove(seat, None);
    // Written before he heard of it.
    let after = ben.save("s", "after his removal", &[]);
    let last = ben.save("s", "and one more", &[]);
    let sent = ben.entries();
    let find = |id: Id| {
        let is = |entry: &&Entry| entry.check(&ana.id()).is_ok_and(|(found, _)| found == id);
        sent.iter().find(is).unwrap()
    };
    assert_eq!(ana.take(find(last)), Taken::Waits);
    let waiting = ana.number(last);
    let says = |id: i64| outside(&ana.conn, id).unwrap();
    let waits = "waits for an entry this copy does not have, and does not count until it comes";
    assert_eq!(says(waiting).as_deref(), Some(waits));
    let refused = |id: i64| {
        let relation = Relation::See;
        crate::refs::refusal(&ana.conn, &[Ref { relation, id }]).unwrap()
    };
    assert_eq!(
        refused(waiting).unwrap(),
        format!("#{waiting} cannot be in refs: {waits}")
    );

    ana.take(find(after));
    let gone = "not part of the record: its writer had been removed from acme/backend";
    for id in [waiting, ana.number(after)] {
        assert_eq!(says(id).as_deref(), Some(gone));
        assert_eq!(
            refused(id).unwrap(),
            format!("#{id} cannot be in refs: {gone}")
        );
    }
    let counts = ana.number(first);
    assert_eq!((says(counts), refused(counts)), (None, None));

    // By a key nobody let in.
    let genesis = Place {
        height: 0,
        id: ana.id(),
    };
    let payload = Payload::Note(Note {
        story: "from nobody".into(),
        note_type: "decision".into(),
        ..Note::default()
    });
    let draft = Draft {
        core: Some(ana.id()),
        seq: 0,
        height: 1,
        created_at: 0,
        prev: genesis.id,
        parents: vec![],
        behind: None,
        payload: &payload,
    };
    let key = crag_crypto::ed25519::SigningKey::from_seed(&[7; 32]).unwrap();
    let (id, entry) = crag_record::sign(&draft, &key, [7; 32]).unwrap();
    ana.take(&entry);
    let stranger = "not part of the record: nobody let its writer into acme/backend";
    assert_eq!(says(ana.number(id)).as_deref(), Some(stranger));

    // One that is deleted, signed or not. A replaced one is still a note.
    let next = save_as(&ana, note_on("s", "hers")).id;
    ana.delete(first);
    delete(&ana.conn, &Install::default(), next).unwrap();
    for id in [counts, next] {
        assert_eq!(says(id).as_deref(), Some("deleted: its words are gone"));
        assert!(refused(id).unwrap().ends_with("its words are gone"));
    }
    let old = save_as(&ana, note_on("t", "old")).id;
    let new = ana.save("t", "new", &[(Relation::Supersedes, ana.entry(old))]);
    assert_eq!((says(old), refused(old)), (None, None));
    assert_eq!(says(ana.number(new)), None);
}

#[test]
fn a_deletion_that_is_owed_is_signed_with_everything_else() {
    let mut m = Machine::new("laptop", 1);
    let id = m.save("s", "a password", &[]);
    let given = m.install.given.take();
    let owed = delete(&m.conn, &m.install, m.number(id)).unwrap().owed;
    assert!(owed.is_some());
    let entered = enter(&m.conn, &m.install, Scope::All, 9).unwrap();
    assert!(entered
        .why
        .is_some_and(|why| why.contains("CRAG_WRITER_KEY")));
    m.install.given = given;
    assert_eq!(m.enter(), 0);
    let deletions = "SELECT COUNT(*) FROM record_entries WHERE kind = ?1 AND state = 0";
    assert_eq!(m.one::<i64>(deletions, 5), 1);
    assert_verifies(&m);
}

/// A note goes to everybody who has its core, and nobody can change a signed one.
#[test]
fn a_key_in_a_note_is_replaced_before_it_is_signed() {
    let m = Machine::new("laptop", 1);
    let new = NewNote {
        story: "Checkout needs the key sk_live_0123456789abcdefgh, and password = blue-lobster-42",
        headline: Some("the live key is sk_live_0123456789abcdefgh"),
        subject: Some("checkout.key"),
        tags: Some("Bearer abcdefghijklmnopqrstuvwxyz"),
        note_type: "decision",
        session: Some("s1"),
        ..NewNote::default()
    };
    let saved = save(&m.conn, &m.install, &new).unwrap();
    assert_eq!(saved.unsigned, None);
    assert_eq!(
        saved.hidden,
        [
            "stripe_live_key",
            "generic_password_assign",
            "bearer_token_inline"
        ]
    );
    let text: String = m.one(
        "SELECT content || headline || tags || subject FROM insights WHERE id = ?1",
        saved.id,
    );
    assert!(text.contains("Checkout needs the key [redacted: stripe_live_key]"));
    assert!(text.ends_with("checkout.key"));
    let mut all = Vec::new();
    export(&m.conn, 1, &mut all).unwrap();
    let all = String::from_utf8(all).unwrap() + &text;
    for secret in ["0123456789a", "blue-lobster", "abcdefghijkl"] {
        assert!(!all.contains(secret), "{secret}");
    }
    // A subject that is one itself names nothing.
    let new = NewNote {
        subject: Some("sk_live_0123456789abcdefgh"),
        ..new
    };
    let saved = save(&m.conn, &m.install, &new).unwrap();
    let subject: Option<String> = m.one("SELECT subject FROM insights WHERE id = ?1", saved.id);
    assert_eq!(subject, None);
}
