use super::*;
use crag_release::{Trust, Version};

/// A computer with a ledger that has some notes.
fn computer(tag: &str) -> Here {
    let home = std::env::temp_dir().join(format!("crag-take-over-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let crag_home = home.join(".crag");
    std::fs::create_dir_all(crag_home.join("bin")).unwrap();
    let here = Here {
        db: crag_home.join("engine.db"),
        home,
        crag_home,
        exe: PathBuf::new(),
        target: None,
        version: Version::parse("1.2.0").unwrap(),
        trust: Trust::built_in(),
        set: Vec::new(),
        mirror: None,
    };
    let conn = open::open(&here.db, Who::Bridge).unwrap().conn;
    for story in ["the kettle is blue", "the lamp is 4711"] {
        let note = record::NewNote {
            story,
            project: Some("p"),
            note_type: "decision",
            ..Default::default()
        };
        crag_core::save_note(&conn, &note).unwrap();
    }
    here
}

/// Makes the ledger one of a crag that lacks the newest thing in it.
fn make_older(db: &Path) {
    let conn = Connection::open(db).unwrap();
    conn.execute_batch(
        "DROP TABLE session_now; DELETE FROM migrations_run WHERE name = 'session_now'",
    )
    .unwrap();
}

fn is_current(db: &Path) -> bool {
    schema::is_current(Store::open_readonly(db).unwrap().conn()).unwrap()
}

fn left(here: &Here) -> Vec<String> {
    let all = std::fs::read_dir(kept::folder(&here.crag_home)).unwrap();
    let names = all.flatten().map(|f| f.file_name());
    names.map(|n| n.to_string_lossy().into_owned()).collect()
}

#[test]
fn it_tries_itself_and_leaves_nothing() {
    let here = computer("tries");
    try_out(&here).unwrap();
    assert_eq!(left(&here), Vec::<String>::new());
    // Nor does it need a ledger.
    std::fs::remove_file(&here.db).unwrap();
    try_out(&here).unwrap();
    assert!(!here.db.exists());
}

#[test]
fn a_ledger_that_has_to_change_is_copied_and_only_the_copy_is_tried() {
    let here = computer("older");
    make_older(&here.db);
    try_out(&here).unwrap();
    assert!(!is_current(&here.db), "the real one is as it was");
    let copy = copy_of_before(&here.crag_home).unwrap();
    let name = copy.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(
        name,
        format!("ledger-before-{}.db", crate::update::version())
    );
    assert!(!is_current(&copy), "what was tried on it is taken back");
    let conn = Connection::open(&copy).unwrap();
    assert_eq!(count(&conn).unwrap(), 2);
    drop(conn);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&copy).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "nobody else reads it");
    }
    // Then the real one is brought up to date, and the copy stays for a while.
    bring_up(&here.db).unwrap();
    assert!(is_current(&here.db) && copy.exists());
    forget_copies(&here.crag_home, KEPT);
    assert!(copy.exists());
    let long_ago = std::time::SystemTime::now() - KEPT;
    let file = std::fs::File::options().append(true).open(&copy).unwrap();
    file.set_modified(long_ago).unwrap();
    drop(file);
    tidy(&here.crag_home);
    assert!(!copy.exists());
}

#[test]
fn others_go_on_writing_while_it_is_copied() {
    let here = computer("writes");
    make_older(&here.db);
    // A session of the crag before, which has the ledger open.
    let old = Connection::open(&here.db).unwrap();
    let count = || count(&old).unwrap();
    let writes = "INSERT INTO insights (project, type, content, created_at, updated_at)
                  SELECT project, type, content || 'x', created_at, updated_at FROM insights LIMIT 1";
    old.execute_batch(writes).unwrap();
    try_out(&here).unwrap();
    old.execute_batch(writes).unwrap();
    bring_up(&here.db).unwrap();
    // And goes on after it was brought up to date.
    old.execute_batch(writes).unwrap();
    assert_eq!(count(), 5);
}

#[test]
fn a_ledger_it_cannot_go_on_with_is_said_and_leaves_no_copy() {
    let here = computer("broken");
    make_older(&here.db);
    let conn = Connection::open(&here.db).unwrap();
    // What the next step makes is there already, as something else.
    conn.execute_batch("CREATE VIEW session_now AS SELECT 1 AS a")
        .unwrap();
    drop(conn);
    let why = format!("{:#}", try_out(&here).unwrap_err());
    assert!(
        why.starts_with("it cannot go on with the ledger here"),
        "{why}"
    );
    assert!(copy_of_before(&here.crag_home).is_none());
    std::fs::write(&here.db, "not a ledger at all, and longer than a header of SQLite is, which has a hundred bytes and begins with its name").unwrap();
    assert!(try_out(&here).is_err());
}

#[test]
fn what_is_forgotten_is_not_kept_in_a_copy() {
    let here = computer("forgets");
    make_older(&here.db);
    try_out(&here).unwrap();
    bring_up(&here.db).unwrap();
    let copy = copy_of_before(&here.crag_home).unwrap();
    let conn = open::open(&here.db, Who::Bridge).unwrap().conn;
    // What a forget leaves to be done.
    conn.execute(
        "INSERT INTO jobs_done (name, done_at) VALUES (?1, '')",
        ["what is beside the ledger is erased after a forget"],
    )
    .unwrap();
    assert_eq!(
        crag_core::forget::finish(&conn, &here.crag_home).unwrap(),
        None
    );
    assert!(!copy.exists());
}

#[test]
fn only_what_crag_wrote_and_is_still_there_is_renewed() {
    let here = computer("renews");
    let home = here.home.clone();
    for folder in [".claude", ".codex", ".qwen"] {
        std::fs::create_dir_all(home.join(folder)).unwrap();
    }
    std::fs::write(home.join(".claude").join("settings.json"), "{\"mine\": 1}").unwrap();
    let at = here.place();
    std::fs::write(&at, "a program").unwrap();
    let exe = at.canonicalize().unwrap();
    let exe = crag_core::identity::strip_verbatim(&exe.to_string_lossy()).to_string();
    let agents = [Harness::ClaudeCode, Harness::Codex, Harness::QwenCode];
    for h in agents {
        harness::install(h, &home, &exe).unwrap();
        harness::register_mcp(h, &home, &exe).unwrap();
        crate::instructions::install(h, &home).unwrap();
        crate::edit::set_connected(&home, h.name(), true).unwrap();
    }
    assert!(!crate::gates::codex_trusts_crag(&home));
    renew(&here, &at);
    assert!(
        !crate::gates::codex_trusts_crag(&home),
        "what nobody trusted, an update does not"
    );
    crate::gates::codex_trust(&home).unwrap();
    assert!(crate::gates::codex_trusts_crag(&home));
    let read = |path: &Path| std::fs::read_to_string(path).unwrap_or_default();
    let files = |h: Harness| {
        let block = crate::instructions::path_for(h, &home).unwrap();
        [
            Some(h.config_path(&home)),
            h.mcp_config_path(&home),
            Some(block),
        ]
        .map(Option::unwrap)
    };
    let all = || agents.map(files).map(|f| f.map(|f| read(&f)));
    let right = all();
    assert_eq!(renew(&here, &at), Vec::<String>::new());
    assert!(all() == right, "nothing that is right is touched");

    // As the crag before wrote it.
    let [hooks, _, block] = files(Harness::ClaudeCode);
    let older = read(&hooks).replace(" hook prompt", " hook prompt --older");
    assert_ne!(older, read(&hooks));
    std::fs::write(&hooks, older).unwrap();
    let older = read(&block).replace("shared memory", "an older text");
    std::fs::write(&block, older).unwrap();
    // And Codex's, which it trusts as they are, until they are others.
    let [hooks, ..] = files(Harness::Codex);
    let older = read(&hooks).replace("\"timeout\": 8", "\"timeout\": 9");
    std::fs::write(&hooks, older).unwrap();
    crate::gates::codex_trust(&home).unwrap();
    assert_eq!(renew(&here, &at), Vec::<String>::new());
    assert!(all() == right && crate::gates::codex_trusts_crag(&home));

    // A person took the block out of one, and crag out of another.
    let [_, _, block] = files(Harness::ClaudeCode);
    crate::instructions::uninstall(Harness::ClaudeCode, &home).unwrap();
    let without = read(&block);
    harness::uninstall(Harness::QwenCode, &home).unwrap();
    let hooks = files(Harness::QwenCode)[0].clone();
    let taken = read(&hooks);
    renew(&here, &at);
    assert_eq!((read(&block), read(&hooks)), (without, taken));

    // One that starts another crag is that one's.
    let [hooks, ..] = files(Harness::Codex);
    let other = read(&hooks).replace("crag", "elsewhere/crag");
    std::fs::write(&hooks, &other).unwrap();
    renew(&here, &at);
    assert_eq!(read(&hooks), other);
}

#[test]
fn it_says_which_programs_were_there_before() {
    let here = computer("old-ones");
    let at = here.place();
    std::fs::write(&at, "now").unwrap();
    let old = old_name(&at, "1.1.9");
    for name in [
        &old,
        &old_name(&at, "1735689600"),
        &at.with_file_name("crag.new-1.2.1"),
    ] {
        std::fs::write(name, "before").unwrap();
    }
    // One the owner put aside under a name of their own.
    let own = at.with_file_name("crag.pre-1.1.3");
    std::fs::write(&own, "mine").unwrap();
    assert_eq!(old_ones(&at).len(), 2);
    clean(&at, &old);
    assert_eq!(old_ones(&at), [old]);
    let all = std::fs::read_dir(at.parent().unwrap()).unwrap().count();
    assert_eq!(
        all, 3,
        "the one that is there, the one before, and the owner's own"
    );
}
