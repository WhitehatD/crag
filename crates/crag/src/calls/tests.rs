//! What several calls do together.

use super::bed::{git, ids, in_folder, Bed};
use super::*;
use crag_core::Deadline;
use serde_json::json;

#[test]
fn a_declared_value_is_trimmed_bounded_and_header_safe() {
    assert_eq!(sanitise_provenance("  codex \t").as_deref(), Some("codex"));
    assert_eq!(sanitise_provenance("   "), None);
    assert_eq!(
        sanitise_provenance(&"y".repeat(300)).map(|v| v.len()),
        Some(PROVENANCE_MAX_CHARS)
    );
    assert_eq!(
        sanitise_provenance("\u{e9}diteur").as_deref(),
        Some("?diteur")
    );
}

#[test]
fn a_declared_file_is_said_as_what_git_did_to_it_and_warned_before_it_is_edited() {
    let bed = Bed::new("declared-file");
    let repo = bed.dir.join("repo");
    let hook = repo.join("src/hook.rs");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(&hook, "const WAIT: u64 = 3;\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let saved = bed.save_by(
        &in_folder(&repo),
        json!({
            "story": "The hook waits three seconds.\nrefs: none · files src/hook.rs",
            "project": "crag",
        }),
    );
    assert_eq!(saved["files"][0]["path"], "src/hook.rs", "{saved}");
    let note = saved["source_id"].as_i64().unwrap();
    let ask = json!({ "query": "hook waits three seconds", "project": "crag" });
    let quiet = bed.recall(ask.clone());
    assert!(quiet["hits"][0].get("files_since").is_none(), "{quiet}");
    std::fs::write(&hook, "const WAIT: u64 = 5;\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "wait five seconds"]);
    let found = bed.recall(ask.clone());
    let since = found["hits"][0]["files_since"][0].as_str().unwrap();
    assert!(
        since.starts_with("src/hook.rs changed since, in "),
        "{since}"
    );
    assert!(since.contains("wait five seconds"), "{since}");
    let whole = bed.recall(json!({ "source_id": note }));
    assert_eq!(whole["files_since"][0], since, "{whole}");

    let before = |file: &str, until| {
        let paths = [crag_core::paths::slash(repo.join(file))];
        moments::before(&bed.conn, bed.on().roots, &paths, &mut Vec::new(), until).unwrap()
    };
    let changed = before("src/hook.rs", Deadline::never());
    let say = crate::say::before_tool(&changed);
    assert!(
        say.contains(&format!("note #{note} is about this file")),
        "{say}"
    );
    // Another file is nobody's: nothing is said.
    let other = before("src/other.rs", Deadline::never());
    assert_eq!(crate::say::before_tool(&other), "");

    // Once the answer is due git is asked nothing more: the note is given
    // without what became of its file.
    let due = Deadline::within(std::time::Duration::ZERO);
    assert!(before("src/hook.rs", due).is_empty());
    let ask: recall::Recall = serde_json::from_value(ask).unwrap();
    let late = recall::recall(bed.on(), &Caller::default(), &ask, due).unwrap();
    assert_eq!(ids(&late.reply), [note]);
    assert!(late.reply["hits"][0].get("files_since").is_none());
}

#[test]
fn what_a_recall_showed_in_a_folder_is_what_a_save_from_it_is_checked_against() {
    let bed = Bed::new("refs-folder");
    let loan = bed.note("LOAN_LEDGER.md says ref 551203");
    let other = bed.note("the CRM uses PORT_8080_X");
    let crag = in_folder("D:/w/crag");
    let found = bed.recall_by(&crag, json!({ "query": "LOAN_LEDGER.md" }));
    assert!(ids(&found).contains(&loan), "{found}");
    // Below the folder the recall was made from counts too.
    let below = in_folder("D:/w/crag/src");
    let missing = bed.save_by(&below, json!({ "story": "LOAN_LEDGER.md moved" }));
    assert_eq!(missing["ok"], false, "{missing}");
    let error = missing["error"].as_str().unwrap();
    assert!(error.contains(&format!("#{loan}")), "{missing}");
    let none = bed.save_by(
        &below,
        json!({ "story": "LOAN_LEDGER.md now says ref 551204\nrefs: none" }),
    );
    assert_eq!(none["unreferenced"], json!([loan]), "{none}");
    let relates = |story: String| bed.save_by(&crag, json!({ "story": story }));
    let guessed = relates(format!("x\nrefs: see #{loan}, #{other}"));
    assert_eq!(guessed["unshown"], json!([other]), "{guessed}");
    // Opening a note whole shows it.
    bed.recall_by(&crag, json!({ "source_id": other }));
    let seen = relates(format!("y\nrefs: see #{other}"));
    assert_eq!(seen["unshown"], json!([]), "{seen}");
    // A note saved here, and a note a later line named, count as shown.
    let mine = seen["source_id"].as_i64().unwrap();
    let cites_mine = relates(format!("z\nrefs: builds on #{mine}"));
    assert_eq!(cites_mine["unshown"], json!([]), "{cites_mine}");
}
