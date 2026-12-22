//! What a search, a session's start and the daemon's upkeep read of a ledger
//! that has been used for months: pages, counted by SQLite itself. A statement
//! that reads a table whole answers right and passes every other test, and
//! costs seconds once that table no longer fits in the system's cache.

use crag_core::observe::{self, passages};
use crag_core::recall::embed::{self, encode, Hashed, Semantic, TextEmbedder};
use crag_core::recall::{sentences, Scope};
use crag_core::store::schema;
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

/// A ledger with nothing left to embed, and the vectors a daemon holds of it.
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
                format!("subject.{i}"),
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
    let sem = Semantic::new(Box::new(Hashed));
    sem.load(&conn).unwrap();
    passages::load(&conn, &sem).unwrap();
    (db, sem)
});

/// What `f` answers, and how many pages SQLite read from the ledger for it, on
/// a connection of its own.
fn pages_read<T>(db: &Path, f: impl FnOnce(&Connection) -> T) -> (T, i64) {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let got = f(&conn);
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
