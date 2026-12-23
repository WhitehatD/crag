use super::*;
use crate::calls::bed::{in_session, Bed};
use serde_json::json;
use std::path::Path;

#[test]
fn a_note_crosses_only_between_different_agents() {
    assert!(crossed("codex-mcp-client", "claude-code"));
    assert!(crossed("claude-code", "codex"));
    assert!(!crossed("codex-mcp-client", "codex"));
    assert!(!crossed("claude-code", "claude-code"));
    assert!(!crossed("", "codex"));
}

#[test]
fn a_turns_end_gives_its_prompt_the_author_codex_wrote_after_the_hook() {
    let bed = Bed::new("authors");
    // Codex runs its prompt hook before it writes the turn: the prompt
    // is recorded with no author.
    let seen = json!({
        "folder": "D:/w", "seen": "message", "text": "reset its password",
        "harness": "codex", "session_id": "s1"
    });
    observe(&bed.conn, &serde_json::from_value(seen).unwrap()).unwrap();
    // By the turn's end the rollout holds it.
    let rollout = bed.dir.join("rollout.jsonl");
    let lines = [
        json!({"type":"session_meta","payload":{"id":"s1"}}),
        json!({"type":"response_item","timestamp":"2026-12-20T10:00:00Z","payload":{
            "type":"message","role":"user",
            "content":[{"type":"input_text","text":"# AGENTS.md"},{"type":"input_text","text":"reset its password"}],
            "internal_chat_message_metadata_passthrough":{"turn_id":"t1",
                "content_item_metadata":[{"provenance":{"type":"agents_md"}},{"provenance":{"type":"user"}}]}}}),
    ];
    std::fs::write(&rollout, lines.map(|l| l.to_string()).join("\n")).unwrap();
    let codex = Authors {
        harness: "codex".into(),
        session_id: "s1".into(),
        transcript_path: crag_core::paths::slash(&rollout),
    };
    let dialect = crate::harness::Harness::parse("codex").unwrap().dialect();
    let crate::harness::Author::Recorded(record) = dialect.author else {
        panic!("Codex records who wrote");
    };
    codex.keep(&bed.conn, &codex.read(&record)).unwrap();
    let sql = "SELECT said_by FROM observations WHERE seen = 'message'";
    let said_by: Option<String> = bed.conn.query_row(sql, [], |r| r.get(0)).unwrap();
    assert_eq!(said_by.as_deref(), Some(crag_core::observe::OPERATOR));
}

#[test]
fn what_is_observed_is_added_to_the_record() {
    let bed = Bed::new("observe");
    let seen = json!({
        "folder": "D:/w/notes", "seen": "message", "text": "the deadline is 7 Dec",
        "harness": "claude-code", "session_id": "s"
    });
    let id = observe(&bed.conn, &serde_json::from_value(seen).unwrap()).unwrap();
    assert!(id.is_some());
    let got = crag_core::observe::recent(&bed.conn, "D:/w/notes", 5).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].text, "the deadline is 7 Dec");
}

#[test]
fn touch_records_the_call_and_the_working_set() {
    let bed = Bed::new("touch");
    let left = json!({
        "session_id": "s",
        "call": { "project": "crag", "tool": "Edit", "subject": "src/a.rs" },
        "touched": [
            { "project": "crag", "path": "src/a.rs", "tool": "Edit" },
            { "project": null, "path": "", "tool": "Edit" }
        ]
    });
    touch(&bed.conn, &serde_json::from_value(left).unwrap()).unwrap();
    let calls = crag_core::read::tool_log::calls_of(&bed.conn, "crag", "s").unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].tool, "Edit");
    let rows: Vec<(Option<String>, String)> = bed
        .conn
        .prepare("SELECT project, path FROM working_set WHERE session_id = 's' ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        rows,
        vec![(Some("crag".to_string()), "src/a.rs".to_string())],
        "a touched path with no project is not stored"
    );
}

#[test]
fn a_file_another_session_edited_before_saving_delivers_that_note() {
    let bed = Bed::new("after");
    let saved = bed.save(json!({
        "story": "The replay harness is run against a copy of the ledger.",
        "headline": "replay runs on a copy", "subject": "crag.replay-harness"
    }));
    let id = saved["source_id"].as_i64().unwrap();
    bed.conn
        .execute(
            "INSERT INTO working_set (session_id, project, path, tool, touched_at)
             VALUES ('w', 'crag', 'bench/replay.py', 'Edit', ?1)",
            [stamp::utc_iso_seconds_ago(60)],
        )
        .unwrap();
    assert_eq!(edited(&bed.conn, &bed.install, "w", id).unwrap(), 1);
    let after = |session: &str, path: &str| {
        let touched = json!([{ "project": "crag", "path": path, "tool": "Read" }]);
        let touched: Vec<Touched> = serde_json::from_value(touched).unwrap();
        after(&bed.conn, session, Some(Path::new("/w/crag")), &touched).unwrap()
    };
    assert_eq!(after("s", "bench/replay.py").unwrap()["id"], id);
    assert!(after("s", "src/other.rs").is_none());
    // The session that saved it already knows it, and so does one it was
    // shown to.
    assert!(after("w", "bench/replay.py").is_none());
    let block = Delivered {
        session_id: "s".into(),
        notes: vec![id],
        ..Default::default()
    };
    delivered(&bed.conn, &in_session("s"), &block).unwrap();
    assert!(after("s", "bench/replay.py").is_none());

    // A note that lists the file is about it, though its session only read it, and
    // comes before one that was saved after an edit.
    let other = bed.older_note("The replay is seeded.");
    let edits = "INSERT INTO note_edits (note_id, session_id, project, path)
                 VALUES (?1, 'x', 'crag', 'bench/replay.py')";
    bed.conn.execute(edits, [other]).unwrap();
    let listed = bed.older_note("Prompts come from the copy.");
    bed.conn
        .execute(
            "INSERT INTO note_files (note_id, path, repo, rel)
             VALUES (?1, 'bench/replay.py', '/w/crag', 'bench/replay.py')",
            [listed],
        )
        .unwrap();
    assert_eq!(after("t", "bench/replay.py").unwrap()["id"], listed);
    // One that lists another file is not about this one, whatever its session edited.
    bed.conn
        .execute("UPDATE note_files SET rel = 'docs/other.md'", [])
        .unwrap();
    bed.conn.execute(edits, [listed]).unwrap();
    assert_eq!(after("t", "bench/replay.py").unwrap()["id"], other);
    assert_eq!(after("t", "docs/other.md").unwrap()["id"], listed);
}
