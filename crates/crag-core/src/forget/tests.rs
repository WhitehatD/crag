use super::*;
use crate::observe::{self, Observation, Seen as Kind};
use crate::read::tool_log::{record_touch, LoggedCall, Touch, Touched};
use crate::record::{NewNote, Scope};
use crate::refs::{log_attempt, mark_shown, Attempt, Logged};

mod single;

/// A ledger of a test's own in a folder of its own, open the way a bridge has it.
struct Bed {
    dir: PathBuf,
    crag: PathBuf,
    conn: Connection,
    install: Install,
}

impl Drop for Bed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Bed {
    fn new(name: &str) -> Bed {
        let dir = std::env::temp_dir().join(format!("crag-forget-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let crag = dir.join(".crag");
        std::fs::create_dir_all(&crag).unwrap();
        let conn = Connection::open(crag.join("engine.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(30)).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        Bed {
            dir,
            crag,
            conn,
            install: Install {
                given: Some("01".repeat(32)),
                machine: Some("laptop".into()),
                ..Install::default()
            },
        }
    }

    fn see(&self, session: &str, folder: &str, kind: Kind, subject: Option<&str>, text: &str) {
        observe::record(&self.conn, &seen(session, folder, kind, subject, text)).unwrap();
    }

    /// Everything a hook and a save write down about one session, each with `word`
    /// in it wherever words go.
    fn use_all(&self, session: &str, folder: &str, project: &str, word: &str) {
        for n in 0..6 {
            let asks = format!("question {n} about the {word}");
            self.see(session, folder, Kind::Message, None, &asks);
            let runs = format!("cat {word}-{n}.txt");
            let prints = format!("{word} is what it says {}", "x ".repeat(900 * (n % 2)));
            self.see(session, folder, Kind::Tool, Some(&runs), &prints);
            let says = format!("The {word} is number {n}.");
            self.see(session, folder, Kind::Reply, None, &says);
        }
        let touch = Touch {
            session_id: session.into(),
            call: Some(LoggedCall {
                project: Some(project.into()),
                tool: "mcp__crag__recall".into(),
                subject: Some(format!("{{\"query\":\"{word}\"}}")),
                ok: None,
            }),
            touched: vec![Touched {
                project: Some(project.into()),
                path: format!("src/{word}.rs"),
                tool: "Edit".into(),
            }],
        };
        record_touch(&self.conn, &touch).unwrap();
        let note = self.save(project, &format!("a decision of {session}"));
        let at = stamp::utcnow_iso();
        crate::origin::record_session(&self.conn, note, session).unwrap();
        crate::files::record_edits(&self.conn, note, session).unwrap();
        mark_shown(&self.conn, folder, &[note]).unwrap();
        let logged = Logged {
            folder: Some(folder),
            harness: Some("codex"),
            note_id: Some(note),
            ..Logged::default()
        };
        log_attempt(&self.conn, Attempt::Refs, &logged).unwrap();
        crate::harness::record(
            &self.conn,
            "codex",
            "prompt",
            crate::harness::Reading::Understood,
            Some(folder),
            Some(session),
            &at,
        )
        .unwrap();
        let did = crate::session::Did {
            typed: Some(format!("what of the {word}")),
            ..Default::default()
        };
        crate::session::did(&self.conn, session, folder, 1, &did).unwrap();
        // What its last reply meant: a vector that no other session has.
        let reply = format!("the {word} of {session}");
        let did = crate::session::Did {
            replied: Some(reply.clone()),
            ..Default::default()
        };
        crate::session::did(&self.conn, session, folder, 1, &did).unwrap();
        let meant = crate::session::Meant::new(&reply, meant_of(session));
        assert!(crate::session::keep_meant(&self.conn, session, meant).unwrap());
        crate::store::Store::set_watermark(&self.conn, session, Path::new(folder), "abc").unwrap();
        for sql in [
            "INSERT INTO session_meta (session_uuid, project, cwd, started_at, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?4)",
            "INSERT INTO sessions_answered (session_id, project, calls, answered_at)
             VALUES (?1, ?2, length(?3), ?4)",
            "INSERT INTO notes_shown (session_id, note_id, shown_at)
             VALUES (?1, length(?2 || ?3), ?4)",
            "INSERT INTO fact_deliveries (session_id, check_id, fact, surface, delivered_at)
             VALUES (?1, 1, ?2 || ?3, 'prompt', ?4)",
            "INSERT INTO check_results
                 (check_lane_id, seq, outcome, reply, state, grade, session_id, ran_at)
             VALUES (1, (SELECT COUNT(*) FROM check_results), 'x', ?2 || ?3, 'x', 'x', ?1, ?4)",
        ] {
            let given = params![session, project, folder, at];
            self.conn.execute(sql, given).unwrap();
        }
    }

    fn save(&self, project: &str, story: &str) -> i64 {
        crate::recall::save_note(
            &self.conn,
            &NewNote {
                story,
                headline: Some(story),
                project: Some(project),
                note_type: "decision",
                ..NewNote::default()
            },
        )
        .unwrap()
    }

    fn sign(&self) {
        crate::origin::settle_sessions(&self.conn, &[]).unwrap();
        record::enter(&self.conn, &self.install, Scope::Core(1), 1000).unwrap();
    }

    fn forget(&self, what: &What, with_notes: bool) -> Done {
        forget(&self.conn, &self.install, &self.crag, what, with_notes).unwrap()
    }

    fn folder(&self, path: &str) -> What {
        What::Folder(Folder::named(path))
    }

    /// Whether any file of the ledger has these bytes in it.
    fn is_in_files(&self, word: &str) -> bool {
        let all = std::fs::read_dir(&self.crag).unwrap();
        let files = all.map(|file| file.unwrap().path());
        let mut looked = 0;
        let mut found = false;
        for file in files.filter(|f| f.to_string_lossy().contains("engine.db")) {
            let bytes = std::fs::read(&file).unwrap().to_ascii_lowercase();
            looked += bytes.len();
            found |= bytes.windows(word.len()).any(|at| at == word.as_bytes());
        }
        assert!(looked > 4096, "there is no ledger to look in");
        found
    }

    /// The tables that have this text anywhere in a row.
    fn tables_with(&self, text: &str) -> Vec<String> {
        let sql = "SELECT name FROM sqlite_master WHERE type = 'table'
                    AND sql NOT LIKE 'CREATE VIRTUAL%' AND name NOT LIKE '%\\_fts\\_%' ESCAPE '\\'";
        let mut with = Vec::new();
        for table in strings(&self.conn, sql).unwrap() {
            let mut stmt = self
                .conn
                .prepare(&format!("SELECT * FROM {table}"))
                .unwrap();
            let columns = stmt.column_count();
            let mut rows = stmt.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                let has = (0..columns).any(|at| {
                    let bytes = match row.get_ref(at).unwrap() {
                        rusqlite::types::ValueRef::Text(b) => b,
                        rusqlite::types::ValueRef::Blob(b) => b,
                        _ => b"",
                    };
                    let bytes = bytes.to_ascii_lowercase();
                    bytes.windows(text.len()).any(|at| at == text.as_bytes())
                });
                if has && !with.contains(&table) {
                    with.push(table.clone());
                }
            }
        }
        with
    }

    /// How many of what was seen a search has for `word`, five at most.
    fn finds(&self, word: &str) -> usize {
        let ask = seen::Ask {
            query: word,
            ..Default::default()
        };
        seen::search(&self.conn, &ask, 5).unwrap().len()
    }

    fn count(&self, sql: &str) -> i64 {
        self.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// The indexes agree with the tables they are of, and the file is whole.
    fn assert_whole(&self) {
        for index in INDEXES {
            if !has_table(&self.conn, index).unwrap() {
                continue;
            }
            // What sessions say is not put into the old ones any more.
            let whole = i32::from(index == "insights_fts");
            let sql =
                format!("INSERT INTO {index} ({index}, rank) VALUES ('integrity-check', {whole})");
            self.conn.execute_batch(&sql).unwrap();
        }
        let whole: String = self
            .conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(whole, "ok");
        let damage = record::verify(&self.conn, 1).unwrap().damage;
        assert_eq!(damage, [] as [String; 0]);
    }
}

/// What stands for the vector of a reply of `session` in the bytes of the file.
fn meant_of(session: &str) -> Vec<u8> {
    format!("what {session} meant ").repeat(16).into_bytes()
}

fn seen(session: &str, folder: &str, kind: Kind, subject: Option<&str>, text: &str) -> Observation {
    Observation {
        folder: folder.into(),
        project: folder.rsplit('/').next().map(String::from),
        harness: Some("codex".into()),
        session_id: (!session.is_empty()).then(|| session.into()),
        seen: kind,
        tool: (kind == Kind::Tool).then(|| "Bash".into()),
        subject: subject.map(String::from),
        text: text.into(),
        said_by: None,
    }
}

/// Every column that by its name can say in which session or folder something was,
/// and what becomes of it. A new one has to be thought about: add it here once
/// [`forget`] deals with it.
#[test]
fn every_table_that_knows_a_session_or_a_folder_is_dealt_with() {
    let bed = Bed::new("tables");
    let by_session: Vec<String> = BY_SESSION.map(|(t, c)| format!("{t}.{c}")).into();
    let known = [
        // Rows that go, one by one.
        "observations.session_id",
        "observations.folder",
        "passages.session_key",
        "passages.session_id",
        "passages.folder",
        // What a session or a folder is only named in.
        "session_meta.cwd",
        "note_origin.session_id",
        "asks_waiting.session_id",
        "first_sessions.session_id",
        "first_chats.session_id",
        "first_notes.session_id",
        "first_files.session_id",
        "harness_sightings.last_cwd",
        "harness_sightings.last_session",
        "save_attempts.folder",
        "notes_shown_in.folder",
        "session_now.folder",
        "project_folders.folder",
        "seen_new.session",
        "import_records.session_id",
        "git_watermarks.repo_path",
        // The pages in it, and what was read of them.
        "page_place.folder",
        "page_place.folders",
        "page_file.path",
        // It works for the one that is erased, and goes with it.
        "session_parents.session_id",
        "session_parents.parent_id",
        // By the project, for a folder.
        "working_set.path",
        "note_edits.path",
        "insights.path",
        // They belong to a note, and stay or go with it.
        "insights.source_file",
        "note_files.path",
        "note_files.repo",
        "note_files.rel",
    ];
    let mut columns = Vec::new();
    for table in strings(
        &bed.conn,
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite%'
            AND name NOT GLOB '*_fts*'",
    )
    .unwrap()
    {
        let sql = format!("SELECT name FROM pragma_table_info('{table}')");
        for column in strings(&bed.conn, &sql).unwrap() {
            let speaks = [
                "session", "folder", "cwd", "path", "repo", "_file", "parent",
            ];
            if speaks.iter().any(|word| column.contains(word)) || column == "rel" {
                columns.push(format!("{table}.{column}"));
            }
        }
    }
    assert!(columns.len() > 20, "{columns:?}");
    for column in &columns {
        assert!(
            known.contains(&column.as_str()) || by_session.contains(column),
            "{column} can name a session or a folder, and forget.rs does not say what becomes of it"
        );
    }
    for column in known {
        assert!(columns.iter().any(|c| c == column), "{column} is no more");
    }
}

#[test]
fn a_forgotten_session_is_in_no_table_and_not_in_the_files() {
    let bed = Bed::new("session");
    bed.use_all("9f1c-gone", "/clients/acme", "acme", "zanzibarquokka");
    bed.use_all("77aa-kept", "/clients/acme", "acme", "marzipanotter");
    // A bridge has the ledger open for as long as it runs.
    let bridge = Connection::open(bed.crag.join("engine.db")).unwrap();
    let count = "SELECT COUNT(*) FROM observations";
    let all: i64 = bridge.query_row(count, [], |r| r.get(0)).unwrap();
    assert_eq!(all, 36);
    // An index keeps only the end of a word that begins like the one before it.
    for word in ["zanzibarquokka", "rquokka", "9f1c-gone", "9f1c-gone meant"] {
        assert!(bed.is_in_files(word), "{word}");
    }
    assert!(bed.tables_with("9f1c-gone").len() >= 13);

    let id = session_named(&bed.conn, "9f1c").unwrap();
    let found = look(&bed.conn, &bed.crag, &What::Session(id.clone())).unwrap();
    assert_eq!((found.typed, found.answers, found.calls), (6, 6, 6));
    assert_eq!(found.sessions.len(), 1);
    assert_eq!(found.sessions[0].count, 18);
    assert_eq!(found.sessions[0].agent.as_deref(), Some("codex"));
    assert_eq!(found.notes.len(), 1);
    assert_eq!(found.notes[0].says, "a decision of 9f1c-gone");

    let done = bed.forget(&What::Session(id), false);
    assert_eq!(done, Done::default());
    assert!(!is_owed(&bed.conn).unwrap());
    // The note stays, and says itself who saved it.
    assert_eq!(bed.tables_with("9f1c-gone"), ["insights"]);
    for word in ["zanzibarquokka", "rquokka", "9f1c-gone meant"] {
        assert_eq!(bed.tables_with(word), [] as [String; 0], "{word}");
        assert!(!bed.is_in_files(word), "{word}");
    }
    bed.assert_whole();
    assert_eq!(bed.tables_with("77aa-kept meant"), ["session_now"]);

    // The other session lost nothing, though it was in the same folder.
    assert_eq!(bed.count("SELECT COUNT(*) FROM observations"), 18);
    assert!(bed.tables_with("77aa-kept").len() >= 13);
    assert_eq!(bed.finds("marzipanotter"), 5);
    assert_eq!(bed.finds("zanzibarquokka"), 0);
    assert_eq!(
        bed.count("SELECT COUNT(*) FROM insights WHERE status = 'active'"),
        2
    );

    // And it does not come back: not from a hook of an agent that is still open.
    let m = Moment {
        session: Some("9f1c-gone"),
        ..Moment::default()
    };
    assert_eq!(keep::may(&bed.crag, &m), Err(keep::Why::Forgotten));
    let rules = std::fs::read_to_string(bed.crag.join("privacy.toml")).unwrap();
    assert!(!rules.contains("9f1c"), "{rules}");
}

/// Once a ledger was moved over, what was seen is in blocks and what only an older
/// crag reads is packed away. It goes from there as well, and the rest stays.
#[test]
fn a_session_is_forgotten_where_everything_is_packed() {
    let bed = Bed::new("packed");
    bed.use_all("9f1c-gone", "/clients/acme", "acme", "zanzibarquokka");
    bed.use_all("77aa-kept", "/work", "work", "marzipanotter");
    let encoder = crate::index::encoder();
    while seen::read_some(&bed.conn, &encoder, 100).unwrap() > 0 {}
    while seen::fold(&bed.conn, 1).unwrap() {}
    assert_eq!(bed.count("SELECT COUNT(*) FROM observations"), 0);
    let until = crate::Deadline::within(Duration::from_secs(60));
    while crate::moving::step(&bed.conn, until).unwrap() {}
    let is_there = |table| has_table(&bed.conn, table).unwrap();
    assert!(!is_there("tool_calls") && !is_there("check_results"));
    // What is packed away says it, table by table.
    let packed = |table: &str| {
        let mut said = String::new();
        let columns = ["session_id", "subject", "reply", "fact"];
        purge(&bed.conn, table, &columns, &mut |of| {
            said += &of.join(" ");
            false
        })
        .unwrap();
        said
    };
    let old = ["tool_calls", "check_results", "fact_deliveries"];
    for table in old {
        assert!(packed(table).contains("9f1c-gone"), "{table}");
    }
    assert_eq!(bed.finds("zanzibarquokka"), 5);
    assert_eq!(sessions(&bed.conn, 9).unwrap().len(), 2);

    let id = session_named(&bed.conn, "9f1c").unwrap();
    let found = look(&bed.conn, &bed.crag, &What::Session(id.clone())).unwrap();
    assert_eq!((found.typed, found.answers, found.calls), (6, 6, 6));
    bed.forget(&What::Session(id), false);
    assert_eq!(bed.tables_with("9f1c-gone"), ["insights"]);
    assert_eq!(bed.finds("zanzibarquokka"), 0);
    assert_eq!(bed.finds("marzipanotter"), 5);
    let mut left = 0;
    seen::each(&bed.conn, 0, |row| {
        assert_eq!(row.session_id.as_deref(), Some("77aa-kept"));
        left += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(left, 18);
    for table in old {
        let said = packed(table);
        assert!(!said.contains("9f1c-gone"), "{table}: {said}");
        assert!(said.contains("77aa-kept"), "{table}: {said}");
    }
    assert_eq!(
        strings(&bed.conn, "SELECT name FROM seen_folder").unwrap(),
        ["/work"]
    );
    bed.assert_whole();

    // A folder goes in the same way.
    bed.forget(&bed.folder("/work"), true);
    assert_eq!(bed.finds("marzipanotter"), 0);
    for table in old {
        assert_eq!(packed(table), "", "{table}");
    }
    assert_eq!(bed.count("SELECT COUNT(*) FROM seen_block"), 0);
}

/// A full-text index is in parts, and merging them can keep a deleted word when a
/// large part was merged before a small one. These are the fewest steps that do it.
/// Whoever merges an index and does not make it anew fails this.
#[test]
fn no_index_keeps_a_word_however_it_grew() {
    let long: String = (0..900).map(|n| format!("word{n:04} ")).collect();
    // What a session said and what a note says are in indexes of their own.
    let bed = Bed::new("grew");
    for (round, stays, goes) in [(1, long.as_str(), ""), (2, "", ""), (3, "", long.as_str())] {
        let gone = format!("gone-{round}");
        bed.see(
            &gone,
            "/work",
            Kind::Tool,
            None,
            &format!("zanzibarquokka {goes}"),
        );
        bed.see(
            &gone,
            "/work",
            Kind::Message,
            None,
            &format!("zanzibarquokka {goes}"),
        );
        if !stays.is_empty() {
            bed.see("stays", "/work", Kind::Reply, None, stays);
        }
        bed.forget(&What::Session(gone), false);
        assert!(!bed.is_in_files("zanzibarquokka"), "round {round}");
    }
    bed.assert_whole();

    let bed = Bed::new("grew-notes");
    for (round, stays, goes) in [(1, long.as_str(), ""), (2, "", ""), (3, "", long.as_str())] {
        let save = |story: &str| {
            let new = NewNote {
                story,
                note_type: "decision",
                ..NewNote::default()
            };
            record::save(&bed.conn, &bed.install, &new).unwrap().id
        };
        let note = save(&format!("zanzibarquokka {goes}"));
        if !stays.is_empty() {
            save(stays);
        }
        record::delete(&bed.conn, &bed.install, note).unwrap();
        assert!(
            !bed.is_in_files("zanzibarquokka"),
            "round {round}, a deleted note"
        );
    }
}

/// Before the change that erases ran with it, SQLite did not overwrite what it
/// deleted or moved.
#[test]
fn copies_an_earlier_version_left_in_the_file_go_too() {
    let bed = Bed::new("leftovers");
    bed.conn
        .query_row("PRAGMA secure_delete = OFF", [], |_| Ok(()))
        .unwrap();
    for n in 0..300 {
        let text = format!("filler number {n} {}", "y".repeat(n % 50));
        bed.see("s", "/work", Kind::Reply, None, &text);
    }
    bed.conn
        .execute_batch(
            "PRAGMA secure_delete = OFF;
             CREATE TABLE moved AS SELECT id, text || ' the zanzibarquokka key' FROM observations;
             DROP TABLE moved;",
        )
        .unwrap();
    crate::store::empty_log(&bed.conn, Duration::from_secs(5)).unwrap();
    assert_eq!(bed.tables_with("zanzibarquokka"), [] as [String; 0]);
    assert!(
        bed.is_in_files("zanzibarquokka"),
        "nothing was left to test"
    );

    bed.see("other", "/work", Kind::Message, None, "hello");
    bed.forget(&What::Session("other".into()), false);
    assert!(!bed.is_in_files("zanzibarquokka"));
    assert_eq!(bed.count("SELECT COUNT(*) FROM observations"), 300);
    bed.assert_whole();
}

#[test]
fn a_folder_goes_with_what_went_into_it_from_elsewhere() {
    let bed = Bed::new("folder");
    use Kind::{Message, Reply, Tool};
    let acme = "/clients/acme";
    for (session, folder, kind, subject, text) in [
        ("in", acme, Message, None, "one acmesecret"),
        (
            "in",
            "/clients/acme/src",
            Tool,
            Some("ls"),
            "two acmesecret",
        ),
        // It was used there, so what it did later goes as well.
        ("in", "/work", Message, None, "three acmesecret"),
        ("in", "/work", Reply, None, "four acmesecret"),
        // It came by.
        ("by", "/work", Message, None, "stays one"),
        (
            "by",
            "/work",
            Tool,
            Some("cat ../clients/acme/a.txt"),
            "five acmesecret",
        ),
        ("by", "/work", Tool, Some("tee notes.md"), "six acmesecret"),
        ("by", "/work", Reply, None, "seven acmesecret"),
        ("by", "/work", Message, None, "stays two"),
        ("by", "/work", Reply, None, "stays three"),
        // What came without a session.
        ("", acme, Message, None, "eight acmesecret"),
        ("", "/work", Message, None, "stays four"),
        // Beside it.
        ("beside", "/clients/acme-2", Message, None, "stays five"),
        ("beside", "/clients", Tool, Some("ls"), "stays six"),
        (
            "beside",
            "/clients",
            Tool,
            Some("{\"query\":\"acme prices\"}"),
            "stays seven",
        ),
    ] {
        bed.see(session, folder, kind, subject, text);
    }
    bed.use_all("old", "/clients/acme", "acme", "acmesecret");
    let note = bed.save("acme", "acme pays in advance");
    let theirs = bed.save("work", "the build runs on Mondays");
    bed.conn
        .execute_batch(
            "INSERT INTO session_meta (session_uuid, project, cwd, started_at, last_seen_at)
             VALUES ('silent', 'acme', '/clients/acme', 't', 't'),
                    ('by', 'work', '/work', 't', 't');
             INSERT INTO tool_calls (session_id, project, seq, tool, subject, at) VALUES
                 ('beside', 'clients', 1, 'Bash', 'cat /clients/acme/x', 't'),
                 ('beside', 'clients', 2, 'Bash', 'ls /clients/beta', 't');
             INSERT INTO insights (origin, path, project, type, content, status, created_at)
             VALUES ('repo', 'AGENTS.md', 'acme', 'file', '', 'active', 't');",
        )
        .unwrap();

    let what = bed.folder(acme);
    let found = look(&bed.conn, &bed.crag, &what).unwrap();
    assert_eq!(found.typed + found.answers + found.calls, 8 + 18);
    assert_eq!(found.elsewhere, 5);
    let lost: Vec<_> = found.sessions.iter().map(|s| s.id.as_deref()).collect();
    assert_eq!(lost.len(), 4, "{lost:?}");
    let notes: Vec<i64> = found.notes.iter().map(|note| note.id).collect();
    assert!(
        notes.contains(&note) && !notes.contains(&theirs),
        "{notes:?}"
    );

    bed.forget(&what, false);
    assert_eq!(bed.tables_with("acmesecret"), [] as [String; 0]);
    assert!(!bed.is_in_files("acmesecret"));
    let left = strings(&bed.conn, "SELECT text FROM observations ORDER BY id").unwrap();
    let stays = ["one", "two", "three", "four", "five", "six", "seven"];
    assert_eq!(left, stays.map(|n| format!("stays {n}")));
    // The folder is named by nothing but the notes that stay.
    let named = bed.tables_with("/clients/acme");
    assert_eq!(named, ["observations", "seen_folder"], "that is acme-2");
    let here = "SELECT COUNT(*) FROM observations WHERE folder = '/clients/acme'";
    assert_eq!(bed.count(here), 0);
    assert_eq!(
        strings(&bed.conn, "SELECT session_uuid FROM session_meta").unwrap(),
        ["by"]
    );
    assert_eq!(
        strings(&bed.conn, "SELECT subject FROM tool_calls").unwrap(),
        ["ls /clients/beta"]
    );
    assert_eq!(
        bed.count("SELECT COUNT(*) FROM insights WHERE origin = 'repo'"),
        0
    );
    // What is left of a session is found by its words.
    for number in stays {
        assert!(bed.finds(number) > 0, "{number}");
    }
    assert_eq!(bed.finds("acmesecret"), 0);
    bed.assert_whole();

    // The folder is not kept out. An import does not bring back what is over.
    let rules = keep::load(&bed.crag);
    let places = [PathBuf::from("/clients/acme/src")];
    let now = Moment {
        places: &places,
        ..Moment::default()
    };
    assert_eq!(rules.may(&now), Ok(()));
    let before = Moment {
        at: stamp::parse_iso_micros("2026-01-01T00:00:00Z"),
        ..now
    };
    assert_eq!(rules.may(&before), Err(keep::Why::Forgotten));
}

#[test]
fn notes_stay_unless_they_are_asked_for_and_the_record_still_verifies() {
    let bed = Bed::new("notes");
    let old = bed.save("acme", "the zanzibarquokka is 11");
    bed.use_all("9f1c-gone", "/clients/acme", "acme", "marzipanotter");
    let signed = 2;
    bed.sign();
    // One that is not signed yet, and one of somebody else in the same project.
    let late = bed.save("acme", "the zanzibarquokka is 13");
    crate::origin::record_session(&bed.conn, late, "9f1c-gone").unwrap();
    let theirs = bed.save("acme", "9f1c-gone is what a colleague wrote");
    bed.conn
        .execute_batch(&format!(
            "INSERT INTO record_writers (w, core, key) VALUES (77, 1, zeroblob(32));
             INSERT INTO record_entries (n, id, core, kind, writer, seq, height, state,
                                         received_at, header, signature, payload)
             VALUES (900, randomblob(32), 1, 99, 77, 1, 900, 1, 0, zeroblob(1), zeroblob(1),
                     CAST('[\"session\",\"9f1c-gone\"]' AS BLOB));
             UPDATE note_origin SET entry = 900 WHERE note_id = {theirs};"
        ))
        .unwrap();
    let what = What::Session("9f1c-gone".into());
    let found = look(&bed.conn, &bed.crag, &what).unwrap();
    let ids: Vec<i64> = found.notes.iter().map(|note| note.id).collect();
    assert_eq!(
        ids,
        [signed, late],
        "a note signed with its session is found"
    );
    bed.conn
        .execute_batch(&format!(
            "DELETE FROM note_origin WHERE note_id = {theirs};
             DELETE FROM record_entries WHERE n = 900; DELETE FROM record_writers WHERE w = 77;
             DELETE FROM insights WHERE id = {theirs};"
        ))
        .unwrap();

    assert_eq!(bed.forget(&what, false).notes, []);
    let active = "SELECT COUNT(*) FROM insights WHERE status = 'active'";
    assert_eq!(bed.count(active), 3);
    assert!(!bed.is_in_files("marzipanotter"));
    assert!(bed.is_in_files("zanzibarquokka is 13"));
    bed.assert_whole();

    // Asked for again with its notes, by what a person is shown of its number. Nothing
    // names the session any more, and both notes are found.
    assert!(!bed
        .tables_with("9f1c-gone")
        .contains(&"note_ties".to_string()));
    assert!(session_named(&bed.conn, "9f1c").is_err());
    let what = What::Session(session_named(&bed.conn, short("9f1c-gone")).unwrap());
    let done = bed.forget(&what, true);
    let ids: Vec<i64> = done.notes.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [signed, late]);
    assert!(done.notes[0].1.signed && done.notes[0].1.owed.is_none());
    assert!(!bed.is_in_files("a decision of 9f1c-gone"));
    assert!(!bed.is_in_files("zanzibarquokka is 13"));
    assert!(
        session_named(&bed.conn, "9f1c-gon").is_err(),
        "nothing is left of it"
    );
    bed.assert_whole();

    // By its project, the rest goes as well, and what is not signed never is.
    bed.see("next", "/clients/acme", Kind::Message, None, "hello");
    let what = bed.folder("/clients/acme");
    let done = bed.forget(&what, true);
    let ids: Vec<i64> = done.notes.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [old]);
    assert!(!bed.is_in_files("zanzibarquokka"));
    bed.sign();
    let of_late = format!("SELECT COUNT(*) FROM note_origin WHERE note_id = {late}");
    assert_eq!(bed.count(&of_late), 0);
    assert_eq!(bed.count(active), 0);
    bed.assert_whole();
}

/// What a folder says is known to a session that has just read it, or that was used in
/// it. No hook refused it anything: the rule was not there yet.
#[test]
fn a_turn_that_is_running_is_left_alone_when_its_folder_is() {
    use Kind::{Message, Tool};
    for is_kept_out in [true, false] {
        let bed = Bed::new(&format!("running-{is_kept_out}"));
        for (session, folder, kind, subject) in [
            ("read", "/work", Message, None),
            ("read", "/work", Tool, Some("cat ../clients/acme/key.txt")),
            ("before", "/work", Message, None),
            ("before", "/work", Tool, Some("cat ../clients/acme/key.txt")),
            ("before", "/work", Message, None),
            ("used", "/clients/acme/src", Message, None),
            ("used", "/work", Message, None),
            ("other", "/work", Message, None),
            ("head", "/work", Message, None),
            ("helper", "/work", Tool, Some("cat /clients/acme/key.txt")),
        ] {
            bed.see(session, folder, kind, subject, "x");
        }
        record_parent(&bed.conn, "helper", "head").unwrap();
        let folder = Folder::named("/clients/acme");
        if is_kept_out {
            keep::change(&bed.crag, |kept| kept.add_folder(folder.clone())).unwrap();
            leave_alone(&bed.conn, &bed.crag, &folder, true).unwrap();
        } else {
            bed.forget(&What::Folder(folder.clone()), false);
        }
        let places = [PathBuf::from("/work")];
        let step = |session: &str, typed| {
            let m = Moment {
                session: Some(session),
                places: &places,
                typed,
                ..Moment::default()
            };
            keep::may_begin(&bed.crag, &m).err()
        };
        // The answer of that turn, and what comes after the next question.
        assert_eq!(step("read", false), Some(keep::Why::Turn), "{is_kept_out}");
        assert_eq!((step("read", true), step("read", false)), (None, None));
        assert_eq!(step("before", false), None, "that turn was over");
        assert_eq!(step("used", true), Some(keep::Why::Began));
        assert_eq!(step("other", false), None);
        assert_eq!(step("head", false), Some(keep::Why::Turn), "it hears of it");

        // Let in again, the session is one like any other. What was forgotten stays so.
        keep::change(&bed.crag, |kept| kept.remove_folder("/clients/acme")).unwrap();
        keep::let_in(&bed.crag, &folder);
        let now = (!is_kept_out).then_some(keep::Why::Began);
        assert_eq!(step("used", true), now);
    }
}

/// A session can come to the one that is forgotten while the ledger is waited for.
#[test]
fn a_session_that_goes_on_meanwhile_is_forgotten_too() {
    let bed = Bed::new("resumed");
    bed.see("a", "/work", Kind::Message, None, "the zanzibarquokka");
    let other = Connection::open(bed.crag.join("engine.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let crag = bed.crag.clone();
    std::thread::scope(|s| {
        let asks = |session: &'static str| {
            let m = Moment {
                session: Some(session),
                ..Moment::default()
            };
            keep::may(&crag, &m)
        };
        s.spawn(move || {
            // Until the first look is over.
            while asks("a").is_ok() {
                std::thread::sleep(Duration::from_millis(5));
            }
            other
                .execute_batch(
                    "INSERT INTO session_meta (session_uuid, project, started_at, last_seen_at,
                                               continues) VALUES ('b', 'work', 't', 't', 'a');
                     INSERT INTO observations (seen_at, folder, session_id, seen, text)
                     VALUES ('t', '/work', 'b', 'message', 'and the zanzibarquokka'); COMMIT;",
                )
                .unwrap();
        });
        bed.forget(&What::Session("a".into()), false);
        assert_eq!(asks("b"), Err(keep::Why::Forgotten));
    });
    assert_eq!(bed.count("SELECT COUNT(*) FROM observations"), 0);
    assert!(!bed.is_in_files("zanzibarquokka"));
}

/// Sessions of an earlier version do not say whom they worked for.
#[test]
fn a_session_that_can_have_worked_for_the_one_that_goes_is_shown() {
    let bed = Bed::new("beside");
    use Kind::{Message, Reply, Tool};
    for (session, folder, kind) in [
        ("before", "/work", Tool),
        ("head", "/work", Message),
        ("helper", "/work", Tool),
        ("known", "/work", Tool),
        ("person", "/work", Message),
        ("person", "/work", Tool),
        ("elsewhere", "/other", Tool),
        ("head", "/work", Reply),
    ] {
        bed.see(session, folder, kind, None, "the zanzibarquokka");
    }
    record_parent(&bed.conn, "known", "head").unwrap();
    let what = What::Session("head".into());
    let found = look(&bed.conn, &bed.crag, &what).unwrap();
    let beside: Vec<_> = found.beside.iter().map(|s| s.id.as_deref()).collect();
    assert_eq!(beside, [Some("helper")]);
    assert_eq!(found.sessions.len(), 2, "with the one that is known");
    // By either name it is the same.
    let what = What::Session("known".into());
    bed.forget(&what, false);
    let sql = "SELECT DISTINCT session_id FROM observations ORDER BY session_id";
    let left = strings(&bed.conn, sql).unwrap();
    assert_eq!(left, ["before", "elsewhere", "helper", "person"]);
    assert_eq!(bed.tables_with("known"), [] as [String; 0]);
}

/// git shows what is in the folder by names that begin with `a/` and `b/`.
#[test]
fn what_git_showed_of_a_folder_goes_with_it_when_the_repository_is_gone() {
    let bed = Bed::new("diff");
    let shows = "diff --git a/private/key.txt b/private/key.txt\n+the key is zanzibarquokka";
    let git = Some("git diff");
    bed.see("s", "/srv/app/src", Kind::Message, None, "what changed");
    bed.see("s", "/srv/app/src", Kind::Tool, git, shows);
    let says = "It is zanzibarquokka now.";
    bed.see("s", "/srv/app/src", Kind::Reply, None, says);
    bed.see(
        "t",
        "/srv/app/src",
        Kind::Tool,
        git,
        "diff --git a/src/a b/src/a",
    );
    let what = bed.folder("/srv/app/private");
    let found = look(&bed.conn, &bed.crag, &what).unwrap();
    assert_eq!((found.calls, found.answers, found.typed), (1, 1, 0));
    bed.forget(&what, false);
    assert!(!bed.is_in_files("zanzibarquokka"));
    assert_eq!(bed.count("SELECT COUNT(*) FROM observations"), 2);
}

/// Two other processes go on writing: one about the session that is forgotten, and
/// one about another.
#[test]
fn forgetting_while_others_write_loses_nothing_else_and_leaves_nothing() {
    let bed = Bed::new("at-once");
    bed.use_all("gone", "/work", "work", "zanzibarquokka");
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    let (stop, begun) = (AtomicBool::new(false), AtomicUsize::new(0));
    let crag = bed.crag.clone();
    let write = |session: &str, word: &str| {
        let conn = Connection::open(crag.join("engine.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(60)).unwrap();
        let (mut kept, mut refused) = (0, 0);
        // The last one is written after everything else is over.
        let mut is_last = false;
        while !is_last {
            is_last = stop.load(SeqCst) && kept + refused >= 20;
            let m = Moment {
                session: Some(session),
                ..Moment::default()
            };
            let o = seen(
                session,
                "/work",
                Kind::Reply,
                None,
                &format!("{word} {kept}"),
            );
            let done = keep::writing(&conn, &crag, &m, |conn| observe::record(conn, &o));
            match done.unwrap() {
                Ok(_) => {
                    begun.fetch_add(usize::from(kept == 0), SeqCst);
                    kept += 1;
                }
                Err(why) => {
                    assert_eq!(why, keep::Why::Forgotten);
                    refused += 1;
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        (kept, refused)
    };
    let (gone, kept) = std::thread::scope(|s| {
        let gone = s.spawn(|| write("gone", "zanzibarquokka"));
        let kept = s.spawn(|| write("kept", "marzipanotter"));
        let until = std::time::Instant::now() + Duration::from_secs(30);
        while begun.load(SeqCst) < 2 && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        let done = bed.forget(&What::Session("gone".into()), false);
        stop.store(true, SeqCst);
        let written = (gone.join().unwrap(), kept.join().unwrap());
        assert_eq!(done.notes, []);
        written
    });
    assert!(gone.0 > 0 && gone.1 > 0, "it was not writing: {gone:?}");
    assert_eq!(kept.1, 0);
    let of = |session| format!("SELECT COUNT(*) FROM observations WHERE session_id = '{session}'");
    assert_eq!(bed.count(&of("gone")), 0);
    assert_eq!(bed.count(&of("kept")), kept.0);
    assert_eq!(finish(&bed.conn, &bed.crag).unwrap(), None);
    assert!(!bed.is_in_files("zanzibarquokka"));
    bed.assert_whole();
}

#[test]
fn what_a_reader_holds_in_the_files_is_owed_and_goes_later() {
    let bed = Bed::new("owed");
    bed.use_all("gone", "/work", "work", "zanzibarquokka");
    let reader = Connection::open(bed.crag.join("engine.db")).unwrap();
    let reading = reader.unchecked_transaction().unwrap();
    let count = "SELECT COUNT(*) FROM observations";
    reading.query_row(count, [], |_| Ok(())).unwrap();
    bed.conn.busy_timeout(Duration::from_millis(100)).unwrap();
    let done = bed.forget(&What::Session("gone".into()), false);
    assert_eq!(
        done.left.as_deref(),
        Some("another program is reading the ledger")
    );
    assert!(is_owed(&bed.conn).unwrap());
    assert!(bed.is_in_files("zanzibarquokka"));
    assert_eq!(bed.tables_with("zanzibarquokka"), [] as [String; 0]);
    drop(reading);
    assert_eq!(finish(&bed.conn, &bed.crag).unwrap(), None);
    assert!(!is_owed(&bed.conn).unwrap());
    assert!(!bed.is_in_files("zanzibarquokka"));
    // Nothing is owed any more, and asking again does nothing.
    assert_eq!(finish(&bed.conn, &bed.crag).unwrap(), None);
}

/// A process that dies before the file is written anew leaves word of it.
#[test]
fn a_forget_that_was_cut_off_is_finished_by_the_next_call() {
    let bed = Bed::new("cut-off");
    bed.use_all("gone", "/work", "work", "zanzibarquokka");
    let what = What::Session("gone".into());
    let change = record::begin(&bed.conn).unwrap();
    let found = look(&change, &bed.crag, &what).unwrap();
    erase(
        &change,
        &bed.crag,
        &what,
        &found,
        &seen::Ahead::default(),
        &[],
    )
    .unwrap();
    owe(&change).unwrap();
    change.commit().unwrap();
    assert!(is_owed(&bed.conn).unwrap());
    assert_eq!(finish(&bed.conn, &bed.crag).unwrap(), None);
    assert!(!is_owed(&bed.conn).unwrap() && !bed.is_in_files("zanzibarquokka"));
}

#[test]
fn a_session_is_named_by_how_it_begins_and_goes_with_what_continues_it() {
    let bed = Bed::new("named");
    assert_eq!(sessions(&bed.conn, 10).unwrap(), []);
    for session in ["abc1", "abc2", "xyz"] {
        bed.see(session, "/work", Kind::Message, None, "hello");
    }
    bed.conn
        .execute_batch(
            "INSERT INTO session_meta (session_uuid, project, started_at, last_seen_at, continues)
             VALUES ('later', 'work', 't', 't', 'xyz');",
        )
        .unwrap();
    let named = |word| session_named(&bed.conn, word).map_err(|e| e.to_string());
    assert_eq!(named("x"), Ok("xyz".into()));
    assert_eq!(named("abc1"), Ok("abc1".into()));
    assert_eq!(named("later"), Ok("later".into()), "nothing was seen of it");
    assert!(named("abc")
        .unwrap_err()
        .starts_with("more than one session"));
    assert!(named("nope").unwrap_err().contains("no session \"nope\""));
    assert!(named("").is_err());
    let last: Vec<_> = sessions(&bed.conn, 2)
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(last, [Some("xyz".to_string()), Some("abc2".into())]);

    bed.forget(&What::Session("later".into()), false);
    let left = strings(&bed.conn, "SELECT session_id FROM observations ORDER BY id").unwrap();
    assert_eq!(left, ["abc1", "abc2"]);
    assert_eq!(bed.count("SELECT COUNT(*) FROM session_meta"), 0);
}
