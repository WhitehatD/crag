//! Where crag leaves a moment alone ([`crag_core::keep`]).

use super::*;
use serde_json::json;

/// A ledger in a folder of the test's own, which is crag's folder too.
fn a_ledger(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("crag-hook-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("engine.db");
    drop(open::open(&db, Who::Bridge).unwrap());
    db
}

/// One hook run with the rules of the folder the ledger is in: what it prints.
fn hook_run(event: Event, harness: &str, db: &Path, raw: &str) -> String {
    let crag_home = db.parent().unwrap();
    let captures = crag_home.join("captures");
    let given = Given {
        db,
        install: &crate::calls::bed::own_key,
        roots: None,
        captures: Some(&captures),
        crag_home,
    };
    let said = std::cell::RefCell::new(String::new());
    Run::new(event, Some(harness)).whole(raw, given, &|out| {
        said.replace(out.to_string());
    });
    said.into_inner()
}

/// `v` with `value` at a field, dotted for one level.
fn put(v: &mut serde_json::Value, field: &str, value: serde_json::Value) {
    match field.split_once('.') {
        Some((outer, inner)) => v[outer][inner] = value,
        None => v[field] = value,
    }
}

/// What `h` sends at a moment, built from its own declaration, so that an agent
/// that is added is tested without a new test.
fn payload_of(h: Harness, event: Event, session: &str, folder: &str, file: &str) -> String {
    let d = h.dialect();
    let mut v = json!({});
    put(&mut v, d.session_id_at[0], session.into());
    // Where it is given as a list, as an editor does, the folder is not the first.
    let cwd = match d.cwd_at.contains(&"workspace_roots") {
        true => ("workspace_roots", json!(["/nowhere/else", folder])),
        false => (d.cwd_at[0], folder.into()),
    };
    put(&mut v, cwd.0, cwd.1);
    match event {
        Event::Prompt => put(&mut v, d.prompt_at[0], "what is the zanzibarquokka".into()),
        Event::Reply => put(&mut v, d.reply_at[0], "It is a zanzibarquokka.".into()),
        Event::PostTool | Event::PreTool => {
            put(&mut v, d.tool_at[0], "Read".into());
            put(&mut v, d.touched_at[0], file.into());
            if let (Some(at), Event::PostTool) = (d.response_at.first(), event) {
                put(&mut v, at, json!({ "content": "zanzibarquokka" }));
            }
        }
    }
    v.to_string()
}

/// Everything in a folder, and what is in it.
fn all_files(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(all_files(&path));
        } else {
            out.insert(path.clone(), std::fs::read(&path).unwrap_or_default());
        }
    }
    out
}

/// For every agent and every moment it has: no ledger that is
/// touched, no capture, nothing written but marks, and one line in a session.
#[test]
fn no_agent_leaves_a_trace_at_any_moment_where_crag_leaves_it_alone() {
    use keep::{change, Folder};
    type Rule = fn(&mut keep::Kept, &str, &Path);
    let rules: [(&str, Rule); 5] = [
        ("a folder on the list", |kept, _, dir| {
            kept.add_folder(Folder::at(&dir.join("acme")).unwrap());
        }),
        ("a folder above it", |kept, _, dir| {
            kept.add_folder(Folder::at(dir).unwrap());
        }),
        ("a pause", |kept, _, _| {
            kept.begin_pause(crag_core::store::stamp::now_micros(), None)
        }),
        ("a session that was forgotten", |kept, session, _| {
            kept.forget_sessions(&[session.into()])
        }),
        ("an agent crag was removed from", |kept, _, _| {
            kept.remove_agents(Harness::ALL.map(Harness::name))
        }),
    ];
    let mut runs = 0;
    for (n, (what, rule)) in rules.into_iter().enumerate() {
        let db = a_ledger(&format!("left-alone-{n}"));
        let home = db.parent().unwrap().to_path_buf();
        let folder = home.join("acme/src");
        std::fs::create_dir_all(&folder).unwrap();
        let folder = crag_core::paths::slash(&folder);
        let file = format!("{folder}/a.rs");
        for h in Harness::ALL {
            let session = format!("session-of-{}", h.name());
            change(&home, |kept| rule(kept, &session, &home)).unwrap();
            let before = all_files(&home);
            let mut said = Vec::new();
            for event in Event::ALL.into_iter().filter(|e| e.key_for(h).is_some()) {
                for _ in 0..2 {
                    let raw = payload_of(h, event, &session, &folder, &file);
                    let out = hook_run(event, h.name(), &db, &raw);
                    runs += 1;
                    if event == Event::Reply {
                        assert_eq!(out, "{}", "{what}, {}", h.name());
                    } else if !out.is_empty() {
                        said.push(out);
                    }
                }
            }
            let name = h.name();
            let mut after = all_files(&home);
            after.retain(|path, bytes| {
                let is_mark = path.starts_with(home.join("quiet"));
                let is_hash = |b: &[u8]| b.trim_ascii_end().iter().all(u8::is_ascii_hexdigit);
                assert!(!is_mark || is_hash(bytes), "{}", path.display());
                !is_mark
            });
            let old: Vec<_> = before
                .iter()
                .filter(|(path, _)| !path.starts_with(home.join("quiet")))
                .collect();
            assert!(after.iter().eq(old), "{what}: {name} wrote something");
            let is_gone = what == "an agent crag was removed from";
            assert!(!is_gone || !home.join("quiet").exists());
            let d = h.dialect();
            let hears = d.prompt_context || d.tool_context;
            let told = usize::from(hears && what != "an agent crag was removed from");
            assert_eq!(said.len(), told, "{what}, {name}: {said:?}");
            for line in &said {
                assert!(
                    line.contains("Do not call crag's save and recall"),
                    "{line}"
                );
                assert!(!line.contains("zanzibarquokka"), "{line}");
            }
        }
    }
    assert!(runs >= 5 * 2 * 2 * Harness::ALL.len(), "{runs}");
}

/// The same for what goes into such a folder from outside, and the control: the
/// next thing that is typed is recorded again.
#[test]
fn a_session_elsewhere_that_goes_into_a_folder_is_quiet_until_something_is_typed() {
    let db = a_ledger("left-alone-turn");
    let home = db.parent().unwrap().to_path_buf();
    for folder in ["acme", "work"] {
        std::fs::create_dir_all(home.join(folder)).unwrap();
    }
    let base = crag_core::paths::slash(home.canonicalize().unwrap());
    let base = crag_core::identity::strip_verbatim(&base).to_string();
    std::fs::write(home.join("acme/key.txt"), "x").unwrap();
    std::fs::create_dir_all(home.join("acme/.crag")).unwrap();
    std::fs::write(home.join("acme").join(keep::MARKER), "").unwrap();
    let work = format!("{base}/work");
    let seen = || -> i64 {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.query_row("SELECT COUNT(*) FROM observations", [], |r| r.get(0))
            .unwrap()
    };
    let prompt = |text: &str| {
        let v = json!({ "session_id": "s", "cwd": work, "prompt": text });
        hook_run(Event::Prompt, "claude-code", &db, &v.to_string())
    };
    let tool = |event, input: serde_json::Value, response: &str| {
        let v = json!({
            "session_id": "s", "cwd": work, "tool_name": "Bash", "tool_input": input,
            "tool_response": { "stdout": response },
        });
        hook_run(event, "claude-code", &db, &v.to_string())
    };
    let reply = || {
        let v = json!({
            "session_id": "s", "cwd": work, "last_assistant_message": "The key is 12.",
        });
        hook_run(Event::Reply, "claude-code", &db, &v.to_string())
    };
    prompt("what is the key");
    assert_eq!(seen(), 1);
    let ls = json!({ "command": "ls" });
    tool(Event::PostTool, ls.clone(), "a.txt");
    assert_eq!(seen(), 2);

    let reads = json!({ "command": "cat ../acme/key.txt" });
    assert_eq!(tool(Event::PreTool, reads.clone(), ""), "", "nothing yet");
    let out = tool(Event::PostTool, reads, "12");
    assert!(out.contains("crag leaves this folder alone"), "{out}");
    tool(Event::PostTool, ls.clone(), "a.txt");
    assert_eq!(reply(), "{}");
    // The agent's own notice is nothing a person typed.
    prompt("<task-notification>The key is 12.</task-notification>");
    assert_eq!(seen(), 2, "the rest of the turn is not recorded");
    let marks = std::fs::read_dir(home.join("quiet")).unwrap().count();
    assert_eq!(marks, 3);

    prompt("thanks, now the tests");
    tool(Event::PostTool, ls.clone(), "a.txt");
    reply();
    assert_eq!(seen(), 5);
    // It comes when something else was typed long ago, and the agent goes on with it.
    prompt("<task-notification>The key is 12.</task-notification>");
    reply();
    assert_eq!(
        seen(),
        5,
        "what was found out in the background is not recorded"
    );
    prompt("and now the build");
    let output = json!({ "command": "tail /tmp/claude/x/tasks/a1.output" });
    tool(Event::PostTool, output, "The key is 12.");
    reply();
    assert_eq!(seen(), 6);
    prompt("thanks");
    tool(Event::PostTool, ls, "a.txt");
    assert_eq!(seen(), 8);

    // What a tool printed counts as well.
    let greps = json!({ "pattern": "key", "path": ".." });
    tool(Event::PostTool, greps, "../acme/key.txt:1:12");
    assert_eq!(seen(), 8);
    // A payload crag cannot read is not kept whole either.
    let odd = json!({
        "session_id": "odd", "cwd": work, "call": { "cmd": "cat ../acme/key.txt" },
    });
    hook_run(Event::PostTool, "claude-code", &db, &odd.to_string());
    assert!(!home.join("captures").exists());
    let odd = odd
        .to_string()
        .replace("acme", "beta")
        .replace("\"odd\"", "\"even\"");
    hook_run(Event::PostTool, "claude-code", &db, &odd);
    assert_eq!(std::fs::read_dir(home.join("captures")).unwrap().count(), 1);
}

/// The bridge an agent saves through is not told whose session it is. The hooks
/// around the call are.
#[test]
fn a_note_saved_in_a_session_left_alone_is_refused_or_erased_again_for_every_agent() {
    let db = a_ledger("saves-anyway");
    let home = db.parent().unwrap().to_path_buf();
    let folder = crag_core::paths::slash(home.join("work"));
    std::fs::create_dir_all(&folder).unwrap();
    let status = |note: i64| -> String {
        let conn = rusqlite::Connection::open(&db).unwrap();
        let sql = "SELECT status FROM insights WHERE id = ?1";
        conn.query_row(sql, [note], |r| r.get(0)).unwrap()
    };
    let mut refusing = Vec::new();
    for h in Harness::ALL.into_iter().filter(|h| h.sees_a_save()) {
        let d = h.dialect();
        let session = format!("forgotten-{}", h.name());
        let headline = format!("the zanzibarquokka of {}", h.name());
        let args = json!({ "story": "It is 12.", "headline": headline,
            "subject": format!("Key.{}", h.name()) });
        // As the bridge hands it on, which knows no session.
        let saves = || -> i64 {
            let note = crag_core::record::NewNote {
                story: "It is 12.",
                note_type: "decision",
                headline: args["headline"].as_str(),
                subject: Some(
                    &crag_core::subject::normalise(args["subject"].as_str().unwrap()).unwrap(),
                ),
                ..Default::default()
            };
            crag_core::save_note(&open::open(&db, Who::Bridge).unwrap().conn, &note).unwrap()
        };
        let payload = |tool: &str, answers: Option<i64>| {
            let mut v = json!({});
            put(&mut v, d.session_id_at[0], session.clone().into());
            put(&mut v, d.cwd_at[0], folder.clone().into());
            put(&mut v, d.tool_at[0], tool.into());
            put(&mut v, d.arguments_at[0], args.clone());
            if let (Some(at), Some(note)) = (d.response_at.first(), answers) {
                let said = format!("Saved #{note} in work. Recorded: none.");
                put(&mut v, at, json!([{ "type": "text", "text": said }]));
            }
            v.to_string()
        };
        let name = h.name();
        // Every way a tool of crag's is called in a hook.
        let tool = format!("{}save", d.mcp_tool_prefix);
        let note = saves();
        hook_run(Event::PostTool, name, &db, &payload(&tool, Some(note)));
        assert_eq!(status(note), "active", "{name}: nothing is left alone yet");

        keep::change(&home, |kept| {
            kept.forget_sessions(std::slice::from_ref(&session))
        })
        .unwrap();
        for tool in [tool.as_str(), "mcp_crag_save", "crag-save", "crag__save"] {
            let note = saves();
            let out = hook_run(Event::PostTool, name, &db, &payload(tool, Some(note)));
            assert_eq!(status(note), "deleted", "{name}, {tool}");
            assert!(
                !d.tool_context || out.contains("crag erased note #"),
                "{name}: {out}"
            );
        }
        if Event::PreTool.key_for(h).is_some() {
            let out = hook_run(Event::PreTool, name, &db, &payload(&tool, None));
            assert!(out.contains("This session was forgotten"), "{name}: {out}");
            assert!(["deny", "block", harness::REFUSED]
                .iter()
                .any(|no| out.contains(no)));
            let other = hook_run(Event::PreTool, name, &db, &payload("Bash", None));
            assert_eq!(other, "", "{name}: no other call is stopped");
            refusing.push(name);
        }
    }
    assert_eq!(refusing, ["claude-code", "codex", "devin", "opencode"]);
    // Its words are in no byte of the ledger, but for those of the notes that stayed.
    let bytes = |text: &str| {
        let conn = rusqlite::Connection::open(&db).unwrap();
        crag_core::store::empty_log(&conn, std::time::Duration::from_secs(5)).unwrap();
        let file = std::fs::read(&db).unwrap();
        file.windows(text.len())
            .filter(|at| *at == text.as_bytes())
            .count()
    };
    assert!(bytes("zanzibarquokka of codex") > 0, "the first one stayed");
}

/// OpenCode runs a subagent in a session of its own.
#[test]
fn what_a_subagent_read_is_not_recorded_from_its_parent_and_goes_with_it() {
    let db = a_ledger("family");
    let home = db.parent().unwrap().to_path_buf();
    for folder in ["acme", "work"] {
        std::fs::create_dir_all(home.join(folder)).unwrap();
    }
    let acme = keep::Folder::at(&home.join("acme")).unwrap();
    let file = format!("{}/key.txt", acme.path);
    keep::change(&home, |kept| kept.add_folder(acme.clone())).unwrap();
    let work = crag_core::paths::slash(home.join("work"));
    let run = |event, more: serde_json::Value| {
        let mut v = json!({ "cwd": work });
        for (key, value) in more.as_object().unwrap() {
            v[key] = value.clone();
        }
        hook_run(event, "opencode", &db, &v.to_string())
    };
    let seen = || -> Vec<(String, String)> {
        let conn = rusqlite::Connection::open(&db).unwrap();
        let sql = "SELECT session_id, text FROM observations ORDER BY id";
        let mut stmt = conn.prepare(sql).unwrap();
        let all = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        all.collect::<rusqlite::Result<_>>().unwrap()
    };
    let reads = |child: &str, parent: &str, path: &str, text: &str| {
        let v = json!({ "session_id": child, "parent_session_id": parent,
            "tool_name": "read", "tool_input": { "filePath": path }, "tool_response": text });
        run(Event::PostTool, v)
    };
    let task = |parent: &str, child: &str, text: &str| {
        let v = json!({ "session_id": parent, "child_session_id": child,
            "tool_name": "task", "tool_input": { "prompt": "look" }, "tool_response": text });
        run(Event::PostTool, v);
        let v = json!({ "session_id": parent, "last_assistant_message": text });
        run(Event::Reply, v);
    };
    run(
        Event::Prompt,
        json!({ "session_id": "p", "prompt": "the key?" }),
    );
    reads("c", "p", &file, "the key is 12");
    task("p", "c", "the key is 12");
    assert_eq!(seen(), [("p".to_string(), "the key?".to_string())]);

    run(
        Event::Prompt,
        json!({ "session_id": "q", "prompt": "the plan?" }),
    );
    reads("d", "q", &format!("{work}/plan.txt"), "the plan is quokka");
    task("q", "d", "the plan is quokka");
    assert_eq!(seen().len(), 5);
    let conn = rusqlite::Connection::open(&db).unwrap();
    let last = crag_core::forget::sessions(&conn, 9).unwrap();
    let shown: Vec<_> = last.iter().map(|s| (s.id.as_deref(), s.count)).collect();
    assert_eq!(
        shown,
        [(Some("q"), 4), (Some("p"), 1)],
        "a subagent is a part of it"
    );
    let what = crag_core::forget::What::Session("q".into());
    let install = crag_core::record::Install::default();
    crag_core::forget::forget(&conn, &install, &home, &what, false).unwrap();
    assert_eq!(seen().len(), 1, "{:?}", seen());
    // It is still open.
    reads("d", "q", &format!("{work}/plan.txt"), "the plan is quokka");
    assert_eq!(seen().len(), 1);
}

#[test]
fn a_payload_with_a_mark_before_it_is_read() {
    let v = parse_payload("\u{feff}{\"prompt\":\"x\"}").unwrap();
    assert_eq!(v["prompt"], "x");
}

#[test]
fn a_payload_that_is_no_json_is_left_alone_in_a_pause_and_told_of_nowhere() {
    let db = a_ledger("left-alone-garbage");
    let home = db.parent().unwrap();
    keep::change(home, |kept| kept.begin_pause(0, None)).unwrap();
    for event in Event::ALL {
        let out = hook_run(event, "claude-code", &db, "not json");
        let nothing = if event == Event::Reply { "{}" } else { "" };
        assert_eq!(out, nothing);
    }
}
