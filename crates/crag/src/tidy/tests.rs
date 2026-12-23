use super::*;
use crate::calls::bed::own_key;
use crag_core::observe::{self, Observation, Seen, OPERATOR};
use std::time::SystemTime;

fn place(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("crag-tidy-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn ledger(tag: &str) -> (PathBuf, Connection) {
    let db = place(tag).join("engine.db");
    let conn = open::open(&db, open::Who::Bridge).unwrap().conn;
    (db, conn)
}

fn note(conn: &Connection, story: &str) -> i64 {
    let note = record::NewNote {
        story,
        project: Some("p"),
        note_type: "decision",
        ..Default::default()
    };
    crag_core::save_note(conn, &note).unwrap()
}

/// Say that a run ended `ago`.
fn rested(db: &Path, ago: Duration) {
    let file = std::fs::File::options()
        .create(true)
        .append(true)
        .open(lock_path(db))
        .unwrap();
    file.set_modified(SystemTime::now() - ago).unwrap();
}

fn message(harness: &str, session: &str, text: &str) -> Observation {
    Observation {
        folder: "/w".into(),
        project: None,
        harness: Some(harness.into()),
        session_id: Some(session.into()),
        seen: Seen::Message,
        tool: None,
        subject: None,
        text: text.into(),
        said_by: None,
    }
}

#[test]
fn one_tidies_at_a_time_and_the_next_begins_where_it_ended() {
    let (db, _) = ledger("turn");
    let turn = Turn::take(&db).unwrap().expect("nobody has it");
    assert!(Turn::take(&db).unwrap().is_none());
    assert!(last_failure(&db).0, "status says that one runs");
    start(&db).unwrap();
    drop(turn);
    let_go(&db);
    let mut turn = Turn::take(&db).unwrap().expect("it was let go of");
    turn.note("2 of 7 jobs failed");
    drop(turn);
    let_go(&db);
    assert_eq!(last_failure(&db), (false, "2 of 7 jobs failed".to_string()));
    let_go(&db);
    Turn::take(&db).unwrap().unwrap().note("");
    let_go(&db);
    assert_eq!(last_failure(&db), (false, String::new()));
}

/// Wait until nobody has the turn. On Unix a process another test is just
/// starting holds a copy of every open file, the lock with it, until it becomes
/// the program it was started for.
fn let_go(db: &Path) {
    for _ in 0..400 {
        if Turn::take(db).unwrap().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("somebody still has the turn");
}

#[test]
fn a_service_is_ended_from_the_ledger_it_serves_and_from_no_other() {
    let (db, _) = ledger("service");
    let home = db.parent().unwrap().join("home");
    let own = home.join(".crag");
    assert_eq!(crate::ledger_of(&home), own.join("engine.db"));
    std::fs::create_dir_all(&own).unwrap();
    let said = format!("db = {:?}\n", crag_core::paths::slash(&db));
    std::fs::write(own.join("config.toml"), said).unwrap();
    assert!(crate::standing::same_dir(&crate::ledger_of(&home), &db));
}

#[test]
fn it_is_due_when_something_gathered_and_the_last_run_is_a_while_ago_or_an_hour_passed() {
    let (db, conn) = ledger("due");
    assert_eq!(since_last(&db), None);
    assert!(due(&conn).unwrap(), "none ever ran");
    rested(&db, Duration::from_secs(120));
    assert!(!due(&conn).unwrap(), "nothing has gathered");
    note(&conn, "the kettle is blue");
    assert!(due(&conn).unwrap(), "a note waits to be read");
    rested(&db, Duration::from_secs(5));
    assert!(!due(&conn).unwrap(), "one has just run");
    let encoder = notes::Encoder::open();
    while index::read_some(&conn, &encoder, 8, 1).unwrap() > 0 {}
    rested(&db, Duration::from_secs(120));
    let is_read = !cfg!(feature = "vectors");
    assert_eq!(due(&conn).unwrap(), !is_read, "what it means waits too");
    while meant::read_some(&conn, 8, 1).unwrap() > 0 {}
    assert!(!due(&conn).unwrap());
    for n in 0..=seen::WAITING {
        observe::record(&conn, &message("codex", "s", &format!("line {n}"))).unwrap();
    }
    assert!(due(&conn).unwrap(), "what was seen waits to be packed");
    rested(&db, Duration::from_secs(5));
    assert!(!due(&conn).unwrap());
    rested(&db, HOUR);
    assert!(due(&conn).unwrap(), "reports may be due");
    // A clock that was set back.
    let ahead = std::fs::File::options()
        .append(true)
        .open(lock_path(&db))
        .unwrap();
    ahead.set_modified(SystemTime::now() + HOUR).unwrap();
    assert!(due(&conn).unwrap());
    beat(&db);
    assert!(!due(&conn).unwrap(), "a run at work says so");
}

#[test]
fn a_report_has_its_turn_once_an_hour_and_when_the_clock_was_set_back() {
    let (_, conn) = ledger("hourly");
    assert!(is_time_for(&conn, "reports", HOUR).unwrap());
    assert!(!is_time_for(&conn, "reports", HOUR).unwrap());
    let set = |at: String| {
        conn.execute("UPDATE jobs_done SET done_at = ?1", [at])
            .unwrap();
    };
    set(stamp::utc_iso_seconds_ago(3601));
    assert!(is_time_for(&conn, "reports", HOUR).unwrap());
    set(stamp::iso(stamp::now() + HOUR));
    assert!(is_time_for(&conn, "reports", HOUR).unwrap());
    assert!(!is_time_for(&conn, "reports", HOUR).unwrap());
}

#[test]
fn a_run_reads_the_notes_and_one_failing_job_does_not_hold_up_the_others() {
    let (db, conn) = ledger("run");
    let home = db.parent().unwrap().join("home");
    for n in 0..3 {
        note(&conn, &format!("the kettle is number {n}"));
    }
    let turn = Turn::take(&db).unwrap();
    rested(&db, HOUR);
    run(&conn, &db, &own_key(&db), &home, Deadline::never());
    assert_eq!(notes::unread_count(&conn).unwrap(), 0);
    // The last job came to its turn, whatever became of those before it.
    assert!(finished(&conn, "reports").unwrap());
    assert!(!crag_core::origin::awaits_sessions(&conn).unwrap());
    let signed = "SELECT COUNT(*) FROM note_origin WHERE entry IS NOT NULL";
    let signed: i64 = conn.query_row(signed, [], |r| r.get(0)).unwrap();
    assert_eq!(signed, 3, "notes from before the record are signed");
    assert!(since_last(&db).unwrap() < REST);
    note(&conn, "late");
    run(
        &conn,
        &db,
        &own_key(&db),
        &home,
        Deadline::within(Duration::ZERO),
    );
    assert_eq!(notes::unread_count(&conn).unwrap(), 0, "not indexed yet");
    assert!(notes::waits(&conn).unwrap(), "no time, nothing done");
    a_little(&conn, &db);
    assert!(notes::waits(&conn).unwrap(), "another is at work");
    drop(turn);
    a_little(&conn, &db);
    assert!(!notes::waits(&conn).unwrap());
    assert_eq!(notes::unread_count(&conn).unwrap(), 0);
}

#[test]
fn messages_get_the_author_their_records_say_once_per_ledger() {
    let (db, conn) = ledger("authors");
    let home = db.parent().unwrap().join("home");
    let dir = home.join(".claude").join("projects").join("w");
    std::fs::create_dir_all(&dir).unwrap();
    let line = |text: &str| {
        serde_json::json!({
            "type": "user", "promptId": "p", "sessionId": "s", "origin": { "kind": "human" },
            "timestamp": "2026-12-20T10:00:00Z", "message": { "content": text },
        })
        .to_string()
    };
    let transcript = dir.join("s.jsonl");
    std::fs::write(&transcript, line("keep going")).unwrap();
    observe::record(&conn, &message("claude-code", "s", "keep going")).unwrap();
    let by = || -> Vec<Option<String>> {
        let mut q = conn
            .prepare("SELECT said_by FROM observations ORDER BY id")
            .unwrap();
        let rows = q.query_map([], |r| r.get(0)).unwrap();
        rows.collect::<rusqlite::Result<_>>().unwrap()
    };
    let encoder = notes::Encoder::open();
    let work = Work {
        conn: &conn,
        db: &db,
        install: &own_key(&db),
        home: &home,
        encoder: &encoder,
        until: Deadline::never(),
    };
    let mut pieces = 0;
    while authors(&work).unwrap() {
        pieces += 1;
    }
    assert_eq!(pieces, crate::harness::Harness::ALL.len(), "one a harness");
    assert_eq!(by(), [Some(OPERATOR.to_string())]);
    // Every turn's end has seen to its own since.
    observe::record(&conn, &message("claude-code", "s", "and then")).unwrap();
    std::fs::write(&transcript, line("and then")).unwrap();
    assert!(!authors(&work).unwrap());
    assert_eq!(by()[1], None);
}

#[test]
fn an_old_note_gets_the_session_whose_transcript_shows_it_saved() {
    let (db, conn) = ledger("sessions");
    let home = db.parent().unwrap().join("home");
    let dir = home.join(".claude").join("projects").join("w");
    std::fs::create_dir_all(&dir).unwrap();
    let id = note(&conn, "the kettle is blue");
    // It is from before the record, and nobody has looked for its session yet.
    conn.execute("DELETE FROM jobs_done", []).unwrap();
    assert!(crag_core::origin::awaits_sessions(&conn).unwrap());
    let at = stamp::utcnow_iso();
    let lines = [
        serde_json::json!({
            "type": "assistant", "sessionId": "S1", "timestamp": at,
            "message": { "content": [{ "type": "tool_use", "id": "t", "name": "mcp__crag__save" }] },
        }),
        serde_json::json!({
            "type": "user", "sessionId": "S1", "timestamp": at,
            "message": { "content": [{
                "type": "tool_result", "tool_use_id": "t", "content": format!("Saved #{id} in p."),
            }] },
        }),
    ];
    std::fs::write(dir.join("s.jsonl"), lines.map(|l| l.to_string()).join("\n")).unwrap();
    let encoder = notes::Encoder::open();
    let work = Work {
        conn: &conn,
        db: &db,
        install: &own_key(&db),
        home: &home,
        encoder: &encoder,
        until: Deadline::never(),
    };
    assert!(!sessions(&work).unwrap(), "all in one piece");
    let session = "SELECT session_id FROM note_origin WHERE note_id = ?1";
    let session: Option<String> = conn.query_row(session, [id], |r| r.get(0)).unwrap();
    assert_eq!(session.as_deref(), Some("S1"));
    assert!(!crag_core::origin::awaits_sessions(&conn).unwrap());
}
