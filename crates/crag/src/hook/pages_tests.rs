//! The page a prompt is about, from the prompt hook to `crag tidy` and back
//! ([`crag_core::pages`]).

use super::*;
use crate::calls::bed::{Shop, ASKS_HOLD, ASKS_PORT};
use serde_json::json;

/// One hook run on the computer of `shop`: what it prints.
fn hook(shop: &Shop, event: Event, harness: &str, payload: &Value) -> String {
    let crag_home = shop.crag_home();
    let given = Given {
        db: &shop.db,
        install: &crate::calls::bed::own_key,
        roots: None,
        captures: None,
        crag_home: &crag_home,
    };
    let said = std::cell::RefCell::new(String::new());
    Run::new(event, Some(harness)).whole(&payload.to_string(), given, &|out| {
        said.replace(out.to_string());
    });
    said.into_inner()
}

fn prompt(shop: &Shop, cwd: &Path, session: &str, text: &str) -> String {
    let payload = json!({
        "session_id": session, "cwd": cwd.to_string_lossy(),
        "hook_event_name": "UserPromptSubmit", "prompt": text,
    });
    hook(shop, Event::Prompt, "claude-code", &payload)
}

fn errored(shop: &Shop) -> i64 {
    let sql = "SELECT COALESCE(SUM(errored), 0) FROM harness_sightings";
    shop.conn().query_row(sql, [], |r| r.get(0)).unwrap()
}

/// A prompt as `h` sends it, built from its own declaration.
fn payload_of(h: Harness, session: &str, folder: &str, text: &str) -> Value {
    let d = h.dialect();
    let mut v = json!({});
    let mut put = |field: &str, value: Value| match field.split_once('.') {
        Some((outer, inner)) => v[outer][inner] = value,
        None => v[field] = value,
    };
    put(d.session_id_at[0], session.into());
    put(d.prompt_at[0], text.into());
    match d.cwd_at.contains(&"workspace_roots") {
        true => put("workspace_roots", json!([folder])),
        false => put(d.cwd_at[0], folder.into()),
    }
    v
}

#[test]
fn every_agent_gets_the_page_with_its_prompt_or_can_be_given_it_with_a_recall() {
    let shop = Shop::new("every");
    let folder = crag_core::paths::slash(&shop.top);
    for h in Harness::ALL {
        // Whoever speaks, the first prompt has the pages of the folder read.
        let first = payload_of(h, "first", &folder, ASKS_PORT);
        hook(&shop, Event::Prompt, h.name(), &first);
        assert!(crag_core::pages::counts(&shop.conn()).is_ok());
        shop.tidy();
        let session = format!("s-{}", h.name());
        let said = hook(
            &shop,
            Event::Prompt,
            h.name(),
            &payload_of(h, &session, &folder, ASKS_PORT),
        );
        let gets = h.dialect().prompt_context;
        assert_eq!(
            said.contains("docs/kettle.md"),
            gets,
            "{}: {said}",
            h.name()
        );
        assert_eq!(said.contains("port 5433"), gets, "{}", h.name());
        let conn = shop.conn();
        crag_core::pages::clear(&conn).unwrap();
    }
    assert_eq!(errored(&shop), 0);
}

#[test]
fn a_page_comes_beside_the_notes_and_costs_them_nothing() {
    let shop = Shop::new("beside");
    let said = prompt(&shop, &shop.top, "s0", ASKS_PORT);
    assert!(!said.contains("crag-pages"), "nothing was read yet: {said}");
    for n in 0..7 {
        shop.note(&format!(
            "The kettle of floor {n} listens on a port as well"
        ));
    }
    let without = prompt(&shop, &shop.top, "s1", ASKS_PORT);
    assert_eq!(without.matches("\n#").count(), 5, "{without}");
    shop.tidy();
    let with = prompt(&shop, &shop.top, "s2", ASKS_PORT);
    let (notes, page) = with.split_once("\n<crag-pages>\n").expect("a page");
    assert_eq!(notes.matches("\n#").count(), 5, "{notes}");
    assert!(notes.ends_with("</crag-memory>") && page.trim_end().ends_with("</crag-pages>"));
    assert!(page.contains("port 5433"), "{page}");
    // From a folder below the top it is the same.
    let below = prompt(&shop, &shop.top.join("docs"), "s3", ASKS_PORT);
    assert!(below.contains("port 5433"), "{below}");
}

#[test]
fn a_page_is_quoted_once_in_a_session() {
    let shop = Shop::new("twice");
    prompt(&shop, &shop.top, "s0", ASKS_PORT);
    shop.tidy();
    let one = prompt(&shop, &shop.top, "s1", ASKS_PORT);
    assert!(one.contains("port 5433"), "{one}");
    let two = prompt(&shop, &shop.top, "s1", ASKS_PORT);
    assert!(
        two.contains("docs/kettle.md") && !two.contains("port 5433"),
        "{two}"
    );
    assert!(two.contains("quoted to you before"));
    assert!(prompt(&shop, &shop.top, "s1", ASKS_HOLD).contains("ten minutes"));
    let another = prompt(&shop, &shop.top, "s2", ASKS_PORT);
    assert!(another.contains("port 5433"), "{another}");
    // What it goes by is no note's number.
    let shown = "SELECT COUNT(*) FROM notes_shown WHERE note_id > 0";
    let shown: i64 = shop.conn().query_row(shown, [], |r| r.get(0)).unwrap();
    assert_eq!(shown, 0);
}

#[test]
fn a_prompt_about_no_page_and_a_notice_get_none() {
    let shop = Shop::new("none");
    prompt(&shop, &shop.top, "s0", ASKS_PORT);
    shop.tidy();
    for (n, text) in ["thanks!", "try again but shorter", "", " "]
        .iter()
        .enumerate()
    {
        let said = prompt(&shop, &shop.top, &format!("n{n}"), text);
        assert!(!said.contains("crag-pages"), "{text:?}: {said}");
    }
    // What a harness puts before the prompt is not what was typed.
    let added = format!("<system-reminder>{ASKS_PORT}</system-reminder>\nthanks!");
    let said = prompt(&shop, &shop.top, "n9", &added);
    assert!(!said.contains("crag-pages"), "{said}");
}

#[test]
fn trouble_with_pages_is_silence_and_the_notes_are_there() {
    let shop = Shop::new("trouble");
    prompt(&shop, &shop.top, "s0", ASKS_PORT);
    shop.note("The kettle of the first floor listens on a port as well");
    shop.tidy();
    for (n, damage) in [
        "UPDATE page_shelf SET shelf = zeroblob(1000)",
        "UPDATE page_place SET folders = 'no list'",
        "UPDATE page_shelf SET shelf = 'text'",
        "DROP TABLE page_file",
    ]
    .iter()
    .enumerate()
    {
        shop.conn().execute_batch(damage).unwrap();
        let said = prompt(&shop, &shop.top, &format!("d{n}"), ASKS_PORT);
        assert!(said.contains("first floor"), "{damage}: {said}");
        assert!(!said.contains("failed"), "{damage}: {said}");
        if *damage != "DROP TABLE page_file" {
            shop.tidy();
            let said = prompt(&shop, &shop.top, &format!("e{n}"), ASKS_PORT);
            assert!(said.contains("port 5433"), "{damage}: {said}");
        }
    }
    assert_eq!(errored(&shop), 0);
}

#[test]
fn an_agent_that_writes_a_page_has_it_read() {
    let shop = Shop::new("writes");
    prompt(&shop, &shop.top, "s0", ASKS_PORT);
    shop.tidy();
    let tool = |name: &str, file: &str| {
        let payload = json!({
            "session_id": "s1", "cwd": shop.top.to_string_lossy(),
            "hook_event_name": "PostToolUse", "tool_name": name,
            "tool_input": { "file_path": shop.top.join(file).to_string_lossy() },
            "tool_response": {},
        });
        hook(&shop, Event::PostTool, "claude-code", &payload);
        crag_core::pages::waits(&shop.conn()).unwrap()
    };
    assert!(!tool("Read", "docs/kettle.md"));
    assert!(!tool("Edit", "src/main.rs"));
    std::fs::write(
        shop.top.join("docs/tea.md"),
        "# Tea\n\nThe tea is in the second drawer on the left, next to the sugar.\n",
    )
    .unwrap();
    assert!(tool("Write", "docs/tea.md"));
    shop.tidy();
    let said = prompt(&shop, &shop.top, "s2", "in which drawer is the tea?");
    assert!(said.contains("second drawer"), "{said}");
}

/// `~/work` can lead to another disk, and the agent names the file by it.
#[cfg(unix)]
#[test]
fn a_page_that_is_written_by_way_of_a_link_is_read() {
    let shop = Shop::new("by-link");
    let link = shop.top.with_file_name("a-link");
    std::os::unix::fs::symlink(&shop.top, &link).unwrap();
    prompt(&shop, &link, "s0", ASKS_PORT);
    shop.tidy();
    assert!(!crag_core::pages::waits(&shop.conn()).unwrap());
    let page = link.join("docs/tea.md");
    std::fs::write(&page, "# Tea\n\nThe tea is in the second drawer.\n").unwrap();
    let payload = json!({
        "session_id": "s1", "cwd": link.to_string_lossy(),
        "hook_event_name": "PostToolUse", "tool_name": "Write",
        "tool_input": { "file_path": page.to_string_lossy() },
        "tool_response": {},
    });
    hook(&shop, Event::PostTool, "claude-code", &payload);
    assert!(crag_core::pages::waits(&shop.conn()).unwrap());
}

#[test]
fn a_folder_that_only_holds_projects_has_no_pages_of_its_own() {
    let shop = Shop::new("holds");
    let other = shop.project("bakery");
    for (n, top) in [&shop.top, &other].into_iter().enumerate() {
        prompt(&shop, top, &format!("s{n}"), ASKS_PORT);
    }
    shop.tidy();
    let holds = shop.top.parent().unwrap();
    let said = prompt(&shop, holds, "s2", ASKS_PORT);
    assert!(!said.contains("crag-pages"), "{said}");
    let folders = "SELECT COUNT(*) FROM page_place";
    let folders: i64 = shop.conn().query_row(folders, [], |r| r.get(0)).unwrap();
    assert_eq!(folders, 2);
}

#[test]
fn nothing_is_read_in_a_pause_and_nothing_said_where_pages_are_off() {
    use crate::keep_cmd;
    let shop = Shop::new("off");
    let here = keep_cmd::Here {
        folder: shop.top.clone(),
        crag_home: shop.crag_home(),
        db: shop.db.clone(),
    };
    let word = |word: &str| vec![word.to_string()];
    let now = stamp::now_micros();
    prompt(&shop, &shop.top, "s0", ASKS_PORT);
    keep_cmd::pause(&[], &here, now).unwrap();
    shop.tidy();
    let counts = || crag_core::pages::counts(&shop.conn()).unwrap();
    assert_eq!(counts().pages, 0, "nothing was looked at");
    keep_cmd::resume(&[], &here, now + 1).unwrap();
    shop.tidy();
    assert_eq!((counts().pages, counts().waiting), (3, 0));

    let said = keep_cmd::pause(&word("pages"), &here, now).unwrap();
    assert!(
        said.contains("only notes") && said.contains("crag resume pages"),
        "{said}"
    );
    assert_eq!(counts().pages, 0, "what was read is erased");
    let said = prompt(&shop, &shop.top, "s1", ASKS_PORT);
    assert!(!said.contains("crag-pages"), "{said}");
    shop.tidy();
    assert_eq!(counts(), Default::default());
    assert!(keep_cmd::pause(&word("pages"), &here, now)
        .unwrap()
        .contains("off already"));
    // Everything else goes on.
    assert!(keep::load(&shop.crag_home()).runs().is_ok());

    keep_cmd::resume(&word("pages"), &here, now).unwrap();
    prompt(&shop, &shop.top, "s2", ASKS_PORT);
    shop.tidy();
    assert!(prompt(&shop, &shop.top, "s3", ASKS_PORT).contains("port 5433"));
    let said = keep_cmd::resume(&word("pages"), &here, now).unwrap();
    assert!(said.contains("not turned off"), "{said}");
}

#[test]
fn a_folder_that_is_added_to_the_list_loses_its_pages_at_once() {
    use crate::keep_cmd;
    let shop = Shop::new("added");
    prompt(&shop, &shop.top, "s0", ASKS_PORT);
    shop.tidy();
    let here = keep_cmd::Here {
        folder: shop.top.join("docs"),
        crag_home: shop.crag_home(),
        db: shop.db.clone(),
    };
    keep_cmd::keep_out(&["add".to_string()], &here).unwrap();
    assert_eq!(crag_core::pages::counts(&shop.conn()).unwrap().pages, 0);
    assert!(!prompt(&shop, &shop.top, "s1", ASKS_PORT).contains("crag-pages"));
}
