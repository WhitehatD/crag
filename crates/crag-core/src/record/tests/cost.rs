use super::enter::released_with;
use super::*;
use rusqlite::ffi;

/// How many pages of the ledger `f` reads, from memory or from the file. It is
/// the same on every machine.
fn pages<T>(m: &Machine, f: impl FnOnce() -> T) -> i64 {
    let read = || -> i64 {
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
    };
    let before = read();
    f();
    read() - before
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

/// The first 50 notes a recall finds, each with its place on its subject.
fn recalled(m: &Machine) -> Vec<String> {
    let scope = crate::recall::Scope::project(Some("p"));
    let hits = crate::recall::recall(&m.conn, "note number 9", &scope, 50).unwrap();
    assert_eq!(hits.len(), 50);
    let mut slots = crate::subject::Slots::new(&m.conn).unwrap();
    let hits = hits.iter().map(|hit| {
        let slot = crate::subject::slot(hit.id, 3, &mut slots).unwrap();
        format!("{} {slot:?}", hit.id)
    });
    hits.collect()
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
