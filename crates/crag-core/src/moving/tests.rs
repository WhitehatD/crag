use super::*;
use std::collections::BTreeMap;
use std::io::BufRead;
use std::process::{Command, Stdio};

/// What was seen, packed the plainest way that keeps every row.
pub(super) mod seen {
    use super::super::{pack, rows, schema, together};
    use crate::index::seen as real;
    pub use crate::index::seen::{Row, WAITING};
    use anyhow::Result;
    use rusqlite::Connection;

    const COLUMNS: [&str; 11] = [
        "id",
        "seen_at",
        "folder",
        "project",
        "harness",
        "session_id",
        "seen",
        "tool",
        "subject",
        "text",
        "said_by",
    ];

    pub fn fold(conn: &Connection, least: usize) -> Result<bool> {
        together(conn, |conn| {
            let waiting: i64 =
                conn.query_row("SELECT COUNT(*) FROM observations", [], |r| r.get(0))?;
            if waiting < least as i64 {
                return Ok(false);
            }
            let some = rows::first(conn, "observations", &COLUMNS, None, 128 << 10)?;
            conn.execute(
                "INSERT INTO seen_block (first, rows, data) SELECT MIN(id), ?1, ?2 FROM observations",
                rusqlite::params![some.rows as i64, pack::pack(&some.bytes)?],
            )?;
            conn.execute("DELETE FROM observations WHERE id <= ?1", [some.last])?;
            Ok(true)
        })
    }

    pub fn each(conn: &Connection, after: i64, mut f: impl FnMut(Row) -> Result<()>) -> Result<()> {
        // One block after the other is laid out where the rows can be read.
        let laid_out = Connection::open_in_memory()?;
        schema::ensure(&laid_out)?;
        let mut read = |rows: &[u8]| {
            laid_out.execute("DELETE FROM observations", [])?;
            rows::put(&laid_out, "observations", rows)?;
            real::each(&laid_out, after, &mut f)
        };
        // No number is left out in these tests.
        let mut blocks =
            conn.prepare("SELECT data FROM seen_block WHERE first + rows > ?1 ORDER BY first")?;
        let mut blocks = blocks.query([after])?;
        while let Some(block) = blocks.next()? {
            read(&pack::unpack(block.get_ref(0)?.as_blob()?)?)?;
        }
        let rest = format!(
            "SELECT {} FROM observations WHERE id > ?1 ORDER BY id",
            COLUMNS.join(", ")
        );
        let mut rest = conn.prepare(&rest)?;
        let mut rest = rest.query([after])?;
        while let Some(r) = rest.next()? {
            f(Row {
                id: r.get(0)?,
                seen_at: r.get(1)?,
                folder: r.get(2)?,
                project: r.get(3)?,
                harness: r.get(4)?,
                session_id: r.get(5)?,
                seen: r.get(6)?,
                tool: r.get(7)?,
                subject: r.get(8)?,
                text: r.get(9)?,
                said_by: r.get(10)?,
            })?;
        }
        Ok(())
    }
}

fn place(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("crag-moving-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("engine.db")
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// The tables of `conn` that hold rows of their own.
fn tables(conn: &Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT name FROM pragma_table_list WHERE schema = 'main' AND type = 'table'")
        .unwrap();
    let names = stmt.query_map([], |r| r.get(0)).unwrap();
    let names = names.map(|n: rusqlite::Result<String>| n.unwrap());
    names.filter(|n| n != "sqlite_schema").collect()
}

const WORDS: [&str; 12] = [
    "kettle", "harbour", "deploys", "at", "noon", "the", "blue", "lantern", "port", "5433",
    "listens", "quietly",
];

/// `n` words, of which every fourth is a number that is hardly ever said twice.
fn words(from: usize, n: usize) -> String {
    let word = |i: usize| match i % 4 {
        3 => ((from * 7919 + i) * 104_729 % 1_000_003).to_string(),
        _ => WORDS[(from * 7 + i * i + i * from) % WORDS.len()].to_string(),
    };
    (0..n).map(word).collect::<Vec<_>>().join(" ")
}

/// The tables the last crag had that was released before the record.
fn released_tables() -> Vec<String> {
    let conn = Connection::open_in_memory().unwrap();
    schema::before_the_record(&conn);
    let mut all = tables(&conn);
    all.retain(|t| !t.starts_with("sqlite_"));
    all
}

/// A ledger as an older crag left it, `size` times a few rows in every table.
fn older_ledger(path: &Path, size: usize) {
    let conn = Connection::open(path).unwrap();
    conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))
        .unwrap();
    conn.execute_batch("PRAGMA synchronous = OFF").unwrap();
    schema::ensure_older(&conn).unwrap();
    // Two tables that only ledgers older still have.
    conn.execute_batch(
        "CREATE TABLE statement_reasons (source_id INTEGER, reason TEXT, UNIQUE (source_id));
         CREATE TABLE note_near (note_id INTEGER, near_id INTEGER, PRIMARY KEY (note_id, near_id));
         CREATE INDEX idx_note_near_near ON note_near (near_id);",
    )
    .unwrap();
    // The record and the imports have rows that fit together: not these.
    for table in released_tables() {
        fill(&conn, &table, size);
    }
    for table in ["statement_reasons", "note_near"] {
        fill(&conn, table, size);
    }
    for index in ["observations_fts", "passages_fts"] {
        conn.execute_batch(&format!("INSERT INTO {index} ({index}) VALUES ('rebuild')"))
            .unwrap();
    }
}

fn fill(conn: &Connection, table: &str, size: usize) {
    let columns: Vec<(String, String, bool)> = conn
        .prepare("SELECT name, type, \"notnull\" OR pk FROM pragma_table_info(?1)")
        .unwrap()
        .query_map([table], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let names: Vec<&str> = columns.iter().map(|c| c.0.as_str()).collect();
    let rows = match table {
        "observations" | "check_results" | "note_sentences" => 40 * size,
        "passages" | "tool_calls" => 10 * size,
        _ => 2 * size,
    };
    let tx = conn.unchecked_transaction().unwrap();
    let mut put = tx
        .prepare(&format!(
            "INSERT INTO \"{table}\" ({}) VALUES ({})",
            names.join(", "),
            vec!["?"; names.len()].join(", ")
        ))
        .unwrap();
    for i in 1..=rows {
        let row = columns
            .iter()
            .map(|(name, kind, needed)| -> rusqlite::types::Value {
                match (table, name.as_str(), kind.as_str()) {
                    ("insights", "origin", _) => "ledger".to_string().into(),
                    ("insights", "status", _) => "active".to_string().into(),
                    ("insights", "superseded_by", _) => rusqlite::types::Value::Null,
                    ("observations", "seen", _) => {
                        ["tool", "message", "reply"][i % 3].to_string().into()
                    }
                    (_, "seen_at" | "created_at" | "at", _) => {
                        format!("2026-01-{:02}T10:00:{:02}Z", i % 28 + 1, i % 60).into()
                    }
                    ("observations", "text", _) if i % 8 == 0 => words(i, 1500).into(),
                    ("observations", "text", _) | (_, "content" | "receipt_json", _) => {
                        words(i, 60).into()
                    }
                    (_, "vector", _) => vec![(i % 251) as u8; 1536].into(),
                    _ if !needed && i % 5 == 0 => rusqlite::types::Value::Null,
                    (_, _, "INTEGER") => (i as i64).into(),
                    _ => format!("{} {i}", words(i, 2)).into(),
                }
            });
        put.execute(rusqlite::params_from_iter(row)).unwrap();
    }
    drop(put);
    tx.commit().unwrap();
}

/// Every row of every table, and how each is made. The vectors only as an older
/// crag finds them before it has made them again.
fn everything(conn: &Connection) -> BTreeMap<String, Vec<String>> {
    let mut all = BTreeMap::new();
    let shadow = |t: &str| MADE_AGAIN.iter().any(|m| t.starts_with(&format!("{m}_")));
    for table in tables(conn).into_iter().filter(|t| !shadow(t)) {
        let what = match table.as_str() {
            "note_sentences" | "source_embeddings" => continue,
            "passages" => {
                "id, session_key, session_id, folder, project, first_obs, last_obs,
                           first_at, last_at, text"
            }
            _ => "*",
        };
        let mut stmt = conn
            .prepare(&format!("SELECT {what} FROM \"{table}\""))
            .unwrap();
        let n = stmt.column_count();
        let rows = stmt
            .query_map([], |r| {
                let values = (0..n).map(|i| Ok(format!("{:?} ", r.get_ref(i)?)));
                values.collect::<rusqlite::Result<String>>()
            })
            .unwrap();
        let mut rows: Vec<String> = rows.collect::<rusqlite::Result<_>>().unwrap();
        rows.sort();
        all.insert(table, rows);
    }
    let mut made = conn
        .prepare("SELECT type || ' ' || name || ' ' || COALESCE(sql, '') FROM sqlite_master")
        .unwrap();
    let made = made.query_map([], |r| r.get(0)).unwrap();
    let mut made: Vec<String> = made.collect::<rusqlite::Result<_>>().unwrap();
    made.sort();
    all.insert("how they are made".into(), made);
    for index in ["insights_fts", "observations_fts", "passages_fts"] {
        // An index that does not agree with its table is an error.
        conn.execute_batch(&format!(
            "INSERT INTO {index} ({index}, rank) VALUES ('integrity-check', 1)"
        ))
        .unwrap();
        let found = format!("SELECT COUNT(*) FROM {index} WHERE {index} MATCH 'lantern'");
        all.insert(index.into(), vec![count(conn, &found).to_string()]);
    }
    all
}

fn same(a: &BTreeMap<String, Vec<String>>, b: &BTreeMap<String, Vec<String>>) {
    assert_eq!(
        a.keys().collect::<Vec<_>>(),
        b.keys().collect::<Vec<_>>(),
        "the tables"
    );
    for (table, rows) in a {
        let other = &b[table];
        assert_eq!(rows.len(), other.len(), "rows of {table}");
        for (x, y) in rows.iter().zip(other) {
            assert_eq!(x, y, "{table}");
        }
    }
}

fn opened(path: &Path) -> Connection {
    open::open(path, open::Who::Bridge).unwrap().conn
}

fn finish(conn: &Connection) {
    while step(conn, Deadline::never()).unwrap() {}
}

#[test]
fn an_older_ledger_is_packed_and_comes_back_with_every_row() {
    let db = place("whole");
    older_ledger(&db, 100);
    let before = everything(&Connection::open(&db).unwrap());
    assert!(
        released_tables()
            .iter()
            .all(|table| before.get(table).is_none_or(|rows| !rows.is_empty())),
        "every table has rows"
    );
    let large = std::fs::metadata(&db).unwrap().len();

    let conn = opened(&db);
    assert_eq!(stage(&conn).unwrap(), Stage::Added);
    finish(&conn);
    assert_eq!(stage(&conn).unwrap(), Stage::Small);
    assert_eq!(left(&conn).unwrap(), Vec::<&str>::new());
    // Opened again, it does not get its old tables back.
    schema::ensure(&conn).unwrap();
    assert_eq!(left(&conn).unwrap(), Vec::<&str>::new());
    let small = std::fs::metadata(&db).unwrap().len();
    assert!(small * 4 < large, "{large} bytes became {small}");

    let vector = b"what the first note means".repeat(15);
    let put = "INSERT OR REPLACE INTO note_meant (note, vector) VALUES (1, ?1)";
    conn.execute(put, [&vector]).unwrap();
    let back = db.with_file_name("back.db");
    unpack(&db, &back).unwrap();
    let is_in = |bytes: Vec<u8>| bytes.windows(vector.len()).any(|w| w == vector);
    assert!(
        !is_in(std::fs::read(&back).unwrap()),
        "nor in its free pages"
    );
    let again = Connection::open(&back).unwrap();
    assert_eq!(schema::user_version(&again).unwrap(), schema::older());
    for vectors in ["note_sentences", "source_embeddings"] {
        assert_eq!(count(&again, &format!("SELECT COUNT(*) FROM {vectors}")), 0);
    }
    same(&before, &everything(&again));
    let meant = "SELECT COUNT(*) FROM sqlite_master WHERE sql LIKE '%meant%'";
    assert!(count(&conn, meant) > 0);
    assert_eq!(count(&again, meant), 0, "what the notes mean stays here");
    drop(again);
    // And it can be moved again.
    let conn = opened(&back);
    finish(&conn);
    assert!(stage(&conn).unwrap() >= Stage::Packed);
}

#[test]
fn a_ledger_that_was_never_moved_or_only_in_part_comes_back_too() {
    for steps in [0, 1, 25, 45] {
        let db = place(&format!("part-{steps}"));
        older_ledger(&db, 20);
        let before = everything(&Connection::open(&db).unwrap());
        let conn = opened(&db);
        for _ in 0..steps {
            assert!(step(&conn, Deadline::never()).unwrap(), "{steps} is all");
        }
        let back = db.with_file_name("back.db");
        unpack(&db, &back).unwrap();
        let after = everything(&Connection::open(&back).unwrap());
        same(&before, &after);
    }
}

/// Goes on moving the ledger a test names, saying so at every step.
#[test]
#[ignore = "another test starts it, and kills it"]
fn moves_on_until_it_is_killed() {
    let Some(db) = std::env::var_os("CRAG_TEST_MOVING") else {
        return;
    };
    let conn = opened(Path::new(&db));
    println!("\nbegun");
    while step(&conn, Deadline::never()).unwrap() {
        println!("\nstep");
    }
    println!("\nended");
}

#[test]
fn a_move_that_is_killed_ten_times_still_ends_complete() {
    let db = place("killed");
    older_ledger(&db, 60);
    let before = everything(&Connection::open(&db).unwrap());
    for kill in 1..=10 {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "moving::tests::moves_on_until_it_is_killed"])
            .args(["--ignored", "--nocapture"])
            .env("CRAG_TEST_MOVING", &db)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let said = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut steps = 0;
        for line in said.lines() {
            let line = line.unwrap();
            assert_ne!(line, "ended", "it ended before it was killed {kill} times");
            steps += usize::from(line == "step");
            if steps == 3 {
                break;
            }
        }
        // Some way into the step after.
        std::thread::sleep(Duration::from_micros(kill * 700));
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(steps, 3, "it made its way before it was killed");
        let conn = Connection::open(&db).unwrap();
        let sound: String = conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(sound, "ok");
    }
    let conn = opened(&db);
    assert!(stage(&conn).unwrap() < Stage::Packed, "killed on its way");
    finish(&conn);
    assert!(stage(&conn).unwrap() >= Stage::Packed);
    let back = db.with_file_name("back.db");
    unpack(&db, &back).unwrap();
    same(&before, &everything(&Connection::open(&back).unwrap()));
}

#[test]
fn whoever_writes_meanwhile_is_not_held_up_and_nothing_of_theirs_is_lost() {
    let db = place("crowd");
    older_ledger(&db, 60);
    let conn = opened(&db);
    let ended = std::sync::atomic::AtomicBool::new(false);
    let (saved, calls, longest) = std::thread::scope(|s| {
        let other = s.spawn(|| {
            let conn = opened(&db);
            let (mut saved, mut calls, mut longest) = (Vec::new(), 0, Duration::ZERO);
            while !ended.load(std::sync::atomic::Ordering::Relaxed) {
                let began = std::time::Instant::now();
                let story = format!("the lantern hangs at place {}", saved.len());
                // As every save is made: in one transaction, which no change of the
                // tables can come into.
                let id = crate::store::together(&conn, |conn| {
                    crate::a_note(conn, &story)
                });
                saved.push(id.unwrap());
                // What a hook of today still writes, for as long as it can.
                calls += conn
                    .execute(
                        "INSERT INTO tool_calls (session_id, seq, tool, at) VALUES ('new', 1, 'Bash', 'now')",
                        [],
                    )
                    .unwrap_or(0);
                longest = longest.max(began.elapsed());
                std::thread::sleep(Duration::from_millis(1));
            }
            (saved, calls, longest)
        });
        while !left(&conn).unwrap().is_empty() {
            step(&conn, Deadline::never()).unwrap();
        }
        ended.store(true, std::sync::atomic::Ordering::Relaxed);
        other.join().unwrap()
    });
    assert!(longest < Duration::from_secs(3), "{longest:?}");
    assert!(saved.len() > 10 && calls > 0, "{} saved", saved.len());
    let back = db.with_file_name("back.db");
    unpack(&db, &back).unwrap();
    let back = Connection::open(&back).unwrap();
    for id in saved {
        let there = format!("SELECT COUNT(*) FROM insights WHERE id = {id}");
        assert_eq!(count(&back, &there), 1);
    }
    let kept = count(
        &back,
        "SELECT COUNT(*) FROM tool_calls WHERE session_id = 'new'",
    );
    assert_eq!(kept, calls as i64);
}

#[test]
fn what_an_older_crag_makes_again_is_put_away_again() {
    let db = place("again");
    older_ledger(&db, 20);
    let conn = opened(&db);
    finish(&conn);
    // What an older crag does as it starts, and as it saves a note.
    schema::ensure_older(&conn).unwrap();
    conn.execute_batch(
        "INSERT INTO insights (project, type, content, created_at, updated_at)
             VALUES ('p', 'decision', 'the harbour closes at nine', 'now', 'now');
         INSERT INTO tool_calls (session_id, seq, tool, at) VALUES ('old', 1, 'Bash', 'now');",
    )
    .unwrap();
    assert!(stage(&conn).unwrap() < Stage::Packed);
    let soon = db.with_file_name("soon.db");
    unpack(&db, &soon).unwrap();
    let soon = Connection::open(&soon).unwrap();
    assert_eq!(count(&soon, "SELECT COUNT(*) FROM tool_calls"), 201);
    let found = "SELECT COUNT(*) FROM insights_fts WHERE headline MATCH 'kettle'";
    assert!(count(&soon, found) > 0, "with the columns it had");
    finish(&conn);
    assert!(stage(&conn).unwrap() >= Stage::Packed);
    let id = crate::a_note(&conn, "the kettle is blue").unwrap();
    let back = db.with_file_name("back.db");
    unpack(&db, &back).unwrap();
    let back = Connection::open(&back).unwrap();
    assert_eq!(count(&back, "SELECT MAX(id) FROM insights"), id);
    // Its numbers went on from where they were: none stands for two rows.
    assert_eq!(count(&back, "SELECT COUNT(*) FROM tool_calls"), 201);
    let last = "SELECT id FROM tool_calls WHERE session_id = 'old'";
    assert_eq!(count(&back, last), 201);
}

#[test]
fn a_new_ledger_loses_the_empty_tables_and_keeps_working() {
    let db = place("new");
    let conn = opened(&db);
    finish(&conn);
    assert_eq!(stage(&conn).unwrap(), Stage::Small);
    crate::a_note(&conn, "the kettle is blue").unwrap();
    let ask = crate::Ask {
        prompt: "which colour is the kettle",
        ..Default::default()
    };
    assert_eq!(crate::recall(&conn, &ask, 5).unwrap().len(), 1);
}

#[test]
#[ignore = "passes once `observe` writes to no table that goes, which is step 3"]
fn what_a_session_does_is_kept_without_the_old_tables() {
    let db = place("session");
    let conn = opened(&db);
    finish(&conn);
    let seen = crate::observe::Observation {
        folder: "/w".into(),
        project: Some("p".into()),
        harness: Some("codex".into()),
        session_id: Some("s".into()),
        seen: crate::observe::Seen::Message,
        tool: None,
        subject: None,
        text: "the kettle is blue".into(),
        said_by: None,
    };
    assert!(crate::observe::record(&conn, &seen).unwrap().is_some());
    let touch = crate::read::tool_log::Touch {
        session_id: "s".into(),
        call: None,
        touched: vec![crate::read::tool_log::Touched {
            project: Some("p".into()),
            path: "src/kettle.rs".into(),
            tool: "Edit".into(),
        }],
    };
    crate::read::tool_log::record_touch(&conn, &touch).unwrap();
    assert!(stage(&conn).unwrap() >= Stage::Packed, "none came back");
}

#[test]
fn nothing_is_left_of_an_unpacking_that_fails_and_no_file_is_written_over() {
    let db = place("refused");
    let back = db.with_file_name("back.db");
    Connection::open(&db)
        .unwrap()
        .execute_batch("CREATE TABLE t (x)")
        .unwrap();
    let why = unpack(&db, &back).unwrap_err().to_string();
    assert!(why.contains("is not a ledger"), "{why}");
    assert_eq!(
        std::fs::read_dir(db.parent().unwrap()).unwrap().count(),
        1,
        "only the file that was there"
    );
    std::fs::write(&back, "mine").unwrap();
    assert!(unpack(&db, &back).is_err());
    assert_eq!(std::fs::read(&back).unwrap(), b"mine");
}

/// Makes a ledger as large as the one `CRAG_TEST_LEDGER` should become when it
/// is not there, moves it, and says what that took. Not a check: a measurement.
#[test]
#[ignore = "takes a minute and half a gigabyte"]
fn a_large_ledger_is_moved_in_little_memory() {
    let Some(db) = std::env::var_os("CRAG_TEST_LEDGER") else {
        return;
    };
    let db = PathBuf::from(db);
    if !db.exists() {
        let size = std::env::var("CRAG_TEST_SIZE").map_or(1400, |s| s.parse().unwrap());
        older_ledger(&db, size);
        println!("made {} bytes", std::fs::metadata(&db).unwrap().len());
        return;
    }
    let most = || {
        let said = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let line = said.lines().find(|l| l.starts_with("VmHWM"));
        line.unwrap_or("VmHWM unknown").to_string()
    };
    let size = || std::fs::metadata(&db).unwrap().len();
    println!("begin: {} bytes, {}", size(), most());
    let began = std::time::Instant::now();
    let conn = opened(&db);
    println!("new tables: {} ms, {}", began.elapsed().as_millis(), most());
    let (mut steps, mut longest) = (0, Duration::ZERO);
    loop {
        let at = std::time::Instant::now();
        if !step(&conn, Deadline::never()).unwrap() {
            println!("give back: {} ms", at.elapsed().as_millis());
            break;
        }
        if at.elapsed() > Duration::from_millis(60) {
            let next = left(&conn).unwrap().first().copied();
            println!("  {} ms, before {next:?}", at.elapsed().as_millis());
        }
        longest = longest.max(at.elapsed());
        steps += 1;
    }
    println!(
        "moved: {steps} steps, the longest {} ms, {} ms in all, {} bytes, {:?}, {}",
        longest.as_millis(),
        began.elapsed().as_millis(),
        size(),
        stage(&conn).unwrap(),
        most()
    );
    drop(conn);
    let back = db.with_file_name("back.db");
    let _ = std::fs::remove_file(&back);
    let began = std::time::Instant::now();
    unpack(&db, &back).unwrap();
    println!(
        "unpacked: {} ms, {} bytes, {}",
        began.elapsed().as_millis(),
        std::fs::metadata(&back).unwrap().len(),
        most()
    );
}
