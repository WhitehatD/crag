//! What a recall, a save and the signing of notes read of a ledger that has been
//! used for months: pages, counted by SQLite itself. A statement
//! that reads a table whole answers right and passes every other test, and
//! costs seconds once that table no longer fits in the system's cache.

use crag_core::record;
use crag_core::store::schema;
use crag_core::subject::{self, Slots};
use rusqlite::{ffi, params, Connection, OpenFlags};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const NOTES: i64 = 1500;
const PROJECTS: i64 = 12;

/// A prompt's words: each is in much of what was seen, as real ones are.
const QUERY: &str = "why did the daily build fail after the parser change on the windows runner";

/// `n` words from a small vocabulary, a different draw for each `seed`. The
/// first dozen of the vocabulary are [`QUERY`]'s own.
fn words(seed: i64, n: usize) -> String {
    let common: Vec<&str> = QUERY.split(' ').collect();
    let mut x = (seed as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut out = String::new();
    for _ in 0..n {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let i = (x % 1200) as usize;
        match common.get(i / 8) {
            Some(w) => out.push_str(w),
            None => out.push_str(&format!("term{i}")),
        }
        out.push(' ');
    }
    out
}

/// Who signs in the ledger at `db`.
fn install(db: &Path) -> record::Install {
    record::Install {
        key_file: Some(record::file_of(db)),
        ..Default::default()
    }
}

/// A ledger with nothing left to sign.
static LEDGER: LazyLock<PathBuf> = LazyLock::new(|| {
    let dir = std::env::temp_dir().join(format!("crag-reads-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("engine.db");
    let conn = Connection::open(&db).unwrap();
    schema::ensure(&conn).unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    let at = |i: i64| format!("2026-12-{:02}T10:00:00.000000+00:00", 1 + i % 20);
    for i in 1..=NOTES {
        let text = words(1_000_000 + i, 200);
        tx.execute(
            "INSERT INTO insights (id, project, type, content, created_at, subject, headline)
             VALUES (?1, ?2, 'decision', ?3, ?4, ?5, ?6)",
            params![
                i,
                format!("p{}", i % PROJECTS),
                text,
                at(i),
                // Three notes to a subject, as they come one after another.
                format!(
                    "subject.{}",
                    (i - 1) / (3 * PROJECTS) * PROJECTS + i % PROJECTS
                ),
                words(2_000_000 + i, 8)
            ],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    let install = install(&db);
    while record::enter(&conn, &install, record::Scope::All, 500)
        .unwrap()
        .left
        > 0
    {}
    db
});

/// What `f` answers, and how many pages SQLite read from the ledger for it, on
/// a connection of its own that cannot write.
fn pages_read<T>(db: &Path, f: impl FnOnce(&Connection) -> T) -> (T, i64) {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    pages_of(&conn, f)
}

/// [`pages_read`], on a connection that has read nothing yet.
fn pages_of<T>(conn: &Connection, f: impl FnOnce(&Connection) -> T) -> (T, i64) {
    let got = f(conn);
    let (mut now, mut high) = (0, 0);
    // SAFETY: the connection is open for the whole call, and SQLite writes
    // to two integers of ours.
    let rc = unsafe {
        ffi::sqlite3_db_status(
            conn.handle(),
            ffi::SQLITE_DBSTATUS_CACHE_MISS,
            &mut now,
            &mut high,
            0,
        )
    };
    assert_eq!(rc, ffi::SQLITE_OK);
    (got, i64::from(now))
}

/// `read` pages are at most `most`, which is itself far under the `rows` of
/// the table it must not read whole: a row of it fills a page or most of one.
#[track_caller]
fn bounded(what: &str, read: i64, most: i64, rows: i64) {
    println!("{what}: {read} pages");
    assert!(most * 2 <= rows, "a bound that would let a scan by");
    assert!(read <= most, "{what} read {read} pages, over {most}");
}

/// What a recall says of each hit's subject, over signed notes.
#[test]
fn the_places_of_notes_on_their_subjects_are_read_without_the_other_notes() {
    let db = &*LEDGER;
    // The last notes of the last subjects that have all three of theirs.
    let last = NOTES / (3 * PROJECTS) * (3 * PROJECTS);
    let (places, read) = pages_read(db, |c| {
        let mut slots = Slots::new(c).unwrap();
        let mut of = |id| subject::slot(id, 3, &mut slots).unwrap().unwrap();
        (last - 4..=last).map(&mut of).collect::<Vec<_>>()
    });
    assert_eq!(places.len(), 5);
    for place in places {
        let others = place.earlier.len() + usize::from(place.current.is_some());
        assert!(others > 0, "{place:?}");
    }
    bounded("the subjects of five notes", read, NOTES / 5, NOTES);
}

/// What is done after a save, for notes that waited for their
/// session. Nothing waits here.
#[test]
fn signing_with_nothing_left_to_sign_reads_no_note() {
    let db = &*LEDGER;
    let conn = Connection::open(db).unwrap();
    let (entered, read) = pages_of(&conn, |c| {
        let held = record::enter(c, &install(db), record::Scope::Held, 500).unwrap();
        assert!(!record::waits_for_a_session(c).unwrap());
        assert!(!record::server::has_news(c, 1, i64::MAX).unwrap());
        held
    });
    assert_eq!(entered, record::Entered::default());
    bounded("signing with nothing to do", read, NOTES / 10, NOTES);
}

/// A save signs its own note, over the ones its subject has.
#[test]
fn a_save_reads_its_own_subject_and_no_other() {
    let db = &*LEDGER;
    let conn = Connection::open(db).unwrap();
    conn.busy_timeout(std::time::Duration::from_secs(10))
        .unwrap();
    let (saved, read) = pages_of(&conn, |c| {
        let new = record::NewNote {
            story: "The kettle is in the van.",
            subject: Some("subject.3"),
            project: Some("p3"),
            note_type: "decision",
            ..Default::default()
        };
        // Undone, so that the other tests find the ledger as it was.
        let change = record::begin(c).unwrap();
        record::save(&change, &install(db), &new).unwrap()
    });
    assert_eq!(saved.unsigned, None);
    bounded("a save", read, NOTES / 5, NOTES);
}
