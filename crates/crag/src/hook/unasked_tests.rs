//! What a session has of the notes, from a call's reply to the next prompt, and what is read
//! for it meanwhile ([`crate::calls::unasked`], [`crate::ahead`]).

use super::*;
use crate::calls::bed::Shop;
use serde_json::json;

const ASKED: &str = "on which port does the kettle in the lab listen?";

struct Desk {
    shop: Shop,
    transcript: PathBuf,
}

impl Desk {
    /// The computer of a shop with notes about something else, and what all of them mean
    /// read, where the program reads that.
    fn new(tag: &str) -> Desk {
        let shop = Shop::new(tag);
        for n in 0..30 {
            shop.note(&format!("Entry {n}: an invoice was written by hand"));
        }
        let transcript = shop.home.join("session.jsonl");
        std::fs::write(&transcript, "").unwrap();
        let desk = Desk { shop, transcript };
        desk.read();
        desk
    }

    fn read(&self) {
        let conn = self.shop.conn();
        while meant::read_some(&conn, 50, 2).unwrap() > 0 {}
    }

    fn note(&self, headline: &str) -> i64 {
        self.shop.note(headline);
        self.read();
        let last = "SELECT MAX(id) FROM insights";
        self.shop.conn().query_row(last, [], |r| r.get(0)).unwrap()
    }

    fn send(&self, event: Event, mut payload: Value) -> String {
        let crag_home = self.shop.crag_home();
        let given = Given {
            db: &self.shop.db,
            install: &crate::calls::bed::own_key,
            roots: None,
            captures: None,
            crag_home: &crag_home,
        };
        payload["session_id"] = json!("s");
        payload["cwd"] = json!(self.shop.top.to_string_lossy());
        payload["transcript_path"] = json!(self.transcript.to_string_lossy());
        let said = std::cell::RefCell::new(String::new());
        Run::new(event, Some("claude-code")).whole(&payload.to_string(), given, &|out| {
            said.replace(out.to_string());
        });
        let said = said.into_inner();
        assert!(!said.contains("hook failed"), "{said}");
        said
    }

    fn asks(&self, prompt: &str) -> String {
        let event = "UserPromptSubmit";
        self.send(
            Event::Prompt,
            json!({ "hook_event_name": event, "prompt": prompt }),
        )
    }

    fn is_shown(&self, note: i64, prompt: &str) -> bool {
        self.asks(prompt).contains(&format!("#{note} "))
    }

    fn calls(&self, tool: &str, reply: &str, by: Value) {
        let mut payload = json!({
            "hook_event_name": "PostToolUse", "tool_name": format!("mcp__crag__{tool}"),
            "tool_input": { "query": "the kettle" },
            "tool_response": [{ "type": "text", "text": reply }],
        });
        payload
            .as_object_mut()
            .unwrap()
            .extend(by.as_object().unwrap().clone());
        self.send(Event::PostTool, payload);
    }

    fn answers(&self, reply: &str) {
        let end = json!({ "hook_event_name": "Stop", "last_assistant_message": reply });
        self.send(Event::Reply, end);
    }

    /// Its harness writes down that the context was folded, at this moment.
    fn folds(&self) {
        let line = json!({
            "type": "system", "subtype": "compact_boundary", "content": "Conversation compacted",
            "timestamp": stamp::utcnow_iso(),
        });
        let mut file = std::fs::File::options()
            .append(true)
            .open(&self.transcript)
            .unwrap();
        writeln!(file, "{line}").unwrap();
    }
}

const KETTLE: &str = "The kettle in the lab listens on port 5433, not 5432";

#[test]
fn what_a_recall_gave_the_words_of_is_not_said_again_and_a_number_alone_gives_nothing() {
    let desk = Desk::new("unasked-recall");
    let kettle = desk.note(KETTLE);
    let words = format!("Dated notes, best first.\n#{kettle} shop 2026-12-01: {KETTLE}\n  more");
    // What a subagent reads in the same session its agent has not read.
    desk.calls("recall", &words, json!({ "agent_id": "a1" }));
    desk.calls(
        "recall",
        &format!("#7: tea at four\n  see #{kettle}"),
        json!({}),
    );
    assert!(desk.is_shown(kettle, ASKED));
    let desk = Desk::new("unasked-recall-2");
    assert_eq!(desk.note(KETTLE), kettle);
    desk.calls("recall", &words, json!({}));
    assert!(!desk.is_shown(kettle, ASKED));
    // Named, it is said all the same.
    assert!(desk.is_shown(kettle, &format!("is #{kettle} still right?")));
}

#[test]
fn what_the_session_saved_is_not_said_to_it_until_its_context_is_folded() {
    let desk = Desk::new("unasked-saved");
    let kettle = desk.note(KETTLE);
    desk.calls("save", &format!("Saved #{kettle} in shop."), json!({}));
    assert!(!desk.is_shown(kettle, ASKED));
    // At the prompt right after, with no turn's end between.
    desk.folds();
    assert!(desk.is_shown(kettle, ASKED));
    assert!(!desk.is_shown(kettle, ASKED), "it was, since");
    // While a turn went on: what was read after the fold is in front of the agent.
    desk.folds();
    desk.answers("Done.");
    let words = format!("#{kettle} shop 2026-12-01: {KETTLE}");
    desk.calls("recall", &words, json!({}));
    assert!(!desk.is_shown(kettle, ASKED));
    desk.folds();
    desk.answers("Done again.");
    assert!(desk.is_shown(kettle, ASKED));
    let now = session::read(&desk.shop.conn(), "s")
        .unwrap()
        .unwrap()
        .state;
    assert!(now.folds.last > 0);
    assert_eq!(
        now.folds.looked,
        std::fs::metadata(&desk.transcript).unwrap().len()
    );
}

#[cfg(feature = "vectors")]
#[test]
fn a_short_prompt_is_held_against_the_reply_that_was_read_before_it() {
    let desk = Desk::new("unasked-reply");
    let shop = &desk.shop;
    let teapot = desk.note("The team agreed that the pot for tea is painted in green");
    desk.answers("Shall I paint the teapot green, as everybody wanted?");
    let row = || session::read(&shop.conn(), "s").unwrap().unwrap();
    assert_eq!(row().meant, None, "a hook does not read it itself");
    assert!(crate::ahead::reply(&shop.conn(), &shop.crag_home(), "s").unwrap());
    let read = row().meant.unwrap();
    assert!(desk.is_shown(teapot, "yes, do that"));
    assert_eq!(row().meant.unwrap(), read, "a prompt leaves it");
    desk.answers("It is green.");
    assert_eq!(row().meant, None, "that of the last reply only");
}

/// Where crag leaves a session alone no reply of it is read, and none that was is kept.
#[cfg(feature = "vectors")]
#[test]
fn nothing_is_read_of_a_session_that_is_left_alone() {
    let desk = Desk::new("unasked-alone");
    let (conn, home) = (desk.shop.conn(), desk.shop.crag_home());
    desk.answers("The first answer of this session.");
    assert!(crate::ahead::reply(&conn, &home, "s").unwrap());
    let what = forget::What::Session("s".into());
    let install = crate::calls::bed::own_key(&desk.shop.db);
    forget::forget(&conn, &install, &home, &what, false).unwrap();
    assert_eq!(count_meant(&conn), 0);
    // A hook that comes late, and a reading that was on its way.
    desk.answers("Another answer of this session.");
    assert!(!crate::ahead::reply(&conn, &home, "s").unwrap());
    assert_eq!(count_meant(&conn), 0);
}

#[cfg(feature = "vectors")]
fn count_meant(conn: &Connection) -> i64 {
    let sql = "SELECT COUNT(*) FROM session_now WHERE meant IS NOT NULL";
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}
