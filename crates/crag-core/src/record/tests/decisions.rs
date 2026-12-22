//! What `crag check` finds in the record: the notes about files that stand, and
//! those that were replaced since a change began.

use super::*;
use crate::files::Declared;
use crag_record::FileSeen;

/// The keys of three people in one core. The first made it.
const EMILY: u8 = 1;
const JOSH: u8 = 2;
const SARAH: u8 = 3;
/// A key nobody let in.
const STRANGER: u8 = 9;

/// The start of a day in December 2026, in microseconds.
fn day(day: u64) -> u64 {
    let iso = format!("2026-12-{day:02}");
    crate::store::stamp::parse_iso_micros(&iso).unwrap()
}

/// A ledger that signs for all of them, each at the time it is told.
fn team() -> Machine {
    let m = Machine::new("emily", EMILY);
    for (key, label) in [(JOSH, "josh"), (SARAH, "sarah")] {
        m.let_in(public(key), label, Role::Writer);
    }
    m
}

fn on(subject: &str, file: &str) -> Note {
    Note {
        story: format!("{subject} in {file}"),
        note_type: "decision".into(),
        subject: (!subject.is_empty()).then(|| subject.into()),
        project: Some("p".into()),
        files: vec![FileSeen {
            path: file.into(),
            sha256: None,
            commit: Some("ab".repeat(20)),
        }],
        ..Note::default()
    }
}

impl Machine {
    fn as_writer<T>(&self, key: u8, f: impl FnOnce(&Connection, &mut Writer) -> Result<T>) -> T {
        let tx = begin(&self.conn).unwrap();
        let install = install("any", Some(seed(key)), None);
        let mut writer = writer(&tx, &install, self.core).unwrap();
        let done = f(&tx, &mut writer).unwrap();
        tx.commit().unwrap();
        done
    }

    /// Signs a note over these.
    fn put(&self, key: u8, at: u64, note: Note, over: &[Id]) -> Id {
        let mut parents = over.to_vec();
        parents.sort();
        let payload = Payload::Note(note);
        self.as_writer(key, |conn, writer| {
            let next = Next {
                parents,
                created_at: at,
                ..Next::now(&payload)
            };
            Ok(writer.write(conn, next)?.1)
        })
    }

    /// Signs a note over the ones its subject has, as saving it does.
    fn decide(&self, key: u8, at: u64, note: Note) -> Id {
        let over = match &note.subject {
            Some(subject) => Vec::from_iter(self.heads(subject)),
            None => Vec::new(),
        };
        self.put(key, at, note, &over)
    }

    fn found(&self, since: u64, file: &str) -> Decisions {
        decisions(&self.conn, self.core, Some("p"), since, &|path| {
            path == file
        })
        .unwrap()
    }

    fn standing(&self, file: &str) -> Vec<Id> {
        let found = self.found(0, file).current.into_iter();
        found.map(|decision| decision.entry.unwrap()).collect()
    }

    /// What was replaced since then, and who said so, the last first.
    fn replaced(&self, since: u64) -> Vec<(Id, Vec<String>)> {
        let found = self.found(since, "a.rs").replaced.into_iter();
        let who = |newer: Vec<Newer>| {
            let who = newer.into_iter().map(|newer| newer.said_by);
            who.map(|who| who.unwrap_or("nobody".into())).collect()
        };
        found
            .map(|old| (old.decision.entry.unwrap(), who(old.newer)))
            .collect()
    }
}

#[test]
fn a_note_is_found_by_its_file_in_its_own_core_and_project() {
    let m = team();
    let ours = m.decide(JOSH, day(3), on("tax", "a.rs"));
    m.decide(JOSH, day(3), on("tax.other", "b.rs"));
    let mut elsewhere = on("tax", "a.rs");
    elsewhere.project = Some("q".into());
    m.put(JOSH, day(3), elsewhere, &[]);
    let personal = NewNote {
        files: &[Declared {
            path: "a.rs".into(),
            repo: None,
            rel: Some("a.rs".into()),
            sha256: None,
            commit_at: None,
        }],
        ..note_on("tax", "in another core")
    };
    save(&m.conn, &m.install, &personal).unwrap();

    let found = m.found(0, "a.rs");
    let [decision] = &found.current[..] else {
        panic!("{:?}", found.current)
    };
    assert_eq!(decision.entry, Some(ours));
    assert_eq!(decision.writer.as_deref(), Some("josh"));
    assert_eq!(decision.story, "tax in a.rs");
    assert_eq!(
        (decision.saved_at, decision.at),
        (Some(day(3)), Some(day(3)))
    );
    assert_eq!(decision.entered, None);
    assert_eq!(decision.files[0].path, "a.rs");
    assert_eq!(decision.files[0].commit, Some("ab".repeat(20)));
    assert_eq!(Vec::from_iter(&found.members), ["emily", "josh", "sarah"]);

    let named = named_files(&m.conn, m.core, Some("p")).unwrap();
    let named: Vec<&str> = named.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(named, ["a.rs", "b.rs"]);
    assert_eq!(projects(&m.conn, m.core).unwrap(), ["p", "q"]);
}

#[test]
fn both_answers_of_an_open_subject_stand_and_name_each_other() {
    let m = team();
    let first = m.decide(EMILY, day(1), on("tax", "a.rs"));
    let one = m.put(JOSH, day(2), on("tax", "a.rs"), &[first]);
    // It is about another file, and still an answer to the same question.
    let two = m.put(SARAH, day(3), on("tax", "b.rs"), &[first]);
    let found = m.found(0, "a.rs").current;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].entry, Some(one));
    let others: Vec<_> = found[0].open_with.iter().map(|(_, id)| *id).collect();
    assert_eq!(others, [Some(two)]);

    let settled = m.decide(EMILY, day(4), on("tax", "a.rs"));
    assert_eq!(m.standing("a.rs"), [settled]);
    assert_eq!(m.found(0, "a.rs").current[0].open_with, []);
}

#[test]
fn a_note_without_a_subject_stands_until_one_replaces_it() {
    let m = team();
    let plain = m.decide(EMILY, day(1), on("", "a.rs"));
    let other = m.decide(EMILY, day(2), on("", "a.rs"));
    assert_eq!(m.standing("a.rs"), [other, plain]);
    let mut newer = on("", "b.rs");
    newer.refs = vec![(Rel::Replaces, 0)];
    let newer = m.put(JOSH, day(3), newer, &[plain]);
    assert_eq!(m.standing("a.rs"), [other]);
    assert_eq!(m.replaced(day(2)), [(plain, vec!["josh".into()])]);
    assert_eq!(m.replaced(day(3)), [], "it was gone by then");
    let found = m.found(day(2), "a.rs").replaced;
    assert_eq!(found[0].newer[0].note.entry, Some(newer));
}

#[test]
fn what_does_not_count_or_has_no_words_is_no_decision() {
    let m = team();
    let stands = m.decide(EMILY, day(1), on("tax", "a.rs"));
    let gone = m.decide(EMILY, day(1), on("price", "a.rs"));
    m.delete(gone);
    // Somebody nobody let in, whose ledger has the core.
    let stranger = Machine::new("stranger", STRANGER);
    stranger.pull(&m);
    let note = Payload::Note(on("tax", "a.rs"));
    let key = crag_crypto::ed25519::SigningKey::from_seed(&[STRANGER; 32]).unwrap();
    let draft = Draft {
        core: Some(m.id()),
        seq: 0,
        height: 40,
        created_at: day(2),
        prev: m.id(),
        parents: vec![stands],
        behind: None,
        payload: &note,
    };
    let (id, entry) = crag_record::sign(&draft, &key, [7; 32]).unwrap();
    m.take(&entry);
    assert_eq!(m.state(id), State::Unadmitted);
    assert_eq!(m.standing("a.rs"), [stands]);
    assert_eq!(m.replaced(0), []);
}

#[test]
fn a_decision_stays_when_its_writer_leaves() {
    let m = team();
    let theirs = m.decide(JOSH, day(1), on("tax", "a.rs"));
    remove(&m.conn, &m.install, m.core, "josh", 1, &[]).unwrap();
    let found = m.found(0, "a.rs");
    assert_eq!(found.current[0].entry, Some(theirs));
    assert_eq!(found.current[0].writer.as_deref(), Some("josh"));
    assert_eq!(Vec::from_iter(&found.members), ["emily", "sarah"]);
}

#[test]
fn everything_said_over_a_decision_since_then_comes_with_it() {
    let m = team();
    let old = m.decide(EMILY, day(1), on("tax", "a.rs"));
    let emily = m.decide(EMILY, day(5), on("tax", "a.rs"));
    let josh = m.decide(JOSH, day(10), on("tax", "a.rs"));
    let sarah = m.decide(SARAH, day(12), on("tax", "b.rs"));
    assert_eq!(m.standing("a.rs"), [] as [Id; 0]);
    let by = |who: &[&str]| who.iter().map(|who| who.to_string()).collect::<Vec<_>>();
    // Sarah's note is about another file. It stands over the others all the same.
    assert_eq!(
        m.replaced(day(7)),
        [(josh, by(&["sarah"])), (emily, by(&["sarah", "josh"]))]
    );
    assert_eq!(m.replaced(day(10)), [(josh, by(&["sarah"]))]);
    assert_eq!(m.replaced(day(12)), []);
    assert_eq!(m.replaced(day(4)).last().unwrap().0, old);
    let found = m.found(day(10), "a.rs").replaced;
    assert_eq!(found[0].newer[0].note.entry, Some(sarah));
}

/// Whoever declares that one of two old notes replaces the other has said it, and
/// not whoever wrote them.
#[test]
fn a_relation_that_is_declared_later_is_the_word_of_who_declares_it() {
    let m = team();
    let first = m.decide(EMILY, day(1), on("", "a.rs"));
    let second = m.decide(EMILY, day(2), on("", "a.rs"));
    let mut parents = vec![second, first];
    let relation = Payload::Relation(Rel::Replaces);
    let signed = m.as_writer(JOSH, |conn, writer| {
        let next = Next {
            parents: std::mem::take(&mut parents),
            created_at: day(9),
            ..Next::now(&relation)
        };
        Ok(writer.write(conn, next)?.1)
    });
    assert_eq!(m.state(signed), State::Counts);
    assert_eq!(m.standing("a.rs"), [second]);
    assert_eq!(m.replaced(day(8)), [(first, vec!["josh".into()])]);
    let found = m.found(day(8), "a.rs").replaced;
    assert_eq!(found[0].newer[0].note.writer.as_deref(), Some("emily"));
    assert_eq!(found[0].newer[0].at, Some(day(9)));
    assert_eq!(m.replaced(day(9)), []);
}

/// What was in a ledger of its own is news to everybody else on the day it is put
/// in the core, however old it is. What was there before the record began is not.
#[test]
fn a_note_holds_since_others_can_know_of_it() {
    let m = team();
    let first = m.decide(EMILY, day(5), on("tax", "a.rs"));
    let late = |entered: Late| Note {
        entered: Some(entered),
        saved_at: Some(day(6)),
        ..on("tax", "a.rs")
    };
    let moved = m.put(JOSH, day(20), late(Late::Moved), &[first]);
    assert_eq!(m.replaced(day(10)), [(first, vec!["josh".into()])]);
    let found = m.found(0, "a.rs").current.remove(0);
    assert_eq!((found.saved_at, found.at), (Some(day(6)), Some(day(20))));
    assert_eq!(found.entered, Some(Late::Moved));
    // Whatever a note says of itself, what it stands over was there before it.
    let by = |who: &[&str]| who.iter().map(|who| who.to_string()).collect::<Vec<_>>();
    m.put(SARAH, day(21), late(Late::Migration), &[moved]);
    assert_eq!(
        m.replaced(day(10)),
        [(moved, by(&["sarah"])), (first, by(&["sarah", "josh"]))]
    );

    let m = team();
    let first = m.decide(EMILY, day(5), on("tax", "a.rs"));
    m.put(SARAH, day(21), late(Late::Migration), &[first]);
    assert_eq!(m.replaced(day(10)), []);
}

/// The dates are the word of whoever signed, and a clock can be wrong.
#[test]
fn a_note_counts_from_no_earlier_than_what_it_stands_over() {
    let m = team();
    let first = m.decide(EMILY, day(18), on("tax", "a.rs"));
    let early = m.put(JOSH, day(3), on("tax", "a.rs"), &[first]);
    let found = m.found(day(10), "a.rs");
    assert_eq!(found.current[0].at, Some(day(18)));
    assert_eq!(found.current[0].saved_at, Some(day(3)));
    assert_eq!(found.current[0].over, [("emily".into(), day(18))]);
    assert_eq!(m.replaced(day(10)), [(first, vec!["josh".into()])]);
    // Through everything it was written over, and not only the note right under it.
    let next = m.put(SARAH, day(4), on("tax", "a.rs"), &[early]);
    let found = m.found(day(10), "a.rs");
    assert_eq!(found.current[0].entry, Some(next));
    assert_eq!(found.current[0].at, Some(day(18)));
    let over = [("emily".into(), day(18)), ("josh".into(), day(3))];
    assert_eq!(found.current[0].over, over);
    // One that is dated years ahead says nothing about what comes after it.
    let ahead = m.put(EMILY, day(18) * 2, on("price", "a.rs"), &[]);
    m.put(JOSH, day(19), on("price", "a.rs"), &[ahead]);
    let price = m.found(0, "a.rs").current;
    let price = price.iter().find(|note| note.story.starts_with("price"));
    assert_eq!(price.unwrap().at, Some(day(19)));
}

#[test]
fn a_note_that_names_no_file_is_about_those_of_the_note_before_it() {
    let m = team();
    let first = m.decide(EMILY, day(1), on("tax", "a.rs"));
    let without = |subject: &str| {
        let mut note = on(subject, "a.rs");
        note.files.clear();
        note
    };
    m.decide(EMILY, day(2), without("tax"));
    let detail = m.decide(JOSH, day(3), without("tax"));
    let found = m.found(0, "a.rs");
    assert_eq!(found.current[0].entry, Some(detail));
    assert_eq!(found.current[0].files[0].path, "a.rs");
    assert!(found.current[0].are_files_earlier);
    assert_eq!(m.found(0, "b.rs").current, []);
    let topic = topics(&m.conn, m.core, Some("p")).unwrap();
    assert_eq!((topic.all.len(), topic.without_files), (1, 0));
    assert_eq!(topic.all[0].answers[0].files[0].path, "a.rs");
    // Those of the nearest note that has any, and of every one that is as near.
    let two = m.put(SARAH, day(4), on("tax", "b.rs"), &[first]);
    m.put(EMILY, day(5), without("tax"), &[detail, two]);
    let found = m.found(0, "b.rs");
    let files = found.current[0].files.iter().map(|file| &*file.path);
    assert_eq!(files.collect::<Vec<_>>(), ["b.rs"]);
    // Nothing is taken over from another subject, and nothing where none has any.
    m.decide(EMILY, day(6), without("names"));
    assert_eq!(topics(&m.conn, m.core, Some("p")).unwrap().without_files, 1);
}

/// What it was about is gone. Who wrote it and who deleted it is not.
#[test]
fn a_note_that_was_deleted_since_then_is_named_with_who_did_it() {
    let m = team();
    let gone = m.decide(EMILY, day(1), on("tax", "a.rs"));
    let own = m.decide(JOSH, day(1), on("own", "a.rs"));
    let old = m.decide(EMILY, day(1), on("price", "a.rs"));
    m.decide(EMILY, day(2), on("price", "a.rs"));
    let delete = |key: u8, id: Id| {
        let install = install("any", Some(seed(key)), None);
        crate::record::delete(&m.conn, &install, m.number(id)).unwrap();
    };
    for id in [gone, own, old] {
        delete(JOSH, id);
    }
    let found = m.found(day(10), "a.rs").deleted;
    // His own is his to delete, and one that was replaced long before held nothing.
    let [gone_now] = &found[..] else {
        panic!("{found:?}")
    };
    assert_eq!(gone_now.entry, gone);
    assert_eq!(gone_now.at, day(1));
    let who = (gone_now.writer.as_deref(), gone_now.deleted_by.as_deref());
    assert_eq!(who, (Some("emily"), Some("josh")));
    assert_eq!(m.found(u64::MAX, "a.rs").deleted, []);
}

#[test]
fn a_note_that_is_not_signed_has_no_writer_and_stands_all_the_same() {
    let m = team();
    let first = m.decide(EMILY, day(1), on("tax", "a.rs"));
    let id = m.save_unsigned("tax", "not signed yet", &[]);
    crate::files::record(
        &m.conn,
        id,
        &[Declared {
            path: "a.rs".into(),
            repo: Some("/home/emily/backend".into()),
            rel: Some("a.rs".into()),
            sha256: None,
            commit_at: Some("cd".repeat(20)),
        }],
    )
    .unwrap();
    let found = m.found(day(2), "a.rs");
    let [unsigned] = &found.current[..] else {
        panic!("{:?}", found.current)
    };
    assert_eq!((unsigned.note, unsigned.entry), (id, None));
    assert_eq!(unsigned.writer, None);
    assert_eq!(unsigned.files[0].commit, Some("cd".repeat(20)));
    assert!(unsigned.saved_at.is_some() && unsigned.saved_at == unsigned.at);
    assert_eq!(m.replaced(day(2)), [(first, vec!["nobody".into()])]);
}

/// This machine was told that a note of the team is replaced by one the team never
/// sees. For the team it stands.
#[test]
fn a_decision_only_this_machine_treats_as_replaced_stands() {
    let m = team();
    let tax = m.decide(JOSH, day(1), on("tax", "a.rs"));
    let plain = m.decide(JOSH, day(2), on("", "a.rs"));
    for theirs in [tax, plain] {
        let refs = [Ref {
            relation: Relation::Supersedes,
            id: m.number(theirs),
        }];
        let own = NewNote {
            refs: &refs,
            ..note_on("mine", "I do it otherwise")
        };
        save(&m.conn, &m.install, &own).unwrap();
        assert_eq!(m.status(theirs), "superseded");
    }
    assert_eq!(m.standing("a.rs"), [plain, tax]);
    assert_eq!(m.replaced(0), []);
}

/// The entries of each topic: what stands, and what stood before.
fn entries(found: &Topics) -> Vec<(Vec<Id>, Vec<Id>)> {
    let ids = |notes: &[Decision]| notes.iter().filter_map(|note| note.entry).collect();
    let all = found.all.iter();
    all.map(|topic| (ids(&topic.answers), ids(&topic.earlier)))
        .collect()
}

#[test]
fn a_topic_has_every_answer_and_all_that_stood_before() {
    let m = team();
    let first = m.decide(EMILY, day(1), on("tax", "a.rs"));
    let second = m.decide(JOSH, day(2), on("tax", "b.rs"));
    // One more on the subject that nobody saw, about no file at all.
    let mut other = on("tax", "a.rs");
    other.files.clear();
    let other = m.put(SARAH, day(3), other, &[first]);
    // Three without a subject, each said to replace the one before.
    let over = |at, over: &[Id]| {
        let mut note = on("", "a.rs");
        note.refs = over.iter().map(|_| (Rel::Replaces, 0)).collect();
        m.put(EMILY, day(at), note, over)
    };
    let was = over(1, &[]);
    let round = over(4, &[was]);
    let totals = over(5, &[round]);
    // Two that name no file, and one is history.
    for at in [6, 7] {
        let mut plain = on("names", "a.rs");
        plain.files.clear();
        m.decide(SARAH, day(at), plain);
    }
    let mut elsewhere = on("tax", "a.rs");
    elsewhere.project = Some("q".into());
    m.put(JOSH, day(8), elsewhere, &[]);

    let found = topics(&m.conn, m.core, Some("p")).unwrap();
    let expected = [
        (vec![totals], vec![round, was]),
        (vec![other, second], vec![first]),
    ];
    assert_eq!(entries(&found), expected);
    assert_eq!(found.without_files, 1);
    assert_eq!(Vec::from_iter(&found.members), ["emily", "josh", "sarah"]);

    let settled = m.decide(EMILY, day(9), on("tax", "a.rs"));
    let found = topics(&m.conn, m.core, Some("p")).unwrap();
    assert_eq!(
        entries(&found)[0],
        (vec![settled], vec![other, second, first])
    );
}

/// Words that were erased, and what only this machine says of a note, are in no
/// topic.
#[test]
fn a_topic_has_only_what_its_core_says() {
    let m = team();
    let gone = m.decide(EMILY, day(1), on("tax", "a.rs"));
    let kept = m.decide(EMILY, day(2), on("tax", "a.rs"));
    let stands = m.decide(JOSH, day(3), on("tax", "a.rs"));
    m.delete(gone);
    let refs = [Ref {
        relation: Relation::Supersedes,
        id: m.number(stands),
    }];
    let own = NewNote {
        refs: &refs,
        ..note_on("mine", "I do it otherwise")
    };
    save(&m.conn, &m.install, &own).unwrap();
    let found = topics(&m.conn, m.core, Some("p")).unwrap();
    assert_eq!(entries(&found), [(vec![stands], vec![kept])]);
}

#[test]
fn an_export_says_the_same_as_the_ledger_it_came_from() {
    let m = team();
    // So that no note has the same number in both.
    save(&m.conn, &m.install, &note_on("own", "in personal")).unwrap();
    let first = m.decide(EMILY, day(1), on("tax", "a.rs"));
    m.put(JOSH, day(2), on("tax", "a.rs"), &[first]);
    m.put(SARAH, day(3), on("tax", "a.rs"), &[first]);
    m.decide(EMILY, day(4), on("price", "a.rs"));
    m.decide(JOSH, day(8), on("price", "a.rs"));
    m.decide(SARAH, day(2), on("", "a.rs"));
    remove(&m.conn, &m.install, m.core, "sarah", 1, &[]).unwrap();

    let copy = ledger();
    let file = std::io::Cursor::new(m.export());
    let taken = import(&copy, file, Meant::default()).unwrap();
    let meets = |path: &str| path == "a.rs";
    let there = decisions(&copy, taken.n, Some("p"), day(5), &meets).unwrap();
    let here = m.found(day(5), "a.rs");
    assert_eq!((here.current.len(), here.replaced.len()), (4, 1));
    assert_ne!(here, there);
    assert_eq!(without_numbers(here), without_numbers(there));
}

fn without_numbers(mut found: Decisions) -> Decisions {
    let clear = |decision: &mut Decision| {
        decision.note = 0;
        for (note, _) in &mut decision.open_with {
            *note = 0;
        }
    };
    found.current.iter_mut().for_each(clear);
    for old in &mut found.replaced {
        clear(&mut old.decision);
        old.newer
            .iter_mut()
            .for_each(|newer| clear(&mut newer.note));
    }
    found
}
