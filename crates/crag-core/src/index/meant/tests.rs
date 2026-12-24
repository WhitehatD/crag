use super::*;
#[cfg(feature = "vectors")]
use crate::index::notes::{likely, search, Ask};
use crate::index::settle;
use crate::store::schema;

fn ledger() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    schema::ensure(&conn).unwrap();
    conn
}

/// A note written as another program would: plain SQL, and nothing else said.
fn write(conn: &Connection, story: &str) -> i64 {
    conn.execute(
        "INSERT INTO insights (type, content, headline, created_at)
         VALUES ('decision', ?1, ?1, '2026-01-01T00:00:00.000000+00:00')",
        [story],
    )
    .unwrap();
    conn.last_insert_rowid()
}

/// What is kept of a note: nothing at all, that it waits, or how long its vector is.
fn kept(conn: &Connection, note: i64) -> Option<Option<usize>> {
    let sql = "SELECT length(vector) FROM note_meant WHERE note = ?1";
    let one = conn.query_row(sql, [note], |r| r.get(0));
    rusqlite::OptionalExtension::optional(one).unwrap()
}

fn read_all(conn: &Connection) {
    while read_some(conn, 3, 2).unwrap() > 0 {}
}

#[test]
fn so_many_have_to_be_read_that_the_others_can_be_judged_by_them() {
    assert!(!is_enough(0, 0) && !is_enough(1, 1));
    assert!(is_enough(1, 0) && is_enough(2, 1), "a note saved just now");
    assert!(!is_enough(5, 2));
    assert!(is_enough(20, 2) && !is_enough(20, 3));
    assert!(is_enough(5_000, 500) && !is_enough(5_000, 501));
}

#[test]
fn a_note_waits_from_when_it_is_written_and_its_vector_goes_with_what_it_said() {
    let conn = ledger();
    let kettle = write(&conn, "The kettle listens on port 5433 since the move.");
    assert_eq!(kept(&conn, kettle), Some(None));
    settle(&conn).unwrap();
    assert_eq!(kept(&conn, kettle), Some(None));
    let put = |note: i64| {
        let sql = "UPDATE note_meant SET vector = zeroblob(384) WHERE note = ?1";
        assert_eq!(conn.execute(sql, [note]).unwrap(), 1);
    };
    put(kettle);
    // Another note, or that this one was replaced, changes nothing of it.
    let teapot = write(&conn, "The teapot is green, as agreed with the whole team.");
    let replaced = "UPDATE insights SET superseded_by = ?2 WHERE id = ?1";
    conn.execute(replaced, [kettle, teapot]).unwrap();
    settle(&conn).unwrap();
    assert_eq!(
        (kept(&conn, kettle), kept(&conn, teapot)),
        (Some(Some(384)), Some(None))
    );
    put(teapot);
    // What it says is new, so what it means is.
    let new = "UPDATE insights SET headline = 'The teapot is blue' WHERE id = ?1";
    conn.execute(new, [teapot]).unwrap();
    settle(&conn).unwrap();
    assert_eq!(kept(&conn, teapot), Some(None));
    conn.execute("DELETE FROM insights WHERE id = ?1", [kettle])
        .unwrap();
    conn.execute(
        "UPDATE insights SET status = 'archived' WHERE id = ?1",
        [teapot],
    )
    .unwrap();
    settle(&conn).unwrap();
    assert_eq!((kept(&conn, kettle), kept(&conn, teapot)), (None, None));
}

/// It goes on running after an update, and leaves the ledger without a mark: what it
/// indexed it takes for done, and it knows no table but its own.
#[test]
fn what_an_older_crag_writes_is_read_too_and_what_it_deletes_leaves_no_vector() {
    let conn = ledger();
    let (kept_one, changed, gone) = (
        write(&conn, "The kettle listens on port 5433 since the move."),
        write(&conn, "The teapot is green, as agreed with the whole team."),
        write(&conn, "Backups are copied to the second disk each night."),
    );
    settle(&conn).unwrap();
    let all_read = "UPDATE note_meant SET vector = zeroblob(384)";
    assert_eq!(conn.execute(all_read, []).unwrap(), 3);
    assert!(!waits(&conn).unwrap());
    let new = write(&conn, "Invoices to Belgium carry no VAT.");
    let sql = "UPDATE insights SET headline = 'The teapot is blue' WHERE id = ?1";
    conn.execute(sql, [changed]).unwrap();
    conn.execute("DELETE FROM insights WHERE id = ?1", [gone])
        .unwrap();
    conn.execute("DELETE FROM note_changed", []).unwrap();
    let now = [kept_one, changed, gone, new].map(|note| kept(&conn, note));
    assert_eq!(now, [Some(Some(384)), Some(None), None, Some(None)]);
    assert_eq!(waits(&conn).unwrap(), cfg!(feature = "vectors"));
    read_all(&conn);
    if cfg!(feature = "vectors") {
        assert_eq!(counts(&conn).unwrap(), (3, 0));
    }
}

/// Until it is indexed a note is marked once, however often it changes.
#[cfg(feature = "vectors")]
#[test]
fn a_note_that_is_marked_is_given_no_vector_and_none_is_left_of_one_that_goes_then() {
    let conn = ledger();
    let kettle = write(&conn, "The kettle listens on port 5433 since the move.");
    settle(&conn).unwrap();
    let read: Vec<Read> = waiting(&conn, 5).unwrap().iter().map(Read::of).collect();
    for headline in [
        "Tea at four",
        "The kettle listens on port 5433 since the move.",
    ] {
        let sql = "UPDATE insights SET headline = ?2 WHERE id = ?1";
        conn.execute(sql, params![kettle, headline]).unwrap();
    }
    keep(&conn, read).unwrap();
    assert_eq!(kept(&conn, kettle), Some(None));
    conn.execute("DELETE FROM insights WHERE id = ?1", [kettle])
        .unwrap();
    read_all(&conn);
    assert_eq!(kept(&conn, kettle), None);
}

#[test]
fn a_ledger_from_before_gets_the_table_at_once_and_its_notes_in_it_later() {
    let conn = ledger();
    let notes: Vec<i64> = (0..5)
        .map(|n| write(&conn, &format!("Entry {n} of the log")))
        .collect();
    settle(&conn).unwrap();
    conn.execute_batch(
        "DROP TABLE note_meant; DROP TRIGGER note_meant_before;
         ALTER TABLE session_now DROP COLUMN meant;
         DELETE FROM migrations_run WHERE name = 'meant'; DELETE FROM jobs_done;",
    )
    .unwrap();
    assert!(!schema::is_current(&conn).unwrap());
    // Without the table notes are written and indexed as before.
    let sixth = write(&conn, "A sixth entry of the log");
    settle(&conn).unwrap();
    // A hook makes it, and leaves the listing to `crag tidy`.
    assert!(schema::catch_up(&conn).unwrap());
    assert!(!are_listed(&conn).unwrap() && !is_ready(&conn).unwrap());
    assert_eq!(waits(&conn).unwrap(), cfg!(feature = "vectors"));
    assert_eq!(kept(&conn, sixth), None);
    let all = if cfg!(feature = "vectors") { 6 } else { 0 };
    assert_eq!(left(&conn).unwrap(), all);
    read_all(&conn);
    assert_eq!(left(&conn).unwrap(), 0);
    if cfg!(feature = "vectors") {
        assert_eq!(counts(&conn).unwrap(), (6, 0));
        assert!(is_ready(&conn).unwrap() && !waits(&conn).unwrap());
        assert!(notes.iter().all(|n| kept(&conn, *n) == Some(Some(384))));
    } else {
        assert!(
            !is_ready(&conn).unwrap(),
            "nothing is read, and nothing waits"
        );
    }
}

#[cfg(feature = "vectors")]
fn asked(prompt: &str, reply: Option<&str>) -> Asked {
    let reply = reply.map(vector_of);
    Asked::of(&crag_find::pages::Read::of(prompt), reply.as_deref()).unwrap()
}

/// The notes that are over the floor.
#[cfg(feature = "vectors")]
fn over(conn: &Connection, prompt: &str) -> Vec<i64> {
    let near = nearness(conn, &asked(prompt, None)).unwrap().unwrap();
    let ask = Ask {
        prompt,
        ..Default::default()
    };
    let found = likely(conn, &ask, &near).unwrap();
    found.iter().map(|f| f.id).collect()
}

#[cfg(feature = "vectors")]
#[test]
fn a_prompt_brings_the_note_that_fits_and_none_where_none_does() {
    let conn = ledger();
    let kettle = write(
        &conn,
        "The kettle in the lab listens on port 5433, not 5432.",
    );
    for n in 0..30 {
        write(
            &conn,
            &format!("Entry {n}: the invoices of the port authority are written by hand"),
        );
    }
    read_all(&conn);
    let fits = over(&conn, "which port does the kettle in the lab listen on?");
    assert_eq!(fits[0], kettle, "{fits:?}");
    assert_eq!(over(&conn, "yes, go on with the port"), [] as [i64; 0]);
    // A search is given the best there is, as ever.
    let ask = Ask {
        prompt: "yes, go on with the port",
        ..Default::default()
    };
    assert!(!search(&conn, &ask, 5).unwrap().is_empty());
}

#[cfg(feature = "vectors")]
#[test]
fn a_note_saved_a_moment_ago_is_not_lost_and_one_that_changed_is_not_judged_by_what_it_was() {
    let conn = ledger();
    for n in 0..30 {
        write(
            &conn,
            &format!("Entry {n}: the invoices of the port authority are written by hand"),
        );
    }
    read_all(&conn);
    let prompt = "which port does the kettle in the lab listen on?";
    // Marked, then waiting, then read: it is over the floor each time.
    let kettle = write(
        &conn,
        "The kettle in the lab listens on port 5433, not 5432.",
    );
    assert_eq!(over(&conn, prompt)[0], kettle);
    settle(&conn).unwrap();
    assert_eq!(kept(&conn, kettle), Some(None));
    assert_eq!(over(&conn, prompt)[0], kettle);
    read_all(&conn);
    assert_eq!(over(&conn, prompt)[0], kettle);
    // It says something else now, and nobody has read that.
    let near = |note: u32| {
        nearness(&conn, &asked(prompt, None))
            .unwrap()
            .unwrap()
            .of(note)
    };
    assert!(near(kettle as u32).is_some());
    let vector: Vec<u8> = conn
        .query_row(
            "SELECT vector FROM note_meant WHERE note = ?1",
            [kettle],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(vector.len(), 384);
    conn.execute(
        "UPDATE insights SET headline = 'Tea at four', content = 'Tea at four' WHERE id = ?1",
        [kettle],
    )
    .unwrap();
    assert!(!over(&conn, prompt).contains(&kettle));
    // One that changed while it was read is read again.
    settle(&conn).unwrap();
    let read: Vec<Read> = waiting(&conn, 5).unwrap().iter().map(Read::of).collect();
    conn.execute(
        "UPDATE insights SET headline = 'Tea at five' WHERE id = ?1",
        [kettle],
    )
    .unwrap();
    keep(&conn, read).unwrap();
    assert_eq!(kept(&conn, kettle), Some(None));
}

#[cfg(feature = "vectors")]
#[test]
fn the_reply_before_a_prompt_says_what_a_short_one_is_about() {
    let conn = ledger();
    let teapot = write(
        &conn,
        "The teapot is painted green, as the whole team agreed.",
    );
    write(&conn, "Backups are copied to the second disk each night.");
    read_all(&conn);
    let near = |reply| {
        nearness(&conn, &asked("yes, do that", reply))
            .unwrap()
            .unwrap()
    };
    let (alone, after) = (near(None), near(Some("Shall I paint the teapot green?")));
    let (alone, after) = (
        alone.of(teapot as u32).unwrap(),
        after.of(teapot as u32).unwrap(),
    );
    assert_eq!(alone[0], alone[1], "the prompt stands in for it");
    assert_eq!(after[0], alone[0]);
    assert!(after[1] > alone[1] + 0.1, "{after:?} {alone:?}");
}

/// The words of a deleted note are overwritten in the file, and so is what they meant.
#[cfg(feature = "vectors")]
#[test]
fn what_a_deleted_note_meant_is_in_no_byte_of_the_file() {
    let dir = std::env::temp_dir().join(format!("crag-meant-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("engine.db");
    let conn = Connection::open(&db).unwrap();
    schema::ensure(&conn).unwrap();
    let note = write(
        &conn,
        "The kettle in the lab listens on port 5433, not 5432.",
    );
    for n in 0..40 {
        write(&conn, &format!("Entry {n} of the log"));
    }
    read_all(&conn);
    let vector: Vec<u8> = conn
        .query_row(
            "SELECT vector FROM note_meant WHERE note = ?1",
            [note],
            |r| r.get(0),
        )
        .unwrap();
    let is_there = || {
        let bytes = std::fs::read(&db).unwrap();
        bytes.windows(vector.len()).any(|w| w == vector)
    };
    assert!(is_there());
    let change = crate::record::begin(&conn).unwrap();
    conn.execute("DELETE FROM insights WHERE id = ?1", [note])
        .unwrap();
    change.commit().unwrap();
    assert!(!is_there());
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}
