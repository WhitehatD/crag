//! What `crag check` finds in the record: the notes about files that stand.

use super::*;
use crate::files::Declared;
use crag_record::FileSeen;

/// The keys of three people in one core. The first made it.
pub(super) const EMILY: u8 = 1;
pub(super) const JOSH: u8 = 2;
pub(super) const SARAH: u8 = 3;
/// A key nobody let in.
const STRANGER: u8 = 9;

/// The start of a day in December 2026, in microseconds.
pub(super) fn day(day: u64) -> u64 {
    let iso = format!("2026-12-{day:02}");
    crate::store::stamp::parse_iso_micros(&iso).unwrap()
}

/// A ledger that signs for all of them, each at the time it is told.
pub(super) fn team() -> Machine {
    let m = Machine::new("emily", EMILY);
    for (key, label) in [(JOSH, "josh"), (SARAH, "sarah")] {
        m.let_in(public(key), label, Role::Writer);
    }
    m
}

pub(super) fn on(subject: &str, file: &str) -> Note {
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
    pub(super) fn as_writer<T>(
        &self,
        key: u8,
        f: impl FnOnce(&Connection, &mut Writer) -> Result<T>,
    ) -> T {
        let tx = begin(&self.conn).unwrap();
        let install = install("any", Some(seed(key)), None);
        let mut writer = writer(&tx, &install, self.core).unwrap();
        let done = f(&tx, &mut writer).unwrap();
        tx.commit().unwrap();
        done
    }

    /// Signs a note over these.
    pub(super) fn put(&self, key: u8, at: u64, note: Note, over: &[Id]) -> Id {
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
    pub(super) fn decide(&self, key: u8, at: u64, note: Note) -> Id {
        let over = match &note.subject {
            Some(subject) => Vec::from_iter(self.heads(subject)),
            None => Vec::new(),
        };
        self.put(key, at, note, &over)
    }

    pub(super) fn found(&self, file: &str) -> Decisions {
        decisions(&self.conn, self.core, Some("p"), &|path| path == file).unwrap()
    }

    fn standing(&self, file: &str) -> Vec<Id> {
        let found = self.found(file).notes.into_iter();
        found.map(|decision| decision.entry.unwrap()).collect()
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

    let found = m.found("a.rs");
    let [decision] = &found.notes[..] else {
        panic!("{:?}", found.notes)
    };
    assert_eq!(decision.entry, Some(ours));
    assert_eq!(decision.writer.as_deref(), Some("josh"));
    assert_eq!(decision.story, "tax in a.rs");
    assert_eq!(decision.saved_at, Some(day(3)));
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
    let found = m.found("a.rs").notes;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].entry, Some(one));
    let others: Vec<_> = found[0].open_with.iter().map(|(_, id)| *id).collect();
    assert_eq!(others, [Some(two)]);

    let settled = m.decide(EMILY, day(4), on("tax", "a.rs"));
    assert_eq!(m.standing("a.rs"), [settled]);
    assert_eq!(m.found("a.rs").notes[0].open_with, []);
}

#[test]
fn a_note_without_a_subject_stands_until_one_replaces_it() {
    let m = team();
    let plain = m.decide(EMILY, day(1), on("", "a.rs"));
    let other = m.decide(EMILY, day(2), on("", "a.rs"));
    assert_eq!(m.standing("a.rs"), [other, plain]);
    let mut newer = on("", "b.rs");
    newer.refs = vec![(Rel::Replaces, 0)];
    m.put(JOSH, day(3), newer, &[plain]);
    assert_eq!(m.standing("a.rs"), [other]);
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
}

#[test]
fn a_decision_stays_when_its_writer_leaves() {
    let m = team();
    let theirs = m.decide(JOSH, day(1), on("tax", "a.rs"));
    remove(&m.conn, &m.install, m.core, "josh", 1, &[]).unwrap();
    let found = m.found("a.rs");
    assert_eq!(found.notes[0].entry, Some(theirs));
    assert_eq!(found.notes[0].writer.as_deref(), Some("josh"));
    assert_eq!(Vec::from_iter(&found.members), ["emily", "sarah"]);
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
    let found = m.found("a.rs");
    assert_eq!(found.notes[0].entry, Some(detail));
    assert_eq!(found.notes[0].files[0].path, "a.rs");
    assert!(found.notes[0].are_files_earlier);
    assert_eq!(m.found("b.rs").notes, []);
    let topic = topics(&m.conn, m.core, Some("p")).unwrap();
    assert_eq!((topic.all.len(), topic.without_files), (1, 0));
    assert_eq!(topic.all[0].answers[0].files[0].path, "a.rs");
    // Those of the nearest note that has any, and of every one that is as near.
    let two = m.put(SARAH, day(4), on("tax", "b.rs"), &[first]);
    m.put(EMILY, day(5), without("tax"), &[detail, two]);
    let found = m.found("b.rs");
    let files = found.notes[0].files.iter().map(|file| &*file.path);
    assert_eq!(files.collect::<Vec<_>>(), ["b.rs"]);
    // Nothing is taken over from another subject, and nothing where none has any.
    m.decide(EMILY, day(6), without("names"));
    assert_eq!(topics(&m.conn, m.core, Some("p")).unwrap().without_files, 1);
}

#[test]
fn a_note_that_is_not_signed_has_no_writer_and_stands_all_the_same() {
    let m = team();
    m.decide(EMILY, day(1), on("tax", "a.rs"));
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
    let found = m.found("a.rs");
    let [unsigned] = &found.notes[..] else {
        panic!("{:?}", found.notes)
    };
    assert_eq!((unsigned.note, unsigned.entry), (id, None));
    assert_eq!(unsigned.writer, None);
    assert_eq!(unsigned.files[0].commit, Some("cd".repeat(20)));
    assert!(unsigned.saved_at.is_some());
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
    let settled = m.decide(JOSH, day(9), on("cents", "a.rs"));
    m.ask(EMILY, day(10), settled, true);
    let over = m.decide(SARAH, day(11), on("cents", "b.rs"));
    m.ask(JOSH, day(12), over, true);
    remove(&m.conn, &m.install, m.core, "sarah", 1, &[]).unwrap();

    let copy = ledger();
    let file = std::io::Cursor::new(m.export());
    let taken = import(&copy, file, Meant::default()).unwrap();
    let meets = |path: &str| path == "a.rs";
    let there = decisions(&copy, taken.n, Some("p"), &meets).unwrap();
    let here = m.found("a.rs");
    assert_eq!((here.notes.len(), here.asks.len()), (4, 1));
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
    found.notes.iter_mut().for_each(clear);
    for asked in &mut found.asks {
        clear(&mut asked.marked);
        asked.current.iter_mut().for_each(clear);
    }
    found
}
