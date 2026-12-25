//! Single things, erased by their numbers.

use super::*;
use crate::session::{Did, Started};
use crate::store::pack;
use rusqlite::types::Value;
use std::collections::BTreeMap;

const WORD: &str = "zanzibarquokka";

impl Bed {
    fn one(&self, session: &str, kind: Kind, subject: Option<&str>, text: &str) -> i64 {
        let o = seen(session, "/work", kind, subject, text);
        observe::record(&self.conn, &o).unwrap().unwrap()
    }

    fn erase(&self, ids: &[i64]) -> Done {
        self.forget(&What::Things(ids.to_vec()), false)
    }

    /// Whether anything that is packed has `word` in it once it is unpacked.
    fn is_in_blocks(&self, word: &str) -> bool {
        let sql = "SELECT data FROM seen_block UNION ALL SELECT data FROM attic";
        let mut stmt = self.conn.prepare(sql).unwrap();
        let mut blocks = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0)).unwrap();
        let has = |block: Vec<u8>| {
            let bytes = pack::unpack(&block).unwrap().to_ascii_lowercase();
            bytes.windows(word.len()).any(|at| at == word.as_bytes())
        };
        blocks.any(|block| has(block.unwrap()))
    }

    /// Whether the index has `word`: in a list, or in a passage that waits.
    fn is_listed(&self, word: &str) -> bool {
        let number = crag_find::words::query(word)[0];
        let mut list = self
            .conn
            .prepare("SELECT 1 FROM seen_list WHERE term = ?1")
            .unwrap();
        let mut waits = self.conn.prepare("SELECT doc FROM seen_new").unwrap();
        let docs = waits.query_map([], |r| r.get::<_, Vec<u8>>(0)).unwrap();
        list.exists([number as i32]).unwrap()
            || docs
                .map(Result::unwrap)
                .any(|doc| crag_find::lists::weight_in(&doc, number).is_some())
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        seen::each(&self.conn, 0, |row| {
            rows.push(row);
            Ok(())
        })
        .unwrap();
        rows
    }

    /// Every row of every table as it is, but for the index of what was seen, and what
    /// says how far a forget or an import has come.
    fn everything(&self) -> BTreeMap<String, Vec<String>> {
        let sql = "SELECT name FROM sqlite_master WHERE type = 'table'
                    AND sql NOT LIKE 'CREATE VIRTUAL%' AND name NOT GLOB '*_fts*'
                    AND name NOT GLOB 'seen_*' AND name NOT GLOB 'import_*'
                    AND name NOT IN ('jobs_done', 'attic', 'session_now')";
        let mut all = BTreeMap::new();
        for table in strings(&self.conn, sql).unwrap() {
            let sql = format!("SELECT * FROM {table}");
            let mut stmt = self.conn.prepare(&sql).unwrap();
            let columns = stmt.column_count();
            let rows = stmt.query_map([], |r| {
                let values = (0..columns).map(|at| Ok(format!("{:?}", r.get::<_, Value>(at)?)));
                values.collect::<rusqlite::Result<Vec<_>>>()
            });
            let rows = rows.unwrap().map(|row| row.unwrap().join(" "));
            all.insert(table, rows.collect());
        }
        // Those only an older crag reads can be packed away.
        let columns = ["session_id", "subject", "reply", "fact", "text"];
        for table in ["passages", "tool_calls", "check_results", "fact_deliveries"] {
            let mut rows = Vec::new();
            purge(&self.conn, table, &columns, &mut |of| {
                rows.push(of.join(" "));
                false
            })
            .unwrap();
            all.insert(format!("{table}, wherever it is"), rows);
        }
        all
    }

    fn state(&self, session: &str) -> crate::session::State {
        let now = crate::session::read(&self.conn, session).unwrap();
        now.unwrap().state
    }

    /// What was seen, folded and read, and what only an older crag reads packed away.
    fn pack_all(&self) {
        let encoder = crate::index::encoder();
        while seen::read_some(&self.conn, &encoder, 100).unwrap() > 0 {}
        while seen::fold(&self.conn, 1).unwrap() {}
        let until = crate::Deadline::within(Duration::from_secs(60));
        while crate::moving::step(&self.conn, until).unwrap() {}
        assert_eq!(self.count("SELECT COUNT(*) FROM observations"), 0);
    }

    /// One message, one command, one file that is changed and one answer of session `s`,
    /// each with [`WORD`] in it, and in every other place that keeps words of those.
    fn say_it_everywhere(&self) -> [i64; 4] {
        let asks = "now rename the zanzibarquokka client";
        let runs = "cat zanzibarquokka.txt";
        let edits = "/work/src/zanzibarquokka.rs";
        let says = "The zanzibarquokka client has its new name.";
        let ids = [
            self.one("s", Kind::Message, None, asks),
            self.one("s", Kind::Tool, Some(runs), "the zanzibarquokka key is 12"),
            self.one("s", Kind::Tool, Some(edits), "changed"),
            self.one("s", Kind::Reply, None, says),
        ];
        let path = "src/zanzibarquokka.rs";
        let call = |tool: &str, subject: &str| LoggedCall {
            project: Some("work".into()),
            tool: tool.into(),
            subject: Some(subject.into()),
            ok: None,
        };
        for (call, touched) in [
            (call("Bash", runs), Vec::new()),
            (
                call("Bash", edits),
                vec![Touched {
                    project: Some("work".into()),
                    path: path.into(),
                    tool: "Edit".into(),
                }],
            ),
        ] {
            let touch = Touch {
                session_id: "s".into(),
                call: Some(call),
                touched,
            };
            record_touch(&self.conn, &touch).unwrap();
        }
        let note = self.save("work", "names are short here");
        crate::files::record_edits(&self.conn, note, "s").unwrap();
        let run = Started {
            id: "b1".into(),
            what: "Build the zanzibarquokka".into(),
            at: stamp::now().as_secs() as i64,
        };
        let did = Did {
            typed: Some(asks.into()),
            replied: Some(says.into()),
            asked: Some("zanzibarquokka client name".into()),
            touched: vec![("work".into(), path.into())],
            started: Some((run, "/home/x/s.jsonl".into())),
            ..Default::default()
        };
        crate::session::did(&self.conn, "s", "/work", 2, &did).unwrap();
        let meant = crate::session::Meant::new(says, meant_of("quagga"));
        assert!(crate::session::keep_meant(&self.conn, "s", meant).unwrap());
        let [first, .., last] = ids;
        self.conn
            .execute_batch(&format!(
                "INSERT INTO passages (session_key, session_id, folder, first_obs, last_obs,
                                       first_at, last_at, text)
                 VALUES ('s', 's', '/work', {first}, {last}, 't', 't', '{asks} {says}'),
                        ('s', 's', '/work', 1, 3, 't', 't', 'another passage of it'),
                        ('other', 'other', '/work', {first}, {last}, 't', 't', 'not of it');
                 INSERT INTO passages_fts (passages_fts) VALUES ('rebuild');
                 INSERT INTO observations_fts (observations_fts) VALUES ('rebuild');
                 INSERT INTO check_results
                     (check_lane_id, seq, outcome, reply, state, grade, session_id, ran_at)
                 VALUES (2, 1, 'x', 'violated
                     `{runs}` ran before the test', 'x', 'x', 'other', 't'),
                        (2, 2, 'x', 'holds', 'x', 'x', 's', 't');
                 INSERT INTO fact_deliveries (session_id, check_id, fact, surface, delivered_at)
                 VALUES ('other', 2, 'broken: {runs}', 'prompt', 't');
                 INSERT INTO fact_cache (check_id, sig, fact, claim)
                 VALUES (2, 'x', 'broken: {runs}', 'the test comes first');
                 INSERT INTO first_files (reading, session_id, own_until, touched)
                 VALUES (1, 's', 9, '[\"{path}\"]'), (1, 'other', 9, '[]');
                 INSERT INTO asks_said (message, note_id, first) VALUES ({first}, {note}, 1), (1, 1, 1);
                 INSERT INTO asks_waiting (note_id, first, how, harness, session_id, message, created_at)
                 VALUES ({note}, 1, 'said', 'codex', 's', {first}, 't');"
            ))
            .unwrap();
        // The notes are in the index: whoever writes next would put them there.
        crate::index::settle(&self.conn).unwrap();
        ids
    }
}

/// Every table, and whether it can have words of an entry. A new one has to be thought
/// about: where it can, [`things::copies`] deals with it.
#[test]
fn every_table_is_known_to_keep_words_of_an_entry_or_not_to() {
    let bed = Bed::new("words-in");
    let has_words = [
        // The entry, and what it is found by.
        "observations",
        "observations_fts",
        "seen_block",
        "seen_list",
        "seen_part",
        "seen_new",
        "seen_folder",
        "passages",
        "passages_fts",
        // What was put down beside it.
        "session_now",
        "working_set",
        "note_edits",
        "first_files",
        "tool_calls",
        "check_results",
        "fact_deliveries",
        "fact_cache",
        "attic",
        // Its number.
        "asks_said",
        "asks_waiting",
    ];
    let has_none = [
        // Entries by their numbers: what is gone is shown nowhere.
        "first_lines",
        "import_rows",
        // Which sessions and imports there were, when and where.
        "first_chats",
        "first_notes",
        "first_readings",
        "first_sessions",
        "git_watermarks",
        "harness_sightings",
        "import_keys",
        "import_records",
        "import_sources",
        "imports",
        "project_folders",
        "save_attempts",
        "session_meta",
        "session_parents",
        "sessions_answered",
        // Which notes a session was shown, and quotes by a hash.
        "notes_shown",
        "notes_shown_in",
        // Notes and what is known of them. They stay.
        "check_lanes",
        "check_sites",
        "checks",
        "corroborations",
        "extractions",
        "insights",
        "insights_fts",
        "line_reasons",
        "note_changed",
        "note_files",
        "note_left",
        "note_list",
        "note_meant",
        "note_new",
        "note_origin",
        "note_part",
        "note_project",
        "note_refs",
        "note_sentences",
        "note_ties",
        "source_embeddings",
        "words_held",
        // The signed record, and shared cores.
        "core_keys",
        "core_members",
        "core_other_keys",
        "core_remotes",
        "core_said",
        "core_sign_ins",
        "core_teams",
        "core_trouble",
        "cores",
        "list_proofs",
        "public_logs",
        "record_entries",
        "record_outs",
        "record_proofs",
        "record_seats",
        "record_waiting",
        "record_writers",
        // Files of a project, as they are on the disk.
        "page_file",
        "page_place",
        "page_shelf",
        "page_text",
        // crag itself.
        "jobs_done",
        "migrations_run",
        "usage_counts",
    ];
    let sql = "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite%'
                  AND name NOT GLOB '*_fts_*' ORDER BY name";
    let tables = strings(&bed.conn, sql).unwrap();
    for table in &tables {
        let is = |known: &[&str]| known.contains(&table.as_str());
        assert!(
            is(&has_words) != is(&has_none),
            "{table} can have words of an entry, and forget/things.rs does not say what becomes of it"
        );
    }
    for table in has_words.iter().chain(&has_none) {
        assert!(tables.iter().any(|t| t == table), "{table} is no more");
    }
}

/// The words are looked for in the bytes of every file, in every block once it is
/// unpacked, in every table and in the index.
#[test]
fn single_things_go_from_every_place_and_all_else_stays() {
    for is_packed in [false, true] {
        let bed = Bed::new(&format!("things-{is_packed}"));
        bed.use_all("s", "/work", "work", "marzipanotter");
        bed.use_all("other", "/work", "work", "gingerlynx");
        let ids = bed.say_it_everywhere();
        let mut with = bed.tables_with(WORD);
        with.sort_unstable();
        let places = [
            "check_results",
            "fact_cache",
            "fact_deliveries",
            "first_files",
            "note_edits",
            "observations",
            "passages",
            "session_now",
            "tool_calls",
            "working_set",
        ];
        assert_eq!(with, places);
        if is_packed {
            bed.pack_all();
            let gone = ["tool_calls", "check_results", "passages", "fact_cache"];
            assert!(gone.iter().all(|t| !has_table(&bed.conn, t).unwrap()));
        }
        assert_eq!(bed.is_in_blocks(WORD), is_packed);
        assert!(bed.is_in_files(WORD) && bed.is_in_files("what quagga meant"));
        assert!(bed.is_listed(WORD) && bed.finds(WORD) > 0);
        let (rows, before) = (bed.rows(), bed.everything());
        assert_eq!(rows.len(), 40);

        let found = things(&bed.conn, &ids).unwrap();
        assert_eq!(found.found.len(), 4);
        assert_eq!(found.found[1].says, "cat zanzibarquokka.txt");
        assert_eq!((found.gone, found.same), (vec![], vec![]));
        assert_eq!(bed.erase(&ids), Done::default());

        let name = if is_packed { "packed" } else { "as it is" };
        assert!(!is_owed(&bed.conn).unwrap());
        assert_eq!(bed.tables_with(WORD), [] as [String; 0], "{name}");
        // An index keeps only the end of a word that begins like the one before it.
        for word in [WORD, "rquokka", "what quagga meant"] {
            assert!(!bed.is_in_files(word), "{name}: {word}");
            assert!(!bed.is_in_blocks(word), "{name}: {word}");
        }
        assert!(!bed.is_listed(WORD), "{name}");
        assert_eq!(bed.finds(WORD), 0, "{name}");
        bed.assert_whole();

        // Every other entry is there as it was, and found.
        let mut left = rows;
        left.retain(|row| !ids.contains(&row.id));
        assert_eq!(bed.rows(), left, "{name}");
        assert_eq!(bed.finds("marzipanotter"), 5);
        assert_eq!(bed.finds("gingerlynx"), 5);
        // And so is every other row of every other table.
        let mut expected = before;
        for (table, rows) in &mut expected {
            rows.retain(|row| !row.contains(WORD));
            match table.as_str() {
                "asks_said" => {
                    rows.retain(|row| row == "Integer(1) Integer(1) Integer(1) Null Null");
                }
                "asks_waiting" => {
                    let message = format!("Integer({})", ids[0]);
                    for row in rows {
                        *row = row.replace(&message, "Null");
                    }
                }
                _ => {}
            }
        }
        for (table, rows) in bed.everything() {
            assert_eq!(rows, expected[&table], "{name}: {table}");
        }

        // Where the session stopped is where it stopped before that.
        let state = bed.state("s");
        assert_eq!(state.prompt, "question 5 about the marzipanotter");
        assert_eq!(state.reply, "The marzipanotter is number 5.");
        assert_eq!((state.asked.len(), state.files.len()), (0, 0));
        assert_eq!(state.started, []);
        let left = observe::session(&bed.conn, "s", None, observe::Depth::WHOLE);
        let left = left.unwrap().unwrap();
        assert_eq!(left.asked.as_deref(), Some(&*state.prompt));
        assert_eq!(left.replied[0], state.reply);

        // It goes on being recorded: no rule was made about it.
        assert!(!bed.crag.join("privacy.toml").exists());
        let next = bed.one("s", Kind::Message, None, "and the next one");
        assert!(next > ids[3], "no number is given twice");
        let again = things(&bed.conn, &ids).unwrap();
        assert_eq!((again.found, again.gone), (vec![], ids.to_vec()));
        assert_eq!(bed.erase(&ids), Done::default());
        assert_eq!(bed.rows().len(), 37);
    }
}

/// A file can be changed twice and a command run twice. One of them is erased.
#[test]
fn what_another_entry_says_as_well_stays() {
    let bed = Bed::new("twice");
    let at = |minute: u32| format!("2026-03-01T10:{minute:02}:00.000000+00:00");
    let call = |tool: &str, subject: &str, minute: u32| {
        let mut o = seen("s", "/work", Kind::Tool, Some(subject), "done");
        o.tool = Some(tool.into());
        let id = observe::record_at(&bed.conn, &o, &at(minute)).unwrap();
        bed.conn
            .execute(
                "INSERT INTO tool_calls (session_id, project, seq, tool, subject, at)
                 VALUES ('s', 'work', ?1, ?2, ?3, ?4)",
                params![minute, tool, subject, at(minute)],
            )
            .unwrap();
        id.unwrap()
    };
    let touch = |path: &str, minute: u32| {
        bed.conn
            .execute(
                "INSERT INTO working_set (session_id, project, path, tool, touched_at)
                 VALUES ('s', 'work', ?1, 'Edit', ?2)",
                [path, &at(minute)],
            )
            .unwrap();
    };
    let long = format!("cargo test {}", "--test one ".repeat(60));
    let first = call("Edit", "D:\\work\\src\\Kettle.rs", 1);
    touch("src/Kettle.rs", 1);
    call("Edit", "D:/work/src/Kettle.rs", 2);
    touch("src/Kettle.rs", 2);
    let only = call("Edit", "D:/work/src/teapot.rs", 3);
    touch("src/teapot.rs", 3);
    let ran = call("Bash", &long, 4);
    call("Bash", &long, 5);
    call("Bash", "cargo build", 6);
    // A patch is kept with the names of its files, as far as there is room for them.
    let patch = call("apply_patch", "src/a.rs", 7);
    bed.conn
        .execute(
            "INSERT INTO working_set (session_id, project, path, tool, touched_at)
             VALUES ('s', 'work', 'src/cut-off.rs', 'apply_patch', ?1)",
            [at(7)],
        )
        .unwrap();
    bed.conn
        .execute_batch(
            "INSERT INTO note_edits (note_id, session_id, project, path) VALUES
                 (1, 's', 'work', 'src/Kettle.rs'), (1, 's', 'work', 'src/teapot.rs'),
                 (1, 's', 'work', 'src/cut-off.rs'), (2, 'other', 'work', 'src/teapot.rs')",
        )
        .unwrap();
    let files = ["src/cut-off.rs", "src/teapot.rs", "src/Kettle.rs"];
    let did = Did {
        touched: files
            .iter()
            .rev()
            .map(|f| ("work".into(), f.to_string()))
            .collect(),
        asked: Some("how the kettle is tested".into()),
        ..Default::default()
    };
    crate::session::did(&bed.conn, "s", "/work", 1, &did).unwrap();
    let paths = |sql: &str| strings(&bed.conn, sql).unwrap();
    let in_state = || -> Vec<String> {
        let files = bed.state("s").files.into_iter();
        files.map(|(_, path)| path).collect()
    };
    assert_eq!(in_state(), files);

    bed.erase(&[first, ran]);
    let touched = "SELECT path || ' ' || substr(touched_at, 15, 2) FROM working_set ORDER BY id";
    let left = ["src/Kettle.rs 02", "src/teapot.rs 03", "src/cut-off.rs 07"];
    assert_eq!(paths(touched), left);
    assert_eq!(in_state(), files, "the other change still names it");
    assert_eq!(bed.count("SELECT COUNT(*) FROM note_edits"), 4);
    let minutes = "SELECT CAST(seq AS TEXT) FROM tool_calls ORDER BY id";
    assert_eq!(paths(minutes), ["2", "3", "5", "6", "7"]);
    assert_eq!(bed.state("s").asked.len(), 1);

    bed.erase(&[only, patch]);
    assert_eq!(paths(touched), left[..1]);
    assert_eq!(in_state(), ["src/Kettle.rs"]);
    let edits = "SELECT session_id || ' ' || path FROM note_edits ORDER BY note_id";
    assert_eq!(paths(edits), ["s src/Kettle.rs", "other src/teapot.rs"]);
    assert_eq!(paths(minutes), ["2", "5", "6"]);
}

/// Of a patch only the names of the first files are kept. What it did to the others is
/// known by when it was done, and stays when something that only looked at one is erased.
#[test]
fn what_a_patch_did_to_a_file_it_no_longer_names_stays() {
    let bed = Bed::new("cut-list");
    let now = stamp::now_micros();
    let at = |ago: u64| stamp::iso_of_micros(now - ago * 1_000_000);
    let files: Vec<String> = (0..24)
        .map(|n| format!("src/a/folder/with/a/long/name/file{n:02}.rs"))
        .collect();
    let does = |tool: &str, subject: &str, ago: u64, touched: &[String]| {
        let mut o = seen("s", "/work", Kind::Tool, Some(subject), "done");
        o.tool = Some(tool.into());
        let id = observe::record_at(&bed.conn, &o, &at(ago))
            .unwrap()
            .unwrap();
        for path in touched {
            // A hook writes this down a moment later.
            let noted = stamp::iso_of_micros(now - ago * 1_000_000 + 900);
            bed.conn
                .execute(
                    "INSERT INTO working_set (session_id, project, path, tool, touched_at)
                     VALUES ('s', 'work', ?1, ?2, ?3)",
                    [path, tool, &noted],
                )
                .unwrap();
        }
        id
    };
    let patch = does("apply_patch", &files.join(" "), 60, &files);
    let subject = &bed.rows()[0].subject.clone().unwrap();
    assert!(!subject.contains(&files[23]) && subject.contains(&files[2]));
    let note = bed.save("work", "names are short here");
    crate::files::record_edits(&bed.conn, note, "s").unwrap();
    let did = Did {
        touched: vec![("work".into(), files[23].clone())],
        ..Default::default()
    };
    crate::session::did(&bed.conn, "s", "/work", 1, &did).unwrap();
    let looks = [
        does("Bash", &format!("cat {}", files[23]), 30, &files[23..]),
        does("Bash", &format!("cat {}", files[2]), 20, &[]),
        // One of which nobody wrote down that it touched the file.
        does("Bash", &format!("cat {}", files[22]), 10, &[]),
        // Another patch in the very same moment.
        does("apply_patch", "src/b.rs", 60, &["src/b.rs".into()]),
    ];
    let about =
        |path: &str| crate::files::note_about(&bed.conn, "work", None, path, "another").unwrap();
    bed.erase(&looks);
    for path in &files {
        assert_eq!(about(path), Some(note), "{path}");
    }
    assert_eq!(bed.count("SELECT COUNT(*) FROM working_set"), 24);
    assert_eq!(bed.count("SELECT COUNT(*) FROM note_edits"), 24);
    assert_eq!(bed.state("s").files.len(), 1);
    // It is known as well what the patch did when that is erased.
    bed.erase(&[patch]);
    assert_eq!(bed.count("SELECT COUNT(*) FROM working_set"), 0);
    assert_eq!((about(&files[23]), about(&files[2])), (None, None));
    assert_eq!(bed.state("s").files.len(), 0);
}

/// Agents send several helpers off in one second. Each run goes with the call that began
/// it, which its answer names, and with no other of that time.
#[test]
fn a_run_in_the_background_goes_with_the_call_that_began_it() {
    let bed = Bed::new("runs");
    let now = stamp::now_micros() / 1_000_000;
    let does = |tool: &str, subject: &str, text: &str, after: u64| {
        let mut o = seen("s", "/work", Kind::Tool, Some(subject), text);
        o.tool = Some(tool.into());
        let at = stamp::iso_of_micros((now + after) * 1_000_000 + 400);
        let id = observe::record_at(&bed.conn, &o, &at).unwrap();
        id.unwrap()
    };
    let begins = |id: &str, what: &str| {
        let run = Started {
            id: id.into(),
            what: what.into(),
            at: now as i64,
        };
        let did = Did {
            started: Some((run, "/home/x/s.jsonl".into())),
            ..Default::default()
        };
        crate::session::did(&bed.conn, "s", "/work", 1, &did).unwrap();
    };
    let run = || -> Vec<String> {
        let runs = bed.state("s").started.into_iter();
        runs.map(|run| run.what).collect()
    };
    let looks = does("Bash", "ls", "a.txt", 0);
    let mut calls = Vec::new();
    for (id, what) in [
        ("ag0", "measure the harbour"),
        ("ag1", "paint the lantern"),
        ("ag2", "count the pears"),
    ] {
        let asks = format!("{{\"description\":\"{what}\",\"run_in_background\":true}}");
        calls.push(does("Task", &asks, &format!("async_launched\n{id}"), 0));
        begins(id, what);
    }
    // What a command is for is not in what is kept of its call.
    let serves = does("Bash", "npm run dev", "b7", 0);
    begins("b7", "Start the zanzibarquokka server");
    // Somebody asks after two of them, and one says a word of the harbour alone.
    let asks_after = does("TaskOutput", "ag1", "ag1\nstill at it", 3);
    does("TaskOutput", "b7", "b7\nstill at it", 0);
    let says = bed.one("s", Kind::Reply, None, "The harbour is measured now.");
    let all = [
        "Start the zanzibarquokka server",
        "count the pears",
        "paint the lantern",
        "measure the harbour",
    ];
    assert_eq!(run(), all);
    bed.erase(&[looks, asks_after, says]);
    assert_eq!(run(), all, "none of these began one");
    // It stays without a word that only something else had, which is erased.
    let names = bed.one("s", Kind::Message, None, "is the zanzibarquokka up");
    bed.erase(&[names]);
    let all = ["Start the server", all[1], all[2], all[3]];
    assert_eq!(run(), all);
    assert!(!bed.is_in_files(WORD));
    bed.erase(&[calls[1]]);
    assert_eq!(run(), [all[0], all[1], all[3]]);
    bed.erase(&[serves]);
    assert_eq!(run(), [all[1], all[3]]);
    assert!(!bed.is_in_files(WORD));

    // A long answer is cut before the name of the run. What the run is for tells it then.
    begins("ag3", "sweep the pier");
    begins("ag4", "wash the sails");
    let long = "a line of it ".repeat(2_000);
    let sweeps = does("Task", "{\"description\":\"sweep the pier\"}", &long, 0);
    does("Task", "{\"description\":\"wash the sails\"}", &long, 0);
    bed.erase(&[sweeps]);
    assert_eq!(run(), ["wash the sails", all[1], all[3]]);
}

/// A search is a thing of its own. It loses what only the erased had, and no more.
#[test]
fn a_search_loses_the_words_only_the_erased_had() {
    let bed = Bed::new("searches");
    let says = "the port of the gateway is on the zanzibarquokka, below the red bell";
    let gone = bed.one("s", Kind::Tool, Some("cat notes.txt"), says);
    bed.one("s", Kind::Reply, None, "The gateway is up.");
    let after = |search: &str| -> Vec<String> {
        let did = Did {
            asked: Some(search.into()),
            ..Default::default()
        };
        crate::session::did(&bed.conn, "t", "/work", 1, &did).unwrap();
        let mut now = crate::session::read(&bed.conn, "t").unwrap().unwrap();
        now.session = "s".into();
        now.state.asked.truncate(1);
        crate::session::write(&bed.conn, &now).unwrap();
        let change = bed.conn.unchecked_transaction().unwrap();
        let what = What::Things(vec![gone]);
        let found = look(&change, &bed.crag, &what).unwrap();
        let ahead = seen::Ahead::default();
        erase(&change, &bed.crag, &what, &found, &ahead, &[]).unwrap();
        let left = crate::session::read(&change, "s").unwrap().unwrap();
        left.state.asked
    };
    assert_eq!(
        after("which port does the test database use?"),
        ["which does the test database use?"]
    );
    let whole = "is the gateway of the test database up";
    assert_eq!(after(whole), [whole], "another entry says it too");
    assert_eq!(
        after("Zanzibarquokka: gateway test"),
        [": gateway test"],
        "in whatever case"
    );
    for nothing_left in [
        "zanzibarquokka",
        "where is the zanzibarquokka port",
        "of the gateway is",
    ] {
        assert_eq!(after(nothing_left), [] as [String; 0], "{nothing_left}");
    }
}

/// One command ran in a folder nothing else was seen in. A hook keeps where it ran last,
/// and a session where it stands.
#[test]
fn the_folder_of_an_erased_entry_is_named_nowhere() {
    let bed = Bed::new("its-folder");
    let place = "/clients/zanzibarquokka";
    let sees = |folder: &str, event: &str, text: &str| {
        let o = seen("s", folder, Kind::Tool, Some("ls"), text);
        let id = observe::record(&bed.conn, &o).unwrap().unwrap();
        let understood = crate::harness::Reading::Understood;
        let at = stamp::utcnow_iso();
        let folder = folder.replace("/clients", "/clients/");
        let folder = folder.replace("//", "\\");
        crate::harness::record(
            &bed.conn,
            "codex",
            event,
            understood,
            Some(&folder),
            Some("s"),
            &at,
        )
        .unwrap();
        mark_shown(&bed.conn, &o.folder, &[1]).unwrap();
        crate::session::did(&bed.conn, "s", &o.folder, 1, &Did::default()).unwrap();
        id
    };
    sees("/work", "prompt", "one");
    let first = sees(place, "post-tool", "two");
    let second = sees(place, "post-tool", "three");
    bed.erase(&[first]);
    let stands = || {
        crate::session::read(&bed.conn, "s")
            .unwrap()
            .unwrap()
            .folder
    };
    assert_eq!(stands(), place, "something else was seen there");
    let mut with = bed.tables_with(WORD);
    with.sort_unstable();
    assert_eq!(
        with,
        [
            "harness_sightings",
            "notes_shown_in",
            "observations",
            "session_now"
        ]
    );
    bed.erase(&[second]);
    assert_eq!(bed.tables_with(WORD), [] as [String; 0]);
    assert!(!bed.is_in_files(WORD));
    assert_eq!(stands(), "/work");
    let there = bed.count("SELECT COUNT(*) FROM harness_sightings WHERE last_cwd = '/work'");
    assert_eq!(
        (there, bed.count("SELECT COUNT(*) FROM notes_shown_in")),
        (1, 1)
    );
}

/// A few short turns are one passage, and recall gives it under the number of the first.
/// A person who names that number may mean the words of another.
#[test]
fn what_recall_shows_with_it_and_what_says_the_same_is_named_and_stays() {
    let bed = Bed::new("with");
    let first = bed.one("s", Kind::Message, None, "is the kettle on");
    let second = bed.one("s", Kind::Reply, None, "The zanzibarquokka is on.");
    let away = bed.one("t", Kind::Message, None, "is the kettle on");
    let long = "a word of it ".repeat(80);
    let alone = bed.one("u", Kind::Reply, None, &long);
    let ask = seen::Ask {
        query: "kettle zanzibarquokka",
        ..Default::default()
    };
    let hit = &seen::search(&bed.conn, &ask, 1).unwrap()[0];
    assert!(
        hit.row.id == first && hit.row.text.contains(WORD),
        "{hit:?}"
    );

    let found = things(&bed.conn, &[first]).unwrap();
    let ids = |things: &[Thing]| things.iter().map(|t| t.id).collect::<Vec<_>>();
    assert_eq!(ids(&found.found), [first]);
    assert_eq!(ids(&found.with), [second]);
    assert_eq!(ids(&found.same), [away]);
    assert_eq!(things(&bed.conn, &[alone]).unwrap().with, []);
    let all = things(&bed.conn, &[second, first, first, away]).unwrap();
    assert_eq!(ids(&all.found), [first, second, away]);
    assert_eq!((all.with, all.same), (vec![], vec![]));

    bed.erase(&[first]);
    assert_eq!(bed.finds(WORD), 1);
    bed.erase(&[second]);
    assert!(!bed.is_in_files(WORD));
    let state = bed.count("SELECT COUNT(*) FROM session_now WHERE session = 's'");
    assert_eq!((bed.rows().len(), state), (2, 0));

    for never in [0, 5, i64::MAX] {
        let why = things(&bed.conn, &[away, never]).unwrap_err().to_string();
        assert!(why.contains(&format!("-{never}")), "{why}");
    }
}

/// Hooks of the same session go on writing, and one of another.
#[test]
fn erasing_one_while_its_session_goes_on_loses_nothing_else() {
    let bed = Bed::new("things-at-once");
    bed.use_all("s", "/work", "work", "marzipanotter");
    let gone = bed.one("s", Kind::Message, None, "the zanzibarquokka");
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    let (stop, begun) = (AtomicBool::new(false), AtomicUsize::new(0));
    let crag = bed.crag.clone();
    let write = |session: &str| {
        let conn = Connection::open(crag.join("engine.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(60)).unwrap();
        let (mut kept, mut is_last) = (0, false);
        while !is_last {
            is_last = stop.load(SeqCst);
            let text = format!("answer {kept} of it");
            let o = seen(session, "/work", Kind::Reply, None, &text);
            let m = Moment {
                session: Some(session),
                ..Moment::default()
            };
            let done = keep::writing(&conn, &crag, &m, |conn| {
                let did = Did {
                    replied: Some(text.clone()),
                    ..Default::default()
                };
                crate::session::did(conn, session, "/work", 3, &did)?;
                observe::record(conn, &o)
            });
            assert!(done.unwrap().is_ok(), "the session is not left alone");
            begun.fetch_add(usize::from(kept == 0), SeqCst);
            kept += 1;
            std::thread::sleep(Duration::from_millis(2));
        }
        kept
    };
    let kept = std::thread::scope(|s| {
        let all = ["s", "t"].map(|session| s.spawn(move || write(session)));
        let until = std::time::Instant::now() + Duration::from_secs(30);
        while begun.load(SeqCst) < 2 && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        bed.erase(&[gone]);
        stop.store(true, SeqCst);
        all.map(|writes| writes.join().unwrap())
    });
    let rows = bed.rows();
    let of = |session: &str| {
        let rows = rows
            .iter()
            .filter(|r| r.session_id.as_deref() == Some(session));
        rows.count()
    };
    assert_eq!((of("s"), of("t")), (18 + kept[0], kept[1]));
    assert_eq!(
        bed.state("s").reply,
        format!("answer {} of it", kept[0] - 1)
    );
    assert_eq!(finish(&bed.conn, &bed.crag).unwrap(), None);
    assert!(!bed.is_in_files(WORD));
    bed.assert_whole();
}

/// Packing is most of the work when many scattered things go, and nobody waits for it.
#[test]
fn what_is_packed_again_is_packed_before_others_have_to_wait() {
    let bed = Bed::new("things-ahead");
    let long = "a long line of what it printed ".repeat(200);
    let ids: Vec<i64> = (0..200)
        .map(|n| bed.one("s", Kind::Tool, Some("ls"), &format!("{n} {long}")))
        .collect();
    while seen::fold(&bed.conn, 1).unwrap() {}
    let blocks = bed.count("SELECT COUNT(*) FROM seen_block");
    assert!(blocks > 5, "{blocks}");
    let some: Vec<i64> = ids.iter().step_by(9).copied().collect();
    let late = seen::PACKED_LATE.get();
    bed.erase(&some);
    assert_eq!(seen::PACKED_LATE.get(), late);
    assert_eq!(bed.rows().len(), ids.len() - some.len());
}

/// As for a session: it is erased, and what a reader keeps in the files goes later.
#[test]
fn a_reader_puts_off_only_the_files() {
    let bed = Bed::new("things-owed");
    let gone = bed.one("s", Kind::Message, None, "the zanzibarquokka");
    bed.one("s", Kind::Reply, None, "Yes.");
    let reader = Connection::open(bed.crag.join("engine.db")).unwrap();
    let reading = reader.unchecked_transaction().unwrap();
    let count = "SELECT COUNT(*) FROM observations";
    reading.query_row(count, [], |_| Ok(())).unwrap();
    bed.conn.busy_timeout(Duration::from_millis(100)).unwrap();
    let left = bed.erase(&[gone]).left;
    assert_eq!(
        left.as_deref(),
        Some("another program is reading the ledger")
    );
    assert!(is_owed(&bed.conn).unwrap() && bed.is_in_files(WORD));
    assert_eq!(bed.tables_with(WORD), [] as [String; 0]);
    drop(reading);
    assert_eq!(finish(&bed.conn, &bed.crag).unwrap(), None);
    assert!(!is_owed(&bed.conn).unwrap() && !bed.is_in_files(WORD));
    assert_eq!(bed.count(count), 1);
}

/// A disk that is full stops the change somewhere in it. Nothing is erased then, and it
/// can be done again.
#[test]
fn a_change_that_cannot_be_written_whole_erases_nothing() {
    let bed = Bed::new("things-full");
    bed.use_all("s", "/work", "work", "marzipanotter");
    let ids = bed.say_it_everywhere();
    while seen::fold(&bed.conn, 1).unwrap() {}
    let (rows, before) = (bed.rows(), bed.everything());
    // The last thing it writes.
    bed.conn
        .execute_batch(
            "CREATE TRIGGER is_full BEFORE INSERT ON jobs_done BEGIN
                 SELECT RAISE(ABORT, 'database or disk is full'); END;",
        )
        .unwrap();
    let what = What::Things(ids.to_vec());
    let done = forget(&bed.conn, &bed.install, &bed.crag, &what, false);
    let why = format!("{:#}", done.unwrap_err());
    assert!(why.contains("disk is full"), "{why}");
    assert_eq!((bed.rows(), bed.everything()), (rows, before));
    assert!(bed.is_in_blocks(WORD) && bed.is_listed(WORD));
    assert_eq!(bed.state("s").started.len(), 1);
    assert!(!is_owed(&bed.conn).unwrap());
    bed.conn.execute_batch("DROP TRIGGER is_full").unwrap();
    assert_eq!(bed.erase(&ids), Done::default());
    assert_eq!((bed.rows().len(), bed.is_in_files(WORD)), (18, false));
    bed.assert_whole();
}

/// A prompt is typed in a repository, and leaves more of the folder behind than a command:
/// where the session began, and that somebody works at the pages there.
#[test]
fn the_folder_of_an_erased_prompt_is_named_nowhere() {
    let top = "/clients/zanzibarquokka";
    for (name, before, after) in [
        ("first", None, Some("/work")),
        ("middle", Some("/work"), Some("/work")),
        ("whole", None, None),
        ("last", Some("/work"), None),
    ] {
        let bed = Bed::new(&format!("prompt-{name}"));
        // As a hook does it: an entry is of the folder, and the rest of its repository.
        let types = |folder: &str, top: &str, project: &str| {
            let id = bed.one("s", Kind::Message, None, "hello");
            bed.conn
                .execute(
                    "UPDATE observations SET folder = ?2, project = ?3 WHERE id = ?1",
                    params![id, folder, project],
                )
                .unwrap();
            let at = stamp::utcnow_iso();
            bed.conn
                .execute(
                    "INSERT OR IGNORE INTO session_meta
                         (session_uuid, project, cwd, started_at, last_seen_at)
                     VALUES ('s', ?1, ?2, ?3, ?3)",
                    [project, top, &at],
                )
                .unwrap();
            let place = crate::pages::Place::at(Path::new(top));
            crate::pages::stood(&bed.conn, &place, false).unwrap();
            crate::store::Store::set_watermark(&bed.conn, top, Path::new(top), "abc").unwrap();
            // The agent names the folder of its own file after the one it began in.
            let run = Started {
                id: "x1".into(),
                what: "count the pears".into(),
                at: 5,
            };
            let file = format!("/home/x/.claude/projects/{}/s.jsonl", top.replace('/', "-"));
            let did = Did {
                started: Some((run, file)),
                ..Default::default()
            };
            crate::session::did(&bed.conn, "s", top, 1, &did).unwrap();
            id
        };
        if let Some(folder) = before {
            types(folder, folder, "work");
        }
        let sub = format!("{top}/src");
        let gone = [
            types(&sub, top, "zanzibarquokka"),
            types(top, top, "zanzibarquokka"),
        ];
        bed.conn
            .execute_batch(
                "INSERT INTO page_file (place, path, text, size, written, changed)
                 SELECT id, 'docs/a.md', 1, 1, 1, 1 FROM page_place WHERE folder LIKE '/clients%';
                 INSERT INTO page_text (id, key, name, title, description, status)
                 VALUES (1, x'01', 'a.md', 'the zanzibarquokka page', '', '')",
            )
            .unwrap();
        if let Some(folder) = after {
            types(folder, folder, "work");
        }
        // A worktree of the same repository, which somebody else works in.
        let other = seen("t", "/trees/one", Kind::Message, None, "elsewhere");
        observe::record(&bed.conn, &other).unwrap();
        bed.conn
            .execute(
                "INSERT INTO page_place (folder, project, used_at) VALUES ('/trees/one', '/main', 1)",
                [],
            )
            .unwrap();
        let places = || strings(&bed.conn, "SELECT folder FROM page_place ORDER BY id").unwrap();
        bed.erase(&gone[..1]);
        assert!(places().contains(&top.to_string()), "{name}: one is left");
        assert!(bed.tables_with(top).len() > 1, "{name}");
        bed.erase(&gone[1..]);
        assert_eq!(bed.tables_with(WORD), [] as [String; 0], "{name}");
        assert!(!bed.is_in_files(WORD), "{name}");
        let work: &[&str] = match before.or(after) {
            Some(_) => &["/work", "/trees/one"],
            None => &["/trees/one"],
        };
        assert_eq!(places(), work, "{name}");
        let now = crate::session::read(&bed.conn, "s").unwrap().unwrap();
        assert_eq!(now.folder, before.or(after).unwrap_or_default(), "{name}");
        assert_eq!(now.state.started.len(), 1, "{name}");
        assert_eq!(now.state.transcript.is_empty(), after.is_none(), "{name}");
        let began = "SELECT COUNT(*) FROM session_meta WHERE cwd = '/work' AND project = 'work'";
        assert_eq!(bed.count(began), i64::from(before.is_some()), "{name}");
        assert_eq!(bed.count("SELECT COUNT(*) FROM session_meta"), 1, "{name}");

        // It goes on, and is where its next hook says. Nothing takes it for one of a folder.
        let found = look(&bed.conn, &bed.crag, &bed.folder("/")).unwrap();
        assert!(!found.whole.contains("s") || before.or(after).is_some());
        types("/work", "/work", "work");
        let now = crate::session::read(&bed.conn, "s").unwrap().unwrap();
        assert_eq!(now.folder, "/work", "{name}");
    }
}

/// A note that was saved there stays, and says itself where that was.
#[test]
fn a_note_keeps_the_folder_it_was_saved_in() {
    let bed = Bed::new("noted");
    let place = "/clients/zanzibarquokka";
    let o = seen("s", place, Kind::Tool, Some("ls"), "one file");
    let gone = observe::record(&bed.conn, &o).unwrap().unwrap();
    mark_shown(&bed.conn, place, &[1]).unwrap();
    crate::store::remember_folder(&bed.conn, "clients", Path::new(place)).unwrap();
    let note = bed.save("clients", "bridges are red");
    for note_id in [Some(note), None] {
        let logged = Logged {
            folder: Some(place),
            note_id,
            ..Logged::default()
        };
        log_attempt(&bed.conn, Attempt::Refs, &logged).unwrap();
    }
    bed.erase(&[gone]);
    let mut with = bed.tables_with(WORD);
    with.sort_unstable();
    assert_eq!(with, ["project_folders", "save_attempts"]);
    // So it is still one of the folder.
    let found = look(&bed.conn, &bed.crag, &bed.folder(place)).unwrap();
    assert_eq!(found.notes.len(), 1);
    // Where no note is left there is nothing to keep.
    let again = observe::record(&bed.conn, &o).unwrap().unwrap();
    record::delete(&bed.conn, &bed.install, note).unwrap();
    bed.erase(&[again]);
    assert_eq!(bed.tables_with(WORD), [] as [String; 0]);
}

/// A folder is reached by a link, and its repository is written down by where it is.
#[cfg(unix)]
#[test]
fn a_folder_behind_a_link_is_the_same_folder() {
    let bed = Bed::new("linked");
    let real = bed.dir.join("real/zanzibarquokka");
    let link = bed.dir.join("link");
    std::fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(bed.dir.join("real"), &link).unwrap();
    let real = std::fs::canonicalize(&real).unwrap();
    let there = link.join("zanzibarquokka");
    let there = there.to_str().unwrap();
    let mut ids = Vec::new();
    for text in ["one", "two"] {
        let o = seen("s", there, Kind::Message, None, text);
        ids.push(observe::record(&bed.conn, &o).unwrap().unwrap());
    }
    crate::session::did(&bed.conn, "s", real.to_str().unwrap(), 1, &Did::default()).unwrap();
    bed.erase(&ids[..1]);
    assert!(bed.tables_with(WORD).contains(&"session_now".to_string()));
    bed.erase(&ids[1..]);
    assert_eq!(bed.tables_with(WORD), [] as [String; 0]);
}

/// An import that is killed leaves its copy of the agent's own database, with the words.
#[test]
fn the_copy_a_killed_import_left_goes_with_what_is_erased() {
    let bed = Bed::new("copies");
    let copies = crate::import::store::copies(&bed.crag);
    let leave = |run: &str| {
        let folder = copies.join(run);
        std::fs::create_dir_all(&folder).unwrap();
        for file in ["0.db", "0.db-wal", "in-use"] {
            std::fs::write(folder.join(file), WORD).unwrap();
        }
        folder
    };
    let killed = leave("1");
    let gone = bed.one("s", Kind::Message, None, "the zanzibarquokka");
    let next = bed.one("s", Kind::Message, None, "the zanzibarquokka again");
    assert_eq!(bed.erase(&[gone]), Done::default());
    assert!(!killed.exists());

    // One that is running needs its copy, and removes it at its end. Until then it is said,
    // and the next forget looks again.
    let running = leave("2");
    let lock = std::fs::File::open(running.join("in-use")).unwrap();
    lock.lock().unwrap();
    let left = bed.erase(&[next]).left.unwrap();
    assert!(left.contains("`crag import` is running"), "{left}");
    assert!(running.exists() && is_owed(&bed.conn).unwrap());
    // It can go on for a while, and nobody writes the whole ledger anew for it each time.
    assert!(!owes(&bed.conn, OWED).unwrap());
    assert!(finish(&bed.conn, &bed.crag).unwrap().is_some());
    assert!(is_owed(&bed.conn).unwrap() && !bed.is_in_files(WORD));
    // It is killed.
    drop(lock);
    assert_eq!(finish(&bed.conn, &bed.crag).unwrap(), None);
    assert!(!running.exists() && !is_owed(&bed.conn).unwrap());
}

/// A session was erased in part, and what stood beside that is found as well as before: it
/// is read again before anybody can look for it.
#[test]
fn nothing_waits_to_be_read_after_a_forget() {
    for of_folder in [false, true] {
        let bed = Bed::new(&format!("read-{of_folder}"));
        let mut gone = Vec::new();
        for n in 0..60 {
            let folder = if n % 6 == 3 { "/acme" } else { "/work" };
            let text = format!("the kettle number {n} boils near the harbour");
            let session = format!("s{}", n / 6);
            bed.see(&session, folder, Kind::Reply, None, &text);
            if n % 6 == 2 {
                gone.push(bed.one(&session, Kind::Message, None, "in between"));
            }
        }
        let encoder = crate::index::encoder();
        while seen::read_some(&bed.conn, &encoder, 100).unwrap() > 0 {}
        while seen::fold(&bed.conn, 1).unwrap() {}
        let what = match of_folder {
            true => bed.folder("/acme"),
            false => What::Things(gone.clone()),
        };
        let late = seen::PACKED_LATE.get();
        assert_eq!(bed.forget(&what, false), Done::default());
        assert_eq!(seen::unread_count(&bed.conn).unwrap(), 0, "{of_folder}");
        assert_eq!(seen::PACKED_LATE.get(), late, "{of_folder}");
    }
}
