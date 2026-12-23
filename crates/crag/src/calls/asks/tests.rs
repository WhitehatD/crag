//! *Ask me first*, from what a person types to what every agent on the team is told.

use super::super::bed::{git, own_key, Bed};
use super::super::{moments, Caller};
use super::*;
use crag_core::observe::{author, Observation, Seen, OPERATOR};
use crag_core::Deadline;
use std::path::PathBuf;

const SAID: &str = "Prices include tax. Ask me first before anyone changes this.";
const HEADLINE: &str = "Prices include tax";

/// What a hook keeps when somebody sends a message in session `sid`. `by` is who the
/// tool says wrote it.
fn typed(bed: &Bed, tool: Harness, sid: &str, text: &str, by: Option<&str>) {
    seen(bed, tool, sid, Seen::Message, text, by);
}

fn seen(bed: &Bed, tool: Harness, sid: &str, seen: Seen, text: &str, by: Option<&str>) {
    let is_tool = seen == Seen::Tool;
    let seen = Observation {
        folder: "D:/w/backend".into(),
        project: None,
        harness: Some(tool.name().into()),
        session_id: Some(sid.into()),
        seen,
        tool: is_tool.then(|| "Read".into()),
        subject: is_tool.then(|| "a.md".into()),
        text: text.into(),
        said_by: by.map(String::from),
    };
    moments::observe(&bed.conn, &seen).unwrap();
}

/// An agent in this tool saves a decision with the field set. Gives the number of the
/// note and what the agent reads.
fn saves(bed: &Bed, tool: Harness, session: Option<&str>) -> (i64, String) {
    let body = json!({
        "story": "Don't add it at checkout.", "headline": HEADLINE, "project": "backend",
        "subject": "checkout.tax", "ask_first": true,
    });
    let saved = bed.save_by(&Caller::new(Some(tool.name()), session, None), body);
    let id = saved["source_id"]
        .as_i64()
        .unwrap_or_else(|| panic!("{saved}"));
    (id, crag_core::text::saved(&saved))
}

/// Sets the field on a note that is there.
fn asks_on(bed: &Bed, tool: Harness, session: Option<&str>, note: i64, first: bool) -> String {
    let body = json!({ "note": note, "ask_first": first });
    let said = bed.save_by(&Caller::new(Some(tool.name()), session, None), body);
    crag_core::text::saved(&said)
}

/// The hook that knows the session comes after the save, and says what it is told.
fn edited(bed: &Bed, note: i64, sid: &str) -> Option<String> {
    let says = settle(&bed.conn, note, sid, &[]).unwrap();
    moments::edited(&bed.conn, &bed.install, sid, note).unwrap();
    says
}

/// How many marks were signed.
fn signed(bed: &Bed) -> i64 {
    bed.count("SELECT COUNT(*) FROM record_entries WHERE kind = 7")
}

fn waiting(bed: &Bed) -> usize {
    record::own_asks(&bed.conn).unwrap().waiting.len()
}

fn whole(bed: &Bed, note: i64) -> Value {
    bed.recall(json!({ "source_id": note }))
}

fn another(bed: &Bed, subject: &str, story: &str) -> i64 {
    let saved = bed.save(json!({ "story": story, "headline": story, "subject": subject }));
    saved["source_id"].as_i64().unwrap()
}

const NOT_MARKED: &str = "Not marked. Only a person can, and nobody wrote \"ask me first\" here.";

// --- An agent cannot mark by itself

/// Whatever an agent puts in the field, in every tool there is.
#[test]
fn an_agent_marks_nothing_by_itself() {
    let bed = Bed::new("ask-alone");
    for (n, tool) in Harness::ALL.into_iter().enumerate() {
        let sid = format!("s{n}");
        typed(
            &bed,
            tool,
            &sid,
            "Fix the total at checkout",
            Some(OPERATOR),
        );
        let (id, reply) = saves(&bed, tool, None);
        assert!(
            reply.starts_with(&format!("Saved #{id} in ")) && reply.contains(" Not marked"),
            "{reply}"
        );
        assert_eq!(edited(&bed, id, &sid), None);
        let reply = asks_on(&bed, tool, None, id, true);
        assert!(reply.starts_with("Not marked"), "{reply}");
    }
    assert_eq!(signed(&bed), 0);
    assert_eq!(record::own_asks(&bed.conn).unwrap().marked, []);
}

/// A subagent hands back, a task finishes, a file is read, another agent writes. All of
/// them can hold the words, and none of them is the person.
#[test]
fn the_words_in_anything_but_a_typed_message_mark_nothing() {
    let bed = Bed::new("ask-notice");
    let tool = Harness::parse("claude-code").unwrap();
    for by in ["task-notification", "peer", "compact-summary", "draft"] {
        typed(&bed, tool, "s1", SAID, Some(by));
    }
    seen(&bed, tool, "s1", Seen::Tool, SAID, None);
    let (id, reply) = saves(&bed, tool, None);
    assert!(reply.contains(NOT_MARKED), "{reply}");
    assert_eq!(edited(&bed, id, "s1"), None);
    assert_eq!((signed(&bed), waiting(&bed)), (0, 0));
}

// --- Saying it

/// One rule for all of them. What differs is whether the tool shows who typed.
#[test]
fn saying_it_marks_the_note_in_every_tool_that_shows_who_typed() {
    for tool in Harness::ALL {
        let bed = Bed::new(&format!("ask-say-{}", tool.name()));
        let shows = tool.ask_first() == "say";
        let by = shows.then_some(OPERATOR);
        typed(&bed, tool, "s1", SAID, by);
        typed(&bed, tool, "s1", "and use whole cents", by);
        let (id, reply) = saves(&bed, tool, None);
        let name = tool.dialect().display;
        if shows {
            let no_file = format!("#{id} names no file, so no pull request will wait for it.");
            assert!(
                reply.ends_with(&format!("Marked #{id} ask me first. {no_file}")),
                "{reply}"
            );
            assert_eq!(
                signed(&bed),
                0,
                "the hook has not said which session it was"
            );
            assert_eq!(edited(&bed, id, "s1"), None);
            assert_eq!((signed(&bed), waiting(&bed)), (1, 0), "{name}");
        } else {
            let says = format!(
                "Not marked yet. crag cannot see who typed in {name}. Ask the person to run crag \
                 ask-first"
            );
            assert!(reply.ends_with(&says), "{reply}");
            assert_eq!(edited(&bed, id, "s1"), None);
            assert_eq!((signed(&bed), waiting(&bed)), (0, 1), "{name}");
        }
    }
}

/// Somebody said it in one session, and the agent of another one took it for itself.
#[test]
fn what_was_said_in_another_session_marks_nothing() {
    let bed = Bed::new("ask-elsewhere");
    let tool = Harness::parse("codex").unwrap();
    typed(&bed, tool, "s1", SAID, Some(OPERATOR));
    typed(&bed, tool, "s2", "Fix the total", Some(OPERATOR));
    let (id, reply) = saves(&bed, tool, None);
    assert!(
        reply.contains(&format!("Marked #{id} ask me first.")),
        "{reply}"
    );
    let says = edited(&bed, id, "s2").unwrap();
    assert!(says.starts_with(NOT_MARKED), "{says}");
    assert_eq!((signed(&bed), waiting(&bed)), (0, 0));
    // A client that says which session it is gets the right answer at once.
    let (_, reply) = saves(&bed, tool, Some("s2"));
    assert!(reply.contains(NOT_MARKED), "{reply}");
    let (_, reply) = saves(&bed, tool, Some("s1"));
    assert!(reply.contains("ask me first."), "{reply}");
    assert_eq!(signed(&bed), 1);
}

#[test]
fn a_note_that_is_there_is_marked_and_the_mark_is_taken_back() {
    let bed = Bed::new("ask-later");
    let tool = Harness::parse("opencode").unwrap();
    let id = another(&bed, "checkout.tax", "Prices include tax.");
    typed(
        &bed,
        tool,
        "s1",
        &format!("ask me first about #{id}"),
        Some(OPERATOR),
    );
    let reply = asks_on(&bed, tool, None, id, true);
    assert!(
        reply.starts_with(&format!("Marked #{id} ask me first.")),
        "{reply}"
    );
    edited(&bed, id, "s1");
    assert_eq!(signed(&bed), 1);
    let text = crag_core::text::whole_note(&whole(&bed, id));
    assert!(
        text.contains("The person you work for asked to be asked before this"),
        "{text}"
    );

    // The agent cannot take it back by itself either.
    for text in ["looks good", "go on"] {
        typed(&bed, tool, "s1", text, Some(OPERATOR));
    }
    let reply = asks_on(&bed, tool, None, id, false);
    let says = format!("crag ask-first --stop {id}");
    assert!(
        reply.starts_with("Not taken back.") && reply.ends_with(&says),
        "{reply}"
    );
    assert_eq!(signed(&bed), 1);
    typed(
        &bed,
        tool,
        "s1",
        "stop asking me first about it",
        Some(OPERATOR),
    );
    let reply = asks_on(&bed, tool, None, id, false);
    assert_eq!(reply, format!("Took ask me first off #{id}."));
    edited(&bed, id, "s1");
    assert_eq!(signed(&bed), 2);
    let note = whole(&bed, id);
    assert_eq!(note.get("ask_first"), None, "{note}");
    assert_eq!(
        asks_on(&bed, tool, None, id, false),
        format!("Nobody asked to be asked first about #{id}.")
    );
}

/// A tool can write down who typed a message only when the turn is over.
#[test]
fn a_message_whose_writer_comes_later_marks_the_note_later() {
    let bed = Bed::new("ask-turn-end");
    let tool = Harness::parse("qwen-code").unwrap();
    let crate::harness::Author::Recorded(record) = tool.dialect().author else {
        panic!("its transcripts say who wrote a message")
    };
    let transcript = bed.dir.join("s1.jsonl");
    let turn = |text: &str, by: &str| {
        json!({
            "type": "user", "sessionId": "s1", "promptId": "p", "provenance": by,
            "message": { "parts": [{ "text": text }] },
        })
    };
    let ends = || {
        let turns = author::recent_turns(&transcript, &record, "s1");
        crag_core::observe::backfill::of_session(&bed.conn, tool.name(), "s1", &turns).unwrap();
        settle_turn(&bed.conn, &bed.install, tool.name(), "s1").unwrap();
    };
    for (by, marks) in [("mod_prompt", 0), ("real_user", 1)] {
        let text = format!("{SAID} {by}");
        typed(&bed, tool, "s1", &text, None);
        let (id, reply) = saves(&bed, tool, None);
        let says = format!("Marking #{id} ask me first once crag sees who wrote that.");
        assert!(reply.ends_with(&says), "{reply}");
        assert_eq!(edited(&bed, id, "s1"), None);
        assert_eq!((signed(&bed), waiting(&bed)), (0, 1));
        std::fs::write(&transcript, turn(&text, by).to_string()).unwrap();
        ends();
        assert_eq!(waiting(&bed), 0, "{by}");
        assert_eq!(signed(&bed), marks, "{by}");
    }
}

/// She said it about one thing. Her agent does not get to mark whatever it likes with that,
/// nor to take off what she marked.
#[test]
fn one_sentence_marks_one_note_and_takes_none_off() {
    let bed = Bed::new("ask-once");
    let tool = Harness::parse("claude-code").unwrap();
    typed(&bed, tool, "s1", SAID, Some(OPERATOR));
    let (first, _) = saves(&bed, tool, None);
    assert_eq!(edited(&bed, first, "s1"), None);
    assert_eq!(signed(&bed), 1);
    // The sentence that marks is not the one that ends it.
    let reply = asks_on(&bed, tool, None, first, false);
    let says = "Not taken back. Only a person can, and nobody wrote \"stop asking me first\" here.";
    assert!(reply.starts_with(says), "{reply}");
    // Nor is one about something else, in this session or another.
    let clean = "Clean up the old files, and ask me first before you delete anything.";
    typed(&bed, tool, "s2", clean, Some(OPERATOR));
    for session in ["s1", "s2"] {
        let said = asks_on(&bed, tool, Some(session), first, false);
        assert!(said.starts_with(says), "{said}");
    }
    assert_eq!(signed(&bed), 1);

    // It was for one note, whichever session asks.
    let other = another(&bed, "logs.kept", "Logs are kept a year.");
    let asks = |note: i64, session: &str| asks_on(&bed, tool, Some(session), note, true);
    let used = format!(
        "Not marked. What they wrote was for #{first}. For this one they can write \"ask \
         me first about #{other}\", or run crag ask-first {other}"
    );
    assert_eq!(asks(other, "s1"), used);
    assert_eq!(signed(&bed), 1);
    typed(
        &bed,
        tool,
        "s1",
        &format!("ask me first about #{other} too"),
        Some(OPERATOR),
    );
    assert!(asks(other, "s1").starts_with("Marked #"));
    assert_eq!(signed(&bed), 2);

    // Somebody who says not to is not taken at half their word.
    let not = "Don't ask me first, just save what you find.";
    typed(&bed, tool, "s3", not, Some(OPERATOR));
    let third = another(&bed, "buttons", "Buttons are blue.");
    let reply = asks(third, "s3");
    assert!(reply.starts_with(NOT_MARKED), "{reply}");
    assert_eq!(signed(&bed), 2);
}

/// The hook that names the session comes after the save. What was taken from another
/// session is free again for the note it was meant for.
#[test]
fn a_sentence_another_session_took_is_there_for_its_own() {
    let bed = Bed::new("ask-taken");
    let tool = Harness::parse("codex").unwrap();
    typed(&bed, tool, "s1", SAID, Some(OPERATOR));
    typed(&bed, tool, "s2", "Fix the total", Some(OPERATOR));
    let (theirs, _) = saves(&bed, tool, None);
    let says = edited(&bed, theirs, "s2").unwrap();
    assert!(says.starts_with(NOT_MARKED), "{says}");
    let (hers, reply) = saves(&bed, tool, None);
    assert!(
        reply.contains(&format!("Marked #{hers} ask me first.")),
        "{reply}"
    );
    assert_eq!(edited(&bed, hers, "s1"), None);
    assert_eq!((signed(&bed), waiting(&bed)), (1, 0));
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

fn team(tag: &str) -> Team {
    let emily = Bed::new(&format!("ask-emily-{tag}"));
    let josh = Bed::new(&format!("ask-josh-{tag}"));
    let repo = |of: &Bed, name: &str| {
        let folder = of.dir.join(name);
        std::fs::create_dir_all(folder.join("src")).unwrap();
        git(&folder, &["init", "-q"]);
        std::fs::write(folder.join("src/total.ts"), "total\n").unwrap();
        git(&folder, &["add", "."]);
        git(&folder, &["commit", "-q", "-m", "first"]);
        folder
    };
    let (hers, his) = (repo(&emily, "backend"), repo(&josh, "shop-api"));
    let mut install = own_key(&emily.db);
    install.machine = Some("Emily Carter".into());
    let (core, id) = crag_core::cores::make(&emily.conn, &install, "acme/backend").unwrap();
    for folder in [&hers, &his] {
        crag_core::cores::use_in(folder, "acme/backend", &id, Some("backend")).unwrap();
    }
    let tool = Harness::parse("claude-code").unwrap();
    typed(&emily, tool, "s1", SAID, Some(OPERATOR));
    let by = Caller::new(Some(tool.name()), Some("s1"), Some(&hers.to_string_lossy()));
    let saved = emily.save_by(
        &by,
        json!({
            "story": "Don't add it at checkout.", "headline": HEADLINE, "subject": "checkout.tax",
            "files": ["src/total.ts"], "ask_first": true,
        }),
    );
    let text = crag_core::text::saved(&saved);
    assert!(
        text.ends_with(" ask me first."),
        "a pull request can wait for it: {text}"
    );

    let mut file = Vec::new();
    record::export(&emily.conn, core, &mut file).unwrap();
    let meant = record::Meant {
        id: Some(id),
        named: None,
    };
    record::import(&josh.conn, std::io::Cursor::new(file), meant).unwrap();
    let note = "SELECT id FROM insights WHERE headline = ?1";
    let note = josh.conn.query_row(note, [HEADLINE], |r| r.get(0)).unwrap();
    let file = his.join("src/total.ts");
    Team { josh, file, note }
}

const LINE: &str = "Emily Carter asked to be asked before this changes (";

#[test]
fn a_teammates_mark_is_told_before_an_edit_on_another_computer() {
    let Team { josh, file, note } = team("before");
    let before = |file: &Path, told: &mut Vec<Told>| {
        let paths = [crag_core::paths::slash(file)];
        let on = josh.on();
        let said = moments::before(on.conn, on.roots, &paths, told, Deadline::never());
        crate::say::before_tool(&said.unwrap())
    };
    let mut told = Vec::new();
    let say = before(&file, &mut told);
    let start = format!("crag: note #{note} is about this file. It says \"{HEADLINE}\". {LINE}");
    assert!(say.starts_with(&start) && say.lines().count() == 1, "{say}");
    // Once for each session, and in every one.
    assert_eq!(before(&file, &mut told), "");
    assert_eq!(before(&file, &mut Vec::new()), say);
    let other = file.with_file_name("other.ts");
    std::fs::write(&other, "x").unwrap();
    assert_eq!(before(&other, &mut Vec::new()), "");
}

/// A tool that asks nobody before it edits is told right after, and a recall says it
/// with the note.
#[test]
fn a_teammates_mark_is_told_after_a_call_and_with_the_note() {
    let Team { josh, file, note } = team("after");
    let on = josh.on();
    let paths = [crag_core::paths::slash(&file)];
    let mut told = Vec::new();
    let mut after = || moments::asked_after(on.conn, on.roots, &paths, &mut told).unwrap();
    let hit = after().unwrap();
    assert_eq!(hit["id"], note, "{hit}");
    let lines = crag_core::text::ask_lines(&hit["ask_first"]);
    assert!(lines.len() == 1 && lines[0].starts_with(LINE), "{lines:?}");
    assert_eq!(after(), None);

    let found = josh.recall(json!({ "query": "tax at checkout" }));
    let text = crag_core::text::recall_hits(&found);
    assert!(text.contains(LINE), "{text}");
    let text = crag_core::text::whole_note(&whole(&josh, note));
    assert!(text.contains(&format!("\n{LINE}")), "{text}");
    // Josh cannot take it back, whatever he types.
    let tool = Harness::parse("claude-code").unwrap();
    typed(&josh, tool, "s1", "stop asking me first", Some(OPERATOR));
    let reply = asks_on(&josh, tool, None, note, false);
    assert_eq!(reply, "Only Emily Carter can take that back.");
}
