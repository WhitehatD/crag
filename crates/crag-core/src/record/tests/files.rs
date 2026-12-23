use super::enter::assert_verifies;
use super::*;
use crate::cores::Named;
use std::io::Cursor;

/// What an empty ledger has after taking this file in, and what came of that.
fn imported(export: &(impl AsRef<[u8]> + ?Sized), meant: Meant) -> (Machine, Result<Imported>) {
    let m = Machine::over(ledger(), install("reader", Some(seed(9)), None));
    m.conn
        .execute("DELETE FROM cores WHERE name = 'acme/backend'", [])
        .unwrap();
    let done = import(&m.conn, Cursor::new(export), meant);
    let core = done.as_ref().map_or(1, |done| done.n);
    (Machine { core, ..m }, done)
}

fn why(done: Result<Imported>) -> String {
    format!("{:#}", done.expect_err("it was imported"))
}

/// Every row of every table that holds the record or shows it.
fn everything(m: &Machine) -> Vec<String> {
    let tables = [
        "(SELECT n, id, name, confirmed, shared, epoch_floor FROM cores)",
        "note_origin",
        "record_entries",
        "record_writers",
        "record_seats",
        "record_waiting",
        "insights",
        "note_refs",
        "note_files",
    ];
    let mut all = Vec::new();
    for table in tables {
        let sql = format!("SELECT * FROM {table} ORDER BY 1, 2");
        let mut stmt = m.conn.prepare(&sql).unwrap();
        let n = stmt.column_count();
        let mut rows = stmt.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let row: Vec<_> = (0..n).map(|at| row.get_ref(at).unwrap()).collect();
            all.push(format!("{table} {row:?}"));
        }
    }
    all
}

// --- A core as a file

#[test]
fn a_core_comes_back_from_its_file_byte_for_byte() {
    let (ana, _) = a_whole_core();
    let export = ana.export();
    let (reader, done) = imported(&export, Meant::default());
    let done = done.unwrap();
    assert_eq!(done.core, "acme/backend");
    assert_eq!(done.id, ana.id());
    assert!(!done.is_vouched);
    assert!(!crate::cores::is_confirmed(&reader.conn, done.n).unwrap());
    assert_eq!((done.known, done.waiting), (0, 2));
    let kind = |kind: Kind| {
        let entries = ana.entries();
        entries.iter().filter(|e| e.header[1] == kind as u8).count()
    };
    let counts = [Kind::Note, Kind::Relation, Kind::Deletion].map(kind);
    assert_eq!([done.notes, done.relations, done.deletions], counts);
    let lines = export.lines().count() - 1;
    assert_eq!(done.asks, kind(Kind::Ask));
    assert_eq!(
        done.others,
        lines - counts.iter().sum::<usize>() - done.asks
    );
    assert_eq!(reader.export(), export);
    reader.snapshot().assert_is(&ana.snapshot(), String::new);

    // Again it changes nothing at all.
    let before = everything(&reader);
    let again = import(&reader.conn, Cursor::new(&export), Meant::default()).unwrap();
    assert_eq!((again.known, again.notes, again.others), (lines, 0, 0));
    assert_eq!(everything(&reader), before);
    assert_verifies(&reader);

    // The entries of a second file are merged into the first.
    let mut ben = Machine::new("desktop", 2);
    ben.pull(&ana);
    // One word of it went with a deletion that then turned out not to count.
    ben.pull(&ana);
    ben.install = install("desktop", Some(format!("{} {}", seed(33), seed(12))), None);
    let new = ben.save("port", "9000", &[]);
    let done = import(&reader.conn, Cursor::new(ben.export()), Meant::default()).unwrap();
    assert_eq!((done.notes, done.known), (1, lines));
    assert_eq!(reader.state(new), State::Counts);
    assert_eq!(reader.export(), ben.export());
}

#[test]
fn a_file_with_one_bad_line_changes_nothing() {
    let ana = Machine::new("laptop", 1);
    ana.save("s", "the first", &[]);
    ana.save("s", "the second", &[]);
    let export = ana.export();
    let lines: Vec<&str> = export.lines().collect();
    assert_eq!(lines.len(), 5);
    let file = |lines: &[&str]| {
        lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>()
    };
    let changed = lines[4].replacen("the second", "the 2econd", 1);
    let spaced = lines[3].replacen(",\"h\"", ", \"h\"", 1);
    let other = Machine::new("other", 2);
    other.save("s", "of another core", &[]);
    let others = other.export();
    let others: Vec<&str> = others.lines().collect();
    let [head, genesis, who, first, second] = lines[..] else {
        unreachable!()
    };
    let long = format!("{{\"b\":\"{}", "A".repeat(1 << 21));
    let old = head.replace(":2}", ":1}");
    let cases = [
        (file(&[]), "the file is empty"),
        (
            file(&["{}"]),
            "line 1: not a crag entry: its first line does not name a core",
        ),
        (
            file(&[&old, genesis]),
            "line 1: an export in format 1; this crag reads format 2",
        ),
        (
            file(&[head, genesis, who, first, &changed]),
            "line 5: the words are not the ones signed",
        ),
        (
            file(&[head, genesis, who, &spaced]),
            "line 4: not a crag entry: its line has another form",
        ),
        (
            file(&[head, genesis, who, second, first]),
            "line 5: the lines are not in order",
        ),
        (
            file(&[head, genesis, who, who]),
            "line 4: the lines are not in order",
        ),
        (
            file(&[head, genesis, who, others[3]]),
            "line 4: an entry of another core",
        ),
        (
            file(&[head, genesis, &long]),
            "line 3: it is longer than an entry can be",
        ),
        (
            export.trim_end().to_string(),
            "line 5: the file ends in the middle of it",
        ),
    ];
    for (file, expected) in cases {
        let (reader, done) = imported(&file, Meant::default());
        assert_eq!(why(done), expected);
        assert_eq!(
            everything(&reader),
            everything(&imported("", Meant::default()).0)
        );
    }
    // Without its first entry nothing of a core can count.
    let (_, done) = imported(&file(&[head, who, first]), Meant::default());
    assert!(why(done).contains("does not start with its first entry"));
    // Where that is known, the rest is taken, and waits for what is missing.
    let (reader, done) = imported(&file(&[head, genesis]), Meant::default());
    done.unwrap();
    let rest = file(&[head, second]);
    let done = import(&reader.conn, Cursor::new(&rest), Meant::default()).unwrap();
    assert_eq!((done.notes, done.waiting, done.named), (1, 1, None));
    assert_eq!(verify(&reader.conn, reader.core).unwrap().waiting, 1);
    let all = import(&reader.conn, Cursor::new(&export), Meant::default()).unwrap();
    assert_eq!((all.notes, all.known, all.waiting), (1, 2, 0));
    assert_eq!(reader.export(), export);
}

/// The files that another program refuses are refused here at the same line, by
/// an import and by a check alike.
#[test]
fn every_file_of_refused_json_is_refused() {
    let refused = include_str!("../../../../crag-record/tests/vectors/refused.json");
    let refused: serde_json::Value = serde_json::from_str(refused).unwrap();
    let cases = refused["cases"].as_array().unwrap();
    assert!(cases.len() >= 54);
    let folder = Folder::new();
    let path = folder.0.join("core.jsonl");
    for case in cases {
        let mut file = case["file"].as_str().unwrap().as_bytes().to_vec();
        if let Some(at) = case["at"].as_array() {
            let byte = crag_crypto::encoding::unhex(at[0].as_str().unwrap()).unwrap();
            let place = file.iter().position(|b| *b == b'@').unwrap();
            let stands_for = byte.repeat(at[1].as_u64().unwrap() as usize);
            file.splice(place..=place, stands_for);
        }
        let expected = match case["why"].as_str().unwrap() {
            "the first entry of the core is missing" => {
                "does not start with its first entry".into()
            }
            _ if file.is_empty() => "the file is empty".into(),
            _ => format!("line {}: ", case["line"]),
        };
        std::fs::write(&path, &file).unwrap();
        let (_, done) = imported(&file, Meant::default());
        let checked = verify_file(&path, None, Meant::default());
        let checked = format!("{:#}", checked.expect_err("it was checked"));
        for why in [why(done), checked] {
            assert!(why.contains(&expected), "{}: {why}", case["case"]);
        }
    }
}

/// Whatever byte of a file is changed, and however, nothing of it is taken in.
#[test]
fn a_file_with_any_byte_changed_is_refused() {
    let ana = Machine::new("laptop", 1);
    let first = ana.save("s", "the first", &[]);
    ana.save("s", "the second", &[(Relation::Supersedes, first)]);
    let export = ana.export().into_bytes();
    let (reader, _) = imported("", Meant::default());
    let before = everything(&reader);
    for at in 0..export.len() {
        let mut changed = export.clone();
        // Another bit from one byte to the next, so that every one has its turn.
        changed[at] ^= 1 << (at % 8);
        let done = import(&reader.conn, Cursor::new(&changed), Meant::default());
        assert!(done.is_err(), "byte {at} of {}", export.len());
    }
    assert_eq!(everything(&reader), before);
    import(&reader.conn, Cursor::new(&export), Meant::default()).unwrap();
}

/// The files another program reads are read here alike, by an import into a
/// ledger that never had the core and by a check. In one of them the words of the
/// first entry are of a later version, which only that entry does not count for.
#[test]
fn every_file_of_read_json_is_read_as_it_says() {
    let read = include_str!("../../../../crag-record/tests/vectors/read.json");
    let read: serde_json::Value = serde_json::from_str(read).unwrap();
    let cases = read["cases"].as_array().unwrap();
    assert!(cases.len() >= 6);
    let folder = Folder::new();
    let path = folder.0.join("core.jsonl");
    let mut unnamed = 0;
    for case in cases {
        let file = case["file"].as_str().unwrap();
        let says: Vec<&str> = case["says"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line.as_str().unwrap())
            .collect();
        let (reader, done) = imported(file, Meant::default());
        let done = done.unwrap();
        assert_eq!(reader.export(), file, "{}", case["case"]);
        assert_eq!((done.known, done.waiting), (0, 0));
        match &done.named {
            Some(name) => assert_eq!((&done.core, &name[..]), (name, "acme/backend")),
            None => {
                unnamed += 1;
                assert_eq!(done.core, format!("core~{}", &done.id.to_string()[..4]));
            }
        }

        let states = reader.snapshot().states;
        let not_counted = states
            .iter()
            .filter(|(_, (state, _))| *state != State::Counts);
        let not_counted: Vec<String> = not_counted.map(|(id, _)| id.short()).collect();
        let said = says
            .iter()
            .filter_map(|line| line.split_once(") does not count: "));
        let said: Vec<&str> = said.map(|(entry, _)| &entry.trim()[..8]).collect();
        assert_eq!(not_counted, said, "{}", case["case"]);
        for line in &says {
            let Some((subject, heads)) = line
                .trim()
                .split_once(": stands at ")
                .or_else(|| line.trim().split_once(": open between "))
            else {
                continue;
            };
            let ours = crate::subject::heads(&reader.conn, reader.core, None, subject).unwrap();
            let ours: BTreeSet<String> = ours
                .iter()
                .map(|note| reader.entry(*note).short())
                .collect();
            let heads: BTreeSet<String> = heads.split(", ").map(String::from).collect();
            assert_eq!(ours, heads, "{}", case["case"]);
        }

        std::fs::write(&path, file).unwrap();
        let (_, checked) = verify_file(&path, None, Meant::default()).unwrap();
        assert_eq!(checked.damage, [] as [String; 0]);
        let not_counted = checked.unadmitted
            + checked.after_removal
            + checked.not_permitted
            + checked.not_understood;
        assert_eq!((checked.entries, not_counted), (states.len(), said.len()));
        assert_verifies(&reader);
    }
    assert_eq!(unnamed, 1);
}

/// A name proves nothing: anyone can make a core called like another.
#[test]
fn a_file_is_only_taken_for_the_core_it_should_be() {
    let ana = Machine::new("laptop", 1);
    ana.save("s", "the real one", &[]);
    let forger = Machine::new("laptop", 2);
    forger.save("s", "not the real one", &[]);
    let (real, forged) = (ana.export(), forger.export());
    let named = |id: Id| Named {
        name: "acme/backend".into(),
        id: Some(id),
        project: None,
        file: PathBuf::from(".crag/core"),
    };
    let by_id = |id: Id| Meant {
        id: Some(id),
        named: None,
    };

    // By an id somebody gave.
    let (reader, done) = imported(&real, by_id(ana.id()));
    let done = done.unwrap();
    assert!(done.is_vouched && crate::cores::is_confirmed(&reader.conn, done.n).unwrap());
    let refused = why(import(&reader.conn, Cursor::new(&forged), by_id(ana.id())));
    let expected = format!("this file is of core {}, not of {}", forger.id(), ana.id());
    assert_eq!(refused, expected);
    // By the core this machine calls that.
    let refused = why(import(&reader.conn, Cursor::new(&forged), Meant::default()));
    assert!(refused.contains(&ana.id().to_string()), "{refused}");
    assert!(refused.ends_with(&format!("say so with --core {}", forger.id())));
    assert!(
        import(&reader.conn, Cursor::new(&real), Meant::default())
            .unwrap()
            .is_vouched
    );
    // By what the repository says.
    let here = named(ana.id());
    let meant = Meant {
        id: None,
        named: Some(&here),
    };
    let (_, done) = imported(&real, meant);
    assert!(done.unwrap().is_vouched);
    let (_, done) = imported(&forged, meant);
    assert!(why(done).contains(".crag/core says"));
    let other = Named {
        name: "acme/other".into(),
        ..named(ana.id())
    };
    let meant = Meant {
        id: None,
        named: Some(&other),
    };
    let (_, done) = imported(&forged, meant);
    assert!(!done.unwrap().is_vouched, "it speaks of another core");

    // Whoever means it all the same gets it under another name.
    let done = import(&reader.conn, Cursor::new(&forged), by_id(forger.id())).unwrap();
    let hex = forger.id().to_string();
    assert_eq!(done.core, format!("acme/backend~{}", &hex[..4]));
    // Everybody has a core called personal, and none is another's.
    let own = Machine { core: 1, ..ana };
    own.save("s", "mine", &[]);
    let (reader, done) = imported(&own.export(), Meant::default());
    assert!(why(done).contains("has no entry yet"));
    let done = import(&reader.conn, Cursor::new(own.export()), by_id(own.id())).unwrap();
    assert!(done.core.starts_with("personal~"));
    assert_eq!(core_id(&reader.conn, 1).unwrap(), None);
}

/// Nothing is written to a core that came in a file: its key is not here.
#[test]
fn an_imported_core_is_read_and_not_written() {
    let ana = Machine::new("laptop", 1);
    ana.save("s", "a note", &[]);
    let (reader, _) = imported(&ana.export(), Meant::default());
    assert_eq!(reader.heads("s").len(), 1);
    let refused = may_write(&reader.conn, &reader.install, reader.core).unwrap_err();
    assert!(refused.to_string().contains("its key is not in it"));
    assert!(may_write(&reader.conn, &reader.install, 1).is_ok());
}

// --- The full check

#[test]
fn a_whole_core_verifies_and_what_is_worth_knowing_is_counted() {
    let (ana, _) = a_whole_core();
    let found = assert_verifies(&ana);
    assert_eq!(found.id, Some(ana.id()));
    assert_eq!(found.entries, ana.entries().len());
    assert_eq!((found.waiting, found.unadmitted), (2, 1));
    assert_eq!((found.after_removal, found.not_permitted), (3, 0));
    assert_eq!((found.migrated, found.moved, found.late), (0, 1, 0));
    assert_eq!(found.wordless, 0);
    let [(key, label, _)] = &found.forks[..] else {
        panic!("{:?}", found.forks)
    };
    assert_eq!(
        (key.as_str(), label.as_str()),
        (&hex(&public(2)[..4])[..], "ben")
    );
    // A core in which nothing is signed has nothing to check.
    let empty = verify(&ana.conn, 1).unwrap();
    assert_eq!((empty.id, empty.entries, empty.damaged), (None, 0, 0));
}

/// Changes one thing in a ledger behind crag's back, and asserts that the full
/// check finds it.
fn assert_finds(m: &Machine, change: &str, expected: &str) {
    m.conn.execute_batch("SAVEPOINT damage").unwrap();
    m.conn.execute_batch(change).unwrap();
    let found = verify(&m.conn, m.core).unwrap();
    assert!(
        found.damage.iter().any(|what| what.contains(expected)),
        "{change}: {:?}",
        found.damage
    );
    assert!(found.damaged >= found.damage.len());
    m.conn
        .execute_batch("ROLLBACK TO damage; RELEASE damage")
        .unwrap();
}

/// Neither the note itself nor a quote of it under another one, whichever part of it was
/// changed.
#[test]
fn an_agent_is_given_only_the_words_that_were_signed() {
    let m = Machine::new("laptop", 1);
    let first = m.number(m.save("s", "the first", &[]));
    let second = m.number(m.save("s", "the second", &[]));
    let gone = m.save("t", "a password", &[]);
    m.delete(gone);
    let waits = m.save_unsigned("u", "not signed yet", &[]);
    for id in [first, second, m.number(gone), waits] {
        assert!(!is_changed(&m.conn, id).unwrap(), "#{id}");
    }
    assert_eq!(changed_notes(&m.conn, 9).unwrap(), [] as [i64; 0]);
    let on_subject = |id: i64| {
        let mut slots = crate::subject::Slots::new(&m.conn).unwrap();
        let slot = crate::subject::slot(id, 3, &mut slots).unwrap();
        slot.unwrap()
    };
    assert_eq!(on_subject(second).earlier[0].said, "the first");
    m.conn
        .execute_batch("DROP TRIGGER signed_note_unchanged")
        .unwrap();
    let entry = "(SELECT entry FROM note_origin WHERE note_id = ?1)";
    for change in [
        "UPDATE insights SET content = 'another word' WHERE id = ?1".to_string(),
        "UPDATE insights SET headline = 'another word' WHERE id = ?1".to_string(),
        format!("UPDATE record_entries SET signature = zeroblob(64) WHERE n = {entry}"),
    ] {
        for id in [first, second] {
            m.conn.execute_batch("SAVEPOINT change").unwrap();
            assert_eq!(m.conn.execute(&change, [id]).unwrap(), 1);
            assert_eq!(changed_notes(&m.conn, 9).unwrap(), [id], "{change}");
            let words = as_signed(&m.conn, id, "another word".into());
            assert_eq!(words.unwrap(), CHANGED);
            if id == first {
                assert_eq!(on_subject(second).earlier[0].said, CHANGED);
            } else if change.contains("headline") {
                let current = on_subject(first).current.unwrap();
                assert_eq!(current.headline.as_deref(), Some(CHANGED));
            }
            m.conn
                .execute_batch("ROLLBACK TO change; RELEASE change")
                .unwrap();
        }
    }
}

#[test]
fn damage_is_found_wherever_it_is() {
    let (ana, _) = a_whole_core();
    ana.conn
        .execute_batch("DROP TRIGGER signed_note_unchanged; DROP TRIGGER signed_note_kept;")
        .unwrap();
    // The first note of this ledger, by its entry and by its row.
    let n: i64 = ana.one(
        "SELECT MIN(n) FROM record_entries WHERE kind = 3 AND payload IS NOT NULL AND core = ?1",
        ana.core,
    );
    let id = note_of(&ana.conn, n).unwrap().unwrap();
    let not_signed = format!("the words of #{id} in this ledger are not the ones signed");
    let row = "its row does not say what its header says";
    let state = "it is kept as something else than the rules say";
    let entry = |set: &str| format!("UPDATE record_entries SET {set} WHERE n = {n}");
    for (change, expected) in [
        (
            format!("UPDATE insights SET content = 'x' WHERE id = {id}"),
            &not_signed[..],
        ),
        (
            format!("UPDATE insights SET tags = 'x' WHERE id = {id}"),
            &not_signed,
        ),
        (format!("DELETE FROM insights WHERE id = {id}"), &not_signed),
        (entry("payload = CAST('{}' AS BLOB)"), &not_signed),
        (entry("blinder = zeroblob(32)"), &not_signed),
        (
            entry("signature = zeroblob(64)"),
            "the signature does not verify",
        ),
        (
            entry("header = CAST(substr(header, 1, 73) || x'01' || substr(header, 75) AS BLOB)"),
            "the signature does not verify",
        ),
        (entry("header = x'02'"), "not a crag entry"),
        (entry("id = zeroblob(32)"), row),
        (entry("kind = 6"), row),
        (entry("seq = seq + 1"), row),
        (entry("height = height + 1"), row),
        (entry("writer = (SELECT MAX(w) FROM record_writers)"), row),
        (entry("state = 1"), state),
        (entry("state = 2"), state),
        (entry("state = 5"), state),
        (
            entry("seat = NULL"),
            "its row names other entries than its header",
        ),
        (
            entry("about = 1"),
            "its row names other entries than its header",
        ),
        (
            entry("state = 3"),
            "whether it counts is not what the removals say",
        ),
        (
            "UPDATE record_entries SET state = 0 WHERE state = 3".into(),
            "whether it counts is not what the removals say",
        ),
        (
            "UPDATE record_seats SET cut = 1 - cut WHERE label = 'cleo'".into(),
            "is kept as another one",
        ),
        (
            "UPDATE record_seats SET label = 'x' WHERE label = 'cleo'".into(),
            "is not one an entry made",
        ),
        (
            "UPDATE record_seats SET owner = 1".into(),
            "is not one an entry made",
        ),
        (
            "DELETE FROM record_seats WHERE label = 'ben again'".into(),
            "a seat an entry made is missing",
        ),
        (
            "UPDATE record_writers SET fork = NULL".into(),
            "is not what the entries say",
        ),
        (
            "UPDATE record_writers SET fork = 1 WHERE fork IS NULL".into(),
            "is not what the entries say",
        ),
        (
            "UPDATE record_writers SET let_in = NULL".into(),
            "is not what the entries say",
        ),
        ("UPDATE cores SET epoch_floor = 0".into(), "asks for key 1"),
        ("DELETE FROM record_waiting".into(), "nothing says for what"),
    ] {
        assert_finds(&ana, &change, expected);
    }
    // An entry whose words are here although a deletion of it counts.
    let deleted = "SELECT d.about FROM record_entries d JOIN record_entries e ON e.n = d.about
                    WHERE d.kind = 5 AND d.state = 0 AND d.core = ?1";
    let deleted: i64 = ana.one(deleted, ana.core);
    let words = Body {
        blinder: [0; 32],
        payload: b"{}".to_vec(),
    };
    assert_ne!(
        words.commitment(),
        header_of(&ana.conn, deleted).unwrap().commitment
    );
    // Nobody can make words that fit, so they are only put there and found not
    // to be the ones signed.
    let change = format!(
        "UPDATE record_entries SET payload = CAST('{{}}' AS BLOB), blinder = zeroblob(32)
          WHERE n = {deleted}"
    );
    assert_finds(&ana, &change, "are not the ones signed");
    assert_verifies(&ana);
}

/// Words can go without anybody having deleted them, and that is said.
#[test]
fn a_note_that_lost_its_words_for_no_reason_is_counted() {
    let ana = Machine::new("laptop", 1);
    let id = ana.save("s", "a note", &[]);
    let reader = Machine::new("reader", 2);
    reader.name_core(ana.id());
    for entry in ana.entries() {
        let same = entry.header == find(&ana, id).header;
        reader.take(&if same { without_words(&entry) } else { entry });
    }
    assert_eq!(assert_verifies(&reader).wordless, 1);
    let words = |m: &Machine| about(&m.conn, m.number(id)).unwrap().signed.unwrap().words;
    assert_eq!(words(&reader), Words::NeverCame);
    ana.delete(id);
    assert_eq!(assert_verifies(&ana).wordless, 0);
    assert!(matches!(words(&ana), Words::Deleted { by, .. } if by == "laptop"));
}

#[test]
fn the_same_check_is_made_of_a_file_and_leaves_nothing_behind() {
    let (ana, _) = a_whole_core();
    let folder = Folder::new();
    let file = folder.0.join("core.jsonl");
    std::fs::write(&file, ana.export()).unwrap();
    let (imported, found) = verify_file(&file, None, Meant::default()).unwrap();
    assert_eq!(found, assert_verifies(&ana));
    assert_eq!((imported.waiting, imported.is_vouched), (2, false));
    let (imported, _) = verify_file(&file, Some(&ana.conn), Meant::default()).unwrap();
    assert!(imported.is_vouched, "this machine has the core");

    let damaged = ana.export().replacen("10 a minute", "99 a minute", 1);
    std::fs::write(&file, damaged).unwrap();
    let refused = verify_file(&file, None, Meant::default()).unwrap_err();
    assert!(refused
        .to_string()
        .ends_with("the words are not the ones signed"));
    let meant = Meant {
        id: Some(Id([7; 32])),
        named: None,
    };
    std::fs::write(&file, ana.export()).unwrap();
    let refused = verify_file(&file, None, meant).unwrap_err().to_string();
    assert!(refused.contains("not of 0707"), "{refused}");
    assert!(verify_file(&folder.0.join("no such file"), None, meant).is_err());
    let left: Vec<_> = std::fs::read_dir(&folder.0).unwrap().collect();
    assert_eq!(left.len(), 1, "{left:?}");
}

// --- What people are shown

#[test]
fn the_writers_of_a_core_are_shown_with_what_happened_to_their_keys() {
    let (ana, _) = a_whole_core();
    let Writers { seats, strangers } = writers(&ana.conn, ana.core).unwrap();
    let labels: Vec<&str> = seats.iter().map(|seat| seat.label.as_str()).collect();
    assert_eq!(labels, ["laptop", "ben", "cleo", "ben again"]);
    let [laptop, ben, cleo, again] = &seats[..] else {
        unreachable!()
    };
    assert!(laptop.is_owner && !ben.is_owner);
    assert_eq!(laptop.key.as_deref(), Some(&hex(&public(1)[..4])[..]));
    let says = |seat: &WriterSeen| -> Vec<String> {
        let says = seat.says.iter();
        says.map(|link| format!("{} {}", link.kind, link.name))
            .collect()
    };
    assert_eq!(says(laptop), ["machine laptop"]);
    assert!(laptop.twice.is_empty() && laptop.uncounted == 0 && laptop.last.is_some());
    // Two copies of one ledger each went on with a key of their own.
    let [twice] = &ben.twice[..] else {
        panic!("{:?}", ben.twice)
    };
    assert_eq!(twice.key, hex(&public(2)[..4]));
    assert!(!twice.is_elsewhere && !twice.is_invite);
    let since = [public(12), public(22)].map(|key| hex(&key[..4]));
    assert!(since.contains(twice.since.as_ref().unwrap()));
    assert!(cleo.is_removed && cleo.uncounted == 3 && !cleo.removal_waits);
    // The key of the last one was in the core already, and stays where it was.
    assert_eq!((again.key.as_deref(), again.entries), (None, 0));
    let stranger = |key: u8, n: usize| (hex(&public(key)[..4]), n);
    assert_eq!(strangers, [stranger(98, 1), stranger(99, 2)]);
}

#[test]
fn a_ledger_knows_that_its_own_key_was_used_elsewhere() {
    let folder = Folder::new();
    let [here, there] = ["a.db", "restored.db"].map(|name| folder.0.join(name));
    let lost = Machine::on_disk("laptop", &here);
    lost.save("s", "in the backup", &[]);
    let restored = copy_files(&lost, &here, &there);
    lost.save("s", "after the backup", &[]);
    assert_eq!(own_keys_used_twice(&restored.conn).unwrap(), []);
    restored.pull(&lost);
    let found = own_keys_used_twice(&restored.conn).unwrap();
    let [(core, twice)] = &found[..] else {
        panic!("{found:?}")
    };
    assert_eq!(core, "acme/backend");
    assert_eq!(
        (twice.seq, twice.is_elsewhere, &twice.since),
        (3, true, &None)
    );
    // It goes on with another key, and says which.
    restored.save("s", "it goes on", &[]);
    let found = own_keys_used_twice(&restored.conn).unwrap();
    let since = found[0].1.since.clone().unwrap();
    let key: [u8; 32] = restored.one(
        "SELECT key FROM record_writers WHERE core = ?1 AND elsewhere IS NULL",
        restored.core,
    );
    assert_eq!(since, hex(&key[..4]));
}

#[test]
fn an_invite_used_twice_and_a_removal_that_waits_are_shown() {
    let ana = Machine::new("laptop", 1);
    let invite = ana.let_in(public(5), "ben", Role::Writer);
    let seat = |m: &Machine| writers(&m.conn, m.core).unwrap().seats.swap_remove(1);
    assert_eq!((seat(&ana).key, seat(&ana).entries), (None, 0));
    // Two machines each let their own key in with that of the invite.
    let join = |name: &str, own: u8| {
        let m = Machine::new(name, 5);
        m.pull(&ana);
        let given = Some(format!("{} {}", seed(own), seed(5)));
        let m = Machine {
            install: install(name, given, None),
            ..m
        };
        m.save("s", name, &[]);
        m
    };
    let (ben, other) = (join("desktop", 2), join("somebody", 3));
    ana.pull(&ben);
    assert_eq!(seat(&ana).key, Some(hex(&public(2)[..4])));
    assert_eq!(seat(&ana).twice, []);
    ana.pull(&other);
    let shown = seat(&ana);
    let [twice] = &shown.twice[..] else {
        panic!("{:?}", shown.twice)
    };
    assert!(twice.is_invite && twice.seq == 0);

    // A copy that lacks what a removal names has not applied it.
    ana.remove(invite, None);
    let reader = Machine::new("reader", 9);
    reader.name_core(ana.id());
    let missing = other.heads("s").pop_first().unwrap();
    for entry in ana.entries() {
        if crag_record::id_of(&entry.header) != missing {
            reader.take(&entry);
        }
    }
    let shown = seat(&reader);
    assert!(shown.removal_waits && !shown.is_removed);
    let found = assert_verifies(&reader);
    assert_eq!(
        (found.removals_waiting, found.waiting),
        (vec!["ben".into()], 1)
    );
    reader.pull(&ana);
    let shown = seat(&reader);
    assert!(!shown.removal_waits && shown.is_removed);
}

#[test]
fn a_note_says_who_wrote_it_and_over_what() {
    let mut ana = Machine::new("laptop", 1);
    ana.install.person = Some("ana".into());
    let first = ana.save("s", "the first", &[]);
    let id = ana.save("s", "the second", &[]);
    let first = ana.number(first);
    let shown = about(&ana.conn, ana.number(id)).unwrap();
    assert_eq!(shown.core, "acme/backend");
    let signed = shown.signed.unwrap();
    assert_eq!((signed.entry, signed.state), (id, State::Counts));
    assert_eq!(
        (signed.label.as_deref(), signed.is_owner),
        (Some("laptop"), true)
    );
    assert_eq!(signed.key, hex(&public(1)[..4]));
    let says = signed
        .says
        .iter()
        .map(|link| format!("{} {}", link.kind, link.name));
    let says: Vec<String> = says.collect();
    assert_eq!(
        says,
        ["person ana", "machine laptop", "agent codex", "session s1"]
    );
    assert_eq!(
        (signed.over, signed.behind),
        (vec![format!("#{first}")], None)
    );
    assert_eq!((signed.entered, signed.words), (None, Words::Here));

    // One behind another, by its place, and one that is not signed.
    let late = ana.late("s", id, None);
    let signed = about(&ana.conn, ana.number(late)).unwrap().signed.unwrap();
    assert_eq!(signed.over, [] as [String; 0]);
    assert_eq!(signed.behind, Some(format!("#{}", ana.number(id))));
    let waits = ana.save_unsigned("s", "not signed", &[]);
    assert_eq!(about(&ana.conn, waits).unwrap().signed, None);
    let refused = about(&ana.conn, 99).unwrap_err().to_string();
    assert_eq!(refused, "there is no note #99");

    // A deletion that no longer counts gives no words back by itself.
    let seat = ana.let_in(public(2), "ben", Role::Writer);
    let ben = Machine::new("desktop", 2);
    ben.pull(&ana);
    let gone = ben.delete(id);
    let words = || {
        about(&ben.conn, ben.number(id))
            .unwrap()
            .signed
            .unwrap()
            .words
    };
    assert!(matches!(words(), Words::Deleted { by, .. } if by == "ben"));
    let removal = ana.remove(seat, None);
    let entry = find(&ana, removal);
    ben.take(&entry);
    assert_eq!(ben.state(gone), State::AfterRemoval);
    assert_eq!(words(), Words::DeletionEnded);
    let why = uncounted(State::AfterRemoval, "acme/backend").unwrap();
    assert_eq!(why, "its writer had been removed from acme/backend");
    assert_eq!(uncounted(State::Counts, "acme/backend"), None);
}
