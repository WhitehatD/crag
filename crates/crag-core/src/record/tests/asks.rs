//! Who asked to be asked first: what a mark holds over, whose it is, and what has to be
//! known before it is signed.

use super::super::decisions::Subjects;
use super::decisions::{day, on, team, EMILY, JOSH, SARAH};
use super::enter::assert_verifies;
use super::*;
use crag_record::{Ask, Asks};

impl Machine {
    /// Signs a mark, or that it does not hold any more, over what the same key said of
    /// the note before.
    pub(super) fn ask(&self, key: u8, at: u64, note: Id, first: bool) -> Id {
        let before = "SELECT e.id FROM record_entries e JOIN record_writers w ON w.w = e.writer
                       WHERE e.kind = 7 AND w.key = ?1
                         AND e.about = (SELECT n FROM record_entries WHERE id = ?2)
                       ORDER BY e.height DESC, e.id DESC LIMIT 1";
        let before = self
            .conn
            .query_row(before, params![public(key), note.0], |r| r.get(0));
        let ask = if first { Asks::First } else { Asks::Nobody };
        let mut subjects = Subjects::new(&self.conn).unwrap();
        let spot = subjects.spot(self.number(note)).unwrap();
        let payload = Payload::Ask(Ask {
            ask,
            files: subjects.signed_files(&spot).unwrap(),
            project: Some(spot.project),
            chain: Vec::new(),
            how: "typed".into(),
        });
        self.as_writer(key, |conn, writer| {
            let next = Next {
                parents: [note].into_iter().chain(before.ok().map(Id)).collect(),
                created_at: at,
                ..Next::now(&payload)
            };
            Ok(writer.write(conn, next)?.1)
        })
    }

    fn erase_note(&self, key: u8, note: Id) {
        let install = install("any", Some(seed(key)), None);
        delete(&self.conn, &install, self.number(note)).unwrap();
    }

    /// Who is asked about a change to this file, each with the notes that hold now.
    fn asked(&self, file: &str) -> Vec<(String, Vec<Id>)> {
        let found = self.found(file).asks.into_iter();
        found
            .filter(|asked| asked.taken_back.is_none())
            .map(|asked| {
                let current = asked.current.iter().filter_map(|note| note.entry);
                (asked.by, current.collect())
            })
            .collect()
    }

    /// The names an agent on this machine is told with a note.
    fn told(&self, note: i64) -> Vec<(String, bool)> {
        let mut found = asked_first(&self.conn, &[note]).unwrap();
        let askers = found.remove(&note).unwrap_or_default().into_iter();
        askers.map(|asker| (asker.name, asker.own)).collect()
    }

    /// Marks a note as its person does by typing the command, or takes that back.
    fn typed(&self, note: i64, first: bool) -> AskDone {
        self.said(note, first, Some("typed"), None)
    }

    fn said(&self, note: i64, first: bool, how: Option<&str>, session: Option<&str>) -> AskDone {
        let new = NewAsk {
            note,
            first,
            how,
            harness: Some("codex"),
            session,
            words: None,
        };
        super::ask(&self.conn, &self.install, &new).unwrap()
    }

    fn count(&self, sql: &str) -> i64 {
        self.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn asks_signed(&self) -> i64 {
        self.count("SELECT COUNT(*) FROM record_entries WHERE kind = 7")
    }

    fn asks_waiting(&self) -> i64 {
        self.count("SELECT COUNT(*) FROM asks_waiting")
    }

    fn ages(&self, table: &str) {
        let old = crate::store::stamp::utc_iso_seconds_ago(SESSION_WAIT.as_secs() + 1);
        let sql = format!("UPDATE {table} SET created_at = ?1");
        self.conn.execute(&sql, [old]).unwrap();
    }
}

fn by(name: &str, current: &[Id]) -> (String, Vec<Id>) {
    (name.into(), current.to_vec())
}

const MARKED: AskDone = AskDone::Marked {
    has_files: false,
    is_shared: true,
};

/// Two computers of one team, each with its own ledger.
fn pair_of_machines() -> (Machine, Machine) {
    let emily = Machine::new("emily", EMILY);
    emily.let_in(public(JOSH), "josh", Role::Writer);
    let josh = Machine::new("josh", JOSH);
    josh.pull(&emily);
    (emily, josh)
}

// --- What a mark holds over

#[test]
fn a_note_nobody_marked_has_nobody_to_ask() {
    let m = team();
    let note = m.decide(EMILY, day(1), on("tax", "a.rs"));
    let found = m.found("a.rs");
    assert_eq!((found.notes.len(), found.asks), (1, vec![]));
    assert_eq!(m.told(m.number(note)), []);
}

/// Replacing a note takes nobody's mark off it: not by a newer note on the subject, and
/// not by saying that another one replaces it.
#[test]
fn whoever_replaces_a_marked_note_leaves_the_mark_where_it_was() {
    let m = team();
    let tax = m.decide(EMILY, day(1), on("tax", "a.rs"));
    let mark = m.ask(EMILY, day(2), tax, true);
    assert_eq!(m.state(mark), State::Counts);
    assert_eq!(m.asked("a.rs"), [by("emily", &[tax])]);
    assert_eq!(m.found("a.rs").notes, [], "it is shown once");
    let newer = m.decide(JOSH, day(3), on("tax", "b.rs"));
    for file in ["a.rs", "b.rs"] {
        let found = m.found(file);
        let [asked] = &found.asks[..] else {
            panic!("{:?}", found.asks)
        };
        assert_eq!((asked.by.as_str(), asked.at), ("emily", day(2)));
        assert_eq!(asked.marked.entry, Some(tax));
        assert_eq!(asked.current[0].entry, Some(newer));
        assert_eq!(found.notes, []);
    }
    let names = [("emily".to_string(), true)];
    assert_eq!(m.told(m.number(tax)), names);
    assert_eq!(m.told(m.number(newer)), names);

    let plain = m.decide(EMILY, day(4), on("", "c.rs"));
    m.ask(EMILY, day(5), plain, true);
    let mut instead = on("", "d.rs");
    instead.refs = vec![(Rel::Replaces, 0)];
    let instead = m.put(JOSH, day(6), instead, &[plain]);
    let last = m.decide(SARAH, day(7), on("other", "e.rs"));
    m.relate(last, Relation::Supersedes, instead);
    for file in ["c.rs", "d.rs", "e.rs"] {
        assert_eq!(m.asked(file), [by("emily", &[last])], "{file}");
    }
    assert_verifies(&m);
}

/// What they marked last says what they mean, and until then their own newer note is
/// about the same thing.
#[test]
fn marking_a_newer_note_of_your_own_narrows_it_to_that_one() {
    let m = team();
    let tax = m.decide(EMILY, day(1), on("tax", "a.rs"));
    m.ask(EMILY, day(2), tax, true);
    let newer = m.decide(EMILY, day(3), on("tax", "b.rs"));
    assert_eq!(m.asked("a.rs"), [by("emily", &[newer])]);
    m.ask(EMILY, day(4), newer, true);
    assert_eq!(m.asked("a.rs"), []);
    assert_eq!(m.asked("b.rs"), [by("emily", &[newer])]);
    // Somebody else's mark on the newer note leaves hers alone.
    let m = team();
    let tax = m.decide(EMILY, day(1), on("tax", "a.rs"));
    m.ask(EMILY, day(2), tax, true);
    let newer = m.decide(JOSH, day(3), on("tax", "a.rs"));
    m.ask(JOSH, day(4), newer, true);
    let both = [by("josh", &[newer]), by("emily", &[newer])];
    assert_eq!(m.asked("a.rs"), both);
}

#[test]
fn everybody_who_marked_it_is_asked_and_takes_back_only_their_own() {
    let m = team();
    let tax = m.decide(SARAH, day(1), on("tax", "a.rs"));
    m.ask(EMILY, day(2), tax, true);
    m.ask(JOSH, day(3), tax, true);
    let both = [by("josh", &[tax]), by("emily", &[tax])];
    assert_eq!(m.asked("a.rs"), both);
    m.ask(EMILY, day(4), tax, false);
    assert_eq!(m.asked("a.rs"), [by("josh", &[tax])]);
    let asks = m.found("a.rs").asks;
    let back = asks.iter().find(|asked| asked.by == "emily").unwrap();
    assert_eq!(back.taken_back, Some(day(4)));
    // Of what one person says about one note the last holds.
    m.ask(EMILY, day(5), tax, true);
    assert_eq!(m.asked("a.rs").len(), 2);
    m.ask(JOSH, day(6), tax, false);
    m.ask(EMILY, day(7), tax, false);
    assert_eq!(m.asked("a.rs"), []);
    assert_eq!(m.found("a.rs").notes.len(), 1);
}

#[test]
fn a_mark_under_one_of_two_answers_is_about_both_until_somebody_settles_it() {
    let m = team();
    let first = m.decide(EMILY, day(1), on("tax", "a.rs"));
    let one = m.put(JOSH, day(2), on("tax", "a.rs"), &[first]);
    let other = m.put(SARAH, day(3), on("tax", "b.rs"), &[first]);
    m.ask(JOSH, day(4), one, true);
    let both = [by("josh", &[other, one])];
    assert_eq!(
        (m.asked("a.rs"), m.asked("b.rs")),
        (both.to_vec(), both.to_vec())
    );
    assert_eq!(m.told(m.number(other)).len(), 1);
    let settled = m.decide(EMILY, day(5), on("tax", "c.rs"));
    assert_eq!(m.asked("c.rs"), [by("josh", &[settled])]);
}

#[test]
fn whoever_marked_a_note_ends_that_by_deleting_it_and_nobody_else_does() {
    let m = team();
    let [own, theirs] = [("tax", 1), ("cents", 2)].map(|(subject, at)| {
        let note = m.decide(JOSH, day(at), on(subject, "a.rs"));
        m.ask(EMILY, day(3), note, true);
        note
    });
    m.erase_note(EMILY, own);
    m.erase_note(JOSH, theirs);
    // It stays about the file it was about, and about no other.
    let found = m.found("a.rs").asks;
    let [asked] = &found[..] else {
        panic!("{found:?}")
    };
    assert_eq!(asked.marked.entry, Some(theirs));
    assert_eq!(
        (asked.by.as_str(), &*asked.files[0].path),
        ("emily", "a.rs")
    );
    assert_eq!(asked.deleted_by.as_ref().unwrap().0, "josh");
    assert_eq!(m.found("nothing.rs").asks, []);
    let there = decisions(&m.conn, m.core, Some("q"), &|_| true).unwrap();
    assert_eq!(there.asks, [], "nor in another repository");
    assert_eq!(m.told(m.number(theirs)), [("emily".to_string(), true)]);
    let named = named_files(&m.conn, m.core, Some("p")).unwrap();
    assert_eq!(named.len(), 1, "{named:?}");
    let list = own_asks(&m.conn).unwrap().marked;
    assert_eq!((list.len(), list[0].note), (1, m.number(theirs)));
    assert_eq!(list[0].deleted_by.as_deref(), Some("josh"));
    // She can still take it back.
    m.ask(EMILY, day(9), theirs, false);
    assert_eq!(m.asked("a.rs"), []);
    assert_eq!(own_asks(&m.conn).unwrap().marked, []);
}

/// She marked a later note of hers, which is what she means since. Deleting the one below
/// it does not bring the first mark back.
#[test]
fn deleting_a_note_brings_no_mark_back_that_a_later_one_took_the_place_of() {
    let m = team();
    let tax = m.decide(EMILY, day(1), on("tax", "a.rs"));
    m.ask(EMILY, day(2), tax, true);
    let newer = m.decide(EMILY, day(3), on("tax", "b.rs"));
    m.ask(EMILY, day(4), newer, true);
    m.erase_note(JOSH, tax);
    assert_eq!(m.asked("a.rs"), []);
    assert_eq!(m.asked("b.rs"), [by("emily", &[newer])]);
}

#[test]
fn a_mark_is_about_the_files_of_the_note_before_when_its_own_names_none() {
    let m = team();
    m.decide(EMILY, day(1), on("tax", "a.rs"));
    let mut detail = on("tax", "a.rs");
    detail.files.clear();
    let detail = m.decide(EMILY, day(2), detail);
    m.ask(EMILY, day(3), detail, true);
    let asks = m.found("a.rs").asks;
    assert_eq!(asks[0].files[0].path, "a.rs");
    assert!(asks[0].current[0].are_files_earlier);
    // A repository that is called otherwise has files of its own.
    let there = decisions(&m.conn, m.core, Some("q"), &|_| true).unwrap();
    assert_eq!(there.asks, []);
}

#[test]
fn a_mark_whose_words_are_gone_still_asks() {
    let m = team();
    let tax = m.decide(EMILY, day(1), on("tax", "a.rs"));
    m.ask(EMILY, day(2), tax, true);
    let sql = "UPDATE record_entries SET payload = NULL, blinder = NULL WHERE kind = 7";
    m.conn.execute(sql, []).unwrap();
    assert_eq!(m.asked("a.rs"), [by("emily", &[tax])]);
    assert_verifies(&m);
}

#[test]
fn a_topic_says_who_asked_about_it() {
    let m = team();
    let tax = m.decide(EMILY, day(1), on("tax", "a.rs"));
    m.decide(JOSH, day(2), on("cents", "a.rs"));
    m.ask(EMILY, day(3), tax, true);
    m.ask(JOSH, day(4), tax, true);
    m.ask(SARAH, day(5), tax, true);
    m.ask(SARAH, day(6), tax, false);
    m.decide(SARAH, day(7), on("tax", "a.rs"));
    let all = topics(&m.conn, m.core, Some("p")).unwrap().all;
    let names = |at: usize| -> Vec<&str> {
        let askers = all[at].askers.iter();
        askers.map(|asker| asker.name.as_str()).collect()
    };
    assert_eq!(all[0].earlier.len(), 1);
    // Both keys are this ledger's here, so it has asked once.
    assert_eq!(names(0), ["emily"]);
    assert_eq!(names(1), [] as [&str; 0]);
}

// --- On two computers

/// Josh's ledger knows Emily's note only from the record: where the repository is on
/// this machine no row says.
#[test]
fn a_mark_is_known_on_another_computer_by_the_name_of_its_file() {
    let (emily, josh) = pair_of_machines();
    let tax = emily.decide(EMILY, day(1), on("tax", "src/total.ts"));
    let id = emily.number(tax);
    let marked = AskDone::Marked {
        has_files: true,
        is_shared: true,
    };
    assert_eq!(emily.typed(id, true), marked);
    assert_eq!(emily.asks_signed(), 1);
    assert_eq!(emily.typed(id, true), marked);
    assert_eq!(emily.asks_signed(), 1, "saying it twice signs it once");

    josh.pull(&emily);
    let theirs = josh.number(tax);
    assert_eq!(josh.told(theirs), [("emily".to_string(), false)]);
    assert_eq!(emily.told(id), [("emily".to_string(), true)]);
    let about = |project, path| asked_about(&josh.conn, josh.core, project, path).unwrap();
    let found = about(Some("p"), "src/total.ts");
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0].marked, &found[0].current[..]),
        (theirs, &[theirs][..])
    );
    assert_eq!(about(Some("p"), "total.ts"), []);
    assert_eq!(about(Some("q"), "src/total.ts"), []);
    assert_eq!(
        asked_about(&josh.conn, 1, Some("p"), "src/total.ts").unwrap(),
        []
    );

    // He cannot take hers back, with a note of his own over it neither.
    let hers = AskDone::Theirs(vec!["emily".into()]);
    assert_eq!(josh.typed(theirs, false), hers);
    let newer = josh.save("tax", "Prices do not include tax.", &[]);
    let newer = josh.number(newer);
    assert_eq!(josh.typed(newer, false), hers);
    assert_eq!(josh.asks_signed(), 1);
    assert_eq!(josh.told(newer), [("emily".to_string(), false)]);
    // What he marks and takes back is his own.
    assert_eq!(josh.typed(newer, true), marked);
    let still = AskDone::TakenBack(vec!["emily".into()]);
    assert_eq!(josh.typed(newer, false), still);
    assert_eq!(josh.told(newer), [("emily".to_string(), false)]);

    // She takes it back on his note, which is where it stands by now.
    emily.pull(&josh);
    let newer = emily.number(josh.entry(newer));
    assert_eq!(emily.typed(newer, false), AskDone::TakenBack(vec![]));
    assert_eq!(emily.told(newer), []);
    assert_eq!(emily.typed(newer, false), AskDone::Nobody);
    assert_the_program_agrees(&emily);
}

// --- Before it is signed

/// The hook that knows the session comes after the save. Until it does nothing is
/// signed, and nobody is told.
#[test]
fn a_mark_waits_for_the_session_it_was_said_in() {
    let m = Machine::new("emily", EMILY);
    m.open();
    let id = m.save_unsigned("tax", "Prices include tax.", &[]);
    assert_eq!(m.said(id, true, Some("said"), None), MARKED);
    assert!(waits_for_a_session(&m.conn).unwrap());
    m.enter();
    assert_eq!((m.asks_signed(), m.told(id)), (0, vec![]));
    let waits = Unheard {
        note: id,
        first: true,
        harness: Some("codex".into()),
        said: None,
    };
    assert_eq!(unheard(&m.conn, id).unwrap(), Some(waits));
    heard(&m.conn, id, "s1", Heard::Said(None)).unwrap();
    assert_eq!(unheard(&m.conn, id).unwrap(), None);
    m.enter();
    assert_eq!((m.asks_signed(), m.asks_waiting()), (1, 0));
    assert_eq!(m.told(id).len(), 1);
    let said = "SELECT payload FROM record_entries WHERE kind = ?1";
    let said = String::from_utf8(m.one::<Vec<u8>>(said, 7)).unwrap();
    assert_eq!(
        said,
        r#"{"ask":"first","chain":[["agent","codex"],["session","s1"]],"how":"said","project":"p"}"#
    );
}

#[test]
fn a_mark_that_was_not_said_in_its_session_is_never_signed() {
    let m = Machine::new("emily", EMILY);
    m.open();
    let id = m.save_unsigned("tax", "Prices include tax.", &[]);
    m.said(id, true, Some("said"), None);
    heard(&m.conn, id, "s1", Heard::NotSaid).unwrap();
    m.ages("insights");
    m.enter();
    assert_eq!((m.asks_signed(), m.asks_waiting()), (0, 0));
    assert_eq!(m.told(id), []);
}

/// The tool writes who typed a message when the turn ends. Nothing is signed before.
#[test]
fn a_mark_nobody_knows_the_writer_of_waits_for_that() {
    let m = Machine::new("emily", EMILY);
    m.open();
    let id = m.save_unsigned("tax", "Prices include tax.", &[]);
    assert_eq!(m.said(id, true, None, None), AskDone::Waits);
    assert!(unheard(&m.conn, id).unwrap().is_some());
    heard(&m.conn, id, "s1", Heard::Unclear(None)).unwrap();
    assert!(unheard(&m.conn, id).unwrap().is_none());
    m.ages("asks_waiting");
    m.enter();
    assert_eq!((m.asks_signed(), m.told(id)), (0, vec![]));
    assert_eq!(unclear(&m.conn, "codex", "s2").unwrap(), []);
    assert_eq!(unclear(&m.conn, "codex", "s1").unwrap()[0].note, id);
    heard(&m.conn, id, "s1", Heard::Said(None)).unwrap();
    m.enter();
    assert_eq!((m.asks_signed(), m.told(id).len()), (1, 1));
}

/// No hook came. What the save itself could see decides.
#[test]
fn a_mark_whose_session_never_comes_is_signed_all_the_same() {
    let m = Machine::new("emily", EMILY);
    m.open();
    let id = m.save_unsigned("tax", "Prices include tax.", &[]);
    m.said(id, true, Some("said"), None);
    m.ages("asks_waiting");
    let entered = enter(&m.conn, &m.install, Scope::Held, 10).unwrap();
    assert_eq!(entered.why, None);
    m.enter();
    assert_eq!((m.asks_signed(), m.asks_waiting()), (1, 0));
    assert_eq!(m.told(id).len(), 1);
}

/// Where crag cannot see who typed, an agent asks and only the person can say yes.
#[test]
fn a_mark_nobody_said_yes_to_stays_on_this_computer_and_goes_after_a_week() {
    let m = Machine::new("emily", EMILY);
    m.open();
    let id = m.number(m.save("tax", "Prices include tax.", &[]));
    assert_eq!(m.said(id, true, None, Some("s1")), AskDone::Waits);
    let own = own_asks(&m.conn).unwrap();
    assert_eq!((own.marked.len(), own.waiting.len()), (0, 1));
    assert_eq!(own.waiting[0].note, id);
    m.ages("asks_waiting");
    m.enter();
    assert_eq!((m.asks_signed(), m.told(id)), (0, vec![]));
    assert!(!m.export().contains("\"ask\""));

    // The person says yes, and what an agent asks for after that changes nothing.
    assert_eq!(m.typed(id, true), MARKED);
    let own = own_asks(&m.conn).unwrap();
    assert_eq!((own.marked[0].note, own.waiting.len()), (id, 0));
    assert_eq!(m.said(id, false, None, Some("s1")), AskDone::Waits);
    assert_eq!(own_asks(&m.conn).unwrap().waiting.len(), 1);
    m.enter();
    assert_eq!(m.told(id).len(), 1);

    let old = crate::store::stamp::utc_iso_days_ago(8);
    let sql = "UPDATE asks_waiting SET created_at = ?1";
    m.conn.execute(sql, [old]).unwrap();
    assert_eq!(own_asks(&m.conn).unwrap().waiting, []);
    m.enter();
    assert_eq!(m.asks_waiting(), 0);
}

#[test]
fn a_mark_that_cannot_be_signed_holds_here_and_is_signed_once_it_can() {
    let folder = Folder::new();
    let ledger = folder.0.join("a.db");
    let m = Machine::on_disk("laptop", &ledger);
    let id = m.number(m.save("tax", "Prices include tax.", &[]));
    let locked = Install {
        key_file: Some(folder.0.join("nowhere").join("key")),
        ..install("laptop", None, None)
    };
    let new = NewAsk {
        note: id,
        first: true,
        how: Some("typed"),
        harness: None,
        session: None,
        words: None,
    };
    let done = super::ask(&m.conn, &locked, &new).unwrap();
    assert!(matches!(done, AskDone::Unsigned(_)), "{done:?}");
    assert_eq!((m.asks_signed(), m.asks_waiting()), (0, 1));
    assert_eq!(m.told(id), [(String::new(), true)]);
    m.enter();
    assert_eq!((m.asks_signed(), m.asks_waiting()), (1, 0));
}

// --- When the note goes somewhere else, or its core starts again

#[test]
fn a_mark_goes_with_its_note_when_whoever_moves_it_set_it() {
    let (emily, josh) = pair_of_machines();
    let id = emily.save_unsigned("tax", "Prices include tax.", &[]);
    let tax = emily.sign(id);
    emily.typed(id, true);
    josh.pull(&emily);
    let theirs = josh.number(tax);
    josh.typed(theirs, true);
    // Nobody signs for her in the other core. So hers stays where it is.
    let moved = put(&josh.conn, &josh.install, theirs, 1).unwrap();
    assert_eq!(moved.asks_left, ["emily"]);
    assert_eq!(josh.told(theirs), [("josh".to_string(), true)]);
    let signed = "SELECT COUNT(*) FROM record_entries WHERE kind = 7 AND core = ?1";
    assert_eq!(josh.one::<i64>(signed, 1), 1);
    // In the core it left, he deleted a note she wants to be asked about.
    emily.pull(&josh);
    let left = own_asks(&emily.conn).unwrap().marked;
    assert_eq!(
        (left.len(), left[0].deleted_by.as_deref()),
        (1, Some("josh"))
    );
}

#[test]
fn a_core_that_starts_again_keeps_the_marks_of_its_ledger() {
    let folder = Folder::new();
    let ledger = folder.0.join("a.db");
    let m = Machine::on_disk("laptop", &ledger);
    let [tax, cents] = ["tax", "cents"].map(|subject| {
        let id = m.number(m.save(subject, "a decision", &[]));
        m.typed(id, true);
        id
    });
    m.typed(cents, false);
    std::fs::remove_file(file_of(&ledger)).unwrap();
    m.open();
    m.enter();
    assert_eq!((m.asks_signed(), m.asks_waiting()), (1, 0));
    assert_eq!((m.told(tax).len(), m.told(cents).len()), (1, 0));
}

// --- Older crags

/// A crag from before asks takes one in as a kind it does not know. The ledger it leaves
/// is read again once a newer crag opens it.
#[test]
fn asks_an_older_crag_took_in_are_understood_once_it_is_updated() {
    let m = team();
    let tax = m.decide(EMILY, day(1), on("tax", "a.rs"));
    m.ask(EMILY, day(2), tax, true);
    m.ask(JOSH, day(3), tax, true);
    let last = m.ask(EMILY, day(4), tax, false);
    m.conn
        .execute_batch(
            "UPDATE record_entries SET state = 5, about = NULL WHERE kind = 7;
             DROP TABLE asks_waiting; DROP TABLE asks_said;
             DROP INDEX record_entries_ask;
             DELETE FROM migrations_run WHERE name = 'asks';",
        )
        .unwrap();
    assert_eq!(m.state(last), State::NotUnderstood);
    schema::ensure(&m.conn).unwrap();
    assert_eq!(m.state(last), State::Counts);
    assert_eq!(m.asked("a.rs"), [by("josh", &[tax])]);
    assert_verifies(&m);
}
