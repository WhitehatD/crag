use super::*;
use serde_json::json;

/// A folder of its own per test, empty: tests run side by side in one process.
fn place(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("crag-hook-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn ledger(dir: &Path) -> (PathBuf, Connection) {
    let db = dir.join("engine.db");
    let conn = open::open(&db, Who::Bridge).unwrap().conn;
    (db, conn)
}

/// `git <args>` in `dir`, which must succeed.
fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=crag", "-c", "user.email=crag@test"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "git {args:?}: {said}");
}

/// A git repository at `dir`, with one commit.
fn repository(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
    dir.to_path_buf()
}

/// Registers `project` as known, rooted at `root`, the way a session does.
fn register(conn: &Connection, project: &str, root: &Path) {
    conn.execute(
        "INSERT INTO session_meta (session_uuid, project, cwd, started_at, last_seen_at)
         VALUES (?1, ?2, ?3, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        rusqlite::params![
            format!("s-{project}"),
            project,
            crag_core::paths::slash(root)
        ],
    )
    .unwrap();
}

/// A workspace folder that is no repository, holding two registered projects,
/// `crag` and `harbor`, each a real one.
fn workspace(tag: &str) -> (PathBuf, Connection, PathBuf) {
    let dir = place(tag);
    let (db, conn) = ledger(&dir);
    let workspace = dir.join("workspaces");
    for project in ["crag", "harbor"] {
        register(&conn, project, &repository(&workspace.join(project)));
    }
    (db, conn, workspace)
}

fn given<'a>(db: &'a Path, captures: Option<&'a Path>) -> Given<'a> {
    Given {
        db,
        install: &crate::calls::bed::own_key,
        roots: None,
        captures,
        // A folder without rules.
        crag_home: db.ancestors().skip(1).find(|d| d.is_dir()).unwrap(),
    }
}

/// One hook run as [`run`] makes it: what it prints.
fn hook(event: Event, harness: &str, db: &Path, payload: &Value) -> String {
    hook_raw(event, harness, db, &payload.to_string())
}

fn hook_raw(event: Event, harness: &str, db: &Path, raw: &str) -> String {
    let said = std::cell::RefCell::new(None);
    let mut run = Run::new(event, Some(harness));
    run.whole(raw, given(db, None), &|out| {
        assert_eq!(said.replace(Some(out.to_string())), None, "it answers once");
    });
    said.into_inner().expect("it answers")
}

fn prompt_at(cwd: &Path, session: &str, text: &str) -> Value {
    json!({
        "session_id": session, "cwd": cwd.to_string_lossy(),
        "hook_event_name": "UserPromptSubmit", "prompt": text,
    })
}

fn tool_at(cwd: &Path, session: &str, tool: &str, input: Value, output: &str) -> Value {
    json!({
        "session_id": session, "cwd": cwd.to_string_lossy(), "hook_event_name": "PostToolUse",
        "tool_name": tool, "tool_input": input, "tool_response": { "stdout": output },
    })
}

fn reply_at(cwd: &Path, session: &str, text: &str) -> Value {
    json!({
        "session_id": session, "cwd": cwd.to_string_lossy(), "hook_event_name": "Stop",
        "last_assistant_message": text,
    })
}

fn count(conn: &Connection, what: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {what}"), [], |r| r.get(0))
        .unwrap()
}

fn note(conn: &Connection, project: Option<&str>, headline: &str, story: &str) -> i64 {
    let new = crag_core::record::NewNote {
        story,
        project,
        note_type: "decision",
        headline: Some(headline),
        ..Default::default()
    };
    crag_core::save_note(conn, &new).unwrap()
}

/// (seen, understood, errored) for one pair, or zeros when it has no row.
fn tally(conn: &Connection, harness: &str, event: &str) -> (i64, i64, i64) {
    let all = crag_core::harness::all(conn).unwrap();
    let one = crag_core::harness::find(&all, harness, event);
    one.map_or((0, 0, 0), |s| (s.seen, s.understood, s.errored))
}

// ---- A session, moment by moment -------------------------------------------

#[test]
fn a_prompt_is_answered_with_what_is_known_and_then_kept() {
    let (db, conn, w) = workspace("prompt");
    let id = note(
        &conn,
        Some("crag"),
        "The meeting slot is Tuesday at ten",
        "We moved the meeting slot to Tuesday at ten.",
    );
    let out = hook(
        Event::Prompt,
        "claude-code",
        &db,
        &prompt_at(&w.join("crag"), "s1", "when is the meeting slot"),
    );
    assert!(out.contains(&format!("#{id} ")), "{out}");
    assert!(out.contains("Tuesday at ten"), "{out}");

    let now = session::read(&conn, "s1").unwrap().unwrap();
    assert_eq!(now.state.prompts, 1);
    assert_eq!(count(&conn, "observations WHERE seen = 'message'"), 1);
    assert_eq!(count(&conn, "session_meta WHERE session_uuid = 's1'"), 1);
    assert_eq!(count(&conn, "notes_shown WHERE session_id = 's1'"), 1);
    assert_eq!(tally(&conn, "claude-code", "prompt"), (1, 1, 0));

    // It has it already: it is not told again.
    let again = hook(
        Event::Prompt,
        "claude-code",
        &db,
        &prompt_at(&w.join("crag"), "s1", "when is the meeting slot"),
    );
    assert!(!again.contains(&format!("#{id} ")), "{again}");
}

/// The harness gave up on the hook, or the ledger was not to be written to.
#[test]
fn what_is_written_down_late_counts_as_given_only_where_it_was_heard() {
    for is_unheard in [false, true] {
        let (db, conn, w) = workspace(&format!("late-{is_unheard}"));
        let asked = "when is the meeting slot";
        let says = "The meeting slot is Tuesday at ten";
        let id = note(&conn, Some("crag"), says, "We moved the meeting slot.");
        let payload = prompt_at(&w.join("crag"), "s1", asked);
        let mut run = Run::new(Event::Prompt, Some("claude-code"));
        run.late = Some(Late { is_unheard });
        run.whole(&payload.to_string(), given(&db, None), &|_| {});
        assert_eq!(count(&conn, "observations WHERE seen = 'message'"), 1);
        let now = session::read(&conn, "s1").unwrap().unwrap();
        assert_eq!((now.state.prompts, &*now.state.prompt), (1, asked));
        let failed = i64::from(is_unheard);
        assert_eq!(tally(&conn, "claude-code", "prompt"), (1, 1, failed));
        // It is told what it has not heard.
        let shown = count(&conn, "notes_shown WHERE session_id = 's1'");
        assert_eq!(shown, 1 - failed);
        let next = hook(Event::Prompt, "claude-code", &db, &payload);
        assert_eq!(next.contains(&format!("#{id} ")), is_unheard, "{next}");
    }
}

/// Only another process that was given the moment takes it away, not a second run that
/// writes at the same time, as the tests here do.
#[test]
fn runs_that_write_at_once_each_write_their_own() {
    let refused: usize = std::thread::scope(|s| {
        let one = || {
            let write = |_: &usize| {
                let is_ours = is_ours_to_write();
                KEEPING.store(DONE, Ordering::SeqCst);
                !is_ours
            };
            (0..100_000).filter(write).count()
        };
        let all: Vec<_> = (0..4).map(|_| s.spawn(one)).collect();
        all.into_iter().map(|run| run.join().unwrap()).sum()
    });
    assert_eq!(refused, 0);
}

/// A process that nobody waits for waits for the ledger.
#[test]
fn a_late_moment_is_kept_once_the_ledger_can_be_opened() {
    let dir = place("late-ledger");
    let db = dir.join("engine.db");
    // Nothing opens this as a ledger.
    std::fs::create_dir(&db).unwrap();
    let payload = prompt_at(&dir, "s1", "when is the meeting slot");
    let late = {
        let (db, payload) = (db.clone(), payload.to_string());
        std::thread::spawn(move || {
            let mut run = Run::new(Event::Prompt, Some("claude-code"));
            run.late = Some(Late { is_unheard: false });
            let home = db.parent().unwrap().to_path_buf();
            let given = Given {
                crag_home: &home,
                db: &db,
                install: &crate::calls::bed::own_key,
                roots: None,
                captures: None,
            };
            run.whole(&payload, given, &|_| {});
        })
    };
    std::thread::sleep(Duration::from_millis(700));
    assert!(!late.is_finished(), "it waits");
    std::fs::remove_dir(&db).unwrap();
    late.join().unwrap();
    let conn = open::open(&db, Who::Bridge).unwrap().conn;
    assert_eq!(count(&conn, "observations WHERE seen = 'message'"), 1);
}

#[test]
fn what_was_only_said_elsewhere_comes_with_a_search_and_with_no_prompt() {
    let (db, conn, w) = workspace("said");
    let at = w.join("crag");
    let says = |session: &str, text: &str| {
        let prompt = prompt_at(&at, session, text);
        hook(Event::Prompt, "claude-code", &db, &prompt)
    };
    says(
        "s0",
        "The warehouse export runs at 03:40 since the index build overran",
    );
    // The first prompt of a session is told where the last one stopped.
    says("s-between", "look at the kettle");
    let asked = "when does the warehouse export run";
    assert!(!says("s1", asked).contains("03:40"));
    let ask = crag_core::index::seen::Ask {
        query: asked,
        ..Default::default()
    };
    let found = crag_core::index::seen::search(&conn, &ask, 5).unwrap();
    assert!(found.iter().any(|f| f.row.text.contains("03:40")));
}

#[test]
fn a_note_that_was_given_comes_again_when_its_number_or_its_subject_is_named() {
    let (db, conn, w) = workspace("named-again");
    let new = crag_core::record::NewNote {
        story: "We moved the meeting slot to Tuesday at ten.",
        project: Some("crag"),
        note_type: "decision",
        headline: Some("The meeting slot is Tuesday at ten"),
        subject: Some("meeting.slot"),
        ..Default::default()
    };
    let id = crag_core::save_note(&conn, &new).unwrap();
    let says = |text: &str| {
        let out = hook(
            Event::Prompt,
            "claude-code",
            &db,
            &prompt_at(&w.join("crag"), "s1", text),
        );
        out.contains(&format!("#{id} "))
    };
    assert!(says("when is the meeting slot"));
    assert!(!says("when is the meeting slot"));
    assert!(says(&format!("the meeting in #{id}, who comes to it")));
    assert!(says("is meeting.slot still right"));
}

#[test]
fn a_prompt_is_asked_with_the_reply_it_answers_and_what_the_session_did() {
    let (db, conn, w) = workspace("context");
    let at = w.join("crag");
    std::fs::create_dir_all(at.join("src")).unwrap();
    std::fs::write(at.join("src/hook.rs"), "x").unwrap();
    let post = |p: Value| hook(Event::PostTool, "claude-code", &db, &p);
    post(tool_at(
        &at,
        "s",
        "Read",
        json!({ "file_path": at.join("src/hook.rs").to_string_lossy() }),
        "x",
    ));
    post(tool_at(
        &at,
        "s",
        "mcp__crag__recall",
        json!({ "query": "deploy key" }),
        "nothing",
    ));
    let end = "Shall I rotate the deploy key?";
    let said = hook(Event::Reply, "claude-code", &db, &reply_at(&at, "s", end));
    assert_eq!(said, "{}");

    let now = session::read(&conn, "s").unwrap().unwrap();
    assert_eq!(now.state.reply, end);
    assert_eq!(now.state.record().as_deref(), Some("src hook deploy key"));
    let real = crate::left_off::resolved(&at);
    assert_eq!(now.folder, crag_core::paths::slash(&real));
    // What was asked of memory is not kept as something that was seen.
    assert_eq!(count(&conn, "observations"), 2);
    assert_eq!(count(&conn, "tool_calls"), 0, "the session's row has it");

    // A prompt that says nothing itself finds the note through both.
    let id = note(
        &conn,
        Some("crag"),
        "The deploy key is rotated by hand",
        "Rotate the deploy key by hand, on the first of the month.",
    );
    let out = hook(
        Event::Prompt,
        "claude-code",
        &db,
        &prompt_at(&at, "s", "yes do it"),
    );
    assert!(out.contains(&format!("#{id} ")), "{out}");
}

#[test]
fn the_first_prompt_says_where_the_last_session_here_stopped() {
    let (db, conn, w) = workspace("stopped");
    let at = w.join("crag");
    std::fs::create_dir_all(at.join("src")).unwrap();
    let ask = |cwd: &Path, session: &str| {
        hook(
            Event::Prompt,
            "claude-code",
            &db,
            &prompt_at(cwd, session, "go on"),
        )
    };
    ask(&at, "first");
    let told = ask(&at.join("src"), "second");
    // The words are `say`'s; the session, and whose it was, are what is read here.
    assert!(told.contains("claude-code"), "{told}");
    assert!(told.contains("recall(session=\"first\")"), "{told}");
    let again = ask(&at, "second");
    assert!(!again.contains("session=\"first\""), "once: {again}");
    let elsewhere = ask(&w.join("harbor"), "third");
    assert!(!elsewhere.contains("\"second\""), "{elsewhere}");
    assert_eq!(count(&conn, "session_now WHERE session LIKE '%d'"), 2);
}

#[test]
fn a_new_session_is_handed_the_last_answer_what_still_runs_and_what_is_not_committed() {
    let dir = place("left-off");
    let (db, conn) = ledger(&dir);
    let main = repository(&dir.join("shop"));
    let links = dir.join("shop-links");
    let to = links.to_string_lossy().into_owned();
    git(&main, &["worktree", "add", "-q", "-b", "links", &to]);
    let transcript = dir.join("last.jsonl");
    let write = |lines: &str| std::fs::write(&transcript, lines).unwrap();
    write("");
    let send = |event: Event, mut payload: Value| {
        payload["transcript_path"] = json!(transcript.to_string_lossy());
        let out = hook(event, "claude-code", &db, &payload);
        assert!(!out.contains("hook failed"), "{out}");
        out
    };
    let ran = |input: Value, answer: Value| {
        let mut call = tool_at(&main, "last", "Agent", input, "");
        call["tool_response"] = answer;
        send(Event::PostTool, call);
    };
    send(
        Event::Prompt,
        prompt_at(&main, "last", "build the booking links"),
    );
    ran(
        json!({ "description": "Booking links", "prompt": "build them" }),
        json!({ "status": "async_launched", "agentId": "a1", "description": "Booking links" }),
    );
    ran(
        json!({ "command": "npm test", "description": "Backend tests" }),
        json!({ "stdout": "", "backgroundTaskId": "b2" }),
    );
    // An entry of a to-do list has a number that is no run's.
    ran(
        json!({ "taskId": "24", "status": "completed" }),
        json!({ "success": true, "taskId": "24", "updatedFields": ["status"] }),
    );
    // One that was waited for has a name too.
    ran(
        json!({ "description": "Look it up", "prompt": "x" }),
        json!({ "status": "completed", "agentId": "a3", "content": [] }),
    );
    let file = links.join("cart.js");
    std::fs::write(&file, "b").unwrap();
    let edit = json!({ "file_path": file.to_string_lossy() });
    send(Event::PostTool, tool_at(&main, "last", "Edit", edit, "ok"));
    let long = format!(
        "The meetings page is live. {}Next: links.",
        "It works. ".repeat(60)
    );
    send(Event::Reply, reply_at(&main, "last", &long));
    send(Event::Prompt, prompt_at(&main, "last", "and dont stop"));
    send(
        Event::Reply,
        reply_at(&main, "last", "You've hit your limit"),
    );

    let start = |session: &str| send(Event::Prompt, prompt_at(&main, session, "continue"));
    let told = start("one");
    for wanted in [
        "asked last: \"and dont stop\"",
        "answered last: \"You've hit your limit\"",
        "answered before that: \"The meetings page is live.",
        "Next: links.\"",
        "started, no end seen: Backend tests; Booking links\n",
        "/shop-links [links]: 1 file not committed (last changed cart.js)",
    ] {
        assert!(told.contains(wanted), "{wanted}: {told}");
    }
    assert!(!told.contains("Look it up"), "{told}");
    assert!(
        !told.contains("/shop [") && !told.contains("not readable"),
        "{told}"
    );

    // Nobody told a hook of a third working tree, but git knows it.
    let mail = dir.join("shop-mail").to_string_lossy().into_owned();
    git(&main, &["worktree", "add", "-q", "-b", "mail", &mail]);
    let told = start("two");
    assert!(!told.contains("/shop-mail"), "nothing waits there: {told}");
    std::fs::write(dir.join("shop-mail/in.js"), "b").unwrap();
    let told = crag_core::text::left_off(
        &crate::left_off::begin(
            &conn,
            "last",
            Some(&crag_core::paths::slash(&main)),
            Depth::LAST,
            Deadline::within(Duration::from_secs(20)),
        )
        .unwrap()
        .unwrap()
        .wait(),
        None,
        100,
    );
    let wanted = "/shop-mail [mail]: 1 file not committed (in.js)";
    assert!(told.iter().any(|l| l.contains(wanted)), "{told:?}");

    // The end of one is only in the transcript, the other's opened a turn.
    write("{\"content\":\"<task-notification>\\n<task-id>b2</task-id>\"}\n");
    let notice = "<task-notification>\n<task-id>a1</task-id>\n</task-notification>";
    send(Event::Prompt, prompt_at(&main, "last", notice));
    git(&links, &["add", "."]);
    git(&links, &["commit", "-qm", "links"]);
    // A folder of a repository is known by the repository, and the last session here
    // is not the one that only just began.
    let told = start("last-again");
    assert!(!told.contains("no end seen"), "{told}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_folder_reached_by_a_second_name_is_the_same_folder() {
    let (db, _conn, w) = workspace("second-name");
    let plain = w.join("no-repository");
    std::fs::create_dir_all(&plain).unwrap();
    for (at, last) in [(w.join("crag"), "a"), (plain, "b")] {
        let link = at.with_extension("link");
        std::os::unix::fs::symlink(&at, &link).unwrap();
        hook(
            Event::Prompt,
            "claude-code",
            &db,
            &prompt_at(&link, last, "go on"),
        );
        let new = format!("new-{last}");
        let told = hook(
            Event::Prompt,
            "claude-code",
            &db,
            &prompt_at(&at, &new, "go on"),
        );
        assert!(told.contains(&format!("session=\"{last}\"")), "{told}");
    }
}

/// What each agent sends, as captured from it: a prompt, an edit of a file and the
/// end of a turn, where it sends one.
fn captured(harness: Harness) -> Value {
    let all: Value = serde_json::from_str(include_str!("payloads.json")).unwrap();
    let one = all[harness.name()].clone();
    assert!(one.is_object(), "no payloads of {}", harness.name());
    one
}

/// `payload` with every `(name, value)` put in its place.
fn filled(payload: &Value, with: &[(&str, &str)]) -> Value {
    match payload {
        Value::String(s) => {
            let fill = |s: String, (name, value): &(&str, &str)| s.replace(name, value);
            Value::String(with.iter().fold(s.clone(), fill))
        }
        Value::Array(a) => a.iter().map(|v| filled(v, with)).collect(),
        Value::Object(o) => {
            let fields = o.iter().map(|(k, v)| (k.clone(), filled(v, with)));
            Value::Object(fields.collect())
        }
        other => other.clone(),
    }
}

/// Enough notes for the ledger to know a rare word from an everyday one. None is
/// about a cart.
fn subjects(conn: &Connection) {
    let all = "kettle teapot invoice refund gateway backup release login carousel newsletter \
               thermostat warehouse payroll scanner calendar voucher elevator compass printer \
               garden satellite bakery violin harbour museum tractor lantern orchard puzzle";
    for subject in all.split_whitespace().cycle().take(174) {
        note(
            conn,
            None,
            &format!("The {subject}"),
            &format!("The {subject} stays."),
        );
    }
    crag_core::index::settle(conn).unwrap();
}

/// Whether `harness` tells a new session where the last one stopped, when its first
/// prompt is `prompt`. The last one was of the same agent: it was asked about a
/// violin, edited `src/cart.js`, and spoke of an orchard.
fn points_back(dir: &Path, db: &Path, harness: Harness, prompt: &str) -> bool {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let at = repository(&dir.join(format!("shop{n}")));
    let file = at.join("src").join("cart.js");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "b").unwrap();
    let sends = captured(harness);
    let send = |event: Event, what: &str, session: &str, text: &str| {
        let with = [
            ("@SESSION@", session),
            ("@CWD@", &*at.to_string_lossy()),
            ("@FILE@", &*file.to_string_lossy()),
            ("@NAME@", "src/cart.js"),
            ("@TEXT@", text),
        ];
        match &sends[what] {
            Value::Null => String::new(),
            payload => hook(event, harness.name(), db, &filled(payload, &with)),
        }
    };
    let (last, new) = (format!("last-{n}"), format!("new-{n}"));
    send(Event::Prompt, "prompt", &last, "the violin sounds off");
    send(Event::PostTool, "edited", &last, "");
    send(Event::Reply, "ended", &last, "The orchard is done.");
    let out = send(Event::Prompt, "prompt", &new, prompt);
    assert!(!out.contains("hook failed"), "{}: {out}", harness.name());
    out.contains(&last)
}

#[test]
fn every_agent_is_pointed_to_the_last_session_only_when_its_prompt_goes_on_with_it() {
    for harness in Harness::ALL {
        let name = harness.name();
        let dir = place(&format!("goes-on-{name}"));
        let (db, conn) = ledger(&dir);
        subjects(&conn);
        // Where an agent drops what a prompt hook prints, nobody can be told.
        let hears = harness.dialect().prompt_context;
        for prompt in [
            "where were we",
            "weiter",
            "is the violin louder than the kettle and the tractor?",
            "the kettle, the tractor and the museum are in cart.js",
        ] {
            assert_eq!(
                points_back(&dir, &db, harness, prompt),
                hears,
                "{name}: {prompt}"
            );
        }
        let other = "does the gateway open before the museum closes?";
        assert!(!points_back(&dir, &db, harness, other), "{name}");
    }
}

#[test]
fn what_an_agent_adds_to_a_prompt_is_not_what_the_person_typed() {
    let dir = place("adds");
    let (db, conn) = ledger(&dir);
    subjects(&conn);
    for harness in Harness::ALL {
        for (begins, ends) in harness.dialect().prompt_adds {
            let around = |typed: &str| {
                format!("{begins}\n- the gateway: museum.ts\n- printer.ts\n{ends}\n{typed}")
            };
            assert_eq!(harness::typed(harness, &around("go on")), "go on");
            assert!(points_back(&dir, &db, harness, &around("continue")));
            assert!(!points_back(&dir, &db, harness, &around("fix the teapot")));
            let unended = format!("{begins} continue");
            assert_eq!(harness::typed(harness, &unended), unended);
        }
    }
}

#[test]
fn a_handoff_is_told_only_to_a_prompt_that_goes_on_with_it() {
    let dir = place("handoff-goes-on");
    let (db, conn) = ledger(&dir);
    subjects(&conn);
    for (n, (prompt, told)) in [
        ("continue", true),
        ("is the violin louder than the kettle?", true),
        ("fix the teapot", false),
    ]
    .into_iter()
    .enumerate()
    {
        let at = repository(&dir.join(format!("shop{n}")));
        let story = "Session handoff: the violin is half done.";
        note(&conn, Some(&format!("shop{n}")), "Session handoff", story);
        crag_core::index::settle(&conn).unwrap();
        let ask = prompt_at(&at, &format!("s{n}"), prompt);
        let out = hook(Event::Prompt, "claude-code", &db, &ask);
        let opens = out.contains(&crate::say::handoff_paragraph(
            &moments::handoff(&conn, &[format!("shop{n}")])
                .unwrap()
                .unwrap(),
        ));
        assert_eq!(opens, told, "{prompt}: {out}");
    }
}

#[test]
fn a_handoff_is_told_where_no_session_was_seen_before() {
    let dir = place("handoff");
    let (db, conn) = ledger(&dir);
    let at = repository(&dir.join("shop"));
    note(
        &conn,
        Some("shop"),
        "Session handoff",
        "Session handoff: the cart is half done.",
    );
    let told = hook(
        Event::Prompt,
        "claude-code",
        &db,
        &prompt_at(&at, "s", "<task-notification>x</task-notification>"),
    );
    assert!(told.contains("the cart is half done"), "{told}");
}

#[test]
fn a_file_another_session_edited_before_saving_is_answered_with_its_note_a_few_times_a_turn() {
    let (db, conn, w) = workspace("after");
    let at = w.join("crag");
    let edit = |session: &str, file: &str| {
        let path = at.join(file);
        std::fs::write(&path, "x").unwrap();
        let input = json!({ "file_path": path.to_string_lossy() });
        let p = tool_at(&at, session, "Edit", input, "updated");
        hook(Event::PostTool, "claude-code", &db, &p)
    };
    let mut notes = Vec::new();
    for n in 0..5 {
        let file = format!("f{n}.rs");
        assert_eq!(edit("writer", &file), "", "nobody saved anything about it");
        let id = note(&conn, Some("crag"), &format!("About f{n}"), "It is so.");
        let saved = tool_at(&at, "writer", "mcp__crag__save", json!({}), "");
        let mut saved = saved;
        saved["tool_response"] = json!(format!("Saved #{id} in crag. Recorded: none."));
        hook(Event::PostTool, "claude-code", &db, &saved);
        assert_eq!(
            count(&conn, &format!("note_edits WHERE note_id = {id}")),
            n + 1
        );
        notes.push(id);
        // Each note is about all the files edited so far; the reader is told the
        // newest of them.
    }
    let mut told = 0;
    for n in 0..5 {
        told += usize::from(edit("reader", &format!("f{n}.rs")).contains("About f"));
    }
    assert_eq!(told, TURN_NOTES as usize, "no more than that in one turn");
    hook(
        Event::Prompt,
        "claude-code",
        &db,
        &prompt_at(&at, "reader", "<task-notification>next</task-notification>"),
    );
    assert!(
        edit("reader", "f0.rs").contains("About f"),
        "a new turn begins again"
    );
}

#[test]
fn before_a_tool_acts_on_a_file_that_changed_since_a_note_about_it_that_is_said() {
    let dir = place("before");
    let (db, conn) = ledger(&dir);
    let at = repository(&dir.join("shop"));
    std::fs::write(at.join("terms.md"), "pay by 3 Dec").unwrap();
    std::fs::write(at.join("other.md"), "x").unwrap();
    git(&at, &["add", "."]);
    git(&at, &["commit", "-q", "-m", "terms"]);
    let id = note(&conn, Some("shop"), "Terms", "Pay by 3 Dec.");
    let file = crag_core::files::declare("terms.md", Some(&crag_core::paths::slash(&at))).unwrap();
    crag_core::files::record(&conn, id, &[file]).unwrap();
    let before = |file: &str, tool: &str| {
        let mut p = tool_at(&at, "s", tool, json!({}), "");
        p["tool_input"] = json!({ "file_path": at.join(file).to_string_lossy() });
        hook(Event::PreTool, "claude-code", &db, &p)
    };
    assert_eq!(before("terms.md", "Edit"), "", "it is as it was");
    std::fs::write(at.join("terms.md"), "pay by 7 Dec").unwrap();
    let said = before("terms.md", "Edit");
    assert!(
        said.contains(&format!("note #{id} is about this file")),
        "{said}"
    );
    assert_eq!(before("other.md", "Edit"), "");
    assert_eq!(before("terms.md", "mcp__crag__save"), "", "crag's own call");
    assert_eq!(
        tally(&conn, "claude-code", "pre-tool"),
        (0, 0, 0),
        "before a tool nothing is written"
    );
}

/// The save saw that somebody said it, and only the hook knows that it was not here.
#[test]
fn a_mark_nobody_asked_for_here_is_taken_back_in_front_of_the_agent() {
    let bed = crate::calls::bed::Bed::new("hook-ask");
    let at = repository(&bed.dir.join("shop"));
    let said = prompt_at(&at, "s1", "Ask me first about the tax");
    // Gemini CLI hands a prompt hook only what a person typed.
    let tool = "claude-code";
    hook(Event::Prompt, tool, &bed.db, &said);
    bed.conn
        .execute(
            "UPDATE observations SET said_by = 'operator' WHERE session_id = 's1'",
            [],
        )
        .unwrap();
    let marks = || bed.count("SELECT COUNT(*) FROM record_entries WHERE kind = 7");
    let run = |session: &str| {
        let by = Caller::new(Some(tool), None, None);
        let ask = json!({ "story": "x", "headline": "h", "subject": "s", "ask_first": true });
        let saved = crag_core::text::saved(&bed.save_by(&by, ask.clone()));
        assert!(saved.contains(" ask me first."), "{saved}");
        let mut p = tool_at(&at, session, "mcp__crag__save", ask, "");
        p["tool_response"] = json!([{ "type": "text", "text": saved }]);
        hook(Event::PostTool, tool, &bed.db, &p)
    };
    let told = run("s2");
    assert!(told.contains("Not marked. Only a person can."), "{told}");
    assert_eq!(marks(), 0);
    // Where it was said it is still good.
    assert_eq!(run("s1"), "");
    assert_eq!(marks(), 1);
}

/// "Ask me first about #12" is done as it is typed, in every tool. No agent has to
/// understand it, and it is told what was done.
#[test]
fn a_prompt_that_names_a_note_marks_it_and_ends_that() {
    for tool in Harness::ALL {
        let bed = crate::calls::bed::Bed::new(&format!("hook-asks-{}", tool.name()));
        let at = repository(&bed.dir.join("shop"));
        let by = Caller::new(None, None, Some(&at.to_string_lossy()));
        let note = json!({ "story": "x", "headline": "Prices include tax", "subject": "s" });
        let id = bed.save_by(&by, note)["source_id"].as_i64().unwrap();
        let types = |text: &str| {
            // Each finds in it what it calls the session, the folder and the prompt.
            let mut p = prompt_at(&at, "s1", text);
            for (name, of) in [
                ("sessionId", "session_id"),
                ("conversation_id", "session_id"),
                ("workspacePath", "cwd"),
            ] {
                p[name] = p[of].clone();
            }
            hook(Event::Prompt, tool.name(), &bed.db, &p)
        };
        let marks = || {
            let own = crag_core::record::own_asks(&bed.conn).unwrap();
            (own.marked.len(), own.waiting.len())
        };
        // Who wrote it these tools say at the end of the turn.
        let is_clear =
            !tool.says_who_typed() || matches!(tool.dialect().author, harness::Author::Typed(_));
        let hears = |said: &str, what: &str| {
            // Some take it as JSON.
            let said = said.replace("\\n", "\n");
            assert_eq!(
                said.contains(what),
                tool.dialect().prompt_context,
                "{}: {said}",
                tool.name()
            );
        };
        let said = types(&format!("Ask me first about #{id}."));
        match is_clear {
            true => {
                hears(
                    &said,
                    &format!("Marked ask me first: #{id} shop: Prices include tax"),
                );
                assert_eq!(marks(), (1, 0), "{}", tool.name());
            }
            false => {
                hears(
                    &said,
                    &format!("Marking #{id} ask me first once crag sees who wrote that."),
                );
                assert_eq!(marks(), (0, 1), "{}", tool.name());
                continue;
            }
        }
        // Another number, and somebody who only talks about one.
        for text in [
            "Ask me first about #999",
            &format!("Merge #{id}, but ask me first"),
        ] {
            assert!(
                !types(text).contains("Marked ask me first"),
                "{}",
                tool.name()
            );
            assert_eq!(marks(), (1, 0), "{}", tool.name());
        }
        // In words crag does not know, the agent reads what it can do.
        let said = types(&format!("#{id} braucht mein OK nicht mehr"));
        hears(
            &said,
            &format!("#{id} is still marked ask me first. If they no longer"),
        );
        assert_eq!(marks(), (1, 0), "{}", tool.name());
        // They do not say which: the agent does.
        let said = types("ok, stop asking me about that");
        hears(
            &said,
            &format!("ask_first.\n#{id} shop: Prices include tax"),
        );
        assert_eq!(marks(), (1, 0), "{}", tool.name());
        let said = types(&format!("You don't have to ask me about #{id} anymore"));
        hears(&said, &format!("No longer marked ask me first: #{id} shop"));
        assert_eq!(marks(), (0, 0), "{}", tool.name());
        assert!(!types("stop asking me about that").contains("ask_first"));
    }
}

/// Before the call where the tool shows that to its agent, once a session, and kept in the
/// session's own row.
#[test]
fn a_session_is_told_of_a_mark_once() {
    let bed = crate::calls::bed::Bed::new("hook-told");
    let at = repository(&bed.dir.join("shop"));
    std::fs::write(at.join("total.ts"), "total").unwrap();
    git(&at, &["add", "."]);
    git(&at, &["commit", "-q", "-m", "total"]);
    let by = Caller::new(None, None, Some(&at.to_string_lossy()));
    let saved = bed.save_by(
        &by,
        json!({ "story": "x", "headline": "Prices include tax", "subject": "s", "files": ["total.ts"] }),
    );
    let note = saved["source_id"].as_i64().unwrap();
    let ask = crag_core::record::NewAsk {
        note,
        first: true,
        how: Some("typed"),
        harness: None,
        session: None,
        words: None,
    };
    crag_core::record::ask(&bed.conn, &bed.install, &ask).unwrap();
    let call = |event: Event, session: &str| {
        let mut p = tool_at(&at, session, "Edit", json!({}), "");
        p["tool_input"] = json!({ "file_path": at.join("total.ts").to_string_lossy() });
        hook(event, "claude-code", &bed.db, &p)
    };
    let line = "The person you work for asked to be asked before this changes";
    for (first, then) in [
        (Event::PreTool, Event::PostTool),
        (Event::PostTool, Event::PreTool),
    ] {
        let session = first.as_str();
        let said = call(first, session);
        assert!(said.contains(line), "{said}");
        for event in [first, then] {
            assert!(!call(event, session).contains(line), "{session}");
        }
    }
}

#[test]
fn a_prompt_whose_author_is_written_later_gets_it_at_the_turns_end() {
    let (db, conn, w) = workspace("author");
    let at = w.join("crag");
    let path = w.join("t.jsonl");
    let line = |id: &str, kind: &str, text: &str| {
        json!({
            "type": "user", "promptId": id, "sessionId": "s", "origin": { "kind": kind },
            "timestamp": "2026-12-20T10:00:00Z", "message": { "content": text },
        })
        .to_string()
    };
    std::fs::write(&path, line("p1", "human", "keep going")).unwrap();
    let ask = |id: &str, text: &str| {
        let mut p = prompt_at(&at, "s", text);
        p["prompt_id"] = json!(id);
        p["transcript_path"] = json!(path.to_string_lossy());
        hook(Event::Prompt, "claude-code", &db, &p);
    };
    let by = || -> Vec<Option<String>> {
        let mut q = conn
            .prepare("SELECT said_by FROM observations WHERE seen = 'message' ORDER BY id")
            .unwrap();
        let rows = q.query_map([], |r| r.get(0)).unwrap();
        rows.collect::<rusqlite::Result<_>>().unwrap()
    };
    ask("p1", "keep going");
    assert_eq!(by(), [Some(crag_core::observe::OPERATOR.to_string())]);
    ask("p2", "and then");
    assert_eq!(by()[1], None, "the harness has not written it yet");
    let now = session::read(&conn, "s").unwrap().unwrap();
    assert_eq!(now.state.unsigned.as_deref(), Some("p2"));

    let both = [
        line("p1", "human", "keep going"),
        line("p2", "peer", "and then"),
    ];
    std::fs::write(&path, both.join("\n")).unwrap();
    let mut end = reply_at(&at, "s", "done");
    end["transcript_path"] = json!(path.to_string_lossy());
    hook(Event::Reply, "claude-code", &db, &end);
    assert_eq!(by()[1].as_deref(), Some("peer"));
    let now = session::read(&conn, "s").unwrap().unwrap();
    assert_eq!(now.state.unsigned, None);
}

// ---- What a hook reads from a payload --------------------------------------

#[test]
fn a_payload_shape_names_its_harness() {
    let of = |v: Value| harness::detect_from_payload(&v);
    assert_eq!(of(json!({ "workspace_roots": ["/a"] })), Harness::Cursor);
    assert_eq!(of(json!({ "conversation_id": "c" })), Harness::Cursor);
    assert_eq!(of(json!({ "turn_id": "t" })), Harness::Codex);
    assert_eq!(of(json!({ "session_id": "s" })), Harness::ClaudeCode);
}

#[test]
fn a_save_call_names_the_note_it_saved() {
    let call = |tool: &str, reply: &str| Incoming {
        tool: Some(tool.into()),
        response: Some(reply.into()),
        ..Incoming::default()
    };
    let saved = |tool: &str, reply: &str| saved_note(&call(tool, reply));
    assert_eq!(
        saved("mcp__crag__save", "Saved #5973 in crag. Recorded: none."),
        Some(5973)
    );
    // Marking a note that is there is a save as well.
    for (reply, note) in [
        (
            "Saved #12 in acme. Replaces #7. Marked #12 ask me first.",
            12,
        ),
        ("Marked #12 ask me first. #12 names no file.", 12),
        (
            "Marking #12 ask me first once crag sees who wrote that.",
            12,
        ),
        ("Took ask me first off #12.", 12),
        (
            "Taking ask me first off #12 once crag sees who wrote that.",
            12,
        ),
    ] {
        assert_eq!(saved("mcp__crag__save", reply), Some(note), "{reply}");
    }
    assert_eq!(saved("mcp__crag__recall", "Saved #5973 in crag."), None);
    // Only a new note is erased again where crag keeps nothing.
    assert_eq!(number_saved("Marked #12 ask me first."), None);
    assert_eq!(
        saved("mcp__crag__save", "save refused: headline is missing"),
        None
    );
}

#[test]
fn a_recall_call_says_what_it_asked_for() {
    let call = |tool: &str, subject: &str| Incoming {
        call: Some(harness::LoggedCall {
            tool: tool.into(),
            subject: Some(subject.into()),
            ok: None,
        }),
        ..Incoming::default()
    };
    let asked = |tool: &str, subject: &str| asked_memory(&call(tool, subject));
    let query = r#"{"query":"deploy key"}"#;
    assert_eq!(
        asked("mcp__crag__recall", query).as_deref(),
        Some("deploy key")
    );
    assert_eq!(asked("mcp__crag__recall", r#"{"source_id":3}"#), None);
    assert_eq!(asked("mcp__other__recall", query), None);
    assert_eq!(asked("Bash", "echo"), None);
}

#[test]
fn a_tool_call_is_observed_with_its_result_and_a_prompt_with_its_text() {
    let payload = tool_at(
        Path::new("/repo/sub"),
        "s",
        "Bash",
        json!({ "command": "cat terms.txt" }),
        "pay before 7 Dec",
    );
    let incoming = harness::normalize(Harness::ClaudeCode, &payload);
    let project = Some("crag".to_string());
    let o = observation_of(Harness::ClaudeCode, Event::PostTool, &incoming, project).unwrap();
    assert_eq!(o.folder, "/repo/sub");
    assert_eq!(o.project.as_deref(), Some("crag"));
    assert_eq!(o.harness.as_deref(), Some("claude-code"));
    assert_eq!(o.tool.as_deref(), Some("Bash"));
    assert_eq!(o.subject.as_deref(), Some("cat terms.txt"));
    assert_eq!(o.text, "pay before 7 Dec");

    let said = Incoming {
        cwd: Some(PathBuf::from("/elsewhere")),
        prompt: Some("the deadline moved".into()),
        ..Incoming::default()
    };
    let o = observation_of(Harness::ClaudeCode, Event::Prompt, &said, None).unwrap();
    assert_eq!((o.text.as_str(), o.project), ("the deadline moved", None));
    assert_eq!(o.seen, crag_core::observe::Seen::Message);
}

#[test]
fn crags_own_calls_and_payloads_without_a_folder_are_not_observed() {
    let own = Incoming {
        cwd: Some(PathBuf::from("/repo")),
        tool: Some("mcp__crag__recall".into()),
        response: Some("#5747 ...".into()),
        ..Incoming::default()
    };
    assert!(observation_of(Harness::ClaudeCode, Event::PostTool, &own, None).is_none());
    let nowhere = Incoming {
        prompt: Some("hi".into()),
        ..Incoming::default()
    };
    assert!(observation_of(Harness::ClaudeCode, Event::Prompt, &nowhere, None).is_none());
}

#[test]
fn a_prompts_author_is_what_each_harness_records_and_none_where_it_records_none() {
    let dir = place("said-by");
    let cc = dir.join("cc.jsonl");
    std::fs::write(
        &cc,
        [
            r#"{"type":"user","promptId":"p1","origin":{"kind":"human"},"message":{"content":"keep going"}}"#,
            r#"{"type":"user","promptId":"p2","origin":{"kind":"task-notification"},"message":{"content":"<task-notification>x</task-notification>"}}"#,
        ]
        .join("\n"),
    )
    .unwrap();
    let path = crag_core::paths::slash(&cc);
    let by =
        |harness: Harness, payload: Value, text: &str| harness::said_by(harness, &payload, text);
    let payload = |id: &str| json!({ "session_id": "s", "transcript_path": path, "prompt_id": id });
    let operator = Some(crag_core::observe::OPERATOR.to_string());
    assert_eq!(
        by(Harness::ClaudeCode, payload("p1"), "keep going"),
        operator
    );
    let notice = "<task-notification>x</task-notification>";
    assert_eq!(
        by(Harness::ClaudeCode, payload("p2"), notice).as_deref(),
        Some("task-notification")
    );
    // No transcript named: nothing is said about the author.
    let nameless = json!({ "prompt_id": "p1" });
    assert_eq!(by(Harness::ClaudeCode, nameless, "keep going"), None);
    // A harness declared as passing on only what a person typed, and one not
    // yet seen to record an author.
    assert_eq!(by(Harness::OpenCode, json!({}), "hi"), operator);
    assert_eq!(by(Harness::GeminiCli, json!({}), "hi"), None);
}

#[test]
fn a_notice_the_harness_wrote_is_not_a_prompt_to_recall_for() {
    for notice in [
        "<task-notification>\n<task-id>a1</task-id>",
        "  <system-reminder>x</system-reminder>\n<task-notification>done",
    ] {
        assert!(crag_core::keep::is_notice(notice), "{notice}");
    }
    for typed in [
        "why did the <task-notification> fire twice?",
        "keep going",
        "<system-reminder>unterminated <task-notification>",
    ] {
        assert!(!crag_core::keep::is_notice(typed), "{typed}");
    }
}

// ---- Where a hook stands ---------------------------------------------------

fn standing_in(conn: &Connection, cwd: &Path, session: &str) -> Option<Standing> {
    let incoming = Incoming {
        cwd: Some(cwd.to_path_buf()),
        session_id: Some(session.into()),
        ..Default::default()
    };
    standing(&incoming, conn, &DeviceRoots::load(None))
}

#[test]
fn a_repository_crag_has_never_seen_is_named_after_its_directory() {
    let dir = place("new-project");
    let (_, conn) = ledger(&dir);
    repository(&dir.join("work").join("My Shop"));
    let known = repository(&dir.join("elsewhere").join("crag"));
    repository(&dir.join("other").join("crag"));
    register(&conn, "crag", &known);
    let at = |dir: PathBuf| {
        standing_in(&conn, &dir, "s").unwrap().chain[0]
            .project
            .clone()
    };
    assert_eq!(
        at(dir.join("work").join("My Shop")).as_deref(),
        Some("my-shop")
    );
    // Its own root keeps its name; another repository of the same name takes its
    // parent's too.
    assert_eq!(at(known).as_deref(), Some("crag"));
    assert_eq!(
        at(dir.join("other").join("crag")).as_deref(),
        Some("other-crag")
    );
    assert_eq!(slug("--Ünïcode__x--").as_deref(), Some("n-code-x"));
    assert_eq!(slug("..."), None);
}

/// One working_set row for `session`, touched `ago` seconds ago.
fn touched_row(conn: &Connection, session: &str, project: &str, ago: u64) {
    conn.execute(
        "INSERT INTO working_set (session_id, project, path, tool, touched_at)
         VALUES (?1, ?2, '.claude/governance.md', 'Edit', ?3)",
        rusqlite::params![session, project, stamp::utc_iso_seconds_ago(ago)],
    )
    .unwrap();
}

#[test]
fn a_session_launched_in_a_workspace_narrows_to_the_projects_it_touched() {
    // Codex's cwd is where the session was launched and never follows a `cd`:
    // launched in the workspace, working in crag.
    let (_, conn, w) = workspace("narrows");
    let names = |conn: &Connection| {
        let here = standing_in(conn, &w, "codex-2").unwrap();
        let mut p: Vec<String> = here.projects().into_iter().map(str::to_string).collect();
        p.sort();
        let real = crate::left_off::resolved(&w);
        assert_eq!(here.folder(Some(&w)), crag_core::paths::slash(&real));
        p
    };
    assert_eq!(names(&conn), ["crag", "harbor"], "no evidence yet");
    // Stale evidence is no evidence; another session's is not this one's.
    touched_row(&conn, "codex-2", "crag", 6 * 60 * 60);
    touched_row(&conn, "someone-else", "harbor", 60);
    assert_eq!(names(&conn), ["crag", "harbor"]);
    touched_row(&conn, "codex-2", "crag", 60);
    assert_eq!(names(&conn), ["crag"], "it works in crag");
}

#[test]
fn a_repository_inside_a_workspace_stands_in_its_own_project_only() {
    let (_, conn, w) = workspace("own-only");
    let here = standing_in(&conn, &w.join("crag"), "s").unwrap();
    assert_eq!(here.projects(), ["crag"]);
}

#[test]
fn a_folder_with_no_repository_is_its_own_project_or_the_known_one_that_holds_it() {
    let dir = place("plain");
    let (_, conn) = ledger(&dir);
    // A filesystem root holds everything and is no one project.
    let root = dir.ancestors().last().unwrap();
    assert!(standing_in(&conn, root, "s").is_none());
    let notes = dir.join("My Notes");
    std::fs::create_dir_all(notes.join("2026")).unwrap();
    let here = standing_in(&conn, &notes, "s").unwrap();
    assert_eq!(here.projects(), ["my-notes"]);
    assert!(same_dir(here.root(), &notes));
    register(&conn, "journal", &notes);
    let here = standing_in(&conn, &notes.join("2026"), "s").unwrap();
    assert_eq!(here.projects(), ["journal"]);
}

#[test]
fn a_path_prefix_is_not_a_path_ancestor() {
    let under = |a: &str, b: &str| is_ancestor_of(Path::new(a), Path::new(b));
    assert!(under("D:/workspaces", "D:/workspaces/crag"));
    assert!(under("D:/workspaces", "D:/workspaces"));
    assert!(!under("D:/work", "D:/workspaces"));
    // The two spellings of one directory agree, and so does a slash at its end.
    assert!(under(r"D:\Workspaces", "d:/workspaces/crag"));
    assert!(same_dir(Path::new("D:/repo/"), Path::new(r"D:\repo")));
    assert!(!same_dir(Path::new("D:/repo"), Path::new("D:/other")));
}

#[test]
fn a_file_in_a_worktree_of_a_project_is_that_projects_and_a_stray_path_is_not_kept() {
    let (db, conn, w) = workspace("worktree");
    let crag = w.join("crag");
    let tree = crag.join(".claude").join("worktrees").join("agent-x");
    let at = tree.to_string_lossy().into_owned();
    git(&crag, &["worktree", "add", "-q", "--detach", &at]);
    let file = tree.join("crates").join("hook.rs");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "x").unwrap();
    let stray = db.parent().unwrap().join("scratchpad").join("notes.txt");
    std::fs::create_dir_all(stray.parent().unwrap()).unwrap();
    std::fs::write(&stray, "x").unwrap();
    assert_eq!(standing_in(&conn, &tree, "s").unwrap().projects(), ["crag"]);
    for f in [&file, &stray] {
        let input = json!({ "file_path": f.to_string_lossy() });
        let p = tool_at(&tree, "s", "Edit", input, "updated");
        hook(Event::PostTool, "claude-code", &db, &p);
    }
    let mut q = conn
        .prepare("SELECT project, path FROM working_set")
        .unwrap();
    let rows: Vec<(String, String)> = q
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(rows, [("crag".to_string(), "crates/hook.rs".to_string())]);
    assert_eq!(count(&conn, "observations"), 2, "both calls were seen");
}

#[test]
fn notes_of_another_project_are_shown_a_few_at_a_time_beside_this_ones() {
    let (db, conn, w) = workspace("scope");
    let mine = note(
        &conn,
        Some("crag"),
        "Meeting slot of crag",
        "The meeting slot is ten.",
    );
    let shared = note(
        &conn,
        None,
        "Meeting slot for all",
        "The meeting slot is noon.",
    );
    for n in 0..6 {
        let project = format!("p{n}");
        let headline = format!("Meeting slot number {n}");
        note(&conn, Some(&project), &headline, "The meeting slot moved.");
    }
    let out = hook(
        Event::Prompt,
        "claude-code",
        &db,
        &prompt_at(&w.join("crag"), "s", "what is the meeting slot"),
    );
    for id in [mine, shared] {
        assert!(out.contains(&format!("#{id} ")), "{out}");
    }
    let elsewhere = (0..6)
        .filter(|n| out.contains(&format!("slot number {n}")))
        .count();
    assert!((1..=say::ELSEWHERE).contains(&elsewhere), "{out}");
}

// ---- When something is wrong -----------------------------------------------

#[test]
fn a_payload_crag_cannot_read_prints_the_failure_line_and_tallies_it() {
    let dir = place("payload");
    let (db, conn) = ledger(&dir);
    for raw in ["not json", "[1, 2]"] {
        let out = hook_raw(Event::Prompt, "claude-code", &db, raw);
        assert_eq!(out, "crag: prompt hook failed: payload not understood.");
    }
    assert_eq!(tally(&conn, "claude-code", "prompt"), (2, 0, 2));
}

#[test]
fn the_failure_line_reaches_each_harness_in_its_own_shape() {
    let dir = place("shape");
    let (db, _conn) = ledger(&dir);
    let said = |event, harness| -> Value {
        serde_json::from_str(&hook_raw(event, harness, &db, "")).unwrap()
    };
    let v = said(Event::Prompt, "cursor");
    assert_eq!(v["continue"], true);
    let line = "crag: prompt hook failed: payload not understood.";
    assert_eq!(v["additional_context"], line);
    let v = said(Event::PostTool, "claude-code");
    let line = "crag: post tool hook failed: payload not understood.";
    assert_eq!(v["hookSpecificOutput"]["additionalContext"], line);
}

#[test]
fn a_ledger_that_cannot_be_opened_prints_the_failure_line() {
    // The ledger's directory is a file: nothing can be created under it.
    let dir = place("no-ledger");
    let blocker = dir.join("not-a-dir");
    std::fs::write(&blocker, "").unwrap();
    let db = blocker.join("engine.db");
    let out = hook(Event::Prompt, "codex", &db, &prompt_at(&dir, "s", "hi"));
    assert!(
        out.starts_with("crag: prompt hook failed: ledger error: "),
        "{out}"
    );
    assert_eq!(out.lines().count(), 1, "{out}");
}

#[test]
fn a_ledger_that_is_only_to_be_read_still_answers() {
    let (db, conn, w) = workspace("read-only");
    let id = note(&conn, Some("crag"), "The port is 4100", "The port is 4100.");
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
    drop(conn);
    let file = |readonly: bool| {
        let mut p = std::fs::metadata(&db).unwrap().permissions();
        p.set_readonly(readonly);
        std::fs::set_permissions(&db, p).unwrap();
    };
    file(true);
    let ask = prompt_at(&w.join("crag"), "s", "which port is it");
    let out = hook(Event::Prompt, "claude-code", &db, &ask);
    #[allow(
        clippy::permissions_set_readonly_false,
        reason = "a file of this test's own"
    )]
    file(false);
    assert!(out.contains(&format!("#{id} ")), "{out}");
}

#[test]
fn another_writer_holds_up_no_answer_and_what_was_seen_is_kept_once_it_is_done() {
    let (db, conn, w) = workspace("busy");
    let id = note(&conn, Some("crag"), "The port is 4100", "The port is 4100.");
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    let ask = prompt_at(&w.join("crag"), "s", "which port is it");
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        let db = &db;
        s.spawn(move || {
            let mut run = Run::new(Event::Prompt, Some("claude-code"));
            let tell = std::sync::Mutex::new(tell);
            run.whole(&ask.to_string(), given(db, None), &|out| {
                tell.lock().unwrap().send(out.to_string()).unwrap();
            });
        });
        let out = told
            .recv_timeout(Duration::from_secs(20))
            .expect("answered while another writes");
        assert!(out.contains(&format!("#{id} ")), "{out}");
        conn.execute_batch("COMMIT").unwrap();
    });
    assert_eq!(count(&conn, "observations"), 1);
}

#[test]
fn an_older_ledger_is_left_alone_and_nothing_is_said() {
    let (db, conn, w) = workspace("older");
    conn.execute_batch("DROP TABLE session_now; DELETE FROM migrations_run")
        .unwrap();
    let ask = prompt_at(&w.join("crag"), "s", "which port is it");
    assert_eq!(hook(Event::Prompt, "claude-code", &db, &ask), "");
    assert_eq!(count(&conn, "observations"), 0);
}

#[test]
fn a_panic_inside_a_hook_is_caught_and_printed_as_the_failure_line() {
    let mut run = Run::new(Event::PostTool, Some("codex"));
    let out = run.guarded(|_| panic!("a deliberate test panic"));
    // After a tool, Codex reads a line only in its envelope.
    let v: Value = serde_json::from_str(&out).unwrap();
    let line = "crag: post tool hook failed: panicked.";
    assert_eq!(v["hookSpecificOutput"]["additionalContext"], line);
    assert_eq!(run.failed, Some("panicked"));
}

#[test]
fn a_wait_is_named_in_seconds_and_counted_as_a_timeout() {
    assert_eq!(seconds(Duration::from_millis(2500)), "2.5");
    let patience = Event::Prompt.wait_for(Harness::ClaudeCode);
    let why = format!("crag did not answer within {} s", seconds(patience));
    assert_eq!(
        failure_line(Event::Prompt, &why),
        "crag: prompt hook failed: crag did not answer within 5 s."
    );
    assert_eq!(usage::fail_kind(&why), "timeout");
}

#[test]
fn a_call_with_nothing_to_log_is_understood_subjectless_and_never_captured() {
    let dir = place("subjectless");
    let (db, conn) = ledger(&dir);
    let captures = dir.join("captures");
    let whole = |payload: Value| {
        let mut run = Run::new(Event::PostTool, Some("claude-code"));
        run.whole(&payload.to_string(), given(&db, Some(&captures)), &|_| {});
        run.reading
    };
    let grep = tool_at(&dir, "s", "Grep", json!({ "pattern": "x" }), "");
    assert_eq!(whole(grep), Some(Reading::Subjectless));
    let all = crag_core::harness::all(&conn).unwrap();
    let s = crag_core::harness::find(&all, "claude-code", "post-tool").unwrap();
    assert_eq!((s.seen, s.understood, s.subjectless), (1, 1, 1));
    assert!(!captures.exists(), "it is not an unknown shape");

    let bash = tool_at(&dir, "s", "Bash", json!({ "command": "ls" }), "");
    assert_eq!(whole(bash), Some(Reading::Understood));
    assert!(!captures.exists());
    let nameless = json!({ "cwd": "/repo", "tool_input": { "command": "ls" } });
    assert_eq!(whole(nameless), Some(Reading::NotUnderstood));
    assert_eq!(std::fs::read_dir(&captures).unwrap().count(), 1);
}

#[test]
fn a_post_tool_payload_crag_cannot_read_is_captured_scrubbed_and_bounded() {
    let dir = place("captures");
    // A shape no dialect declares: a tool name under a key crag does not read,
    // arguments under another. Nothing parses.
    let payload = json!({
        "session_id": "s", "cwd": "/repo", "turn_id": "t",
        "invocation": { "name": "shell", "args": { "cmd": "ls" } }
    });
    let incoming = harness::normalize(Harness::Codex, &payload);
    assert_eq!(reading(Event::PostTool, &incoming), Reading::NotUnderstood);
    let path = capture_unknown(&dir, Harness::Codex, Event::PostTool, &payload).unwrap();
    let name = path.file_name().unwrap().to_string_lossy().to_string();
    assert!(name.starts_with("codex-post-tool-"), "{name}");
    assert!(name.ends_with(".json"), "{name}");
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(kept, payload, "the payload is kept whole");

    // A credential in the payload replaces the capture, not just itself.
    let secret = json!({
        "cwd": "/repo", "env": { "OPENAI_API_KEY": "sk-abcdefghijklmnopqrstuvwxyz0123" }
    });
    let path = capture_unknown(&dir, Harness::Codex, Event::PostTool, &secret).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("[redacted: "), "{text}");
    assert!(!text.contains("abcdefghijkl"));

    // At most CAPTURES_KEPT files survive, the oldest going first.
    for i in 0..CAPTURES_KEPT + 5 {
        let old = format!("claude-code-post-tool-2000-01-01T00-00-{i:02}.json");
        std::fs::write(dir.join(old), "{}").unwrap();
    }
    capture_unknown(&dir, Harness::Cursor, Event::PostTool, &payload).unwrap();
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    assert_eq!(names.len(), CAPTURES_KEPT);
    assert!(names.iter().all(|n| !n.contains("2000-01-01T00-00-00")));
    assert!(names.iter().any(|n| n.starts_with("cursor-")));
}

/// A folder that is no project is still one a session saves notes in, and nothing
/// else says which session that was.
#[test]
fn which_session_saved_a_note_is_said_from_any_folder_and_signs_it() {
    let bed = crate::calls::bed::Bed::new("signs");
    let root = std::env::temp_dir();
    let root = root.ancestors().last().unwrap().to_path_buf();
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let by = Caller::new(Some("claude-code"), None, None);
    for (tag, cwd) in [("root", root), ("repository", here)] {
        let saved = bed.save_by(&by, json!({ "story": "a note", "headline": "h" }));
        let id = saved["source_id"].as_i64().unwrap();
        let signed = || crag_core::record::about(&bed.conn, id).unwrap().signed;
        assert_eq!(signed(), None, "{tag}: it waits for the hook");
        let mut said = tool_at(
            &cwd,
            "s7",
            "mcp__crag__save",
            json!({ "story": "a note" }),
            "",
        );
        said["tool_response"] = json!([{ "type": "text", "text": crag_core::text::saved(&saved) }]);
        let mut unnamed = said.clone();
        unnamed["session_id"] = Value::Null;
        hook(Event::PostTool, "claude-code", &bed.db, &unnamed);
        assert_eq!(
            signed(),
            None,
            "{tag}: a hook that does not know it says nothing"
        );
        assert_eq!(
            hook(Event::PostTool, "claude-code", &bed.db, &said),
            "",
            "{tag}"
        );
        let says = signed().unwrap().says;
        let last = says.last().unwrap();
        assert_eq!((last.kind.as_str(), last.name.as_str()), ("session", "s7"));
    }
}
