use super::*;
use crate::calls::bed::{ids, in_session, Bed};
use crate::calls::{moments, Refused};

#[test]
fn a_hit_delivers_the_fragment_that_carries_the_query_not_how_the_note_opens() {
    let bed = Bed::new("hit-fragment");
    let opening =
        "The render batch ran on the rented instance with the usual graph and prompts. ".repeat(6);
    let approved =
        "Then the operator approved the wide hallway blend and rejected the stock blend.";
    let story = format!("{opening}{approved} {opening}");
    let saved = bed.save(json!({ "story": story, "headline": "h", "subject": "t.s13" }));
    assert_eq!(saved["ok"], true, "{saved}");
    let r = bed.recall(json!({ "query": "operator approved hallway blend rejected stock" }));
    let shown = r["hits"][0]["story"].as_str().unwrap();
    assert!(shown.contains("approved the wide hallway blend"), "{shown}");
    assert!(shown.starts_with("..."), "{shown}");
    assert!(shown.chars().count() <= 330, "{}", shown.chars().count());
}

#[test]
fn the_newest_note_of_a_subject_is_delivered_with_the_older_said_under_it() {
    let bed = Bed::new("subject");
    let r = bed.save(json!({ "story": "x", "headline": "h", "subject": "no spaces allowed" }));
    assert!(r["error"].as_str().unwrap().contains("subject has"), "{r}");
    // The agent writes about its own note only: no refs, no files.
    let old = bed.save(json!({
        "story": "The user wears a smartwatch every day to track sleep.",
        "headline": "wears a smartwatch", "subject": "User.Wearable_Device"
    }));
    let old = old["source_id"].as_i64().unwrap();
    let new = bed.save(json!({
        "story": "Apprenticing as a carpenter, the ring tracker sits on the shelf.",
        "headline": "wears a ring tracker now", "subject": "user.wearable_device"
    }));
    let new = new["source_id"].as_i64().unwrap();
    // A query that only finds the old note is answered with the new one,
    // the old one said under it.
    let found = bed.recall(json!({ "query": "smartwatch sleep" }));
    let first = &found["hits"][0];
    assert_eq!(first["id"], new, "{found}");
    assert_eq!(first["stood_in_for"], old, "{first}");
    assert_eq!(first["earlier_on_subject"][0]["id"], old, "{first}");
    assert!(
        !ids(&found).contains(&old),
        "the old note is not shown beside the new one: {found}"
    );
    let text = crag_core::text::recall_hits(&found);
    assert!(
        text.contains(" [user.wearable_device]: wears a ring tracker now\n"),
        "{text}"
    );
    assert!(text.contains(&format!("\n  was #{old} (")), "{text}");
}

#[test]
fn a_prompt_is_answered_in_the_light_of_the_reply_and_the_record() {
    let bed = Bed::new("reply-and-record");
    bed.note("the kettle is blue");
    let teapot = bed.note("the teapot is green");
    let backups = bed.note("backups run at night");
    let first = |ask: Value| ids(&bed.recall(ask)).first().copied();
    let yes = "yes, do that";
    let reply = format!("{yes}\nShall I paint the teapot?");
    assert_eq!(
        first(json!({ "query": yes, "with_reply": reply })),
        Some(teapot)
    );
    assert_eq!(
        first(json!({ "query": yes, "record": "nightly backups" })),
        Some(backups)
    );
}

#[test]
fn a_note_is_found_by_its_words_and_one_that_shares_none_is_not() {
    let bed = Bed::new("ranking-words");
    let port = bed.note("the daemon binds loopback port 8786");
    bed.note("the teapot is green, as agreed");
    bed.note("nothing about it at all");
    let r = bed.recall(json!({ "query": "zebra crossing" }));
    assert!(ids(&r).is_empty(), "{r}");
    let r = bed.recall(json!({ "query": "which port does the daemon bind" }));
    assert_eq!(ids(&r)[0], port, "{r}");
}

#[test]
fn one_recall_spans_every_project_and_ranks_the_callers_first() {
    let bed = Bed::new("recall-scope");
    let crag = bed.note_in(Some("crag"), "crag: the daemon binds loopback port 8786");
    let infra = bed.note_in(
        Some("infra"),
        "infra: the daemon binds loopback behind the VPS firewall",
    );
    let shop = bed.note_in(Some("shop"), "shop: the daemon binds loopback in docker");
    let nowhere = bed.note("everywhere: a daemon binds loopback only, never 0.0.0.0");
    let ask = |project: Option<&str>, projects: Value| {
        let query = "daemon binds loopback";
        bed.recall(json!({ "query": query, "project": project, "projects": projects }))
    };

    // Two projects in one call: both, and the project-less note, ranked
    // above the third project's, which is still found. One ranking, one
    // `elapsed_ms`.
    let r = ask(None, json!(["crag", "infra"]));
    let got = ids(&r);
    for id in [crag, infra, nowhere] {
        assert!(got.contains(&id), "{r}");
    }
    assert_eq!(got.last(), Some(&shop), "{r}");
    assert_eq!(r["projects"], json!(["crag", "infra"]), "{r}");
    assert!(
        r["project"].is_null(),
        "several projects name no single one: {r}"
    );
    assert!(r["elapsed_ms"].is_number(), "{r}");

    // `projects` outranks `project`; blanks are dropped; one name is
    // still reported as `project`.
    let r = ask(Some("shop"), json!(["", "crag", " "]));
    let got = ids(&r);
    let at = |id| got.iter().position(|g| *g == id);
    assert!(at(crag) < at(shop), "{r}");
    assert_eq!(r["project"], "crag", "{r}");
    assert_eq!(r["projects"], json!(["crag"]), "{r}");

    // All blank: every project.
    let r = ask(None, json!([""]));
    assert_eq!(ids(&r).len(), 4, "{r}");
    assert_eq!(r["projects"], json!([]), "{r}");
}

#[test]
fn a_recall_writes_nothing_and_says_which_notes_it_showed() {
    let bed = Bed::new("recall-reads");
    let kettle = bed.note("the kettle is blue");
    let leak = bed.note("the kettle leaks");
    let story = format!("the kettle is mended\nrefs: builds on #{leak}");
    let mended = bed.save(json!({ "story": story }))["source_id"].clone();
    let mended = mended.as_i64().unwrap();
    // A connection that cannot write answers every shape of recall.
    let store = crag_core::store::Store::open_readonly(&bed.db).unwrap();
    let roots = crag_core::store::DeviceRoots::load(None);
    let on = Ledger {
        conn: store.conn(),
        roots: &roots,
    };
    let answer = |ask: Value| {
        let ask: Recall = serde_json::from_value(ask).unwrap();
        recall(on, &in_session("s1"), &ask, Deadline::never())
    };
    let mut shown = answer(json!({ "query": "kettle" })).unwrap().shown;
    shown.sort_unstable();
    shown.dedup();
    assert_eq!(shown, [kettle, leak, mended]);
    // The caller that says itself what it showed is told of none.
    let quiet = answer(json!({ "query": "kettle", "reports_shown": true })).unwrap();
    assert!(quiet.shown.is_empty() && !ids(&quiet.reply).is_empty());
    // One note whole shows the notes named under it too.
    let whole = answer(json!({ "source_id": leak })).unwrap();
    assert_eq!(whole.shown, [leak, mended]);
    assert_eq!(whole.reply["later"][0]["id"], mended);
    for wrong in [
        json!({}),
        json!({ "source_id": 99 }),
        json!({ "session": "nobody" }),
        json!({ "query": "kettle", "source_id": kettle }),
    ] {
        assert!(answer(wrong).unwrap_err().is::<Refused>());
    }
}

#[test]
fn a_note_this_session_was_shown_is_marked_and_not_given_whole_again() {
    let bed = Bed::new("recall-again");
    let first = bed.note("the kettle is blue");
    let second = bed.note("the kettle leaks");
    let block = moments::Delivered {
        session_id: "s1".into(),
        notes: vec![first],
        ..Default::default()
    };
    let by = in_session("s1");
    moments::delivered(&bed.conn, &by, &block).unwrap();
    let r = bed.recall_by(&by, json!({ "query": "kettle", "full": 1 }));
    let hit = |id: i64| {
        let hits = r["hits"].as_array().unwrap();
        hits.iter().find(|h| h["id"] == id).unwrap()
    };
    assert_eq!(hit(first)["shown"], true);
    assert_eq!(hit(first)["story"], "", "passed over, and not counted");
    assert!(hit(second)["story"].as_str().unwrap().contains("leaks"));
}

#[test]
fn a_sessions_record_is_what_was_said_and_done_in_it() {
    let bed = Bed::new("recall-session");
    let seen = json!({
        "folder": "/w/kitchen", "seen": "message", "text": "paint the teapot",
        "session_id": "s1", "harness": "codex", "said_by": crag_core::observe::OPERATOR,
    });
    let seen = serde_json::from_value(seen).unwrap();
    moments::observe(&bed.conn, &seen).unwrap();
    let r = bed.recall(json!({ "session": "s1" }));
    assert_eq!(r["harness"], "codex", "{r}");
    assert!(r["said"].to_string().contains("paint the teapot"), "{r}");
}

/// A session, a message or an answer a line, in `/w/kitchen`.
fn lived(bed: &Bed, session: &str, lines: &[(&str, &str)]) {
    let now = crag_core::session::Now {
        session: session.into(),
        folder: "/w/kitchen".into(),
        ..Default::default()
    };
    crag_core::session::write(&bed.conn, &now).unwrap();
    for (seen, text) in lines {
        let seen = json!({
            "folder": "/w/kitchen", "seen": seen, "text": text, "session_id": session,
            "harness": "codex",
        });
        moments::observe(&bed.conn, &serde_json::from_value(seen).unwrap()).unwrap();
    }
}

#[test]
fn the_question_an_agent_is_answering_comes_after_what_it_finds() {
    let bed = Bed::new("recall-own-question");
    lived(
        &bed,
        "s1",
        &[("message", "is the teapot green"), ("reply", "Green.")],
    );
    lived(&bed, "s2", &[("message", "what color has the teapot")]);
    let ask = json!({ "query": "teapot color", "limit": 1 });
    let says = |found: &Value, n: usize, what: &str| found["seen"][n].to_string().contains(what);
    // One more than was asked for, so it is in the place of nothing. A session that ended
    // before it answered is found by it.
    let first = bed.recall(ask.clone());
    assert!(
        says(&first, 0, "green") && says(&first, 1, "what color"),
        "{first}"
    );
    lived(&bed, "s2", &[("reply", "I'll look.")]);
    let after = bed.recall(ask.clone());
    assert!(
        says(&after, 0, "what color"),
        "once answered it is the past: {after}"
    );
    while crag_core::index::seen::fold(&bed.conn, 1).unwrap() {}
    let packed = bed.recall(ask);
    assert!(says(&packed, 0, "what color"), "packed too: {packed}");
}

#[test]
fn a_thing_seen_is_opened_whole_by_the_number_it_is_given_with() {
    let bed = Bed::new("recall-moment");
    let filler = "The walls were measured again and nothing was wrong with them. ".repeat(20);
    let long = format!("{filler}The teapot is painted green, not blue. {filler}The end.");
    lived(&bed, "s1", &[("message", &long), ("reply", "Yes.")]);
    let found = bed.recall(json!({ "query": "teapot painted" }));
    let text = crag_core::text::recall_hits(&found);
    let line = text.lines().find(|l| l.starts_with('-')).unwrap();
    assert!(line.contains("painted green, not blue"), "{text}");
    // The best is given with what stands around it.
    assert!((500..800).contains(&line.len()), "{}: {line}", line.len());
    let number: i64 = line.split(' ').next().unwrap().parse().unwrap();
    let whole = bed.recall(json!({ "source_id": number }));
    let text = crag_core::text::moment(&whole["moment"]);
    assert!(text.contains(long.trim_end()), "{text}");
    assert!(text.contains("in session s1"), "{text}");
    let none = bed.recall(json!({ "source_id": -999 }));
    assert_eq!(none["error"], "nothing seen has the number -999");
}

#[test]
fn a_session_is_opened_by_the_start_of_its_id_and_searched_by_a_query() {
    let bed = Bed::new("recall-start");
    let answer = "The teapot is green now. The kettle comes next.";
    lived(
        &bed,
        "9f1c-1",
        &[("message", "paint the teapot"), ("reply", answer)],
    );
    lived(&bed, "9f1c-2", &[("message", "the teapot leaks")]);
    lived(&bed, "77ab-1", &[("message", "sell the teapot")]);

    let r = bed.recall(json!({ "session": "`77ab`" }));
    assert_eq!(r["session"], "77ab-1", "{r}");
    let r = bed.recall(json!({ "session": "9f1c" }));
    let both = "more than one session begins with \"9f1c\": 9f1c-1, 9f1c-2";
    assert_eq!(r["error"], both);
    let text = crag_core::text::session(&bed.recall(json!({ "session": "9f1c-1" })));
    let last = "Where it left off:\n  - answered last: \"The teapot is green now. The kettle comes next.\"";
    assert!(text.contains(last), "{text}");
    assert!(
        !text.contains("asked last"),
        "said in the list above: {text}"
    );

    let r = bed.recall(json!({ "session": "9f1c-2", "query": "teapot" }));
    let seen = r["seen"].as_array().unwrap();
    assert_eq!(seen.len(), 1, "of that session alone: {r}");
    assert!(seen[0]["snippet"].as_str().unwrap().contains("leaks"));
    // Where nothing of it has the words, what it was is still an answer.
    let r = bed.recall(json!({ "session": "9f1c-2", "query": "carburettor" }));
    assert_eq!(r["session"], "9f1c-2", "{r}");
}

#[test]
fn a_search_that_names_no_number_gives_three_more_notes_a_line_each() {
    let bed = Bed::new("more");
    for k in 0..10 {
        let r = bed.save(json!({
            "story": format!("The warehouse export number {k} runs before the reports."),
            "headline": format!("warehouse export {k}"), "subject": format!("warehouse.export-{k}")
        }));
        assert_eq!(r["ok"], true, "{r}");
    }
    let more = |r: &Value| -> Vec<i64> {
        let list = r["more"].as_array().unwrap();
        list.iter().filter_map(|h| h["id"].as_i64()).collect()
    };
    let plain = bed.recall(json!({ "query": "warehouse export" }));
    let eight = bed.recall(json!({ "query": "warehouse export", "limit": 8 }));
    assert_eq!(ids(&plain), ids(&eight)[..5]);
    assert_eq!(more(&plain), ids(&eight)[5..]);
    // Who says how many gets that many.
    assert!(more(&eight).is_empty(), "{eight}");
    let text = crag_core::text::recall_hits(&plain);
    let line = plain["more"][0]["headline"].as_str().unwrap();
    assert!(text.contains(&format!(": {line}\n")), "{text}");
    let notes = text.lines().filter(|l| l.starts_with('#')).count();
    assert_eq!(notes, 8, "{text}");
}
