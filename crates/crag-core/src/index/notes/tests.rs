use super::*;
use crate::index::settle;

fn ledger() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    crate::store::schema::ensure(&conn).unwrap();
    conn
}

/// A note written as another program would: plain SQL, and nothing else said.
fn write(conn: &Connection, project: Option<&str>, subject: &str, story: &str) -> i64 {
    conn.execute(
        "INSERT INTO insights (project, type, content, subject, created_at)
         VALUES (?1, 'decision', ?2, NULLIF(?3, ''), ?4)",
        params![
            project,
            story,
            subject,
            format!(
                "2026-01-01T00:00:{:02}.000000+00:00",
                conn.last_insert_rowid() % 60
            )
        ],
    )
    .unwrap();
    conn.last_insert_rowid()
}

const STORIES: [&str; 6] = [
    "The kettle listens on port 5433 since the move.",
    "The teapot is green, as agreed with the whole team.",
    "Backups are copied to the second disk each night.",
    "We release on Tuesday, and never on a Friday.",
    "The kettle was filled and boiled twice.",
    "Invoices are written by hand for the port authority.",
];

fn six(conn: &Connection) -> Vec<i64> {
    let project = |i: usize| ["p", "q"].get(i % 3).copied();
    STORIES
        .iter()
        .enumerate()
        .map(|(i, s)| write(conn, project(i), &format!("topic.{i}"), s))
        .collect()
}

fn ask(conn: &Connection, prompt: &str) -> Vec<Found> {
    let ask = Ask {
        prompt,
        here: &["p".to_string()],
        ..Default::default()
    };
    search(conn, &ask, 10).unwrap()
}

fn ids(conn: &Connection, prompt: &str) -> Vec<i64> {
    ask(conn, prompt).iter().map(|f| f.id).collect()
}

fn read_all(conn: &Connection) {
    let encoder = Encoder::open();
    let read = unread(conn, 1000).unwrap();
    let read = read.into_iter().map(|n| n.read(&encoder)).collect();
    keep(conn, read).unwrap();
}

fn count(conn: &Connection, table: &str) -> i64 {
    let sql = format!("SELECT COUNT(*) FROM {table}");
    conn.query_row(&sql, [], |r| r.get(0)).unwrap()
}

/// Everything the index holds, byte for byte.
fn everything(conn: &Connection) -> Vec<(i64, i64, Vec<u8>)> {
    let mut stmt = conn
        .prepare(
            "SELECT -1, id, facts FROM note_part UNION ALL SELECT part, term, notes FROM note_list
             UNION ALL SELECT -2 - read, note, doc FROM note_new ORDER BY 1, 2",
        )
        .unwrap();
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)));
    rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

#[test]
fn a_note_written_by_plain_sql_is_found_before_and_after_it_is_indexed() {
    let conn = ledger();
    let notes = six(&conn);
    assert_eq!(count(&conn, "note_changed"), 6);
    assert_eq!(count(&conn, "note_new"), 0);
    let first = ask(&conn, "which port does the kettle use?");
    assert_eq!(first[0].id, notes[0]);
    // The same notes in the same order, with the same scores to the last bit,
    // whether they were read from the ledger, are waiting, or are in a part.
    assert_eq!(settle(&conn).unwrap(), 6);
    assert_eq!(count(&conn, "note_changed"), 0);
    assert_eq!(ask(&conn, "which port does the kettle use?"), first);
    assert_eq!(settle(&conn).unwrap(), 0);
}

#[test]
fn the_answer_is_the_same_however_the_notes_are_kept() {
    let conn = ledger();
    six(&conn);
    settle(&conn).unwrap();
    read_all(&conn);
    let asked = "is the kettle's port agreed with anyone?";
    let want = ask(&conn, asked);
    assert!(want.len() >= 3);
    let one = |waiting| fold(&conn, waiting).unwrap();
    assert!(one(7).is_none(), "six wait, not seven");
    assert!(one(6).unwrap().put(&conn).unwrap());
    assert_eq!(
        (count(&conn, "note_new"), count(&conn, "note_part")),
        (0, 1)
    );
    assert_eq!(ask(&conn, asked), want);
    // Two more join the part that is there.
    for s in ["The kettle has a lid.", "A port is a harbour."] {
        write(&conn, Some("p"), "", s);
    }
    settle(&conn).unwrap();
    read_all(&conn);
    let want = ask(&conn, asked);
    assert!(one(2).unwrap().put(&conn).unwrap());
    assert_eq!(
        (count(&conn, "note_new"), count(&conn, "note_part")),
        (0, 1)
    );
    assert_eq!(ask(&conn, asked), want);
    assert!(one(0).is_none(), "nothing waits");
}

#[test]
fn a_note_the_encoder_has_not_read_is_never_folded() {
    let conn = ledger();
    six(&conn);
    settle(&conn).unwrap();
    assert!(fold(&conn, 1).unwrap().is_none());
    let encoder = Encoder::open();
    let two = unread(&conn, 2).unwrap();
    assert_eq!(
        two.iter().map(|n| n.number).collect::<Vec<_>>(),
        [6, 5],
        "the newest first"
    );
    let two = two.into_iter().map(|n| n.read(&encoder)).collect();
    assert_eq!(keep(&conn, two).unwrap(), 2);
    assert!(fold(&conn, 2).unwrap().unwrap().put(&conn).unwrap());
    assert_eq!(
        (count(&conn, "note_new"), unread_count(&conn).unwrap()),
        (4, 4)
    );
    assert_eq!(ids(&conn, "invoices")[0], 6);
    assert_eq!(ids(&conn, "teapot")[0], 2);
}

#[test]
fn the_encoder_finds_a_note_by_words_it_does_not_have() {
    let conn = ledger();
    let backups = six(&conn)[2];
    settle(&conn).unwrap();
    let place = |q: &str| ids(&conn, q).iter().position(|id| *id == backups);
    let asked = "how do I restore a lost file?";
    assert_eq!(place(asked), None);
    read_all(&conn);
    assert_eq!(place(asked), Some(0));
}

#[test]
fn a_deleted_note_leaves_no_trace_in_any_list() {
    // The same ledger with the note and without it ever having been there.
    let (conn, never) = (ledger(), ledger());
    let secret = 3;
    for (i, story) in STORIES.iter().enumerate() {
        for c in [&conn, &never] {
            write(c, Some("p"), &format!("topic.{i}"), story);
        }
    }
    never
        .execute("DELETE FROM insights WHERE id = ?1", [secret])
        .unwrap();
    for c in [&conn, &never] {
        settle(c).unwrap();
        read_all(c);
        fold(c, 1).unwrap().unwrap().put(c).unwrap();
    }
    assert_eq!(ids(&conn, "backups second disk")[0], secret);

    crate::origin::assign(&conn, secret, "2026-01-01T00:00:00Z", None, None).unwrap();
    crate::entries::delete(&conn, secret).unwrap();
    assert_eq!(count(&conn, "note_changed"), 0, "in the same transaction");
    let docs = |c: &Connection| -> Vec<Doc> {
        let (part, facts) = parts(c).unwrap().remove(0);
        let lists = lists_of(c, part).unwrap();
        let docs = lists::docs(&facts, lists.iter().map(|(t, l)| (*t, l.as_slice())));
        docs.into_iter().filter(|d| d.number != 0).collect()
    };
    assert_eq!(docs(&conn), docs(&never));
    let terms = |c: &Connection| -> Vec<u32> {
        let lists = lists_of(c, 1).unwrap();
        lists.into_iter().map(|l| l.0).collect()
    };
    assert_eq!(terms(&conn), terms(&never), "no list is left for its words");
    let facts = parts(&conn).unwrap().remove(0).1;
    assert_eq!(
        lists::numbers(&facts).collect::<Vec<_>>(),
        [1, 2, 0, 4, 5, 6]
    );
    for q in ["backups second disk", "the kettle's port"] {
        assert_eq!(ask(&conn, q), ask(&never, q), "{q}");
    }
    // The empty place goes at the next fold.
    write(&conn, None, "", "A new note.");
    settle(&conn).unwrap();
    read_all(&conn);
    fold(&conn, 1).unwrap().unwrap().put(&conn).unwrap();
    let facts = parts(&conn).unwrap().remove(0).1;
    assert_eq!(lists::numbers(&facts).count(), 6);
}

#[test]
fn what_a_deleted_note_was_found_by_is_overwritten_in_the_file() {
    let dir = std::env::temp_dir().join(format!("crag-index-erased-{}", std::process::id()));
    let word = crag_find::words::query("zyzzyva")[0];
    // Deleted while it waits; once it is read; from the part it was folded
    // into; and from the part that one was folded into.
    for moved in 0..4 {
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("engine.db");
        let conn = Connection::open(&file).unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        for i in 0..40 {
            write(
                &conn,
                None,
                "",
                &format!("Nothing in {i} is a secret at all."),
            );
        }
        let id = write(&conn, None, "", "The zyzzyva is in the attic.");
        settle(&conn).unwrap();
        if moved > 0 {
            read_all(&conn);
        }
        for _ in 1..moved {
            for _ in 0..8 {
                write(&conn, None, "", "Another that came after it.");
            }
            settle(&conn).unwrap();
            read_all(&conn);
            assert!(fold(&conn, 1).unwrap().unwrap().put(&conn).unwrap());
            assert_eq!(count(&conn, "note_part"), 1);
        }
        // A note alone holds a word's number one way round, a list the other.
        let held = || {
            let bytes = std::fs::read(&file).unwrap();
            let is = |w: &[u8]| w == word.to_le_bytes() || w == word.to_be_bytes();
            bytes.windows(4).filter(|w| is(w)).count()
        };
        assert_eq!(held(), 1, "moved {moved} times, and no copy left behind");
        crate::origin::assign(&conn, id, "2026-01-01T00:00:00Z", None, None).unwrap();
        crate::entries::delete(&conn, id).unwrap();
        assert_eq!(held(), 0, "moved {moved} times");
        let secure: i64 = conn
            .query_row("PRAGMA secure_delete", [], |r| r.get(0))
            .unwrap();
        assert_eq!(secure, 0, "the connection is left as it was");
    }
}

#[test]
fn a_part_whose_notes_are_all_gone_goes_too() {
    let conn = ledger();
    six(&conn);
    settle(&conn).unwrap();
    read_all(&conn);
    fold(&conn, 1).unwrap().unwrap().put(&conn).unwrap();
    conn.execute("DELETE FROM insights", []).unwrap();
    assert!(
        ids(&conn, "the kettle").is_empty(),
        "gone before it is settled"
    );
    settle(&conn).unwrap();
    assert_eq!(everything(&conn), []);
}

#[test]
fn a_note_that_changed_is_found_by_what_it_says_now() {
    let conn = ledger();
    let notes = six(&conn);
    settle(&conn).unwrap();
    read_all(&conn);
    fold(&conn, 1).unwrap().unwrap().put(&conn).unwrap();
    conn.execute(
        "UPDATE insights SET headline = 'Zebra crossing' WHERE id = ?1",
        [notes[3]],
    )
    .unwrap();
    let marked = ask(&conn, "zebra on Tuesday");
    assert_eq!(marked[0].id, notes[3]);
    settle(&conn).unwrap();
    assert_eq!(ask(&conn, "zebra on Tuesday"), marked);
    assert_eq!(
        unread_count(&conn).unwrap(),
        1,
        "the encoder reads it again"
    );
}

#[test]
fn a_note_that_was_only_replaced_is_not_read_again() {
    let conn = ledger();
    let notes = six(&conn);
    settle(&conn).unwrap();
    crate::source::supersede(&conn, notes[1], notes[0]).unwrap();
    assert_eq!(count(&conn, "note_changed"), 0);
    assert!(!ids(&conn, "the kettle's port").contains(&notes[0]));
    // Hidden, it leaves; shown again, it comes back.
    let hide = |status: &str| {
        conn.execute(
            "UPDATE insights SET status = ?1 WHERE id = ?2",
            params![status, notes[2]],
        )
        .unwrap();
        settle(&conn).unwrap();
        ids(&conn, "backups").contains(&notes[2])
    };
    assert_eq!([hide("archived"), hide("active")], [false, true]);
}

#[test]
fn a_note_that_changed_while_it_was_read_is_read_again() {
    let conn = ledger();
    six(&conn);
    settle(&conn).unwrap();
    let encoder = Encoder::open();
    let read: Vec<Read> = unread(&conn, 6)
        .unwrap()
        .into_iter()
        .map(|n| n.read(&encoder))
        .collect();
    conn.execute("UPDATE insights SET content = 'It moved.' WHERE id = 1", [])
        .unwrap();
    conn.execute("DELETE FROM insights WHERE id = 2", [])
        .unwrap();
    assert_eq!(keep(&conn, read).unwrap(), 4);
    settle(&conn).unwrap();
    assert_eq!(unread_count(&conn).unwrap(), 1);

    // Folding looks again too, before it puts anything in place.
    let made = fold(&conn, 1).unwrap().unwrap();
    conn.execute("DELETE FROM insights WHERE id = 3", [])
        .unwrap();
    settle(&conn).unwrap();
    let before = everything(&conn);
    assert!(!made.put(&conn).unwrap());
    assert_eq!(everything(&conn), before);
    let (a, b) = (
        fold(&conn, 1).unwrap().unwrap(),
        fold(&conn, 1).unwrap().unwrap(),
    );
    assert!(a.put(&conn).unwrap());
    assert!(!b.put(&conn).unwrap(), "folded once, not twice");
    assert_eq!(count(&conn, "note_part"), 1);
}

#[test]
fn an_older_note_of_a_subject_steps_aside_for_the_newest() {
    let conn = ledger();
    let old = write(
        &conn,
        Some("p"),
        "kettle.port",
        "The kettle listens on 5432.",
    );
    let new = write(&conn, Some("p"), "kettle.port", "It moved to 5433.");
    let elsewhere = write(&conn, Some("q"), "kettle.port", "Their kettle has 99.");
    let found = ask(&conn, "where does the kettle listen?");
    assert_eq!(
        found
            .iter()
            .map(|f| (f.id, f.stood_in_for))
            .collect::<Vec<_>>(),
        [(new, Some(old)), (elsewhere, None)]
    );
    let raw = Ask {
        prompt: "where does the kettle listen?",
        as_ranked: true,
        ..Default::default()
    };
    let raw = search(&conn, &raw, 10).unwrap();
    assert!(raw.iter().any(|f| f.id == old && f.stood_in_for.is_none()));
}

#[test]
fn only_as_many_as_asked_for_and_nothing_for_nothing() {
    let conn = ledger();
    assert!(ids(&conn, "the kettle").is_empty());
    six(&conn);
    let ask = Ask {
        prompt: "the kettle, the teapot and the port",
        ..Default::default()
    };
    assert_eq!(search(&conn, &ask, 2).unwrap().len(), 2);
    assert_eq!(search(&conn, &ask, 0).unwrap(), []);
    assert!(ids(&conn, "").is_empty());
    // A project the index has not met yet is told apart like any other.
    write(&conn, Some("new"), "", "The kettle of the new project.");
    let here = ["new".to_string()];
    let ask = Ask {
        prompt: "the kettle",
        here: &here,
        ..Default::default()
    };
    let before = search(&conn, &ask, 3).unwrap();
    assert_eq!(before[0].id, 7);
    settle(&conn).unwrap();
    assert_eq!(search(&conn, &ask, 3).unwrap(), before);
}

#[test]
fn an_instruction_file_is_not_a_note() {
    let conn = ledger();
    crate::source::find_or_create_repo(&conn, "p", "docs/kettle.md").unwrap();
    settle(&conn).unwrap();
    assert_eq!(count(&conn, "note_new"), 0);
    assert!(ids(&conn, "kettle").is_empty());
}

#[test]
fn a_ledger_from_before_the_index_has_all_its_notes_in_it() {
    let conn = ledger();
    six(&conn);
    for t in [
        "note_part",
        "note_list",
        "note_new",
        "note_changed",
        "note_project",
    ] {
        conn.execute(&format!("DROP TABLE {t}"), []).unwrap();
    }
    for t in ["note_added", "note_edited", "note_removed"] {
        conn.execute(&format!("DROP TRIGGER {t}"), []).unwrap();
    }
    conn.pragma_update(None, "user_version", 62).unwrap();
    crate::store::schema::ensure(&conn).unwrap();
    assert_eq!(
        (count(&conn, "note_new"), count(&conn, "note_changed")),
        (6, 0)
    );
    assert_eq!(ids(&conn, "teapot"), [2]);
}

#[test]
fn the_encoder_in_the_program_is_the_one_in_the_repository() {
    let text = "The kettle in the lab listens on port 5433, not 5432.";
    let ours = crate::index::encoder().pieces(text, 64);
    assert_eq!(ours, Encoder::open().pieces(text, 64));
    assert!(!ours.is_empty());
}
