use super::*;
use crate::observe::{self, record_at, Observation, Seen};

fn ledger() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    crate::store::schema::ensure(&conn).unwrap();
    conn
}

fn seen(folder: &str, session: &str, seen: Seen, text: &str) -> Observation {
    Observation {
        folder: folder.into(),
        project: Some("p".into()),
        harness: Some("codex".into()),
        session_id: Some(session.into()),
        seen,
        tool: (seen == Seen::Tool).then(|| "Bash".into()),
        subject: (seen == Seen::Tool).then(|| "cat notes.txt".into()),
        text: text.into(),
        said_by: None,
    }
}

/// Record `o` a minute after the one before, and say its number.
fn keep(conn: &Connection, o: &Observation) -> i64 {
    let last = "SELECT COALESCE(MAX(seq), 0) FROM sqlite_sequence WHERE name = 'observations'";
    let n: i64 = conn.query_row(last, [], |r| r.get(0)).unwrap();
    let (day, hour, minute) = (1 + n / 1440, n / 60 % 24, n % 60);
    let at = format!("2026-01-{day:02}T{hour:02}:{minute:02}:00Z");
    record_at(conn, o, &at).unwrap().unwrap()
}

/// `n` tool results of a few hundred words, no two alike.
fn fill(conn: &Connection, n: usize) {
    let from = all(conn).len();
    for i in from..from + n {
        let line = format!("step {i} of the build wrote file{i}.o as it should\n");
        let session = format!("s{}", i % 3);
        keep(
            conn,
            &seen("/w/crag", &session, Seen::Tool, &line.repeat(40)),
        );
    }
}

fn all(conn: &Connection) -> Vec<Row> {
    let mut out = Vec::new();
    each(conn, 0, |r| {
        out.push(r);
        Ok(())
    })
    .unwrap();
    out
}

fn count(conn: &Connection, of: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {of}"), [], |r| r.get(0))
        .unwrap()
}

fn fold_all(conn: &Connection) {
    while fold(conn, 1).unwrap() {}
    assert_eq!(count(conn, "observations"), 0);
}

fn ask(query: &str) -> Ask<'_> {
    Ask {
        query,
        ..Default::default()
    }
}

/// The numbers of what is found, and what is shown of each.
fn found(conn: &Connection, a: &Ask) -> Vec<(i64, String)> {
    let got = search(conn, a, 5).unwrap();
    got.into_iter().map(|f| (f.row.id, f.part)).collect()
}

#[test]
fn every_row_comes_back_whole_and_in_order_wherever_it_is() {
    let conn = ledger();
    let text = "é\u{0} and a line\n\nmore 日本語";
    let mut odd = seen("/w", "s", Seen::Message, text);
    (odd.project, odd.harness, odd.session_id) = (None, None, None);
    odd.said_by = Some("task-notification".into());
    keep(&conn, &odd);
    fill(&conn, 200);
    let mut empty = seen("/w", "s", Seen::Tool, "");
    empty.subject = Some("true".into());
    keep(&conn, &empty);
    let before = all(&conn);
    assert_eq!(before.len(), 202);
    assert_eq!(before[0].text, text);
    assert!(fold(&conn, WAITING).unwrap());
    assert!(
        count(&conn, "observations") > 0,
        "a block's worth at a time"
    );
    assert_eq!(all(&conn), before, "some packed, some not");
    fold_all(&conn);
    assert_eq!(all(&conn), before);
    let mut after = Vec::new();
    each(&conn, 150, |r| {
        after.push(r.id);
        Ok(())
    })
    .unwrap();
    assert_eq!(after, (151..=202).collect::<Vec<i64>>());
    // The next row takes a number of its own.
    assert_eq!(keep(&conn, &empty), 203);
}

/// A search asks this of a prompt, and the reply to it can be packed already.
#[test]
fn what_was_said_after_a_row_is_known_wherever_it_is_kept() {
    let conn = ledger();
    let say = |session, kind, text| keep(&conn, &seen("/w", session, kind, text));
    let answered = say("a", Seen::Message, "what color has the teapot");
    say("a", Seen::Reply, "Green.");
    let open = say("b", Seen::Message, "what color has the kettle");
    say("b", Seen::Tool, "looked at the kettle");
    let is_followed = |id: i64| {
        let rows = moment(&conn, id).unwrap();
        said_after(&conn, rows.iter().find(|r| r.id == id).unwrap()).unwrap()
    };
    assert!(is_followed(answered) && !is_followed(open));
    fold_all(&conn);
    assert!(is_followed(answered) && !is_followed(open), "packed");
}

#[test]
fn few_rows_wait_and_many_are_folded() {
    let conn = ledger();
    fill(&conn, WAITING - 1);
    assert!(!fold(&conn, WAITING).unwrap());
    fill(&conn, 1);
    assert!(fold(&conn, WAITING).unwrap());
    assert!(!fold(&ledger(), 1).unwrap(), "nothing to fold");
}

/// An import asks this of a session again for every few entries it brings in, while nobody
/// else can write.
#[test]
fn when_a_session_began_and_ended_is_known_without_unpacking_it() {
    let conn = ledger();
    fill(&conn, 300);
    // Its first and its last row came with an import, and one row has no time at all.
    let mut odd = seen("/w/crag", "s0", Seen::Tool, "no time");
    record_at(&conn, &odd, "lately").unwrap();
    odd.harness = Some("grok".into());
    record_at(&conn, &odd, "2027-01-01T00:00:00Z").unwrap();
    conn.execute_batch(
        "INSERT INTO imports (started_at, state) VALUES ('t', 'open');
         INSERT INTO import_rows (import_id, first, last) VALUES (1, 1, 1), (1, 298, 298);",
    )
    .unwrap();
    let whole = |which: &Which| {
        let mut all = Vec::new();
        newest(&conn, which, |r| {
            all.extend(crate::store::stamp::parse_iso_micros(&r.seen_at));
            Ok(true)
        })
        .unwrap();
        all.iter().min().copied().zip(all.iter().max().copied())
    };
    let same = || {
        for (session, imported) in [
            (Some("s0"), Some(false)),
            (Some("s0"), Some(true)),
            (Some("s1"), None),
            (Some("nobody"), None),
            (None, None),
        ] {
            let which = Which {
                harness: Some("codex"),
                session,
                imported,
                ..Default::default()
            };
            let found = span(&conn, &which).unwrap();
            assert_eq!(found, whole(&which), "{session:?} {imported:?}");
            assert_eq!(found.is_some(), session != Some("nobody"));
        }
    };
    same();
    assert!(fold(&conn, WAITING).unwrap());
    assert!(count(&conn, "observations") > 0, "some packed, some not");
    same();
    fold_all(&conn);
    same();
}

/// The originals leave only when what the block gives back is what they are.
#[test]
fn rows_that_do_not_come_back_as_they_were_stay() {
    let conn = ledger();
    fill(&conn, 10);
    let before = all(&conn);
    let spoiled = |f: fn(&mut Vec<Row>)| {
        fold_with(&conn, 1, move |rows| {
            let mut rows = rows.to_vec();
            f(&mut rows);
            rows::to_block(&rows)
        })
    };
    let one_letter = spoiled(|r| r[7].text.truncate(3));
    let why = one_letter.unwrap_err().to_string();
    assert!(why.contains("1 to 10 do not come back"), "{why}");
    assert!(spoiled(|r| drop(r.pop())).is_err(), "one is missing");
    assert!(spoiled(|r| r[3].said_by = Some("me".into())).is_err());
    let cut = fold_with(&conn, 1, |rows| {
        let mut b = rows::to_block(rows)?;
        b.truncate(b.len() / 2);
        Ok(b)
    });
    assert!(cut.is_err(), "a block that is damaged");
    assert_eq!(count(&conn, "observations"), 10);
    assert_eq!(count(&conn, "seen_block") + count(&conn, "seen_part"), 0);
    assert_eq!(all(&conn), before);
    fold_all(&conn);
    assert_eq!(all(&conn), before);
}

/// A row signed between the packing and the writing is folded another time.
#[test]
fn a_row_that_changed_while_it_was_packed_stays() {
    let conn = ledger();
    keep(&conn, &seen("/w", "s", Seen::Message, "is the kettle on?"));
    let folded = fold_with(&conn, 1, |rows| {
        sign(&conn, &[(1, observe::OPERATOR.into())])?;
        rows::to_block(rows)
    });
    assert!(folded.unwrap(), "there is still something to fold");
    assert_eq!(count(&conn, "observations"), 1);
    fold_all(&conn);
    assert_eq!(all(&conn)[0].said_by.as_deref(), Some(observe::OPERATOR));
}

#[test]
fn a_ledger_that_is_folded_answers_as_it_did_before() {
    let conn = ledger();
    fill(&conn, 150);
    let kettle = "the kettle listens on port 5433";
    let id = keep(&conn, &seen("/w/crag", "s1", Seen::Tool, kettle));
    fill(&conn, 150);
    let asks = [
        ask("which port does the kettle listen on"),
        ask("what did step 77 write"),
        Ask {
            folder: Some("/w/crag"),
            but: Some("s2"),
            ..ask("the build of file12.o")
        },
    ];
    let answers = |conn: &Connection| -> Vec<_> { asks.iter().map(|a| found(conn, a)).collect() };
    let before = answers(&conn);
    assert_eq!(before[0][0].0, id);
    assert!(before[0][0].1.contains(kettle));
    assert!(before[1][0].1.contains("step 77 "), "{:?}", before[1]);
    while fold(&conn, 1).unwrap() {
        for (now, then) in answers(&conn).iter().zip(&before) {
            assert_eq!(now[0], then[0]);
        }
    }
    assert_eq!(answers(&conn), before);
    assert!(found(&conn, &ask("zebra")).is_empty());
    assert!(found(&conn, &ask("? -- ")).is_empty());
}

#[test]
fn parts_are_joined_and_nothing_is_left_of_the_old_ones() {
    let conn = ledger();
    let stray = "seen_list WHERE part NOT IN (SELECT id FROM seen_part)";
    let clean = |conn: &Connection| {
        assert_eq!(count(conn, stray), 0);
        assert_eq!(count(conn, "seen_part WHERE rows = 0"), 0);
    };
    let one = |conn: &Connection, text: &str| {
        keep(conn, &seen("/w", "s", Seen::Tool, text));
        assert!(fold(conn, 1).unwrap());
    };
    for i in 0..70 {
        let half = i / 2;
        one(
            &conn,
            &format!("kettle number{i} boiled, and so did kettle number{half}"),
        );
        // Fewer than that many of one, of four, of sixteen and of 64 together.
        assert!(count(&conn, "seen_part") < 4 * parts::TOGETHER as i64);
    }
    assert_eq!(count(&conn, "seen_block"), 70, "blocks are never joined");
    clean(&conn);
    assert_eq!(found(&conn, &ask("number61"))[0].0, 62);
    let kettles = |conn: &Connection| search(conn, &ask("kettle"), 100).unwrap().len();
    assert_eq!(kettles(&conn), 70);
    // What a killed process left unfinished is passed over, then thrown away.
    conn.execute_batch(
        "INSERT INTO seen_part VALUES (900, 0, 1, 0, 0, x'', x'');
         INSERT INTO seen_list VALUES (900, 5, x'00'), (900, 6, x'00'), (901, 6, x'00');",
    )
    .unwrap();
    assert_eq!(kettles(&conn), 70);
    for i in 0..20 {
        one(&conn, &format!("teapot {i}"));
    }
    clean(&conn);
    assert_eq!(kettles(&conn), 70);
}

/// Joining takes many transactions, and a row can be taken out between two of them. Its
/// place in the lists that were read before is another row's then.
#[test]
fn parts_a_row_was_taken_out_of_meanwhile_are_not_joined() {
    let conn = ledger();
    let two = |n: usize| {
        for half in ["left", "right"] {
            keep(
                &conn,
                &seen("/w", "s", Seen::Tool, &format!("kettle {half}{n}")),
            );
        }
        assert!(fold(&conn, 1).unwrap());
    };
    (1..parts::TOGETHER).for_each(two);
    conn.execute_batch(
        "CREATE TRIGGER meanwhile AFTER INSERT ON seen_list
             WHEN (SELECT rows FROM seen_part WHERE id = new.part) = 0 BEGIN
             UPDATE seen_part SET rows = 1 WHERE id = (SELECT MIN(id) FROM seen_part);
         END;",
    )
    .unwrap();
    two(parts::TOGETHER);
    let whole = "seen_part WHERE rows > 0";
    assert_eq!(
        count(&conn, whole),
        parts::TOGETHER as i64,
        "none is joined"
    );
    let stray = "seen_list WHERE part NOT IN (SELECT id FROM seen_part WHERE rows > 0)";
    assert_eq!(count(&conn, stray), 0);
    conn.execute_batch("DROP TRIGGER meanwhile").unwrap();

    // One that is being made when a row is taken out goes with it: it has its words.
    conn.execute_batch(
        "INSERT INTO seen_part VALUES (900, 0, 1, 0, 0, x'', x'');
         INSERT INTO seen_list VALUES (900, 5, x'00');",
    )
    .unwrap();
    let last = all(&conn).last().unwrap().id;
    take_out(&conn, (last, last), |_| true).unwrap();
    assert_eq!(count(&conn, stray), 0);
    assert_eq!(count(&conn, "seen_part"), parts::TOGETHER as i64);
    assert!(found(&conn, &ask("right4")).is_empty());
    assert_eq!(found(&conn, &ask("left4")).len(), 1);
}

/// Its number can be another part's by then.
#[test]
fn a_part_that_was_thrown_away_while_it_was_made_gets_no_more_lists() {
    let conn = ledger();
    let words: Vec<String> = (0..700).map(|n| format!("kettle{n}")).collect();
    let one = |n: usize| {
        keep(
            &conn,
            &seen("/w", "s", Seen::Tool, &format!("{} {n}", words.join(" "))),
        );
        assert!(fold(&conn, 1).unwrap());
    };
    (1..parts::TOGETHER).for_each(one);
    conn.execute_batch(
        "CREATE TRIGGER meanwhile AFTER INSERT ON seen_list
             WHEN (SELECT rows FROM seen_part WHERE id = new.part) = 0 BEGIN
             UPDATE seen_part SET rows = 1, words = -1 WHERE id = new.part;
         END;",
    )
    .unwrap();
    one(parts::TOGETHER);
    let other = "seen_list WHERE part = (SELECT id FROM seen_part WHERE words = -1)";
    let lists = count(&conn, other);
    assert!(
        lists > 0 && lists < 700,
        "{lists} came to a part that is another's"
    );
}

#[test]
fn what_was_seen_nearby_comes_first_and_is_found_from_anywhere() {
    let conn = ledger();
    let say = |folder: &str, project: &str, text: &str| {
        let mut o = seen(folder, "s", Seen::Tool, text);
        o.project = Some(project.into());
        keep(&conn, &o)
    };
    let ours = say("/w/crag/src", "crag", "the release deadline is 7 Dec");
    let loan = say("/w/bank", "bank", "the loan deadline is 6 Dec");
    let copy = say("/tmp/copy", "crag", "the review deadline is 9 Dec");
    let far = say("/else/where", "x", "the journey deadline is 8 Dec");
    for _ in 0..2 {
        let here = ["crag".to_string()];
        let from = Ask {
            folder: Some(r"/w\crag"),
            here: &here,
            ..ask("which deadline is in Dec")
        };
        let ids: Vec<i64> = found(&conn, &from).iter().map(|f| f.0).collect();
        assert_eq!((ids[0], ids[3]), (ours, far), "{ids:?}");
        assert!(ids.contains(&loan) && ids.contains(&copy));
        let loans = Ask {
            query: "loan",
            ..from
        };
        assert_eq!(found(&conn, &loans)[0].0, loan);
        fold_all(&conn);
    }
}

#[test]
fn the_very_same_seen_again_is_given_once_with_when_else() {
    let conn = ledger();
    for _ in 0..6 {
        keep(&conn, &seen("/w", "s", Seen::Tool, "the kettle is blue"));
    }
    let got = search(&conn, &ask("kettle"), 5).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].row.id, got[0].also.len()), (6, ALSO));
    assert_eq!(got[0].also[0], "2026-01-01T00:04:00Z");
}

/// What a ledger of an older crag holds is found before it is packed, by the
/// full-text index it came with, and beside it what was seen since.
#[test]
fn a_ledger_being_moved_over_answers_from_the_index_it_came_with() {
    let conn = ledger();
    fill(&conn, 300);
    let port = |what: &str| {
        seen(
            "/w",
            what,
            Seen::Tool,
            &format!("the {what} is on port 5433"),
        )
    };
    let old = keep(&conn, &port("kettle"));
    conn.execute_batch(
        "INSERT INTO observations_fts (rowid, subject, text)
         SELECT id, subject, text FROM observations;",
    )
    .unwrap();
    let new = keep(&conn, &port("teapot"));
    loop {
        let got = found(&conn, &ask("which port is the kettle on"));
        assert_eq!((got[0].0, got[1].0), (old, new), "{got:?}");
        let got = found(&conn, &ask("which port has the teapot"));
        assert_eq!(got[0].0, new, "{got:?}");
        let got = found(&conn, &ask("step 77 of the build"));
        assert!(got[0].1.contains("step 77 "), "{got:?}");
        if !fold(&conn, 1).unwrap() {
            break;
        }
    }
    assert_eq!(count(&conn, "observations"), 0);
}

// What was said.

const PHOTOS: &str = "They go in the cellar, in the blue chest beside the wine.";

fn talk(conn: &Connection) {
    use Seen::{Message, Reply, Tool};
    for (session, what, text) in [
        ("a", Message, "where shall we keep the old photographs?"),
        ("b", Message, "the train to Lyon leaves at six"),
        ("a", Reply, PHOTOS),
        ("b", Tool, "a blue chest, seen by a tool"),
        ("b", Reply, "Then we should leave at five."),
    ] {
        keep(conn, &seen("/w", session, what, text));
    }
}

fn said_of(conn: &Connection, a: &Ask) -> Vec<String> {
    let got = said(conn, a, 5).unwrap();
    got.into_iter().map(|f| f.row.text).collect()
}

fn read_all(conn: &Connection) {
    let encoder = Encoder::open();
    while read_some(conn, &encoder, 50).unwrap() > 0 {}
    assert_eq!(unread_count(conn).unwrap(), 0);
}

#[test]
fn turns_of_a_session_are_one_passage_until_it_is_full() {
    let conn = ledger();
    talk(&conn);
    let photos = format!("where shall we keep the old photographs?\nreply: {PHOTOS}");
    let got = said(&conn, &ask("what is in the blue chest"), 5).unwrap();
    let first = &got[0];
    assert_eq!(first.row.text, photos);
    assert_eq!(
        (first.row.id, first.row.session_id.as_deref()),
        (1, Some("a"))
    );
    assert_eq!(first.until, "2026-01-01T00:02:00Z");
    assert!(first.part.contains("blue chest"));
    assert!(!got.iter().any(|f| f.row.text.contains("seen by a tool")));
    // A long turn does not fit beside it, and is cut in two of its own.
    let long = "one more word about nothing at all ".repeat(30);
    keep(&conn, &seen("/w", "a", Seen::Reply, &long));
    keep(&conn, &seen("/w", "a", Seen::Message, "and the zebra?"));
    assert_eq!(said_of(&conn, &ask("blue chest"))[0], photos);
    let zebra = &said_of(&conn, &ask("zebra"))[0];
    assert!(zebra.contains("at all\nand the zebra?"), "{zebra}");
    let count = count(
        &conn,
        "seen_new WHERE session = (SELECT session FROM seen_new WHERE row = 64)",
    );
    assert_eq!(count, 3);
}

#[test]
fn what_was_said_is_found_the_same_read_folded_and_packed() {
    let conn = ledger();
    talk(&conn);
    let questions = [
        "what is in the blue chest",
        "when does the train to Lyon leave",
    ];
    let answers = |conn: &Connection| questions.map(|q| said_of(conn, &ask(q))[0].clone());
    let before = answers(&conn);
    assert!(before[1].starts_with("the train to Lyon"), "{before:?}");
    assert_eq!(unread_count(&conn).unwrap(), 2);
    read_all(&conn);
    assert_eq!(answers(&conn), before);
    // The encoder knows what a question would say that nobody said.
    let railway = said_of(&conn, &ask("railway"));
    assert!(railway[0].contains("Lyon"), "{railway:?}");
    fold_all(&conn);
    assert_eq!(answers(&conn), before);
    // Enough passages make a part, and parts are joined.
    for i in 0..600 {
        let text = format!("guest {i} asked for tea");
        keep(&conn, &seen("/w", &format!("t{i}"), Seen::Message, &text));
    }
    assert_eq!(answers(&conn), before);
    read_all(&conn);
    assert!(count(&conn, "seen_new") < 64);
    assert!(count(&conn, "seen_part WHERE said = 1") < parts::TOGETHER as i64);
    assert_eq!(answers(&conn), before);
    let guest = said_of(&conn, &ask("guest 431"));
    assert_eq!(guest[0], "guest 431 asked for tea");
    fold_all(&conn);
    assert_eq!(answers(&conn), before);
    let not_a = Ask {
        but: Some("a"),
        ..ask(questions[0])
    };
    assert!(!said_of(&conn, &not_a).contains(&before[0]), "its own");
}

#[test]
fn how_many_passages_have_a_word_is_counted_wherever_they_are() {
    let conn = ledger();
    // Each a session of its own, so that each is a passage of its own.
    for i in 0..100 {
        let text = match i % 10 {
            0 => "the kettle and the teapot are on the shelf",
            _ => "the kettle boils, and the kettle is hot",
        };
        keep(&conn, &seen("/w/p", &format!("t{i}"), Seen::Message, text));
    }
    fill(&conn, 5);
    let question = "a teapot, a kettle or a zebra?";
    let as_asked = |of: &[(&str, u64)]| -> Vec<u64> {
        let number = |w: &str| crag_find::words::query(w)[0];
        let of: Vec<(u32, u64)> = of.iter().map(|(w, n)| (number(w), *n)).collect();
        let has = |w: &u32| of.iter().find(|o| o.0 == *w).unwrap().1;
        crag_find::words::query(question).iter().map(has).collect()
    };
    let expected = (
        100,
        as_asked(&[("kettle", 100), ("teapot", 10), ("zebra", 0)]),
    );
    assert_eq!(held(&conn, question).unwrap(), expected, "just said");
    read_all(&conn);
    assert!(count(&conn, "seen_part WHERE said = 1") > 0);
    fold_all(&conn);
    assert_eq!(held(&conn, question).unwrap(), expected, "read and folded");
    assert_eq!(held(&conn, "").unwrap(), (100, vec![]));
    assert_eq!(held(&ledger(), "kettle").unwrap(), (0, vec![0]));
}

#[test]
fn what_was_said_is_among_what_was_seen_and_given_once() {
    let conn = ledger();
    talk(&conn);
    read_all(&conn);
    for _ in 0..2 {
        let ids = |q: &str| -> Vec<i64> { found(&conn, &ask(q)).iter().map(|f| f.0).collect() };
        // A tool's row, then a passage: the reply in it, row 3, is not given too.
        assert_eq!(ids("blue chest"), [4, 1]);
        // The reply first: the passage it is in has nothing to add.
        assert_eq!(ids("beside the wine")[0], 3);
        assert!(!ids("beside the wine").contains(&1));
        // No row has this word; the encoder gave it to the passage.
        let railway = search(&conn, &ask("railway"), 1).unwrap();
        assert!(railway[0].row.text.contains("Lyon"), "{railway:?}");
        fold_all(&conn);
    }
}

#[test]
fn what_was_said_is_given_as_a_passage_unless_its_own_words_are_asked_for() {
    let conn = ledger();
    let long = "Which games are like the last one? It was a good one to play in the evening,         with a slow start, a fine middle and an end nobody saw coming at all, and I would         like more of that. By the way, I finished it on the hard setting in 25 hours.";
    keep(&conn, &seen("/w", "a", Seen::Message, long));
    keep(&conn, &seen("/w", "a", Seen::Tool, "a list of games"));
    read_all(&conn);
    for _ in 0..2 {
        let got = search(&conn, &ask("how many hours did the games take?"), 5).unwrap();
        let said: Vec<&Found> = got.iter().filter(|f| f.row.tool.is_none()).collect();
        assert_eq!(said.len(), 1, "{got:?}");
        // The number stands far from the words asked for.
        assert!(said[0].part.contains("like the last one"), "{said:?}");
        assert!(said[0].part.contains("25 hours"), "{said:?}");
        assert!(got.iter().any(|f| f.row.tool.is_some()), "{got:?}");
        // A prompt has room for less of it.
        let quoted = super::said(&conn, &ask("how many hours did the games take?"), 1).unwrap();
        assert!(quoted[0].part.chars().count() <= 200, "{quoted:?}");
        // Asked for in its own words, the turn itself is the answer.
        let got = search(&conn, &ask("slow start fine middle end nobody saw"), 5).unwrap();
        assert!(got[0].part.contains("slow start, a fine middle"), "{got:?}");
        fold_all(&conn);
    }
}

#[test]
fn a_passage_that_was_read_and_grows_is_read_again() {
    let conn = ledger();
    keep(&conn, &seen("/w", "a", Seen::Message, "the kettle is blue"));
    read_all(&conn);
    keep(
        &conn,
        &seen("/w", "a", Seen::Reply, "And the teapot is green."),
    );
    assert_eq!(unread_count(&conn).unwrap(), 1);
    let both = "the kettle is blue\nreply: And the teapot is green.";
    assert_eq!(said_of(&conn, &ask("teapot")), [both]);
    read_all(&conn);
    assert_eq!(said_of(&conn, &ask("teapot")), [both]);
    assert_eq!(count(&conn, "seen_new"), 1);
}

#[test]
fn a_turn_says_whose_it_is_once_that_is_known_packed_or_not() {
    let conn = ledger();
    let notice = "<task-notification>the kettle boiled</task-notification>";
    let [first, second, third] = ["keep going", notice, "and the teapot?"]
        .map(|text| keep(&conn, &seen("/w", "a", Seen::Message, text)));
    let text = || said_of(&conn, &ask("kettle"))[0].clone();
    assert_eq!(text(), format!("keep going\n{notice}\nand the teapot?"));
    sign(&conn, &[(second, "task-notification".into())]).unwrap();
    let marked = format!("keep going\ntask-notification: {notice}\nand the teapot?");
    assert_eq!(text(), marked);
    fold_all(&conn);
    assert_eq!(text(), marked);
    let by = [(first, observe::OPERATOR.into()), (third, "peer".into())];
    sign(&conn, &by).unwrap();
    assert_eq!(text(), marked.replace("\nand", "\npeer: and"));
    let by = all(&conn).into_iter().map(|r| r.said_by.unwrap());
    let by: Vec<String> = by.collect();
    assert_eq!(by, [observe::OPERATOR, "task-notification", "peer"]);
}

/// A ledger from before there were passages: its turns wait for the encoder, the
/// newest first, and those an older crag goes on writing are found too.
#[test]
fn the_turns_of_an_older_ledger_are_cut_once_and_read_after() {
    let conn = ledger();
    conn.execute_batch("DROP TRIGGER said_added;").unwrap();
    let insert = |session: &str, seen: &str, text: &str| {
        conn.execute(
            "INSERT INTO observations (seen_at, folder, session_id, seen, text)
             VALUES ('2026-01-01T00:00:00Z', '/w', ?1, ?2, ?3)",
            [session, seen, text],
        )
        .unwrap();
    };
    insert("a", "message", "where shall we keep the old photographs?");
    insert("a", "tool", "nothing");
    insert("a", "reply", PHOTOS);
    insert("b", "message", "the train to Lyon leaves at six");
    ensure(&conn).unwrap();
    ensure(&conn).unwrap();
    assert_eq!(unread_count(&conn).unwrap(), 2, "a passage a session");
    assert!(said_of(&conn, &ask("blue chest")).is_empty(), "not read");
    assert_eq!(found(&conn, &ask("blue chest"))[0].0, 3, "but seen");
    let encoder = Encoder::open();
    assert_eq!(read_some(&conn, &encoder, 1).unwrap(), 1);
    assert_eq!(said_of(&conn, &ask("train")).len(), 1, "the newest first");
    assert!(said_of(&conn, &ask("chest")).is_empty());
    read_all(&conn);
    assert!(said_of(&conn, &ask("blue chest"))[0].ends_with(PHOTOS));
    // Written past this crag: the trigger marks it, and it joins its session.
    insert("b", "reply", "We leave at five, by bicycle.");
    read_all(&conn);
    let bicycle = said_of(&conn, &ask("bicycle"));
    assert!(bicycle[0].starts_with("the train to Lyon"), "{bicycle:?}");
}

/// Turns said at one time never come under the number and the time of another: those left
/// of a passage stay where they are, and the next one typed is not joined to them.
#[test]
fn what_is_left_of_a_passage_stays_in_its_place() {
    let conn = ledger();
    let say = |day: u32, text: &str| {
        let o = seen("/w", "a", Seen::Message, text);
        let at = format!("2026-12-{day:02}T10:00:00.000000+00:00");
        observe::record_at(&conn, &o, &at).unwrap().unwrap()
    };
    say(1, "the postgres container listens on port fivefourthree");
    let secret = say(1, "the password is zanzibarquokka");
    say(1, "the redis container belongs to the billing team");
    let long = "one more word about nothing at all ".repeat(15);
    for n in 0..80 {
        say(2 + n / 5, &format!("{long} and number{n}"));
    }
    read_all(&conn);
    assert!(count(&conn, "seen_part WHERE said = 1") > 0);
    let lunch = say(21, "please order the lunch for friday");
    read_all(&conn);
    let first = |query: &str| {
        let found = said(&conn, &ask(query), 1).unwrap().remove(0);
        (found.row.id, found.until, found.row.text)
    };
    let kept = "the postgres container listens on port fivefourthree\n\
                the redis container belongs to the billing team";
    for is_packed in [false, true] {
        if is_packed {
            fold_all(&conn);
        }
        take_out(&conn, (secret, secret), |_| true).unwrap();
        let (id, until, text) = first("who owns the redis container");
        assert_eq!((id, &until[..10], &*text), (1, "2026-12-01", kept));
        let (id, _, text) = first("what lunch did I order");
        assert_eq!((id, &*text), (lunch, "please order the lunch for friday"));
        read_all(&conn);
    }
    say(22, "and a salad with it");
    let (id, _, text) = first("what lunch did I order");
    assert_eq!(id, lunch);
    assert!(text.ends_with("friday\nand a salad with it"), "{text}");
    assert_eq!(first("who owns the redis container").2, kept);
}

/// Whatever is taken out of a long session, each passage has turns that were said one after
/// another, and one that lost none is as it was.
#[test]
fn no_passage_has_turns_from_two_places() {
    let conn = ledger();
    let mut dice = 7u64;
    let mut throw = |n: u64| {
        dice = dice
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (dice >> 33) % n
    };
    for n in 0..404 {
        let what = [Seen::Message, Seen::Reply][n % 2];
        let words = [3, 12, 40, 260][throw(4) as usize];
        let text = format!("turn{n} {}", "some words ".repeat(words / 2));
        keep(&conn, &seen("/w", "a", what, &text));
        if throw(3) == 0 {
            keep(
                &conn,
                &seen("/w", "b", Seen::Message, &format!("beside {n}")),
            );
        }
        if throw(5) == 0 {
            keep(
                &conn,
                &seen("/w", "a", Seen::Tool, "a tool, which is no turn"),
            );
        }
    }
    read_all(&conn);
    fold_all(&conn);
    let said_in = |session: &str| -> Vec<i64> {
        let rows = all(&conn).into_iter();
        let said = rows.filter(|r| r.seen != "tool" && r.session_id.as_deref() == Some(session));
        said.map(|r| r.id).collect()
    };
    for round in 0..12 {
        let turns = said_in("a");
        let gone: Vec<i64> = (0..1 + round % 3)
            .map(|_| turns[throw(turns.len() as u64) as usize])
            .collect();
        let before = talk::joined_rows(&conn);
        let span = (*gone.iter().min().unwrap(), *gone.iter().max().unwrap());
        take_out(&conn, span, |r| gone.contains(&r.id)).unwrap();
        let after = talk::joined_rows(&conn);
        for passage in before {
            if !passage.iter().any(|turn| gone.contains(turn)) {
                // One with a piece of the same long turn can be cut once more, the same.
                assert!(after.contains(&passage), "{passage:?} {gone:?}");
            }
        }
        for session in ["a", "b"] {
            let turns = said_in(session);
            for passage in after.iter().filter(|p| turns.contains(&p[0])) {
                let at = turns.iter().position(|turn| *turn == passage[0]).unwrap();
                let next = &turns[at..at + passage.len()];
                assert_eq!(next, passage, "round {round}, without {gone:?}");
            }
            let mut found: Vec<i64> = after.concat();
            found.retain(|turn| turns.contains(turn));
            found.sort_unstable();
            found.dedup();
            assert_eq!(found, turns, "every turn is in one");
        }
        if round % 4 == 3 {
            read_all(&conn);
        }
    }
}

/// The encoder reads the newest first, so an older passage of a session can wait for it
/// when a newer one is folded. The next turn belongs to neither.
#[test]
fn a_turn_is_joined_only_to_what_was_said_right_before_it() {
    let conn = ledger();
    let old = keep(&conn, &seen("/w", "a", Seen::Message, "the kettle is blue"));
    let long = "one more word about nothing at all ".repeat(17);
    for n in 0..70 {
        keep(&conn, &seen("/w", "a", Seen::Reply, &format!("{long} {n}")));
    }
    let encoder = Encoder::open();
    assert_eq!(read_some(&conn, &encoder, 70).unwrap(), 70);
    assert_eq!(count(&conn, "seen_new"), 1, "the oldest is left");
    let next = "and the teapot is green";
    for is_packed in [false, true] {
        if is_packed {
            while fold(&conn, 1).unwrap() {}
        }
        let id = keep(&conn, &seen("/w", "a", Seen::Message, next));
        assert!(talk::joined_rows(&conn).contains(&vec![id]));
        assert!(talk::joined_rows(&conn).contains(&vec![old]));
        take_out(&conn, (id, id), |_| true).unwrap();
    }
    // What came without a session goes by its folder.
    let mut o = seen("/w/x", "", Seen::Message, "the first of the folder");
    o.session_id = None;
    let first = keep(&conn, &o);
    while fold(&conn, 1).unwrap() {}
    let elsewhere = Observation {
        folder: "/w/y".into(),
        ..o.clone()
    };
    keep(&conn, &elsewhere);
    while fold(&conn, 1).unwrap() {}
    let second = keep(&conn, &o);
    assert!(talk::joined_rows(&conn).contains(&vec![first, second]));
}

/// A block that somebody changed after it was packed ahead is packed once more.
#[test]
fn what_was_packed_ahead_is_taken_only_where_nothing_changed() {
    let conn = ledger();
    fill(&conn, 300);
    keep(&conn, &seen("/w", "a", Seen::Message, "who wrote this"));
    fold_all(&conn);
    let ids: std::collections::HashSet<i64> = [2, 5, 200, 280].into();
    let ahead = Ahead::of(&conn, ids.clone()).unwrap();
    let last = all(&conn).last().unwrap().id;
    let mut expected = all(&conn);
    sign(&conn, &[(last, "peer".into())]).unwrap();
    expected.last_mut().unwrap().said_by = Some("peer".into());
    let gone: Vec<Row> = expected
        .iter()
        .filter(|r| ids.contains(&r.id))
        .cloned()
        .collect();
    take_out_these(&conn, &gone, &ahead).unwrap();
    expected.retain(|r| !ids.contains(&r.id));
    assert_eq!(all(&conn), expected);
}

#[test]
fn a_turn_whose_row_is_gone_is_passed_over() {
    let conn = ledger();
    talk(&conn);
    conn.execute("DELETE FROM observations WHERE session_id = 'a'", [])
        .unwrap();
    assert!(!said_of(&conn, &ask("blue chest"))
        .concat()
        .contains("chest"));
    read_all(&conn);
    assert_eq!(said_of(&conn, &ask("train")).len(), 1);
}

/// Packed or not, `observe` says the same of a session, a folder and a harness.
#[test]
fn what_is_packed_is_still_where_a_session_and_a_folder_stood() {
    let conn = ledger();
    let mut other = seen("/w/crag-ops", "x", Seen::Message, "beside");
    other.harness = Some("claude-code".into());
    keep(&conn, &other);
    for (folder, session, what, text) in [
        ("/w/crag/src", "old", Seen::Message, "fix the kettle"),
        ("/w/crag", "old", Seen::Tool, "done"),
        ("/w/crag", "old", Seen::Reply, "It is fixed."),
        ("/w/crag", "new", Seen::Message, "where were we?"),
    ] {
        keep(&conn, &seen(folder, session, what, text));
    }
    let since = "2026-01-01T00:00:30Z";
    let left = |asking| observe::left_off(&conn, "/w/crag", Some(asking)).unwrap();
    let of_old = || {
        (
            observe::session(&conn, "old", None, observe::Depth::WHOLE).unwrap(),
            observe::last_reply(&conn, "old").unwrap(),
            observe::last_prompt_at(&conn, "old").unwrap(),
        )
    };
    let there = || {
        (
            observe::recent(&conn, "/w/crag/", 3).unwrap(),
            observe::folders_of(&conn, "codex", since, 5).unwrap(),
        )
    };
    let before = (left("new"), of_old(), there());
    let last = before.0.as_ref().unwrap();
    assert_eq!(last.session_id.as_deref(), Some("old"));
    assert_eq!(before.1 .1.as_deref(), Some("It is fixed."));
    assert_eq!(before.1 .2.as_deref(), Some("2026-01-01T00:01:00Z"));
    assert_eq!(before.2 .1, ["/w/crag", "/w/crag/src"]);
    assert_eq!(before.2 .0.len(), 3);
    for _ in 0..2 {
        assert_eq!((left("new"), of_old(), there()), before);
        assert_eq!(left("old"), None);
        assert_eq!(observe::last_reply(&conn, "new").unwrap(), None);
        fold_all(&conn);
    }
    // Some packed, some not.
    keep(
        &conn,
        &seen("/w/crag/src", "old", Seen::Reply, "Fixed again."),
    );
    let folders = observe::folders_of(&conn, "codex", since, 1).unwrap();
    assert_eq!(folders, ["/w/crag/src"]);
    let reply = observe::last_reply(&conn, "old").unwrap();
    assert_eq!(reply.as_deref(), Some("Fixed again."));
}

/// A plan of forty steps, longer than one passage.
fn plan(steps: usize, long: &str) -> String {
    let step = |n| format!("{n}. Paint wall {n} {long}\n");
    format!(
        "Here is the plan for painting the kitchen in {steps} steps.\n{}",
        (1..=steps).map(step).collect::<String>()
    )
}

#[test]
fn the_step_of_a_plan_that_is_asked_for_is_what_is_quoted() {
    let conn = ledger();
    let text = plan(40, "twice, and let it dry for an hour");
    let id = keep(&conn, &seen("/w", "s", Seen::Reply, &text));
    let asked = ask("what was the 27th step of the plan for painting the kitchen?");
    for _ in 0..2 {
        let got = found(&conn, &asked);
        assert_eq!(got[0].0, id);
        assert!(got[0].1.starts_with("Here is the plan"), "{got:?}");
        assert!(got[0].1.contains(" ... 27. Paint wall 27 "), "{got:?}");
        assert!(got[0].1.chars().count() <= 400);
        // Beside a prompt nothing is made of the number.
        let beside = said(&conn, &asked, 3).unwrap();
        assert!(beside
            .iter()
            .all(|f| crate::words::one_line(&f.row.text).contains(&f.part)));
        read_all(&conn);
        fold_all(&conn);
    }
}

#[test]
fn words_wanted_whole_bring_the_whole_turn_or_what_is_around_and_the_step() {
    let conn = ledger();
    let whole = |query| Ask {
        whole: true,
        ..ask(query)
    };
    let short = plan(40, "twice, for an hour");
    assert!(short.len() < 3_000);
    keep(&conn, &seen("/w", "a", Seen::Reply, &short));
    let got = search(&conn, &whole("plan for painting the kitchen"), 5).unwrap();
    assert_eq!(got[0].part, format!("reply: {}", short.trim()));
    assert_eq!(got.len(), 1, "its other passages are in it");

    let conn = ledger();
    let long = plan(150, "twice, and let it dry for about an hour or two");
    keep(&conn, &seen("/w", "a", Seen::Reply, &long));
    let got = search(
        &conn,
        &whole("step 97 of the plan for painting the kitchen"),
        1,
    )
    .unwrap();
    let text = &got[0].part;
    assert!(text.starts_with("reply: Here is the plan"), "{text}");
    assert!(text.contains("\n97. Paint wall 97 ") || text.contains("\n...\n97. "));
    assert!(
        text.contains("\n...\n") && text.ends_with("\n..."),
        "{text}"
    );
    assert!(!text.contains("Paint wall 60 ") && text.len() < 3_000);
    // Asked for all, no word of it is given twice, and none is left out.
    let got = search(&conn, &whole("plan for painting the kitchen wall"), 50).unwrap();
    let hours: usize = got.iter().map(|f| f.part.matches("hour").count()).sum();
    assert_eq!(hours, 150);
}

#[test]
fn a_reply_given_whole_comes_with_what_it_answers_and_that_is_not_said_twice() {
    let conn = ledger();
    let asked = "I signed the lease today. What do I do about the old flat?";
    keep(&conn, &seen("/w", "a", Seen::Message, asked));
    keep(&conn, &seen("/w", "b", Seen::Message, "and the weather?"));
    keep(&conn, &seen("/w", "a", Seen::Tool, "calendar opened"));
    let reply = format!(
        "Give notice to the landlord. {}",
        "Clean it well. ".repeat(40)
    );
    keep(&conn, &seen("/w", "a", Seen::Reply, &reply));
    let all = Ask {
        whole: true,
        ..ask("notice to the landlord of the old flat")
    };
    let got = search(&conn, &all, 9).unwrap();
    let text: Vec<&str> = got.iter().map(|f| f.part.as_str()).collect();
    let times = |of: &str| text.iter().map(|t| t.matches(of).count()).sum::<usize>();
    assert_eq!(
        (times("signed the lease"), times("Give notice")),
        (1, 1),
        "{text:?}"
    );
    let want = format!("answering: {asked}\nreply: Give notice");
    assert!(
        text[0].starts_with(asked) || text[0].starts_with(&want),
        "{text:?}"
    );
    // Who says what is said where the operator speaks after another.
    keep(&conn, &seen("/w", "c", Seen::Reply, "The zebra is fed."));
    keep(&conn, &seen("/w", "c", Seen::Message, "And the lion?"));
    let zebra = Ask {
        query: "zebra",
        ..all
    };
    let got = search(&conn, &zebra, 9).unwrap();
    assert_eq!(
        got[0].part,
        "reply: The zebra is fed.\noperator: And the lion?"
    );
    let got = search(
        &conn,
        &Ask {
            query: "notice landlord",
            ..all
        },
        9,
    )
    .unwrap();
    assert!(got[0].part.starts_with(&want), "{got:?}");
}

#[test]
fn what_the_operator_said_follows_what_was_found_best() {
    let conn = ledger();
    let long = "A garden wants water, light and patience in every season. ".repeat(20);
    for i in 0..30 {
        let session = format!("s{i}");
        let mine = format!("My garden has {i} roses, and I water them on my own.");
        keep(&conn, &seen("/w", &session, Seen::Message, &mine));
        keep(&conn, &seen("/w", &session, Seen::Reply, &long));
        let mut hook = seen("/w", &session, Seen::Message, "garden task done");
        hook.said_by = Some("task-notification".into());
        keep(&conn, &hook);
    }
    let all = Ask {
        whole: true,
        ..ask("water, light and patience for a garden in every season")
    };
    for _ in 0..2 {
        let got = search(&conn, &all, 5).unwrap();
        assert_eq!(got.len(), 15);
        let mine = |f: &Found| f.row.seen == "message" && f.part.starts_with("My garden has");
        assert!(got[5..].iter().all(mine), "{got:?}");
        let mut told: Vec<&str> = got.iter().map(|f| f.part.as_str()).collect();
        told.sort_unstable();
        told.dedup();
        assert_eq!(told.len(), 15, "each once");
        let cut = Ask {
            whole: false,
            ..all
        };
        assert!(search(&conn, &cut, 5).unwrap().len() <= 5);
        fold_all(&conn);
    }
}

#[test]
fn what_was_said_on_the_day_asked_about_comes_first() {
    let conn = ledger();
    for day in 1..=20 {
        for n in 0..3 {
            let mut o = seen("/w", &format!("d{day}-{n}"), Seen::Message, "");
            o.text = format!("we moved the release to another date, meeting {day}.{n}");
            let at = format!("2026-01-{day:02}T1{n}:00:00Z");
            record_at(&conn, &o, &at).unwrap().unwrap();
        }
    }
    let from = crate::clock::unix_seconds("2026-01-05T00:00:00Z").unwrap() as u32;
    let during = [(from, from + 86_399)];
    let asked = Ask {
        during: &during,
        ..ask("what did we decide about the release?")
    };
    for _ in 0..2 {
        let got = search(&conn, &asked, 5).unwrap();
        let days = |f: &Found| f.row.seen_at.starts_with("2026-01-05");
        assert!(got[..3].iter().all(days), "{got:?}");
        assert_eq!(got.len(), 5, "and the others come after");
        read_all(&conn);
        fold_all(&conn);
    }
    // Nothing of its words is needed.
    let asked = Ask {
        query: "what happened then?",
        ..asked
    };
    assert_eq!(search(&conn, &asked, 9).unwrap().len(), 3);
}

#[test]
fn a_moment_is_opened_with_what_is_beside_it_in_its_session() {
    let conn = ledger();
    for i in 0..12 {
        let session = if i % 2 == 0 { "a" } else { "b" };
        keep(
            &conn,
            &seen("/w", session, Seen::Message, &format!("turn {i}")),
        );
    }
    for _ in 0..2 {
        let got = moment(&conn, 7).unwrap();
        let turns: Vec<&str> = got.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(turns, ["turn 2", "turn 4", "turn 6", "turn 8", "turn 10"]);
        assert!(moment(&conn, 99).unwrap().is_empty());
        fold_all(&conn);
    }
}

/// What stood beside an erased turn is read before it is cut again. That gives what reading it
/// afterwards does, to the byte, so no search is worse in between.
#[test]
fn what_is_read_ahead_is_what_would_be_read_after() {
    let after = |is_ahead: bool| {
        let conn = ledger();
        for n in 0..90 {
            let what = [Seen::Message, Seen::Reply][n % 2];
            let words = "the kettle boils near the harbour ".repeat([1, 2, 30][n % 3]);
            let text = format!("{words} and number{n}");
            let session = ["a", "b"][n / 45];
            keep(&conn, &seen(["/w", "/x"][n / 45], session, what, &text));
        }
        read_all(&conn);
        fold_all(&conn);
        let ids: std::collections::HashSet<i64> = [2, 5, 31, 32, 60].into();
        let gone: Vec<Row> = all(&conn)
            .into_iter()
            .filter(|r| ids.contains(&r.id))
            .collect();
        let ahead = match is_ahead {
            true => Ahead::of(&conn, ids).unwrap(),
            false => Ahead::default(),
        };
        take_out_these(&conn, &gone, &ahead).unwrap();
        let unread = unread_count(&conn).unwrap();
        assert_eq!(unread == 0, is_ahead, "{unread}");
        let ask = |query: &str| {
            let found = said(&conn, &ask(query), 20).unwrap();
            found.into_iter().map(|f| f.row.id).collect::<Vec<_>>()
        };
        let asks = || {
            [
                "harbour number7",
                "kettle",
                "number33 number61",
                "boiling water",
            ]
            .map(ask)
        };
        let at_once = asks();
        read_all(&conn);
        let sql = "SELECT row, turns, doc, read FROM seen_new ORDER BY row";
        let mut stmt = conn.prepare(sql).unwrap();
        let new = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)));
        type New = (i64, Vec<u8>, Vec<u8>, i64);
        let new: Vec<New> = new.unwrap().map(Result::unwrap).collect();
        (at_once, asks(), new)
    };
    let (ahead, late) = (after(true), after(false));
    assert!(!ahead.2.is_empty());
    assert_eq!((&ahead.1, &ahead.2), (&late.1, &late.2));
    assert_eq!(ahead.0, ahead.1, "it is found at once as it is later");
    assert_ne!(late.0, late.1);
}

/// A session can come to those that are erased after their blocks were packed again.
#[test]
fn what_was_packed_ahead_for_others_is_packed_once_more() {
    let conn = ledger();
    fill(&conn, 300);
    fold_all(&conn);
    let before = all(&conn);
    let ahead = Ahead::of(&conn, [2, 5, 280].into()).unwrap();
    let gone = |id: i64| [2, 7, 200].contains(&id);
    let rows: Vec<Row> = before.iter().filter(|r| gone(r.id)).cloned().collect();
    take_out_these(&conn, &rows, &ahead).unwrap();
    let mut expected = before;
    expected.retain(|r| !gone(r.id));
    assert_eq!(all(&conn), expected);
}
