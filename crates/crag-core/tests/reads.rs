//! What a search, a session's start and the daemon's upkeep read of a ledger
//! that has been used for months: pages, counted by SQLite itself. A statement
//! that reads a table whole answers right and passes every other test, and
//! costs seconds once that table no longer fits in the system's cache.

use crag_core::observe::{self, passages};
use crag_core::recall::embed::{self, encode, Hashed, Semantic, TextEmbedder};
use crag_core::recall::{sentences, Scope};
use crag_core::record;
use crag_core::store::schema;
use crag_core::subject::{self, Slots};
use rusqlite::{ffi, params, Connection, OpenFlags};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const OBSERVATIONS: i64 = 4000;
const PASSAGES: i64 = 3000;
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

/// A ledger with nothing left to embed or to sign, and the vectors a daemon holds
/// of it.
static LEDGER: LazyLock<(PathBuf, Semantic)> = LazyLock::new(|| {
    let dir = std::env::temp_dir().join(format!("crag-reads-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("engine.db");
    let conn = Connection::open(&db).unwrap();
    schema::ensure(&conn).unwrap();
    schema::late_indexes(&conn).unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    let at = |i: i64| format!("2026-12-{:02}T10:00:00.000000+00:00", 1 + i % 20);
    let vector = |text: &str| encode(&Hashed.embed(&[text.to_string()]).unwrap()[0]);
    for i in 1..=OBSERVATIONS {
        let text = words(i, 250);
        tx.execute(
            "INSERT INTO observations (id, seen_at, folder, project, session_id, seen, tool, subject, text)
             VALUES (?1, ?2, ?3, ?4, ?5, 'tool', 'Bash', 'a command', ?6)",
            params![i, at(i), format!("D:/w/p{}", i % PROJECTS), format!("p{}", i % PROJECTS), format!("s{}", i / 200), text],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO observations_fts (rowid, subject, text) VALUES (?1, 'a command', ?2)",
            params![i, text],
        )
        .unwrap();
    }
    for i in 1..=PASSAGES {
        let text = words(-i, 80);
        tx.execute(
            "INSERT INTO passages (id, session_key, session_id, folder, project, first_obs, last_obs, first_at, last_at, text, vector)
             VALUES (?1, ?2, ?2, 'D:/w', ?3, ?1, ?1, ?4, ?4, ?5, ?6)",
            params![i, format!("s{}", i / 50), format!("p{}", i % PROJECTS), at(i), text, vector(&text)],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO passages_fts (rowid, text) VALUES (?1, ?2)",
            params![i, text],
        )
        .unwrap();
    }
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
        let v = vector(&text);
        embed::store(&tx, i, Hashed.model(), &embed::decode(&v)).unwrap();
        for idx in 0..4 {
            tx.execute(
                "INSERT INTO note_sentences (note_id, idx, start, end, vector) VALUES (?1, ?2, 0, 40, ?3)",
                params![i, idx, v],
            )
            .unwrap();
        }
    }
    tx.commit().unwrap();
    let install = install(&db);
    while record::enter(&conn, &install, record::Scope::All, 500)
        .unwrap()
        .left
        > 0
    {}
    let sem = Semantic::new(Box::new(Hashed));
    sem.load(&conn).unwrap();
    passages::load(&conn, &sem).unwrap();
    (db, sem)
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

#[test]
fn what_was_seen_is_searched_without_reading_every_match() {
    let (db, _) = &*LEDGER;
    let (found, read) = pages_read(db, |c| {
        observe::search(c, QUERY, Some("D:/w/p3"), 5).unwrap()
    });
    assert_eq!(found.len(), 5);
    bounded(
        "searching what was seen",
        read,
        OBSERVATIONS / 8,
        OBSERVATIONS,
    );
}

#[test]
fn notes_are_ranked_by_words_without_reading_every_match() {
    let (db, _) = &*LEDGER;
    let (hits, read) = pages_read(db, |c| crag_core::recall(c, QUERY, &Scope::All, 5).unwrap());
    assert_eq!(hits.len(), 5);
    bounded("ranking notes by words", read, NOTES / 6, NOTES);
}

#[test]
fn what_was_said_is_recalled_without_reading_every_passage() {
    let (db, sem) = &*LEDGER;
    let qv = sem.embed_query(QUERY).unwrap();
    let here = ["p3".to_string()];
    let (said, read) = pages_read(db, |c| {
        passages::recall(c, Some((sem, &qv)), &[], QUERY, &here, 5).unwrap()
    });
    assert_eq!(said.len(), 5);
    // Up to 500 candidates are read, a page or so each.
    bounded("recalling what was said", read, PASSAGES / 4, PASSAGES);
}

#[test]
fn upkeep_with_nothing_to_embed_reads_no_note() {
    let (db, _) = &*LEDGER;
    let (n, read) = pages_read(db, |c| {
        embed::pending(c, Hashed.model(), 64).unwrap().len()
            + sentences::pending(c, 2).unwrap().len()
            + passages::pending(c, 16).unwrap().len()
    });
    assert_eq!(n, 0);
    bounded("upkeep with nothing to do", read, NOTES / 10, NOTES);
}

/// What a recall says of each hit's subject, over signed notes.
#[test]
fn the_places_of_notes_on_their_subjects_are_read_without_the_other_notes() {
    let (db, _) = &*LEDGER;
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

/// What the daemon does after every save, for notes that waited for their
/// session. Nothing waits here.
#[test]
fn signing_with_nothing_left_to_sign_reads_no_note() {
    let (db, _) = &*LEDGER;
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
    let (db, _) = &*LEDGER;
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

/// The rows of one long session, in a ledger of its own: a session at work asks
/// for its last reply at every prompt, and the next one for what it did.
#[test]
fn the_end_of_a_long_session_is_read_without_its_beginning() {
    let dir = std::env::temp_dir().join(format!("crag-reads-long-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("engine.db");
    let conn = Connection::open(&db).unwrap();
    schema::ensure(&conn).unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    // Months from before crag, brought in late, and then the work since: twice
    // in one folder and in one session, and once in one of its own.
    for i in 0..OBSERVATIONS {
        let imported = i < OBSERVATIONS / 2;
        let seen = if i % 5 == 0 { "reply" } else { "tool" };
        let session = match (imported, i % 2) {
            (true, 0) => "before crag",
            _ => "long",
        };
        tx.execute(
            "INSERT INTO observations (seen_at, folder, session_id, seen, tool, subject, text, import_id)
             VALUES (?1, 'D:/w/long', ?2, ?3, 'Bash', ?4, ?5, ?6)",
            params![
                format!("2026-{:02}-01T10:{:02}:{:02}.000000+00:00", if imported { 3 } else { 12 }, i / 60 % 60, i % 60),
                session,
                seen,
                format!("call {i}"),
                words(i, 250),
                imported.then_some(1)
            ],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    let last = |session: &'static str| {
        let of = move |c: &Connection| observe::last_reply(c, session).unwrap();
        pages_read(&db, of)
    };
    let (reply, read) = last("long");
    assert_eq!(reply, Some(words(OBSERVATIONS - 5, 250)));
    bounded(
        "the last reply of a session at work",
        read,
        20,
        OBSERVATIONS,
    );
    let (left, read) = pages_read(&db, |c| {
        observe::left_off(c, "D:/w/long", Some("new")).unwrap()
    });
    let left = left.unwrap();
    assert_eq!(left.session_id.as_deref(), Some("long"));
    assert_eq!(
        left.did.last(),
        Some(&format!("ran call {}", OBSERVATIONS - 1))
    );
    // At most 400 rows of it, each a page or two.
    bounded("where work stopped", read, OBSERVATIONS / 4, OBSERVATIONS);
    // A session that was brought in is told by when it happened.
    let (reply, _) = last("before crag");
    assert_eq!(reply, Some(words(OBSERVATIONS / 2 - 10, 250)));
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_session_starting_in_a_new_folder_reads_no_observation() {
    let (db, _) = &*LEDGER;
    let (left, read) = pages_read(db, |c| {
        observe::left_off(c, "D:/w/never-worked-in", Some("new")).unwrap()
    });
    assert_eq!(left, None);
    bounded(
        "where work stopped, in a new folder",
        read,
        OBSERVATIONS / 20,
        OBSERVATIONS,
    );
    // And in a folder it knows, whatever its letters' case.
    let conn = Connection::open(db).unwrap();
    let known = observe::left_off(&conn, "D:/W", Some("new")).unwrap();
    let last = format!("s{}", OBSERVATIONS / 200);
    assert_eq!(known.unwrap().session_id, Some(last));
}
