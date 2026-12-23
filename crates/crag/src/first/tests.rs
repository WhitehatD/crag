use super::*;

#[test]
fn a_rough_number_is_shown_as_one() {
    assert_eq!(round(25_412, 2), 26_000);
    assert_eq!(round(50_000, 2), 50_000);
    assert_eq!(round(301_234, 1), 400_000);
    assert_eq!(round(1_101_234, 2), 1_200_000);
    assert_eq!(round(7, 2), 7);
    assert_eq!(round(0, 2), 0);
}

#[test]
fn a_file_is_read_however_a_shell_wrote_it() {
    let dir = std::env::temp_dir().join(format!("crag-first-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("part-1.json");
    let text = r#"[{"from":"1.1","headline":"Zoë prefers tabs"}]"#;
    let wide: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    for bytes in [
        text.as_bytes().to_vec(),
        [b"\xEF\xBB\xBF", text.as_bytes()].concat(),
        [&[0xFF, 0xFE][..], &wide].concat(),
        format!("{{\"notes\": {text}}}").into_bytes(),
    ] {
        std::fs::write(&path, bytes).unwrap();
        let notes = notes_in(&path).unwrap();
        assert_eq!(notes[0]["headline"], "Zoë prefers tabs");
    }
    std::fs::write(&path, "[]").unwrap();
    assert!(notes_in(&path).unwrap().is_empty(), "nothing worth a note");
    for bad in ["", "nonsense", "3", "{\"from\": 1}"] {
        std::fs::write(&path, bad).unwrap();
        let why = format!("{:#}", notes_in(&path).unwrap_err());
        assert!(why.starts_with("reading the notes in "), "{why}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn what_was_refused_is_said_with_where_it_goes() {
    let got = json!({
        "saved": [{"id": 12, "headline": "Releases go out with make ship"}],
        "refused": [{"nth": 2, "subject": "a b", "why": "subject has ' '"}],
        "without": ["gone.txt"],
        "again": false, "finished": false, "text": "First notes, part 2 of 3.",
    });
    let text = saved_words(&got, 1, "crag", "/tmp/f");
    assert!(
        text.starts_with("Part 1 is saved with 1 note.\n  #12 Releases go out with make ship\n")
    );
    assert!(text.contains("  note 2, a b: subject has ' '\n"), "{text}");
    assert!(text.contains("goes into the file of the next part."));
    assert!(text.contains("git does not know here: gone.txt"));
    assert!(text.ends_with("\nFirst notes, part 2 of 3."));
    let last = json!({ "saved": [], "refused": [], "finished": true, "notes": 13 });
    let text = saved_words(&last, 3, "crag", "/tmp/f");
    assert!(text.contains("That makes 13 first notes now."), "{text}");
    assert!(text.contains("`crag first-notes undo`"));
    assert!(text.contains("`crag first-notes show` shows them whole"));
    let again = json!({ "again": true, "text": "First notes, part 2 of 3." });
    let text = saved_words(&again, 1, "crag", "/tmp/f");
    assert!(text.starts_with("Part 1 was saved before, here or in another window."));
}

#[test]
fn notes_are_shown_whole_and_nothing_in_them_passes_for_the_lines_around() {
    let note = |id: i64| ledger::Note {
        id,
        reading: 1,
        project: Some("shop".into()),
        headline: format!("Note {id}"),
        story: "The first line.\n\n#9, shop\nThe last line.".into(),
        harness: "codex".into(),
        happened_on: "2026-12-03".into(),
        replaced: false,
    };
    let all = [note(1), note(2)];
    let text = whole(&all, &[2]).unwrap();
    assert_eq!(
        text,
        "#2, shop\nNote 2\n\n  The first line.\n\n  #9, shop\n  The last line.\n\n"
    );
    assert_eq!(
        whole(&all, &[]).unwrap().matches("The last line.").count(),
        2
    );
    assert!(whole(&all, &[3]).is_err());
}

#[test]
fn much_more_is_more_than_half_as_much_again() {
    assert!(!has_grown(10_000, 9_000));
    assert!(!has_grown(10_000, 15_000));
    assert!(has_grown(10_000, 15_001));
}

#[cfg(unix)]
#[test]
fn the_folder_for_the_notes_is_this_accounts_alone() {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!("crag-first-own-{}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    let folder = base.join("crag-first-1");
    own_folder(&folder).unwrap();
    own_folder(&folder).unwrap();
    let mode = std::fs::metadata(&folder).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    let link = base.join("crag-first-2");
    std::os::unix::fs::symlink(&base, &link).unwrap();
    assert!(
        own_folder(&link).is_err(),
        "a link somebody put there is not followed"
    );
    let _ = std::fs::remove_dir_all(&base);
}

// --- Through the daemon

use axum::body::Body;
use axum::http::Request;
use axum::Router;
use crag_core::observe::{record_at, Observation, Seen};
use crag_core::store::stamp::{iso_of_micros, now_micros};
use http_body_util::BodyExt;
use tower::ServiceExt;

/// A daemon on a ledger with six old Codex sessions of Emily's shop.
struct Bed {
    app: Router,
    db: PathBuf,
}

impl Drop for Bed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.db.parent().unwrap());
    }
}

const DAY: u64 = 86_400_000_000;

fn bed(tag: &str, sessions: u64) -> Bed {
    let dir = std::env::temp_dir().join(format!("crag-first-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("engine.db");
    let app = crate::daemon::build(db.clone(), None).unwrap();
    let conn = Connection::open(&db).unwrap();
    for i in 0..sessions {
        for (n, (seen, text)) in [
            (
                Seen::Message,
                format!("we decided on rate {i} because the bank rounds half up"),
            ),
            (Seen::Reply, "Changed and tested.".to_string()),
        ]
        .into_iter()
        .enumerate()
        {
            let o = Observation {
                folder: "/home/emily/shop".into(),
                project: Some("shop".into()),
                harness: Some("codex".into()),
                session_id: Some(format!("s{i}")),
                said_by: (seen == Seen::Message).then(|| "operator".into()),
                seen,
                tool: None,
                subject: None,
                text,
            };
            let at = now_micros() - (i + 1) * DAY + n as u64;
            record_at(&conn, &o, &iso_of_micros(at)).unwrap();
        }
    }
    Bed { app, db }
}

async fn post(app: &Router, path: &str, body: Value) -> Value {
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

fn asked_with(more: Value) -> Value {
    let mut body = json!({
        "harness": "codex", "reader": "codex", "crag": "crag", "temp": "/tmp",
        "agreed_at": "2026-12-22T10:00:00.000000+00:00", "agreed_by": "Codex for the person",
    });
    for (k, v) in more.as_object().unwrap() {
        body[k] = v.clone();
    }
    body
}

#[tokio::test]
async fn a_reading_begins_goes_on_after_a_restart_and_is_taken_back() {
    let bed = bed("whole", 6);
    let first = post(&bed.app, "/first/begin", asked_with(json!({}))).await;
    let text = first["text"].as_str().unwrap();
    assert!(
        text.starts_with("First notes, part 1 of 1. Agreed on 22 December 2026."),
        "{text}"
    );
    assert!(
        text.contains("crag first-notes save --agent codex\n"),
        "{text}"
    );
    let folder = first["folder"].as_str().unwrap();
    assert!(text.contains(&format!("{folder}/part-1.json\n")), "{text}");
    // The daemon ends and another one starts: it stands where it was.
    let app = crate::daemon::build(bed.db.clone(), None).unwrap();
    let again = post(&app, "/first/begin", asked_with(json!({}))).await;
    assert_eq!(again, first);
    let note = json!({
        "from": "1.1", "headline": "Rates round half up", "subject": "rates.rounding",
        "story": "The bank does it so.", "files": ["src/no-such-file.rs"],
    });
    let notes = json!({ "part": 1, "notes": [note] });
    let got = post(&app, "/first/save", asked_with(notes.clone())).await;
    assert_eq!(got["finished"], true, "{got}");
    assert_eq!(got["notes"], 1);
    assert_eq!(got["without"], json!(["src/no-such-file.rs"]));
    let id = got["saved"][0]["id"].as_i64().unwrap();
    // Where it is delivered it says both dates.
    let hit = post(&app, "/recall", json!({ "query": "bank rounding rates" })).await;
    let shown = crag_core::text::recall_hits(&hit);
    assert!(shown.contains("bank"), "{shown}");
    let head = shown
        .lines()
        .find(|l| l.starts_with(&format!("#{id} ")))
        .unwrap();
    assert!(head.contains(", written afterwards on 20"), "{head}");
    assert!(head.contains(" from a Codex session of 20"), "{head}");
    let whole = post(&app, "/recall", json!({ "source_id": id })).await;
    let whole = crag_core::text::whole_note(&whole);
    assert!(
        whole.contains("first-note, written afterwards on "),
        "{whole}"
    );
    assert!(whole.contains("\nWritten afterwards on "), "{whole}");
    let undone = post(&app, "/first/undo", json!({})).await;
    assert_eq!(undone["gone"], 1, "{undone}");
    let hit = post(
        &app,
        "/recall",
        json!({ "query": "bank rounding rates", "notes_only": true }),
    )
    .await;
    assert_eq!(hit["hits"].as_array().map(Vec::len), Some(0), "{hit}");
}

#[tokio::test]
async fn two_windows_that_save_one_part_save_it_once() {
    let bed = bed("windows", 6);
    post(&bed.app, "/first/begin", asked_with(json!({}))).await;
    let save = |subject: &str| {
        let note = json!({
            "from": "1.2", "headline": "x", "subject": subject, "story": "It holds.",
        });
        post(
            &bed.app,
            "/first/save",
            asked_with(json!({ "part": 1, "notes": [note] })),
        )
    };
    let (a, b) = tokio::join!(save("rates.rounding"), save("rates.rounding"));
    let saved = |v: &Value| v["saved"].as_array().unwrap().len();
    assert_eq!(saved(&a) + saved(&b), 1, "{a}\n{b}");
}

#[tokio::test]
async fn too_little_to_read_is_no_reading() {
    let bed = bed("few", 4);
    let got = post(&bed.app, "/first/begin", asked_with(json!({}))).await;
    assert_eq!(got, json!({ "ok": true }));
    let got = post(
        &bed.app,
        "/first/save",
        asked_with(json!({ "part": 1, "notes": [] })),
    )
    .await;
    assert_eq!(got["ok"], false);
}
