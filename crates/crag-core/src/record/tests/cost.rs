use super::enter::released_with;
use super::*;
use rusqlite::ffi;

/// How many pages of the ledger `f` reads, from memory or from the file. It is
/// the same on every machine.
fn pages<T>(m: &Machine, f: impl FnOnce() -> T) -> i64 {
    let before = pages_read(m);
    f();
    pages_read(m) - before
}

/// How many pages of the ledger its connection has read.
fn pages_read(m: &Machine) -> i64 {
    let counters = [
        ffi::SQLITE_DBSTATUS_CACHE_HIT,
        ffi::SQLITE_DBSTATUS_CACHE_MISS,
    ];
    let read = counters.map(|counter| {
        let (mut now, mut most) = (0, 0);
        // SAFETY: the connection is open, and both numbers outlive the call.
        let done =
            unsafe { ffi::sqlite3_db_status(m.conn.handle(), counter, &mut now, &mut most, 0) };
        assert_eq!(done, ffi::SQLITE_OK);
        i64::from(now)
    });
    read.iter().sum()
}

/// The bytes the record takes in the ledger, with every index.
fn on_disk(m: &Machine) -> i64 {
    let sql = "SELECT SUM(s.pgsize) FROM dbstat s JOIN sqlite_schema t ON t.name = s.name
                WHERE t.tbl_name LIKE 'record_%' OR t.tbl_name = 'note_origin'";
    m.conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// Saves a note from an agent whose session is known, which signs it at once.
fn save_one(m: &Machine, subject: &str) -> i64 {
    let new = NewNote {
        harness: Some("claude-code"),
        session: Some("7f3c2a10-1b2c-4d5e-8f90-a1b2c3d4e5f6"),
        ..note_on(subject, "a note")
    };
    let saved = save(&m.conn, &m.install, &new).unwrap();
    assert_eq!(saved.unsigned, None);
    saved.id
}

fn entries(m: &Machine) -> i64 {
    m.one(
        "SELECT COUNT(*) FROM record_entries WHERE core = ?1",
        m.core,
    )
}

#[test]
fn a_note_takes_at_most_600_bytes_beside_its_text() {
    let m = released_with(2000);
    let before = on_disk(&m);
    m.enter();
    let migrated = (on_disk(&m) - before) / 2000;
    let before = on_disk(&m);
    for n in 0..1000 {
        save_one(&m, &format!("another.{}", n % 300));
    }
    let saved = (on_disk(&m) - before) / 1000;
    assert!((400..=600).contains(&migrated), "{migrated} bytes a note");
    assert!((400..=600).contains(&saved), "{saved} bytes a note");
}

/// Eight times as many notes make some trees one level higher, and that is all.
#[test]
fn a_save_and_a_quiet_sync_read_as_much_of_a_large_core_as_of_a_small_one() {
    let read = [500, 4000].map(|notes| {
        let m = released_with(notes);
        m.enter();
        let before = entries(&m);
        let first = pages(&m, || save_one(&m, "a new subject"));
        let second = pages(&m, || save_one(&m, "a new subject"));
        // One entry each: one signature and two hashes.
        assert_eq!(entries(&m) - before, 2);
        // What a sync asks when there is nothing to send. All was sent.
        let sent = m.one("SELECT MAX(n) FROM record_entries WHERE core = ?1", m.core);
        let quiet = pages(&m, || {
            assert!(!server::has_news(&m.conn, m.core, sent).unwrap());
        });
        // A start looks once at each note, and at no entry.
        let start = pages(&m, || assert_eq!(m.enter(), 0));
        assert!(start < 3 * notes as i64, "{start} pages at a start");
        [first, second, quiet]
    });
    for (small, large) in read[0].iter().zip(read[1]) {
        assert!(large < small + 50, "{read:?} pages");
    }
}

/// The first 50 notes a recall finds, each with its place on its subject. No other
/// note is quoted: whose words are quoted is checked.
fn recalled(m: &Machine) -> Vec<String> {
    let ask = crate::Ask {
        prompt: "note number 9",
        here: &["p".to_string()],
        as_ranked: true,
        ..Default::default()
    };
    let hits = crate::recall::recall(&m.conn, &ask, 50).unwrap();
    assert_eq!(hits.len(), 50);
    let mut slots = crate::subject::Slots::new(&m.conn).unwrap();
    let hits = hits.iter().map(|hit| {
        let slot = crate::subject::slot(hit.id, 0, &mut slots).unwrap();
        format!("{} {slot:?}", hit.id)
    });
    hits.collect()
}

/// Whoever writes to a core can put any number of answers on a subject. A recall
/// that finds one of them reads each once, and says no more of it than of a few.
#[test]
fn a_subject_with_hundreds_of_answers_is_read_once_and_named_in_short() {
    use crate::subject::{slot, Slots, NAMED};
    let read = [100, 400].map(|count| {
        let m = Machine::new("laptop", 1);
        let root = m.number(m.save("s", "before all of them", &[]));
        let answers: Vec<i64> = (0..count).map(|_| answer(&m, root)).collect();
        let mut said = Vec::new();
        let read = pages(&m, || {
            let mut slots = Slots::new(&m.conn).unwrap();
            for id in [answers[0], answers[count - 1], root] {
                said.push(slot(id, 3, &mut slots).unwrap().unwrap());
            }
        });
        let [first, last, earlier] = &said[..] else {
            unreachable!()
        };
        let open = first.open.as_ref().unwrap();
        assert_eq!((open.count, open.notes.len()), (count, NAMED));
        assert_eq!(open.notes[0].id, answers[count - 1], "the newest first");
        for head in [first, last] {
            assert!(head.current.is_none());
            assert_eq!(head.earlier.len(), 1);
            assert_eq!(head.earlier[0].id, root);
        }
        assert_eq!(earlier.current.as_ref().unwrap().id, answers[count - 1]);
        let line = crate::text::open_line(&serde_json::json!(open)).unwrap();
        assert!(
            line.ends_with(&format!(" and {} more)", count - NAMED)),
            "{line}"
        );
        assert!(line.len() < 150, "{line}");
        read
    });
    assert!(read[1] < 5 * read[0], "{read:?} pages");
}

/// Signs a note over `root` as a machine would that has none of the others saved
/// over it.
pub(super) fn answer(m: &Machine, root: i64) -> i64 {
    let id = m.save_unsigned("s", "one of many", &[]);
    let alone = "UPDATE note_origin SET held = json_array(?2) WHERE note_id = ?1";
    m.conn.execute(alone, [id, root]).unwrap();
    m.sign(id);
    id
}

/// Changes every entry but these behind crag's back.
fn damage(m: &Machine, set: &str, but: &[Id]) {
    let but: Vec<String> = but.iter().map(|id| format!("x'{id}'")).collect();
    let sql = format!(
        "UPDATE record_entries SET {set} WHERE id NOT IN ({})",
        but.join(", ")
    );
    m.conn.execute(&sql, []).unwrap();
}

/// Only what is new is ever checked. An entry that does not verify any more
/// stops no recall and no save that does not link to it, and the full check
/// finds it.
#[test]
fn nothing_that_is_here_is_checked_again() {
    // Two or three notes on a subject: a recall reads what they link to, and no
    // signature.
    let m = released_with(2000);
    m.enter();
    let before = recalled(&m);
    damage(&m, "signature = zeroblob(64), blinder = zeroblob(32)", &[]);
    assert_eq!(recalled(&m), before);

    // One note on each: a recall reads no entry at all.
    let m = released_with(600);
    m.enter();
    let before = recalled(&m);
    let head = m.heads("subject.7").pop_first().unwrap();
    let last = "SELECT e.id FROM record_entries e JOIN record_writers w ON w.tip = e.n
                 WHERE e.core = ?1";
    let last = Id(m.one(last, m.core));
    let gone = "signature = zeroblob(64), blinder = zeroblob(32), header = x'00'";
    damage(&m, gone, &[head, last]);
    assert_eq!(recalled(&m), before);
    // A start reads none either, and a save the two it links to.
    assert_eq!(m.enter(), 0);
    let id = save_one(&m, "subject.7");
    let header = header_of(&m.conn, super::enter::entry_number(&m, id)).unwrap();
    assert_eq!((header.prev, header.parents), (last, vec![head]));

    // What the two link to is damaged, and the new one links to them alone.
    let found = verify(&m.conn, m.core).unwrap();
    assert_eq!(found.damaged as i64, entries(&m) - 1);
}

/// A core whose owner removes writers again and again, entry by entry: whoever
/// makes a file is its owner, and can fill it with that.
struct Removing {
    m: Machine,
    key: crag_crypto::ed25519::SigningKey,
    /// The place of the owner's last entry, and its number.
    last: (Place, u32),
}

impl Removing {
    fn new() -> Removing {
        let m = Machine::new("reader", 9);
        let key = crag_crypto::ed25519::SigningKey::from_seed(&[1; 32]).unwrap();
        let mut made = Removing {
            m,
            key,
            last: (
                Place {
                    height: 0,
                    id: Id::NONE,
                },
                0,
            ),
        };
        let genesis = Payload::Genesis(crag_record::Genesis {
            name: "acme/backend".into(),
            label: "laptop".into(),
        });
        made.owner(&genesis, vec![]);
        made
    }

    /// Signs the owner's next entry and has the reader take it in. Returns its
    /// place.
    fn owner(&mut self, payload: &Payload, parents: Vec<Place>) -> Place {
        let (last, seq) = self.last;
        let is_first = matches!(payload, Payload::Genesis(_));
        let place = self.put(1, seq, last, payload, parents, is_first);
        self.last = (place, seq + 1);
        place
    }

    fn put(
        &self,
        by: u8,
        seq: u32,
        prev: Place,
        payload: &Payload,
        parents: Vec<Place>,
        is_first: bool,
    ) -> Place {
        let highest = parents.iter().map(|parent| parent.height);
        let highest = highest.fold(prev.height, u32::max);
        let height = if is_first { 0 } else { highest + 1 };
        let mut ids: Vec<Id> = parents.iter().map(|parent| parent.id).collect();
        ids.sort();
        let draft = Draft {
            core: (!is_first).then(|| self.m.id()),
            seq,
            height,
            created_at: 0,
            prev: prev.id,
            parents: ids,
            behind: None,
            payload,
        };
        let key = crag_crypto::ed25519::SigningKey::from_seed(&[by; 32]).unwrap();
        let key = if by == 1 { &self.key } else { &key };
        let (id, entry) = crag_record::sign(&draft, key, [7; 32]).unwrap();
        if is_first {
            self.m.name_core(id);
        }
        assert_eq!(
            accept(&self.m.conn, self.m.core, &entry, 0).unwrap(),
            Taken::New
        );
        Place { height, id }
    }

    fn let_in(&mut self, key: u8) -> Place {
        let payload = Payload::Writer(LetIn::Added {
            key: public(key),
            role: Role::Writer,
            label: format!("writer {key}"),
        });
        self.owner(&payload, vec![])
    }

    /// The first `n` notes of a key that was let in at `seat`.
    fn notes(&self, by: u8, seat: Place, n: u32) -> Vec<Place> {
        let payload = Payload::Note(Note {
            story: "a note".into(),
            note_type: "fact".into(),
            ..Note::default()
        });
        let mut prev = seat;
        let mut notes = Vec::new();
        for seq in 0..n {
            prev = self.put(by, seq, prev, &payload, vec![], false);
            notes.push(prev);
        }
        notes
    }

    /// Ends the seat made at `seat` after these entries, or before its first.
    fn remove(&mut self, seat: Place, last: &[Place]) -> Place {
        let last = if last.is_empty() { &[seat] } else { last };
        let removed = Removed {
            seat: seat.id,
            epoch: 1,
        };
        self.owner(&Payload::WriterRemoved(removed), last.to_vec())
    }

    fn counted(&self) -> i64 {
        let sql = "SELECT COUNT(*) FROM record_entries WHERE state = 0 AND kind = ?1";
        self.m.one(sql, Kind::Note as u8)
    }
}

/// Whatever they do, the last removals of a long file cost what its first ones
/// did.
#[test]
fn a_removal_costs_the_same_after_hundreds_of_others() {
    const TIMES: usize = 500;
    fn assert_even(what: &str, core: &mut Removing, one: impl Fn(&mut Removing, usize)) {
        let mut costs = Vec::new();
        for i in 0..TIMES {
            let before = pages_read(&core.m);
            one(core, i);
            costs.push(pages_read(&core.m) - before);
        }
        let hundreds = costs.chunks(100).map(|costs| costs.iter().sum::<i64>());
        let hundreds: Vec<i64> = hundreds.collect();
        // Trees grow by a level. Nothing else grows.
        let (first, last) = (hundreds[0], hundreds[hundreds.len() - 1]);
        assert!(last * 4 < first * 5, "{what}: {hundreds:?} pages");
        enter::assert_verifies(&core.m);
    }

    // The same seat with the same last entry, which keeps nothing new.
    let mut core = Removing::new();
    let seat = core.let_in(2);
    let notes = core.notes(2, seat, 50);
    core.remove(seat, &[notes[9]]);
    assert_eq!(core.counted(), 10);
    assert_even("the same again", &mut core, |core, _| {
        core.remove(seat, &[notes[9]]);
    });
    assert_eq!(core.counted(), 10);

    // Each keeps one entry more than the one before.
    let mut core = Removing::new();
    let seat = core.let_in(2);
    let notes = core.notes(2, seat, TIMES as u32 + 1);
    core.remove(seat, &[notes[0]]);
    assert_eq!(core.counted(), 1);
    assert_even("one more each", &mut core, |core, i| {
        core.remove(seat, &[notes[i + 1]]);
    });
    assert_eq!(core.counted(), TIMES as i64 + 1);

    // Another seat each time. Some of the first had written something.
    let mut core = Removing::new();
    for key in 10..60 {
        let seat = core.let_in(key);
        core.notes(key, seat, 2);
        core.remove(seat, &[]);
    }
    assert_eq!(core.counted(), 0);
    assert_even("another seat each", &mut core, |core, _| {
        let seat = core.let_in(3);
        core.remove(seat, &[]);
    });
}
