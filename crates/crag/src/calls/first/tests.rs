use super::super::bed::Bed;
use super::*;
use crag_core::observe::{record_at, Observation, Seen};
use crag_core::store::stamp::{iso_of_micros, now_micros};

const DAY: u64 = 86_400_000_000;
const AGREED: (&str, &str) = ("2026-12-22T10:00:00.000000+00:00", "Codex for the person");

/// A ledger with old Codex sessions of Emily's shop.
fn bed(tag: &str, sessions: u64) -> Bed {
    let bed = Bed::new(&format!("first-{tag}"));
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
            record_at(&bed.conn, &o, &iso_of_micros(at)).unwrap();
        }
    }
    bed
}

fn asked<T>(bed: &Bed, f: impl FnOnce(&Ask) -> T) -> T {
    let codex = Harness::parse("codex").unwrap();
    let rules = keep::load(&bed.dir);
    f(&Ask {
        of: codex,
        reader: codex,
        crag: "crag",
        temp: "/tmp",
        rules: &rules,
    })
}

fn begun(bed: &Bed) -> Option<Part> {
    asked(bed, |ask| {
        begin(&bed.conn, ask, AGREED, &Files::new()).unwrap()
    })
}

fn saved(bed: &Bed, notes: &[Value]) -> Value {
    asked(bed, |ask| {
        save(&bed.conn, &bed.install, ask, 1, notes).unwrap()
    })
}

#[test]
fn a_reading_begins_goes_on_where_it_was_and_is_taken_back() {
    let bed = bed("whole", 6);
    let first = begun(&bed).unwrap();
    let text = &first.text;
    assert!(
        text.starts_with("First notes, part 1 of 1. Agreed on 22 December 2026."),
        "{text}"
    );
    assert!(
        text.contains("crag first-notes save --agent codex\n"),
        "{text}"
    );
    let folder = &first.folder;
    assert!(text.contains(&format!("{folder}/part-1.json\n")), "{text}");
    // Another process begins it: it stands where it was.
    assert_eq!(begun(&bed).unwrap(), first);
    let note = json!({
        "from": "1.1", "headline": "Rates round half up", "subject": "rates.rounding",
        "story": "The bank does it so.", "files": ["src/no-such-file.rs"],
    });
    let got = saved(&bed, &[note]);
    assert_eq!(got["finished"], true, "{got}");
    assert_eq!(got["notes"], 1);
    assert_eq!(got["without"], json!(["src/no-such-file.rs"]));
    let id = got["saved"][0]["id"].as_i64().unwrap();
    // Where it is delivered it says from when it is.
    let ask = json!({ "query": "bank rounding rates" });
    let hits = bed.recall(ask.clone());
    let shown = crag_core::text::recall_hits(&hits);
    let head = shown
        .lines()
        .find(|l| l.starts_with(&format!("#{id} ")))
        .unwrap();
    assert!(head.contains(", from a Codex session of 20"), "{head}");
    let whole = crag_core::text::whole_note(&bed.recall(json!({ "source_id": id })));
    let first_line = whole.lines().next().unwrap();
    assert!(
        first_line.contains(", from a Codex session of 20"),
        "{whole}"
    );
    assert!(whole.contains("\nWritten afterwards on "), "{whole}");
    assert_eq!(undo(&bed.conn, &bed.install, &[]).unwrap(), 1);
    assert_eq!(super::super::bed::ids(&bed.recall(ask)), [0i64; 0]);
}

#[test]
fn two_windows_that_save_one_part_save_it_once() {
    let bed = bed("windows", 6);
    begun(&bed).unwrap();
    let note = json!({
        "from": "1.2", "headline": "x", "subject": "rates.rounding", "story": "It holds.",
    });
    let both = [
        saved(&bed, std::slice::from_ref(&note)),
        saved(&bed, &[note]),
    ];
    let count = |v: &Value| v["saved"].as_array().unwrap().len();
    assert_eq!(count(&both[0]) + count(&both[1]), 1, "{both:?}");
}

#[test]
fn too_little_to_read_is_no_reading() {
    let bed = bed("few", 4);
    assert_eq!(begun(&bed), None);
    let got = asked(&bed, |ask| save(&bed.conn, &bed.install, ask, 1, &[]));
    assert_eq!(got.unwrap_err().to_string(), "no reading has begun");
}

/// The rules are asked when a part is shown and not when the sessions were recorded.
#[test]
fn what_a_person_forgot_since_is_not_shown() {
    let bed = bed("forgot", 6);
    let all = begun(&bed).unwrap().text;
    assert!(all.contains("rate 3"), "{all}");
    keep::change(&bed.dir, |kept| kept.forget_sessions(&["s3".into()])).unwrap();
    let now = begun(&bed).unwrap().text;
    assert!(!now.contains("rate 3") && now.contains("rate 2"), "{now}");
}
