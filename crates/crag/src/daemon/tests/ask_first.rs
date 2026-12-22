//! *Ask me first*, from what a person types to what every agent on the team is told.

use super::*;
use crate::harness::Harness;
use crag_core::observe::OPERATOR;
use serde_json::json;

const SAID: &str = "Prices include tax. Ask me first before anyone changes this.";
const HEADLINE: &str = "Prices include tax";

/// What a hook hands on when somebody sends a message in session `sid`. `by` is who the
/// tool says wrote it.
async fn typed(app: &Router, tool: Harness, sid: &str, text: &str, by: Option<&str>) {
    let seen = json!({
        "folder": "D:/w/backend", "harness": tool.name(), "session_id": sid,
        "seen": "message", "text": text, "said_by": by,
    });
    assert_eq!(post_as(app, "/observe", &[], seen).await["ok"], true);
}

/// An agent in this tool saves a decision with the field set. Gives the number of the
/// note and what the agent reads.
async fn saves(app: &Router, tool: Harness, headers: &[(&str, &str)]) -> (i64, String) {
    let body = json!({
        "story": "Don't add it at checkout.", "headline": HEADLINE, "project": "backend",
        "subject": "checkout.tax", "ask_first": true,
    });
    let headers = [&[(HARNESS_HEADER, tool.name())], headers].concat();
    let saved = post_as(app, "/save", &headers, body).await;
    let id = saved["source_id"]
        .as_i64()
        .unwrap_or_else(|| panic!("{saved}"));
    (id, crag_core::text::saved(&saved))
}

/// Sets the field on a note that is there.
async fn asks_on(app: &Router, tool: Harness, note: i64, first: bool) -> String {
    let body = json!({ "note": note, "ask_first": first });
    let said = post_as(app, "/save", &[(HARNESS_HEADER, tool.name())], body).await;
    crag_core::text::saved(&said)
}

/// The hook that knows the session comes after the save, and hands on what it is told.
async fn edited(app: &Router, note: i64, sid: &str) -> Option<String> {
    let body = json!({ "session_id": sid, "note": note });
    let done = post_as(app, "/edited", &[], body).await;
    assert_eq!(done["ok"], true, "{done}");
    done["say"].as_str().map(String::from)
}

/// How many marks were signed.
fn signed(db: &Path) -> i64 {
    let conn = rusqlite::Connection::open(db).unwrap();
    let sql = "SELECT COUNT(*) FROM record_entries WHERE kind = 7";
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn waiting(db: &Path) -> usize {
    let conn = rusqlite::Connection::open(db).unwrap();
    record::own_asks(&conn).unwrap().waiting.len()
}

const NOT_MARKED: &str = "Not marked. Only a person can, and nobody wrote \"ask me first\" here.";

// --- An agent cannot mark by itself

/// Whatever an agent puts in the field, in every tool there is.
#[tokio::test]
async fn an_agent_marks_nothing_by_itself() {
    let Bed { app, db } = bed("ask-alone");
    for (n, tool) in Harness::ALL.into_iter().enumerate() {
        let sid = format!("s{n}");
        typed(
            &app,
            tool,
            &sid,
            "Fix the total at checkout",
            Some(OPERATOR),
        )
        .await;
        let (id, reply) = saves(&app, tool, &[]).await;
        assert!(
            reply.starts_with(&format!("Saved #{id} in ")) && reply.contains(" Not marked"),
            "{reply}"
        );
        assert_eq!(edited(&app, id, &sid).await, None);
        let reply = asks_on(&app, tool, id, true).await;
        assert!(reply.starts_with("Not marked"), "{reply}");
    }
    assert_eq!(signed(&db), 0);
    let conn = rusqlite::Connection::open(&db).unwrap();
    assert_eq!(record::own_asks(&conn).unwrap().marked, []);
}

/// A subagent hands back, a task finishes, a file is read, another agent writes. All of
/// them can hold the words, and none of them is the person.
#[tokio::test]
async fn the_words_in_anything_but_a_typed_message_mark_nothing() {
    let Bed { app, db } = bed("ask-notice");
    let tool = Harness::parse("claude-code").unwrap();
    for by in ["task-notification", "peer", "compact-summary", "draft"] {
        typed(&app, tool, "s1", SAID, Some(by)).await;
    }
    let seen = json!({
        "folder": "D:/w/backend", "harness": "claude-code", "session_id": "s1",
        "seen": "tool", "tool": "Read", "subject": "a.md", "text": SAID,
    });
    post_as(&app, "/observe", &[], seen).await;
    let (id, reply) = saves(&app, tool, &[]).await;
    assert!(reply.contains(NOT_MARKED), "{reply}");
    assert_eq!(edited(&app, id, "s1").await, None);
    assert_eq!((signed(&db), waiting(&db)), (0, 0));
}

// --- Saying it

/// One rule for all of them. What differs is whether the tool shows who typed.
#[tokio::test]
async fn saying_it_marks_the_note_in_every_tool_that_shows_who_typed() {
    for tool in Harness::ALL {
        let Bed { app, db } = bed(&format!("ask-say-{}", tool.name()));
        let shows = tool.ask_first() == "say";
        let by = shows.then_some(OPERATOR);
        typed(&app, tool, "s1", SAID, by).await;
        typed(&app, tool, "s1", "and use whole cents", by).await;
        let (id, reply) = saves(&app, tool, &[]).await;
        let name = tool.dialect().display;
        if shows {
            let no_file = format!("#{id} names no file, so no pull request will wait for it.");
            assert!(
                reply.ends_with(&format!("Marked #{id} ask me first. {no_file}")),
                "{reply}"
            );
            assert_eq!(signed(&db), 0, "the hook has not said which session it was");
            assert_eq!(edited(&app, id, "s1").await, None);
            assert_eq!((signed(&db), waiting(&db)), (1, 0), "{name}");
        } else {
            let says = format!(
                "Not marked yet. crag cannot see who typed in {name}. Ask the person to run crag \
                 ask-first"
            );
            assert!(reply.ends_with(&says), "{reply}");
            assert_eq!(edited(&app, id, "s1").await, None);
            assert_eq!((signed(&db), waiting(&db)), (0, 1), "{name}");
        }
    }
}

/// Somebody said it in one session, and the agent of another one took it for itself.
#[tokio::test]
async fn what_was_said_in_another_session_marks_nothing() {
    let Bed { app, db } = bed("ask-elsewhere");
    let tool = Harness::parse("codex").unwrap();
    typed(&app, tool, "s1", SAID, Some(OPERATOR)).await;
    typed(&app, tool, "s2", "Fix the total", Some(OPERATOR)).await;
    let (id, reply) = saves(&app, tool, &[]).await;
    assert!(
        reply.contains(&format!("Marked #{id} ask me first.")),
        "{reply}"
    );
    let says = edited(&app, id, "s2").await.unwrap();
    assert!(says.starts_with(NOT_MARKED), "{says}");
    assert_eq!((signed(&db), waiting(&db)), (0, 0));
    // A client that says which session it is gets the right answer at once.
    let (_, reply) = saves(&app, tool, &[(SESSION_HEADER, "s2")]).await;
    assert!(reply.contains(NOT_MARKED), "{reply}");
    let (_, reply) = saves(&app, tool, &[(SESSION_HEADER, "s1")]).await;
    assert!(reply.contains("ask me first."), "{reply}");
    assert_eq!(signed(&db), 1);
}

#[tokio::test]
async fn a_note_that_is_there_is_marked_and_the_mark_is_taken_back() {
    let Bed { app, db } = bed("ask-later");
    let tool = Harness::parse("opencode").unwrap();
    let id = saved_as(&app, &[], "checkout.tax", "Prices include tax.").await;
    typed(
        &app,
        tool,
        "s1",
        &format!("ask me first about #{id}"),
        Some(OPERATOR),
    )
    .await;
    let reply = asks_on(&app, tool, id, true).await;
    assert!(
        reply.starts_with(&format!("Marked #{id} ask me first.")),
        "{reply}"
    );
    edited(&app, id, "s1").await;
    assert_eq!(signed(&db), 1);
    let whole = post_as(&app, "/recall", &[], json!({ "source_id": id })).await;
    let text = crag_core::text::whole_note(&whole);
    assert!(
        text.contains("The person you work for asked to be asked before this"),
        "{text}"
    );

    // The agent cannot take it back by itself either.
    for text in ["looks good", "go on"] {
        typed(&app, tool, "s1", text, Some(OPERATOR)).await;
    }
    let reply = asks_on(&app, tool, id, false).await;
    let says = format!("crag ask-first --stop {id}");
    assert!(
        reply.starts_with("Not taken back.") && reply.ends_with(&says),
        "{reply}"
    );
    assert_eq!(signed(&db), 1);
    typed(
        &app,
        tool,
        "s1",
        "stop asking me first about it",
        Some(OPERATOR),
    )
    .await;
    let reply = asks_on(&app, tool, id, false).await;
    assert_eq!(reply, format!("Took ask me first off #{id}."));
    edited(&app, id, "s1").await;
    assert_eq!(signed(&db), 2);
    let whole = post_as(&app, "/recall", &[], json!({ "source_id": id })).await;
    assert_eq!(whole.get("ask_first"), None, "{whole}");
    assert_eq!(
        asks_on(&app, tool, id, false).await,
        format!("Nobody asked to be asked first about #{id}.")
    );
}

/// A tool can write down who typed a message only when the turn is over.
#[tokio::test]
async fn a_message_whose_writer_comes_later_marks_the_note_later() {
    let Bed { app, db } = bed("ask-turn-end");
    let tool = Harness::parse("qwen-code").unwrap();
    let transcript = db.parent().unwrap().join("s1.jsonl");
    let path = crag_core::paths::slash(&transcript);
    let turn = |text: &str, by: &str| {
        json!({
            "type": "user", "sessionId": "s1", "promptId": "p", "provenance": by,
            "message": { "parts": [{ "text": text }] },
        })
    };
    let ends = || {
        let turn = json!({ "harness": "qwen-code", "session_id": "s1", "transcript_path": path });
        post_as(&app, "/authors", &[], turn)
    };
    for (by, marks) in [("mod_prompt", 0), ("real_user", 1)] {
        let text = format!("{SAID} {by}");
        typed(&app, tool, "s1", &text, None).await;
        let (id, reply) = saves(&app, tool, &[]).await;
        let says = format!("Marking #{id} ask me first once crag sees who wrote that.");
        assert!(reply.ends_with(&says), "{reply}");
        assert_eq!(edited(&app, id, "s1").await, None);
        assert_eq!((signed(&db), waiting(&db)), (0, 1));
        std::fs::write(&transcript, turn(&text, by).to_string()).unwrap();
        ends().await;
        // It reads the transcript after it answered.
        for _ in 0..200 {
            if waiting(&db) == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(waiting(&db), 0, "{by}");
        let conn = rusqlite::Connection::open(&db).unwrap();
        record::enter(&conn, &own_key(&db), record::Scope::All, 10).unwrap();
        assert_eq!(signed(&db), marks, "{by}");
    }
}

/// She said it about one thing. Her agent does not get to mark whatever it likes with that,
/// nor to take off what she marked.
#[tokio::test]
async fn one_sentence_marks_one_note_and_takes_none_off() {
    let Bed { app, db } = bed("ask-once");
    let tool = Harness::parse("claude-code").unwrap();
    typed(&app, tool, "s1", SAID, Some(OPERATOR)).await;
    let (first, _) = saves(&app, tool, &[]).await;
    assert_eq!(edited(&app, first, "s1").await, None);
    assert_eq!(signed(&db), 1);
    // The sentence that marks is not the one that ends it.
    let reply = asks_on(&app, tool, first, false).await;
    let says = "Not taken back. Only a person can, and nobody wrote \"stop asking me first\" here.";
    assert!(reply.starts_with(says), "{reply}");
    // Nor is one about something else, in this session or another.
    let clean = "Clean up the old files, and ask me first before you delete anything.";
    typed(&app, tool, "s2", clean, Some(OPERATOR)).await;
    for session in ["s1", "s2"] {
        let body = json!({ "note": first, "ask_first": false });
        let headers = [(HARNESS_HEADER, tool.name()), (SESSION_HEADER, session)];
        let said = post_as(&app, "/save", &headers, body).await;
        let said = crag_core::text::saved(&said);
        assert!(said.starts_with(says), "{said}");
    }
    assert_eq!(signed(&db), 1);

    // It was for one note, whichever session asks.
    let other = saved_as(&app, &[], "logs.kept", "Logs are kept a year.").await;
    let asks = |note: i64, session: &'static str| {
        let body = json!({ "note": note, "ask_first": true });
        let app = app.clone();
        async move {
            let headers = [(HARNESS_HEADER, "claude-code"), (SESSION_HEADER, session)];
            crag_core::text::saved(&post_as(&app, "/save", &headers, body).await)
        }
    };
    let used = format!(
        "Not marked. What they wrote was for #{first}. For this one they can write \"ask \
         me first about #{other}\", or run crag ask-first {other}"
    );
    assert_eq!(asks(other, "s1").await, used);
    assert_eq!(signed(&db), 1);
    typed(
        &app,
        tool,
        "s1",
        &format!("ask me first about #{other} too"),
        Some(OPERATOR),
    )
    .await;
    assert!(asks(other, "s1").await.starts_with("Marked #"));
    assert_eq!(signed(&db), 2);

    // Somebody who says not to is not taken at half their word.
    let not = "Don't ask me first, just save what you find.";
    typed(&app, tool, "s3", not, Some(OPERATOR)).await;
    let third = saved_as(&app, &[], "buttons", "Buttons are blue.").await;
    let reply = asks(third, "s3").await;
    assert!(reply.starts_with(NOT_MARKED), "{reply}");
    assert_eq!(signed(&db), 2);
}

/// The hook that names the session comes after the save. What was taken from another
/// session is free again for the note it was meant for.
#[tokio::test]
async fn a_sentence_another_session_took_is_there_for_its_own() {
    let Bed { app, db } = bed("ask-taken");
    let tool = Harness::parse("codex").unwrap();
    typed(&app, tool, "s1", SAID, Some(OPERATOR)).await;
    typed(&app, tool, "s2", "Fix the total", Some(OPERATOR)).await;
    let (theirs, _) = saves(&app, tool, &[]).await;
    let says = edited(&app, theirs, "s2").await.unwrap();
    assert!(says.starts_with(NOT_MARKED), "{says}");
    let (hers, reply) = saves(&app, tool, &[]).await;
    assert!(
        reply.contains(&format!("Marked #{hers} ask me first.")),
        "{reply}"
    );
    assert_eq!(edited(&app, hers, "s1").await, None);
    assert_eq!((signed(&db), waiting(&db)), (1, 0));
}

// --- What the others are told

/// Emily's computer and Josh's, each with its own ledger and its own name for the
/// folder. Josh has the core, and the note only by what was signed.
struct Team {
    josh: Bed,
    /// The file as Josh's computer calls it.
    file: PathBuf,
    /// The note as his ledger counts it.
    note: i64,
}

async fn team(tag: &str) -> Team {
    let emily = bed(&format!("ask-emily-{tag}"));
    let josh = bed(&format!("ask-josh-{tag}"));
    let repo = |of: &Bed, name: &str| {
        let folder = of.db.parent().unwrap().join(name);
        std::fs::create_dir_all(folder.join("src")).unwrap();
        git_in(&folder, &["init", "-q"]);
        std::fs::write(folder.join("src/total.ts"), "total\n").unwrap();
        git_in(&folder, &["add", "."]);
        git_in(&folder, &["commit", "-q", "-m", "first"]);
        folder
    };
    let (hers, his) = (repo(&emily, "backend"), repo(&josh, "shop-api"));
    let conn = rusqlite::Connection::open(&emily.db).unwrap();
    let mut install = own_key(&emily.db);
    install.machine = Some("Emily Carter".into());
    let (core, id) = crag_core::cores::make(&conn, &install, "acme/backend").unwrap();
    for folder in [&hers, &his] {
        crag_core::cores::use_in(folder, "acme/backend", &id, Some("backend")).unwrap();
    }
    let tool = Harness::parse("claude-code").unwrap();
    typed(&emily.app, tool, "s1", SAID, Some(OPERATOR)).await;
    let cwd = crag_core::paths::slash(&hers);
    let headers = [
        (HARNESS_HEADER, "claude-code"),
        (SESSION_HEADER, "s1"),
        (CWD_HEADER, &*cwd),
    ];
    let body = json!({
        "story": "Don't add it at checkout.", "headline": HEADLINE, "subject": "checkout.tax",
        "files": ["src/total.ts"], "ask_first": true,
    });
    let saved = post_as(&emily.app, "/save", &headers, body).await;
    let text = crag_core::text::saved(&saved);
    assert!(
        text.ends_with(" ask me first."),
        "a pull request can wait for it: {text}"
    );

    let mut file = Vec::new();
    record::export(&conn, core, &mut file).unwrap();
    let there = rusqlite::Connection::open(&josh.db).unwrap();
    let meant = record::Meant {
        id: Some(id),
        named: None,
    };
    record::import(&there, std::io::Cursor::new(file), meant).unwrap();
    let note = "SELECT id FROM insights WHERE headline = ?1";
    let note = there.query_row(note, [HEADLINE], |r| r.get(0)).unwrap();
    let file = his.join("src/total.ts");
    Team { josh, file, note }
}

const LINE: &str = "Emily Carter asked to be asked before this changes (";

#[tokio::test]
async fn a_teammates_mark_is_told_before_an_edit_on_another_computer() {
    let Team { josh, file, note } = team("before").await;
    let before = |file: &Path, session: Option<&str>| {
        let paths = [crag_core::paths::slash(file)];
        let body = json!({ "paths": paths, "session_id": session });
        let app = josh.app.clone();
        async move {
            let said = post_as(&app, "/before", &[], body).await;
            said["say"].as_str().unwrap().to_string()
        }
    };
    let say = before(&file, Some("s1")).await;
    let start = format!(
        "crag, before this runs: note #{note} is about this file. It says \"{HEADLINE}\". {LINE}"
    );
    assert!(say.starts_with(&start) && say.lines().count() == 1, "{say}");
    // Once for each session, and in every one.
    assert_eq!(before(&file, Some("s1")).await, "");
    assert_eq!(before(&file, Some("s2")).await, say);
    // Where nobody is shown it, nobody was told.
    assert_eq!(before(&file, None).await, say);
    assert_eq!(before(&file, None).await, say);
    let other = file.with_file_name("other.ts");
    std::fs::write(&other, "x").unwrap();
    assert_eq!(before(&other, Some("s3")).await, "");
}

/// A tool that asks nobody before it edits is told right after, whatever the turn has
/// had, and a recall says it with the note.
#[tokio::test]
async fn a_teammates_mark_is_told_after_a_call_and_with_the_note() {
    let Team { josh, file, note } = team("after").await;
    let after = |session: &str| {
        let body = json!({
            "session_id": session, "touched": [], "only_asked": true,
            "paths": [crag_core::paths::slash(&file)],
        });
        let app = josh.app.clone();
        async move { post_as(&app, "/after", &[], body).await["hit"].clone() }
    };
    let hit = after("s1").await;
    assert_eq!(hit["id"], note, "{hit}");
    let lines = crag_core::text::ask_lines(&hit["ask_first"]);
    assert!(lines.len() == 1 && lines[0].starts_with(LINE), "{lines:?}");
    assert_eq!(after("s1").await, serde_json::Value::Null);

    let found = post_as(
        &josh.app,
        "/recall",
        &[],
        json!({ "query": "tax at checkout" }),
    )
    .await;
    let text = crag_core::text::recall_hits(&found);
    assert!(text.contains(&format!("\n  {LINE}")), "{text}");
    let whole = post_as(&josh.app, "/recall", &[], json!({ "source_id": note })).await;
    let text = crag_core::text::whole_note(&whole);
    assert!(text.contains(&format!("\n\n{LINE}")), "{text}");
    // Josh cannot take it back, whatever he types.
    let tool = Harness::parse("claude-code").unwrap();
    typed(
        &josh.app,
        tool,
        "s1",
        "stop asking me first",
        Some(OPERATOR),
    )
    .await;
    let reply = asks_on(&josh.app, tool, note, false).await;
    assert_eq!(reply, "Only Emily Carter can take that back.");
}
