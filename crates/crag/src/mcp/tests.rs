use super::*;

fn bridge(tag: &str) -> Bridge {
    let dir = std::env::temp_dir().join(format!("crag-mcp-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    at(&dir.join("engine.db"))
}

fn at(db: &Path) -> Bridge {
    Bridge::new(db, Arc::new(crate::calls::bed::own_key(db)), None)
}

fn call(tool: &str, args: Value) -> Value {
    json!({
        "jsonrpc": "2.0", "id": 7, "method": "tools/call",
        "params": { "name": tool, "arguments": args }
    })
}

/// One call answered, and what comes after its reply done: what it said, and
/// whether it was an error.
fn asked(b: &mut Bridge, tool: &str, args: Value) -> (String, bool) {
    let resp = b.handle(&call(tool, args)).unwrap();
    b.afterwards();
    let said = resp["result"]["content"][0]["text"].as_str().unwrap();
    (said.to_string(), resp["result"]["isError"] == true)
}

#[test]
fn a_notification_gets_no_reply() {
    // No "id" field at all means the caller does not want one — replying
    // would itself be a protocol violation.
    let req = json!({ "jsonrpc": "2.0", "method": "tools/list" });
    assert!(bridge("notification").handle(&req).is_none());
}

#[test]
fn a_method_not_served_is_method_not_found_and_ping_is_empty() {
    // Codex asks `server/discover` before `initialize` and falls back
    // only on -32601; an empty success failed its handshake.
    let mut b = bridge("methods");
    let req = json!({ "jsonrpc": "2.0", "id": 0, "method": "server/discover" });
    let resp = b.handle(&req).unwrap();
    assert_eq!(resp["error"]["code"], -32601);
    assert!(resp.get("result").is_none());
    let req = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    assert_eq!(b.handle(&req).unwrap()["result"], json!({}));
}

#[test]
fn a_session_that_asks_nothing_costs_the_ledger_nothing() {
    let mut b = bridge("nothing");
    let req = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" });
    let resp = b.handle(&req).unwrap();
    assert_eq!(resp["result"]["protocolVersion"], "2024-11-05");
    let req = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
    let resp = b.handle(&req).unwrap();
    let tools = resp["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, AGENT_TOOLS);
    b.afterwards();
    b.cores.catch_up(Duration::ZERO);
    b.cores.finish(Duration::from_secs(5));
    assert!(!b.db.exists());
}

#[test]
fn a_note_is_saved_read_by_the_encoder_after_the_reply_and_found() {
    let mut b = bridge("save");
    let init = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "clientInfo": { "name": "Codex", "version": "1" } }
    });
    b.handle(&init).unwrap();
    let note = json!({
        "story": "The siskin export writes to amber-lake before 04:15.",
        "headline": "siskin writes to amber-lake", "subject": "siskin.export",
        "project": "fixtures",
    });
    let resp = b.handle(&call("save", note)).unwrap();
    assert_eq!(resp["result"]["isError"], false, "{resp}");
    let unread = |b: &Bridge| {
        let conn = &b.ledger.as_ref().unwrap().conn;
        index::notes::unread_count(conn).unwrap()
    };
    assert_eq!(unread(&b), 1, "the reply does not wait for the encoder");
    b.afterwards();
    assert_eq!(unread(&b), 0);

    let (said, wrong) = asked(
        &mut b,
        "recall",
        json!({ "query": "where does siskin write", "project": "fixtures" }),
    );
    assert!(!wrong && said.contains("amber-lake"), "{said}");
    let conn = &b.ledger.as_ref().unwrap().conn;
    let one = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(one("SELECT COUNT(*) FROM notes_shown_in"), 1);
    assert_eq!(
        one("SELECT n FROM usage_counts WHERE key = 'recall\tagent'"),
        1
    );
    let by = "SELECT harness FROM note_origin WHERE note_id = 1";
    let by: Option<String> = conn.query_row(by, [], |r| r.get(0)).unwrap();
    assert_eq!(by.as_deref(), Some("codex"));
}

#[test]
fn what_is_refused_is_said_in_plain_words() {
    let mut b = bridge("refused");
    let (said, wrong) = asked(&mut b, "promote_insight", json!({}));
    assert!(wrong && said.contains("unknown tool"), "{said}");
    let (said, wrong) = asked(&mut b, "save", json!({ "story": "x", "checks": [{}] }));
    assert!(wrong && said.contains("not checks"), "{said}");
    assert!(!b.db.exists(), "neither needed the ledger");
    let (said, wrong) = asked(&mut b, "save", json!({ "story": "x", "subject": "a.b" }));
    assert!(wrong && said.contains("headline"), "{said}");
    let (said, wrong) = asked(&mut b, "recall", json!({ "source_id": 99 }));
    assert!(wrong && said.contains("99"), "{said}");
}

#[test]
fn a_ledger_that_cannot_be_opened_is_a_tool_error_that_names_it() {
    let mut b = bridge("no-ledger");
    let dir = b.db.parent().unwrap().to_path_buf();
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::write(&dir, "a file where the folder should be").unwrap();
    let (said, wrong) = asked(&mut b, "recall", json!({ "query": "x" }));
    assert!(wrong && said.contains("engine.db"), "{said}");
    // It is there the next time it is asked.
    std::fs::remove_file(&dir).unwrap();
    let (said, wrong) = asked(&mut b, "recall", json!({ "query": "x" }));
    assert!(!wrong, "{said}");
}

/// Initialize as a client naming itself `client` (or not naming itself), then
/// return the harness the next call is made in the name of.
fn declared_after_initialize(client: Option<&str>) -> Option<String> {
    let mut b = bridge("declared");
    let mut init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} });
    if let Some(name) = client {
        init["params"]["clientInfo"] = json!({ "name": name, "version": "9.9.9" });
    }
    b.handle(&init).unwrap();
    // The name is connection state: given once, held for every call.
    let list = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
    b.handle(&list).unwrap();
    b.caller().harness
}

#[test]
fn the_client_named_at_initialize_is_who_every_call_is_made_by() {
    // A name in crag's harness table arrives as that harness's own name.
    let named = |name: &str| declared_after_initialize(Some(name));
    assert_eq!(named("claude-code").as_deref(), Some("claude-code"));
    assert_eq!(named("Claude-Code").as_deref(), Some("claude-code"));
    // Any other name is reported as given, trimmed and bounded — never
    // mapped onto a harness it might be.
    assert_eq!(named("  some-editor  ").as_deref(), Some("some-editor"));
    let long = named(&"x".repeat(200)).map(|h| h.len());
    assert_eq!(long, Some(crate::calls::PROVENANCE_MAX_CHARS));
    // A client that never named itself declares nothing.
    assert_eq!(declared_after_initialize(None), None);
}

#[test]
fn a_reply_is_plain_text() {
    let hits = json!({ "ok": true, "query": "port", "project": "crag", "hits": [] });
    assert_eq!(
        render("recall", &json!({ "query": "port" }), &hits, true),
        "Nothing matches \"port\" in crag."
    );
    let refused = json!({ "ok": false, "error": "a new note needs a story" });
    assert_eq!(
        render("save", &json!({}), &refused, false),
        "a new note needs a story."
    );
}

#[test]
fn an_argument_the_schema_does_not_name_is_refused() {
    let given = json!({ "story": "x\nrefs: none", "checks": [{}], "source_id": 3 });
    let refused = unknown_arguments("save", &given).unwrap();
    assert!(refused.contains("not checks, source_id"), "{refused}");
    let empty = json!({ "story": "x", "tags": null });
    assert_eq!(unknown_arguments("save", &empty), None);
    assert!(unknown_arguments("recall", &json!({ "check_id": 9 })).is_some());
}

/// Until the hook that knows its session has spoken, a note is not sent.
#[test]
fn a_note_saved_to_a_shared_core_reaches_the_others_without_holding_up_the_reply() {
    use crag_core::cores;
    use crag_core::store::stamp;
    let mut mine = bridge("shared-mine");
    let mut theirs = bridge("shared-theirs");
    let conn = |b: &Bridge| open::open(&b.db, Who::Bridge).unwrap().conn;
    let url = crate::serve::for_test(&mine.db.with_file_name("cores.db"));
    let folder = mine.db.with_file_name("shop");
    std::fs::create_dir_all(&folder).unwrap();
    crate::calls::bed::git(&folder, &["init", "-q"]);
    let (core, id) = cores::make(&conn(&mine), &mine.install, "alex/shop").unwrap();
    cores::use_in(&folder, "alex/shop", &id, None).unwrap();
    let grant = crate::sync::Grant::Admin(crate::serve::ADMIN.into());
    crate::sync::share(&conn(&mine), &mine.install, core, &url, &grant).unwrap();
    let invite = crate::sync::invite(&conn(&mine), &mine.install, core, "them").unwrap();
    crate::sync::join(&conn(&theirs), &theirs.install, &invite.line).unwrap();

    mine.in_json = true;
    mine.harness = Some("codex".into());
    let note = json!({
        "story": "The kiln keeps its set point.", "headline": "kiln", "subject": "kiln.a",
        "folder": folder.to_string_lossy(),
    });
    let resp = mine.handle(&call("save", note)).unwrap();
    let said = resp["result"]["content"][0]["text"].as_str().unwrap();
    let said: Value = serde_json::from_str(said).unwrap();
    assert_eq!(said["core"], "alex/shop", "{said}");
    let id = said["source_id"].as_i64().unwrap();
    let began = std::time::Instant::now();
    mine.afterwards();
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "nobody waits for the burst"
    );
    let signed = |id| crag_core::record::about(&conn(&mine), id).unwrap().signed;
    assert!(signed(id).is_none(), "its hook comes a moment later");
    moments::edited(&conn(&mine), &mine.install, "s1", id).unwrap();
    assert!(signed(id).is_some());
    // The session ends at once: the note goes out all the same.
    let Bridge { cores, .. } = mine;
    cores.finish(Duration::from_secs(10));

    // Theirs was synced a moment ago; a search finds it behind once that is long
    // past, and not twice.
    let notes = |b: &Bridge| -> i64 {
        conn(b)
            .query_row("SELECT COUNT(*) FROM insights", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(notes(&theirs), 0);
    assert!(!theirs.cores.is_behind(&conn(&theirs)));
    conn(&theirs)
        .execute(
            "UPDATE core_remotes SET synced_at = ?1",
            [stamp::utc_iso_seconds_ago(3600)],
        )
        .unwrap();
    assert!(theirs.cores.is_behind(&conn(&theirs)));
    asked(&mut theirs, "recall", json!({ "query": "kiln" }));
    assert!(!theirs.cores.is_behind(&conn(&theirs)), "it was asked for");
    let Bridge { cores, db, .. } = theirs;
    cores.finish(Duration::from_secs(10));
    assert_eq!(notes(&at(&db)), 1);
}

/// A session of an agent whose hook never comes.
#[test]
fn a_note_no_hook_speaks_for_is_signed_once_it_waited_long_enough() {
    let mut b = bridge("held");
    b.harness = Some("codex".into());
    let note = |of: &str| json!({ "story": format!("of {of}"), "headline": "h", "subject": of });
    asked(&mut b, "save", note("a"));
    let conn = open::open(&b.db, Who::Bridge).unwrap().conn;
    let signed = |id| {
        crag_core::record::about(&conn, id)
            .unwrap()
            .signed
            .is_some()
    };
    asked(&mut b, "recall", json!({ "query": "a" }));
    assert!(!signed(1) && b.may_wait);
    let ago = crag_core::store::stamp::utc_iso_seconds_ago(11);
    conn.execute("UPDATE insights SET created_at = ?1", [ago])
        .unwrap();
    asked(&mut b, "recall", json!({ "query": "a" }));
    assert!(signed(1) && !b.may_wait);
}

#[test]
fn a_script_is_answered_in_json_and_may_say_what_was_seen() {
    let mut b = bridge("json");
    let (said, wrong) = asked(&mut b, OBSERVE, json!({}));
    assert!(wrong && said.contains("unknown tool"), "an agent may not");
    b.in_json = true;
    let mut ask = |tool: &str, args: Value| -> Value {
        serde_json::from_str(&asked(&mut b, tool, args).0).unwrap()
    };
    let note = json!({
        "story": "The kettle listens on 5433.", "headline": "kettle port", "subject": "lab.kettle",
    });
    let id = ask("save", note)["source_id"].as_i64().unwrap();
    let seen = json!({
        "folder": "/w", "project": "p", "session_id": "s", "seen": "message",
        "text": "is the kettle on the lab bench?",
    });
    assert_eq!(ask(OBSERVE, seen), json!({ "ok": true }));
    let found = ask(
        "recall",
        json!({ "query": "lab kettle", "said": 3, "reports_shown": true }),
    );
    assert_eq!(found["hits"][0]["id"], id, "{found}");
    assert_eq!(found["said"][0]["project"], "p", "{found}");
    let refused = ask("save", json!({ "story": "x" }));
    assert_eq!(refused["ok"], false);
}
