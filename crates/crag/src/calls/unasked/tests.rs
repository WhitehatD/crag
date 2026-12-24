use super::*;
use crate::calls::bed::{in_session, Bed};
use crate::calls::recall::recall;
use crag_core::session::given;
use crag_core::Deadline;
use serde_json::{json, Value};

/// A note about the kettle of a floor, which is an answer to [`ASKED`].
fn kettle(bed: &Bed, project: Option<&str>, floor: &str) -> i64 {
    saved(bed, project, floor, &format!("kettle.{floor}"))
}

fn saved(bed: &Bed, project: Option<&str>, floor: &str, subject: &str) -> i64 {
    let says = format!("The kettle on the {floor} floor listens on port 5433, and on no other");
    let note = bed.save(json!({
        "story": format!("{says}."), "headline": says, "subject": subject, "project": project,
    }));
    note["source_id"]
        .as_i64()
        .unwrap_or_else(|| panic!("{note}"))
}

const ASKED: &str = "on which port does the kettle listen?";

/// What the prompt hook is given for `prompt` in session `s`, with the network or, as before
/// the notes are read, without: the notes it would show, best first.
fn shown(bed: &Bed, prompt: &str, folded: u64, is_read: bool) -> Vec<i64> {
    if is_read {
        while meant::read_some(&bed.conn, 50, 2).unwrap() > 0 {}
    }
    let ask = Recall {
        query: Some(prompt.into()),
        projects: vec!["shop".into()],
        limit: Some(say::PROMPT_ASKS.notes),
        full: Some(0),
        notes_only: true,
        reports_shown: true,
        unasked: Some(Unasked {
            prompt: Reading::begin(prompt).filter(|_| is_read),
            reply: None,
            folded,
        }),
        ..Default::default()
    };
    let by = in_session("s");
    let found = recall(bed.on(), &by, &ask, Deadline::never())
        .unwrap()
        .reply;
    let hits: Vec<say::Hit> = serde_json::from_value(found["hits"].clone()).unwrap();
    let names = ["shop".to_string()];
    let block = say::prompt(&say::Prompt {
        hits: &hits,
        names: &names,
        query: prompt,
        checked: "2026-12-22 14:03",
        ..Default::default()
    });
    block.shown
}

/// Both ways where the program has both.
fn ways() -> Vec<bool> {
    match cfg!(feature = "vectors") {
        true => vec![false, true],
        false => vec![false],
    }
}

/// The notes saved from now on have numbers above `number`.
fn count_from(bed: &Bed, number: i64) {
    let sql = "INSERT INTO insights (id, type, content, headline, status, created_at)
               VALUES (?1, 'decision', ?2, ?2, 'active', '2026-01-01T00:00:00.000000+00:00')";
    let says = "The harbour master writes invoices by hand";
    let values = rusqlite::params![number, says];
    assert_eq!(bed.conn.execute(sql, values).unwrap(), 1);
    crag_core::index::settle(&bed.conn).unwrap();
}

fn told(bed: &Bed, notes: &[i64]) {
    given::mark(&bed.conn, "s", notes.iter().copied()).unwrap();
}

#[cfg(feature = "vectors")]
#[test]
fn a_prompt_no_note_fits_is_given_none_once_the_notes_are_read() {
    let bed = Bed::new("unasked-quiet");
    let first = kettle(&bed, Some("shop"), "first");
    for n in 0..40 {
        bed.note_in(
            Some("shop"),
            &format!("Entry {n}: an invoice was written by hand"),
        );
    }
    let off = "thanks, now make the header a little smaller";
    let vague = "and what of the port?";
    assert_eq!(shown(&bed, ASKED, 0, false), [first]);
    assert_eq!(shown(&bed, vague, 0, false)[0], first, "the best there is");
    assert_eq!(shown(&bed, ASKED, 0, true), [first]);
    assert_eq!(shown(&bed, off, 0, true), [] as [i64; 0]);
}

#[test]
fn what_the_session_holds_gives_up_its_place_until_its_context_is_folded() {
    for is_read in ways() {
        let bed = Bed::new(&format!("unasked-held-{is_read}"));
        let floors = ["first", "second", "third", "fourth", "fifth", "sixth"];
        let notes = floors.map(|floor| kettle(&bed, Some("shop"), floor));
        let all = shown(&bed, ASKED, 0, is_read);
        assert_eq!(all.len(), 5, "{is_read}");
        let left_out = *notes.iter().find(|n| !all.contains(n)).unwrap();
        given::hold(&bed.conn, "s", &all[..1]).unwrap();
        let next = shown(&bed, ASKED, 0, is_read);
        assert_eq!(next[..4], all[1..], "{is_read}");
        assert_eq!(next[4], left_out, "the next one has its place");
        // The context was folded since: it is said again, and what was held after that is not.
        let later = crag_core::store::stamp::now_micros() + 1;
        assert_eq!(shown(&bed, ASKED, later, is_read), all);
    }
}

#[test]
fn what_was_shown_makes_room_only_where_there_is_a_floor() {
    let floors = ["first", "second", "third", "fourth", "fifth", "sixth"];
    for is_read in ways() {
        let bed = Bed::new(&format!("unasked-shown-{is_read}"));
        let notes = floors.map(|floor| kettle(&bed, Some("shop"), floor));
        let all = shown(&bed, ASKED, 0, is_read);
        told(&bed, &all);
        let left_out = *notes.iter().find(|n| !all.contains(n)).unwrap();
        let next = shown(&bed, ASKED, 0, is_read);
        let want = if is_read { vec![left_out] } else { vec![] };
        assert_eq!(next, want);
    }
}

#[test]
fn a_note_the_prompt_names_is_always_said_and_a_year_names_none() {
    for is_read in ways() {
        let bed = Bed::new(&format!("unasked-named-{is_read}"));
        count_from(&bed, 4710);
        let first = kettle(&bed, Some("shop"), "first");
        let tea = saved(&bed, Some("shop"), "tea", "tea.time");
        given::hold(&bed.conn, "s", &[first, tea]).unwrap();
        assert_eq!(shown(&bed, "go on", 0, is_read), [] as [i64; 0]);
        assert_eq!(
            shown(&bed, &format!("do as #{first} says"), 0, is_read),
            [first]
        );
        assert_eq!(shown(&bed, "Do as Tea.Time says.", 0, is_read), [tea]);
        let both = format!("(tea.time), then [#{first}](x), #{first} and #99999");
        assert_eq!(shown(&bed, &both, 0, is_read), [tea, first]);
        // Without a mark a number is a number.
        assert_eq!(
            shown(&bed, &format!("give me {first} of them"), 0, is_read),
            [] as [i64; 0]
        );
    }
}

/// The first notes of a new ledger have the numbers of its user's pictures and issues.
#[test]
fn a_pasted_picture_and_an_issue_name_no_note() {
    for is_read in ways() {
        let bed = Bed::new(&format!("unasked-picture-{is_read}"));
        let floors = ["kitchen", "office", "museum", "bakery", "garden", "harbour"];
        let notes = floors.map(|floor| kettle(&bed, Some("shop"), floor));
        assert_eq!(notes, [1, 2, 3, 4, 5, 6]);
        for who in "Emily Tom Sarah Omar Ines Paul Nora Hugo Vera Karl".split(' ') {
            for what in ["an invoice", "a letter", "the minutes"] {
                bed.note_in(Some("shop"), &format!("{who} wrote {what} by hand"));
            }
        }
        let of_these = |prompt: &str| -> Vec<i64> {
            let said = shown(&bed, prompt, 0, is_read);
            said.into_iter().filter(|n| notes.contains(n)).collect()
        };
        let none: [i64; 0] = [];
        // Without a floor the best there are come with any prompt.
        for prompt in [
            "[Image #1] [Image #2] [Image #3] make the gap a little smaller",
            "close issue #2, then merge #3",
        ] {
            let said = shown(&bed, prompt, 0, is_read);
            assert!(!is_read || said == none, "{prompt}: {said:?}");
        }
        // Nor does a picture bring back what the session has.
        given::hold(&bed.conn, "s", &notes).unwrap();
        let asked = format!("[Image #1][Pasted text #2 +30 lines] {ASKED}");
        assert_eq!(of_these(&asked), none, "{is_read}");
        // A number does, of a note that would have been said.
        assert_eq!(of_these(&format!("{ASKED} As in #2?")), [2], "{is_read}");
    }
    assert_eq!(
        without_stand_ins("see [#7](x), [Image #1], [...Cut text #2 +9 lines...] [a\n#3] [ #4"),
        "see [#7](x), [], [] [a\n#3] [ #4"
    );
}

#[test]
fn a_number_without_a_mark_names_a_note_only_where_that_was_found() {
    let bed = Bed::new("unasked-bare");
    count_from(&bed, 2026);
    assert_eq!(bed.note_in(None, "Tea is at four"), 2027);
    let named = Named::of(&bed.conn, "in 2026, or #2027, or 12").unwrap();
    assert_eq!(
        (named.outright.clone(), named.perhaps.clone()),
        (vec![2027], vec![2026])
    );
    given::hold(&bed.conn, "s", &[2026]).unwrap();
    for is_read in ways() {
        let far = shown(&bed, "go on with 2026", 0, is_read);
        assert_eq!(far, [] as [i64; 0]);
        let near = shown(&bed, "who writes the invoices of 2026?", 0, is_read);
        assert_eq!(near, [2026]);
    }
}

#[test]
fn three_come_from_elsewhere_and_a_project_without_a_folder_is_elsewhere() {
    for is_read in ways() {
        let bed = Bed::new(&format!("unasked-away-{is_read}"));
        let far = ["first", "second", "third", "fourth", "fifth"];
        let far = far.map(|floor| kettle(&bed, Some("nobody-was-there"), floor));
        assert_eq!(
            bed.on().roots.nowhere(&bed.conn).unwrap(),
            ["nobody-was-there"]
        );
        let own = kettle(&bed, Some("shop"), "ground");
        let shown = shown(&bed, ASKED, 0, is_read);
        assert_eq!(shown.len(), 4, "{is_read}: {shown:?}");
        assert!(shown.contains(&own));
        assert_eq!(shown.iter().filter(|n| far.contains(n)).count(), 3);
    }
}

#[test]
fn a_search_is_answered_as_ever() {
    let bed = Bed::new("unasked-search");
    let first = kettle(&bed, Some("shop"), "first");
    given::hold(&bed.conn, "s", &[first]).unwrap();
    let before = bed.recall(json!({ "query": "and what of the port?" }));
    while meant::read_some(&bed.conn, 50, 2).unwrap() > 0 {}
    let after = bed.recall(json!({ "query": "and what of the port?" }));
    let without_time = |mut v: Value| {
        v["elapsed_ms"] = Value::Null;
        v["checked"] = Value::Null;
        // A note is a second older by then.
        v["hits"][0]["relevance"] = Value::Null;
        v
    };
    assert_eq!(before["hits"][0]["id"], first);
    assert_eq!(without_time(after), without_time(before));
}
