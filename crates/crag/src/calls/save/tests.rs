use super::*;
use crate::calls::bed::{git, ids, in_folder, in_session, Bed};
use rusqlite::params;

/// `notes` as shown to session `sid` before.
fn shown(bed: &Bed, sid: &str, notes: &[i64]) {
    for n in notes {
        let sql = "INSERT INTO notes_shown (session_id, note_id, shown_at) VALUES (?1, ?2, ?3)";
        let at = format!("2026-11-26T10:00:0{n}");
        bed.conn.execute(sql, params![sid, n, at]).unwrap();
    }
}

/// The note that replaced `id`, and what `id` stands as.
fn standing(bed: &Bed, id: i64) -> (Option<i64>, String) {
    let sql = "SELECT superseded_by, status FROM insights WHERE id = ?1";
    let row = bed
        .conn
        .query_row(sql, [id], |r| Ok((r.get(0)?, r.get(1)?)));
    row.unwrap()
}

/// Why a save was refused.
fn error(told: &Value) -> &str {
    let why = told["error"].as_str();
    why.unwrap_or_else(|| panic!("not refused: {told}"))
}

const NOTES: &str = "SELECT COUNT(*) FROM insights";

#[test]
fn a_save_needs_a_story_or_a_source_id_and_never_both() {
    let bed = Bed::new("save-shape");
    error(&bed.save(json!({ "checks": [] })));
    error(&bed.save(json!({ "story": "x", "source_id": 1 })));
    let missing = bed.save(json!({ "source_id": 999_999 }));
    assert!(error(&missing).contains("999999"), "{missing}");
    let there = bed.note("the kettle is blue");
    let named = bed.save(json!({ "source_id": there }));
    assert_eq!(
        (&named["ok"], &named["created"], &named["source_id"]),
        (&json!(true), &json!(false), &json!(there)),
        "{named}"
    );
    assert_eq!(bed.count(NOTES), 1);
}

#[test]
fn a_story_without_a_refs_line_is_refused_naming_what_the_session_was_shown() {
    let bed = Bed::new("refs-missing");
    let a = bed.note("LOAN_LEDGER.md ref 551203");
    shown(&bed, "s1", &[a]);
    let s1 = in_session("s1");
    let refused = bed.save_by(
        &s1,
        json!({ "story": "LOAN_LEDGER.md moved; supersedes #1 in prose" }),
    );
    assert!(error(&refused).contains("no refs line"), "{refused}");
    let was_shown = format!("This session was shown #{a}.");
    assert!(error(&refused).contains(&was_shown), "{refused}");
    let made_up = bed.save_by(&s1, json!({ "story": "x\nrefs: see #999999" }));
    assert!(error(&made_up).contains("no note #999999"), "{made_up}");
    assert_eq!(bed.count(NOTES), 1, "a refused save stores nothing");
    let attempts: Vec<String> = bed
        .conn
        .prepare("SELECT outcome FROM save_attempts ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(attempts, ["none", "refused_no_line", "refused_bad_ref"]);
}

#[test]
fn a_refs_line_is_recorded_as_edges_and_supersedes_replaces() {
    let bed = Bed::new("refs-edges");
    let old = bed.note("the deadline is 3 Dec");
    let base = bed.note("the loan exists");
    let s1 = in_session("s1");
    let story = format!("the deadline is 7 Dec\nrefs: supersedes #{old} · builds on #{base}");
    let new = bed.save_by(&s1, json!({ "story": story }));
    assert_eq!(new["ok"], true, "{new}");
    assert_eq!(new["superseded"], old, "{new}");
    assert_eq!(
        new["refs"],
        json!([
            { "relation": "supersedes", "id": old },
            { "relation": "builds_on", "id": base },
        ])
    );
    let new = new["source_id"].as_i64().unwrap();
    assert_eq!(standing(&bed, old), (Some(new), "superseded".into()));
    let edges = format!("SELECT COUNT(*) FROM note_refs WHERE note_id = {new}");
    assert_eq!(bed.count(&edges), 2);
    // Words are not a relation: a prose "supersedes" under `refs: none`
    // replaces nothing.
    let story = format!("this supersedes #{base} in words\nrefs: none");
    let prose = bed.save_by(&s1, json!({ "story": story }));
    assert_eq!(prose["ok"], true, "{prose}");
    assert!(prose["superseded"].is_null(), "{prose}");
    // An argument and the line that disagree are refused.
    let story = format!("y\nrefs: supersedes #{base}");
    error(&bed.save_by(&s1, json!({ "story": story, "supersedes": new })));
    // The argument is enough where the line names none.
    let story = "the loan is paid\nrefs: none";
    let alone = bed.save_by(&s1, json!({ "story": story, "supersedes": base }));
    assert_eq!(alone["superseded"], base, "{alone}");
}

#[test]
fn refs_none_after_being_shown_notes_is_said_back_with_all_of_them() {
    let bed = Bed::new("refs-none");
    let loan = bed.note("LOAN_LEDGER.md says ref 551203");
    let other = bed.note("the CRM uses PORT_8080_X");
    shown(&bed, "s1", &[loan, other]);
    let saved = bed.save_by(
        &in_session("s1"),
        json!({ "story": "LOAN_LEDGER.md now says ref 551204\nrefs: none" }),
    );
    assert_eq!(saved["ok"], true, "{saved}");
    // crag does not judge which shown note is related: it says them all.
    assert_eq!(saved["unreferenced"], json!([other, loan]), "{saved}");
}

#[test]
fn a_save_naming_no_project_is_scoped_to_where_the_caller_stands() {
    let bed = Bed::new("cwd-scope");
    let repo = bed.dir.join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q"]);
    // The project's root, the way a real device learns one: a session was once
    // seen standing in it.
    bed.conn
        .execute(
            "INSERT INTO session_meta (session_uuid, project, cwd, started_at, last_seen_at)
             VALUES ('s', 'widget', ?1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [crag_core::paths::slash(&repo)],
        )
        .unwrap();
    let project = |folder: &std::path::Path| {
        let note = json!({ "story": "a note saved from inside\nrefs: none" });
        bed.save_by(&in_folder(folder), note)["project"].clone()
    };
    assert_eq!(project(&repo.join("src")), "widget");
    // Not a repository, and not a workspace directory above one either:
    // a plain folder, which is a project of its own, named after it.
    let name = format!("crag-cwd-elsewhere-{}", std::process::id());
    let elsewhere = std::env::temp_dir().join(&name);
    std::fs::create_dir_all(&elsewhere).unwrap();
    assert_eq!(project(&elsewhere), json!(name));
}

#[test]
fn a_structured_save_declares_every_close_note_and_files_git_can_follow() {
    let bed = Bed::new("structured-save");
    let repo = bed.dir.join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("src/a.rs"), "fn a() {}\n").unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "a"]);
    let none = || json!([]);
    let save = |story: &str, subject: &str, refs: Value, files: Value| {
        let ask = json!({
            "story": story, "headline": "h", "subject": subject, "refs": refs, "files": files,
        });
        bed.save_by(&in_folder(&repo), ask)
    };

    // The schema is refused when broken: a refs line in the story, a
    // relation that is not one of the four.
    let story = "the coffee ratio is one tablespoon per six ounces of water";
    let r = save(&format!("{story}\nrefs: none"), "t.s2", none(), none());
    assert!(error(&r).contains("refs line"), "{r}");
    let wrong = json!([{ "note": 1, "rel": "supersedes" }]);
    let r = save(story, "t.s3", wrong, none());
    assert!(error(&r).contains("not a relation"), "{r}");
    // A file git cannot follow is refused; one it can is recorded, once
    // however it is spelled.
    let r = save(story, "t.s4", none(), json!(["src/nope.rs"]));
    assert!(error(&r).contains("no file of a git repository"), "{r}");
    let twice = json!(["src/a.rs", "src\\a.rs"]);
    let old = save(story, "t.s5", none(), twice);
    let recorded = json!([{ "path": "src/a.rs", "missing": false }]);
    assert_eq!(old["files"], recorded, "{old}");
    let old = old["source_id"].as_i64().unwrap();

    // Declared, it is saved, and the old value is quoted under it.
    let now = "the coffee ratio is now eight ounces per tablespoon of water";
    let replaces = json!([{ "note": old, "rel": "replaces" }]);
    let r = save(now, "t.s6", replaces, none());
    assert_eq!(r["superseded"], old, "{r}");
    // unrelated is recorded and never delivered as a relation.
    let third = "the coffee ratio for cold brew is one tablespoon per eight ounces of water";
    let new = r["source_id"].as_i64().unwrap();
    let unrelated = json!([{ "note": new, "rel": "unrelated" }]);
    let r = save(third, "t.s7", unrelated, none());
    assert_eq!(r["ok"], true, "{r}");
    let declared = "SELECT COUNT(*) FROM note_refs WHERE declared_at IS NOT NULL";
    assert_eq!(bed.count(declared), 2);
    let later = crag_core::later::later(&bed.conn, new, 5).unwrap();
    assert!(later.is_empty());
    // A rebuild derives text edges again and keeps declared ones.
    crag_core::later::rebuild_edges(&bed.conn).unwrap();
    assert_eq!(bed.count(declared), 2);
}

#[test]
fn git_that_does_not_answer_about_a_file_in_time_refuses_the_save() {
    let bed = Bed::new("save-late");
    let ask = |files: Value| -> Save {
        let ask = json!({
            "story": "The kettle is blue.", "headline": "h", "subject": "kettle.colour",
            "files": files,
        });
        serde_json::from_value(ask).unwrap()
    };
    let due = Deadline::within(std::time::Duration::ZERO);
    let by = in_folder(&bed.dir);
    let late = save(bed.on(), &bed.install, &by, &ask(json!(["src/a.rs"])), due).unwrap_err();
    assert!(late.is::<Refused>());
    assert!(late.to_string().contains("nothing was saved"), "{late}");
    assert_eq!(bed.count(NOTES), 0);
    // A note that names no file has nothing to wait for.
    save(bed.on(), &bed.install, &by, &ask(json!([])), due).unwrap();
    assert_eq!(bed.count(NOTES), 1);
}

#[test]
fn refs_declared_on_a_note_that_exists_replace_the_old_one_and_keep_its_words() {
    let bed = Bed::new("declare-on");
    let old = bed.older_note("the deadline is 3 Dec");
    let new = bed.older_note("the deadline is 7 Dec");
    let replaces = json!([{ "note": old, "rel": "replaces" }]);
    // Story and files are refused alongside a note; a note must exist.
    error(&bed.save(json!({ "note": new, "story": "x", "headline": "h", "refs": replaces })));
    let r = bed.save(json!({ "note": 9999, "headline": "h", "refs": replaces }));
    assert!(error(&r).contains("no note #9999"), "{r}");
    // Refused whole: the headline beside a relation that cannot be is not kept.
    for refs in [
        json!([{ "note": 9999, "rel": "see" }]),
        json!([{ "note": new, "rel": "see" }]),
        json!([]),
    ] {
        error(&bed.save(json!({ "note": new, "headline": "h", "refs": refs })));
    }
    let named = "SELECT COUNT(*) FROM insights WHERE headline IS NOT NULL";
    assert_eq!(bed.count(named), 0);
    let r = bed.save(json!({ "note": new, "headline": "h", "subject": "t.s12", "refs": replaces }));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(bed.count(named), 1);
    assert_eq!(standing(&bed, old), (Some(new), "superseded".into()));
    let said = crag_core::later::earlier(&bed.conn, new, 5, 200, None).unwrap();
    assert_eq!(said.len(), 1);
    assert!(said[0].story.contains("3 Dec"), "{said:?}");
}

#[test]
fn a_save_without_a_headline_is_refused_and_one_with_it_is_delivered_first() {
    let bed = Bed::new("headline");
    let story = "The render batch ran on the rented instance. Then the operator approved the wide \
                 hallway blend and rejected the stock blend.";
    let r = bed.save(json!({ "story": story, "refs": [], "files": [] }));
    assert!(error(&r).contains("headline is missing"), "{r}");
    let named = |headline: &str| json!({ "story": story, "headline": headline, "subject": "render.hallway-blend" });
    let r = bed.save(named(&"x".repeat(201)));
    assert!(error(&r).contains("201 characters"), "{r}");
    let headline = "Operator approved the wide hallway blend, rejected the stock blend";
    let r = bed.save(named(headline));
    assert_eq!(r["ok"], true, "{r}");
    let found = bed.recall(json!({ "query": "hallway blend" }));
    assert_eq!(found["hits"][0]["headline"], headline);
    let text = crag_core::text::recall_hits(&found);
    assert!(text.contains(headline), "{text}");
}

#[test]
fn an_old_note_is_given_a_headline_and_subject_and_answers_by_them() {
    let bed = Bed::new("declare-subject");
    // A note saved before headlines and subjects existed.
    let old = bed.older_note("The API listens on port 9131 behind the proxy.");
    let r =
        bed.save(json!({ "note": old, "headline": "API port is 9131", "subject": "Deploy.Port" }));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["subject"], "deploy.port", "{r}");
    error(&bed.save(json!({ "note": old, "subject": "has spaces" })));
    // What was signed says what it says.
    let signed = bed.note("The proxy ends TLS.");
    let r = bed.save(json!({ "note": signed, "headline": "TLS ends at the proxy" }));
    assert!(error(&r).contains("is signed and never edited"), "{r}");
    let new = bed.save(json!({
        "story": "The API moved to port 9240 with the new proxy.",
        "headline": "API port is 9240", "subject": "deploy.port"
    }));
    let found = bed.recall(json!({ "query": "port 9131 proxy" }));
    assert_eq!(found["hits"][0]["id"], new["source_id"], "{found}");
    assert_eq!(found["hits"][0]["stood_in_for"], old, "{found}");
}

#[test]
fn a_save_joins_the_transaction_its_caller_has_open() {
    let bed = Bed::new("save-joins");
    let note = || json!({ "story": "The kettle is blue.\nrefs: none" });
    let rows = "SELECT (SELECT COUNT(*) FROM insights) + (SELECT COUNT(*) FROM note_new)
                     + (SELECT COUNT(*) FROM save_attempts)";
    bed.conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert_eq!(bed.save(note())["ok"], true);
    assert_eq!(bed.count(rows), 3);
    bed.conn.execute_batch("ROLLBACK").unwrap();
    assert_eq!(bed.count(rows), 0, "all of it, or nothing");
    bed.save(note());
    assert_eq!(bed.count(rows), 3);
}

#[test]
fn what_a_story_does_wrong_is_the_agents_to_put_right_and_nothing_is_kept() {
    let bed = Bed::new("save-fault");
    let ask = |story: &str| -> Save {
        let ask = json!({ "story": story, "headline": "h", "subject": "a.b" });
        serde_json::from_value(ask).unwrap()
    };
    let by = Caller::default();
    let empty = save(bed.on(), &bed.install, &by, &ask("  "), Deadline::never()).unwrap_err();
    assert!(empty.is::<Refused>(), "{empty:#}");
    assert_eq!(bed.count(NOTES), 0);
    // A ledger that fails is crag's own trouble, and half a note is not kept.
    bed.conn.execute_batch("DROP TABLE note_files").unwrap();
    let broken = save(
        bed.on(),
        &bed.install,
        &by,
        &ask("It is blue."),
        Deadline::never(),
    )
    .unwrap_err();
    assert!(!broken.is::<Refused>(), "{broken:#}");
    assert_eq!(bed.count(NOTES), 0);
}

#[test]
fn many_that_save_at_once_each_keep_their_notes_whole() {
    use crag_core::store::open::{open, Who};
    use crag_core::store::DeviceRoots;
    const AGENTS: i64 = 8;
    const EACH: i64 = 6;
    let bed = Bed::new("save-crowd");
    std::thread::scope(|s| {
        for agent in 0..AGENTS {
            let db = &bed.db;
            s.spawn(move || {
                let conn = &open(db, Who::Bridge).unwrap().conn;
                let roots = &DeviceRoots::load(None);
                let install = &crate::calls::bed::own_key(db);
                let by = in_session(&format!("s{agent}"));
                for n in 0..EACH {
                    let ask = json!({
                        "story": format!("Agent {agent} counted {n} spoons."),
                        "headline": "spoons", "subject": format!("spoons.{agent}"),
                    });
                    let ask: Save = serde_json::from_value(ask).unwrap();
                    save(
                        Ledger { conn, roots },
                        install,
                        &by,
                        &ask,
                        Deadline::never(),
                    )
                    .unwrap();
                }
            });
        }
    });
    for kept in [
        NOTES,
        "SELECT COUNT(*) FROM note_new",
        "SELECT COUNT(*) FROM note_origin WHERE entry IS NOT NULL",
        "SELECT COUNT(*) FROM save_attempts WHERE outcome = 'none'",
    ] {
        assert_eq!(bed.count(kept), AGENTS * EACH, "{kept}");
    }
    let found = bed.recall(json!({ "query": "how many spoons did agent 3 count" }));
    assert!(!ids(&found).is_empty(), "{found}");
}

/// A new memory loses the tables of older versions within minutes, and one that comes
/// from crag 1.0 once it is packed.
#[test]
fn a_note_replaces_another_in_a_memory_without_the_old_tables() {
    let bed = Bed::new("replaces-packed");
    let there = "SELECT COUNT(*) FROM sqlite_master WHERE name = 'checks'";
    assert_eq!(bed.count(there), 0);
    let [a, b] = ["the port is 4001", "the kettle is blue"].map(|story| bed.note(story));
    let by = |id: i64| json!([{ "note": id, "rel": "replaces" }]);
    let new = bed.save(json!({
        "story": "the port is 4002", "headline": "port 4002", "subject": "port", "refs": by(a),
    }));
    assert_eq!(new["ok"], json!(true), "{new}");
    assert_eq!(
        standing(&bed, a),
        (new["source_id"].as_i64(), "superseded".into())
    );
    // Said later of two notes that are there.
    let c = bed.note("the kettle is red");
    let said = bed.save(json!({ "note": c, "refs": by(b) }));
    assert_eq!(said["ok"], json!(true), "{said}");
    assert_eq!(standing(&bed, b), (Some(c), "superseded".into()));
}

#[test]
fn a_key_in_the_project_of_a_note_is_refused_and_kept_nowhere() {
    let bed = Bed::new("project-key");
    let key = format!("ghp_{}", "aB3dE5fG7hJ9kL1mN3pQ5rS7tU9vW1xY3zA5");
    let refused = bed.save(json!({
        "story": "x", "headline": "x is so", "subject": "x", "project": key,
    }));
    let why = error(&refused);
    assert!(
        why.contains("the project looks like a key") && !why.contains("ghp_"),
        "{why}"
    );
    assert_eq!(bed.count(NOTES), 0);
    // The kind of a note goes out with it as well.
    let kind = bed.save(json!({
        "story": "x", "headline": "x is so", "subject": "x", "type": key,
    }));
    assert_eq!(kind["ok"], json!(true), "{kind}");
    let with_key =
        "SELECT COUNT(*) FROM insights WHERE type LIKE '%ghp_%' OR project LIKE '%ghp_%'";
    assert_eq!(bed.count(with_key), 0);
}

/// Two repositories in folders of one name, and a tool whose hooks never ran there.
#[test]
fn repositories_in_folders_of_one_name_keep_their_notes_apart() {
    let bed = Bed::new("same-name");
    let there = ["a", "b"].map(|parent| {
        let dir = bed.dir.join(parent).join("api");
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        in_folder(&dir)
    });
    let port = |by: &Caller, story: &str| {
        bed.save_by(
            by,
            json!({ "story": story, "headline": story, "subject": "api.port" }),
        )
    };
    let a = port(&there[0], "the A port is 4001");
    let b = port(&there[1], "the B port is 4002");
    assert_eq!(
        (&a["project"], &b["project"]),
        (&json!("api"), &json!("b-api"))
    );
    let first = a["source_id"].as_i64().unwrap();
    assert_eq!(standing(&bed, first), (None, "active".into()));
    // Each stays what it is, and the one that is gone leaves its name to where it went.
    assert_eq!(
        port(&there[1], "the B port is 4003")["project"],
        json!("b-api")
    );
    assert_eq!(
        port(&there[0], "the A port is 4004")["project"],
        json!("api")
    );
    std::fs::create_dir_all(bed.dir.join("c")).unwrap();
    std::fs::rename(bed.dir.join("a/api"), bed.dir.join("c/api")).unwrap();
    let moved = in_folder(bed.dir.join("c/api"));
    assert_eq!(port(&moved, "the A port is 4005")["project"], json!("api"));
}
