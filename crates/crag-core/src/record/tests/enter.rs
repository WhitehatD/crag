use super::*;
use crate::store::stamp;
use rusqlite::types::Value;

// --- A ledger from before the record

/// Every kind of note a released crag leaves in a ledger, in one row each.
const RELEASED: &str = "
    INSERT INTO insights (id, project, type, content, tags, status, superseded_by, superseded_at,
                          created_at, updated_at, origin, headline, subject)
    VALUES
    -- Three on one subject, whose dates are written in three ways.
    (1, 'p', 'decision', 'the first', 'a, b', 'active', NULL, NULL,
        '2026-06-01T10:00:00.000000+00:00', '2026-06-01', 'ledger', 'h1', 'deploy.key'),
    (2, 'p', 'decision', 'the second', NULL, 'active', NULL, NULL,
        '2026-06-02', NULL, 'ledger', '', 'deploy.key'),
    (3, 'p', 'fact', 'the third', '', 'active', NULL, NULL,
        '2026-06-02 10:00:00', NULL, 'ledger', NULL, 'deploy.key'),
    -- One without a date is older than any other.
    (4, NULL, 'decision', 'no date', NULL, 'active', NULL, NULL,
        NULL, NULL, 'ledger', NULL, 'dateless'),
    (5, '', 'decision', 'a date', NULL, 'active', NULL, NULL,
        '2026-06-01', NULL, 'ledger', NULL, 'dateless'),
    -- Two that replace each other, which hid both.
    (6, 'p', 'decision', 'one of two', NULL, 'superseded', 7, '2026-06-03',
        '2026-06-01T11:00:00Z', NULL, 'ledger', NULL, 'pair'),
    (7, 'p', 'decision', 'the other', NULL, 'superseded', 6, '2026-06-04',
        '2026-06-01T12:00:00Z', NULL, 'ledger', NULL, 'pair'),
    -- One that names a later note.
    (8, 'p', 'decision', 'names a later one', NULL, 'active', NULL, NULL,
        '2026-06-01T13:00:00Z', NULL, 'ledger', NULL, 'early'),
    (9, 'p', 'decision', 'the later one', NULL, 'active', NULL, NULL,
        '2026-06-05T13:00:00Z', NULL, 'ledger', NULL, 'late'),
    -- A replacement whose row says something else, and one without a row.
    (10, 'p', 'decision', '10 a minute', NULL, 'superseded', 11, '2026-06-06',
        '2026-06-01T14:00:00Z', NULL, 'ledger', NULL, 'limits'),
    (11, 'p', 'decision', '20 a minute', NULL, 'active', NULL, NULL,
        '2026-06-06T14:00:00Z', NULL, 'ledger', NULL, 'limits'),
    (12, 'p', 'decision', 'eu-west', NULL, 'superseded', 13, NULL,
        '2026-06-01T15:00:00Z', NULL, 'ledger', NULL, 'region'),
    (13, 'p', 'decision', 'eu-central', NULL, 'active', NULL, NULL,
        '2026-06-06T15:00:00Z', NULL, 'ledger', NULL, 'region'),
    -- Replaced by nothing anybody knows, and replaced and active at once.
    (14, 'p', 'decision', 'replaced by what?', NULL, 'superseded', NULL, '2026-06-07',
        '2026-06-07T10:00:00Z', NULL, 'ledger', NULL, 'odd'),
    (15, 'p', 'decision', 'active and replaced', NULL, 'active', 16, NULL,
        '2026-06-08T10:00:00Z', NULL, 'ledger', NULL, 'odd'),
    (16, 'p', 'decision', 'what replaced it', NULL, 'active', NULL, NULL,
        '2026-06-03T10:00:00Z', NULL, 'ledger', NULL, 'odd'),
    -- Every other status there is.
    (17, 'p', 'decision', 'put away', NULL, 'archived', NULL, NULL,
        '2026-06-09T10:00:00Z', NULL, 'ledger', NULL, 'odd'),
    (18, 'p', 'decision', 'of an older engine', NULL, 'proposed', NULL, NULL,
        '2026-06-09T11:00:00Z', NULL, 'ledger', NULL, 'odd'),
    (19, 'p', 'decision', 'without a status', NULL, NULL, NULL, NULL,
        'yesterday', NULL, 'ledger', NULL, NULL),
    (20, 'p', 'decision', '', NULL, 'deleted', NULL, NULL,
        '2026-06-09T12:00:00Z', NULL, 'ledger', NULL, NULL),
    (21, 'p', 'file', '', NULL, 'active', NULL, NULL,
        '2026-06-09T13:00:00Z', NULL, 'repo', NULL, NULL),
    -- Two that name each other, and one of them on no subject.
    (22, 'p', 'decision', 'see the next', NULL, 'active', NULL, NULL,
        '2026-06-10T10:00:00Z', NULL, 'ledger', NULL, NULL),
    (23, 'p', 'decision', 'see the one before', NULL, 'active', NULL, NULL,
        '2026-06-10T11:00:00Z', NULL, 'ledger', NULL, 'mutual'),
    (24, 'q', 'decision', 'the same key in another project', NULL, 'active', NULL, NULL,
        '2026-06-10T12:00:00Z', NULL, 'ledger', NULL, 'deploy.key'),
    -- A chain of replacements.
    (25, 'p', 'decision', 'v1', NULL, 'superseded', 26, '2026-06-12',
        '2026-06-11T10:00:00Z', NULL, 'ledger', NULL, 'chain'),
    (26, 'p', 'decision', 'v2', NULL, 'superseded', 27, '2026-06-13',
        '2026-06-12T10:00:00Z', NULL, 'ledger', NULL, 'chain'),
    (27, 'p', 'decision', 'v3', NULL, 'active', NULL, NULL,
        '2026-06-13T10:00:00Z', NULL, 'ledger', NULL, 'chain');
    INSERT INTO note_refs (note_id, ref_id, relation, declared_at) VALUES
        (6, 7, 'supersedes', '2026-06-04'), (7, 6, 'supersedes', '2026-06-03'),
        (8, 9, 'see', '2026-06-05'), (11, 10, 'see', '2026-06-07'),
        (16, 15, 'supersedes', NULL), (9, 1, 'builds on', '2026-06-05'),
        (22, 23, 'see', '2026-06-10'), (23, 22, 'builds on', '2026-06-10'),
        (26, 25, 'supersedes', NULL), (27, 26, 'supersedes', '2026-06-13'),
        (27, 25, 'unrelated', '2026-06-13');
    INSERT INTO save_attempts (at, harness, outcome, note_id) VALUES ('t', 'codex', 'refs', 1);
    INSERT INTO note_edits (note_id, session_id, project, path) VALUES (1, 's1', 'p', 'a.rs');
    INSERT INTO note_files (note_id, path, repo, rel, sha256, commit_at) VALUES
        (1, 'src/a.rs', 'C:/w/p', 'src/a.rs', NULL, '16150a3b1f0c0d2f3a4b5c6d7e8f901234567890'),
        (1, 'C:/w/p/src/a.rs', 'C:/w/p', 'src/a.rs', NULL, NULL),
        (1, 'C:/notes.txt', NULL, NULL, 'x', NULL);
";

/// A ledger at version 56 with these notes, brought to this version. It signs
/// with a fixed key, in its first core.
fn released(sql: &str) -> Machine {
    let conn = Connection::open_in_memory().unwrap();
    schema::before_the_record(&conn);
    conn.execute_batch(sql).unwrap();
    schema::ensure(&conn).unwrap();
    crate::origin::settle_sessions(&conn, &[]).unwrap();
    personal(Machine::over(conn, install("laptop", Some(seed(1)), None)))
}

/// The same ledger, in the core everyone has.
fn personal(m: Machine) -> Machine {
    Machine { core: 1, ..m }
}

fn rows(m: &Machine, sql: &str) -> Vec<Vec<Value>> {
    let mut stmt = m.conn.prepare(sql).unwrap();
    let n = stmt.column_count();
    let rows = stmt.query_map([], |r| (0..n).map(|at| r.get(at)).collect());
    rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

pub(super) fn numbers(m: &Machine, sql: &str) -> Vec<i64> {
    let mut stmt = m.conn.prepare(sql).unwrap();
    let rows = stmt.query_map([], |r| r.get(0)).unwrap();
    rows.collect::<rusqlite::Result<_>>().unwrap()
}

/// Every row of `insights` but those of these notes, every column, byte for
/// byte.
fn notes_but(m: &Machine, except: &str) -> Vec<Vec<Value>> {
    let columns = "SELECT name FROM pragma_table_info('insights')";
    let mut stmt = m.conn.prepare(columns).unwrap();
    let columns = stmt.query_map([], |r| {
        let name: String = r.get(0)?;
        Ok(format!("typeof({name}) || hex(CAST({name} AS BLOB))"))
    });
    let columns: Vec<String> = columns.unwrap().collect::<rusqlite::Result<_>>().unwrap();
    let sql = format!(
        "SELECT {} FROM insights WHERE id NOT IN ({except}) ORDER BY id",
        columns.join(", ")
    );
    rows(m, &sql)
}

type Heads = BTreeMap<(String, String), Vec<i64>>;

/// The note crag calls current on each subject that has a live one, by the rule
/// every released crag has.
fn current(m: &Machine) -> Heads {
    let sql = "SELECT COALESCE(project, ''), subject, id FROM insights
                WHERE subject IS NOT NULL AND origin = 'ledger' AND status = 'active'
                  AND superseded_by IS NULL ORDER BY created_at, id";
    let mut stmt = m.conn.prepare(sql).unwrap();
    let rows = stmt.query_map([], |r| {
        Ok(((r.get(0)?, r.get(1)?), vec![r.get::<_, i64>(2)?]))
    });
    rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

/// The heads of every subject in a core.
fn all_heads(m: &Machine) -> Heads {
    let sql = "SELECT DISTINCT COALESCE(i.project, ''), i.subject
                 FROM insights i LEFT JOIN note_origin o ON o.note_id = i.id
                WHERE i.subject IS NOT NULL AND COALESCE(o.core, 1) = ?1";
    let mut stmt = m.conn.prepare(sql).unwrap();
    let subjects = stmt.query_map([m.core], |r| Ok((r.get(0)?, r.get(1)?)));
    let subjects: Vec<(String, String)> =
        subjects.unwrap().collect::<rusqlite::Result<_>>().unwrap();
    let heads = subjects.into_iter().map(|(project, subject)| {
        let heads = crate::subject::heads(&m.conn, m.core, Some(&project), &subject).unwrap();
        ((project, subject), heads)
    });
    heads.filter(|(_, heads)| !heads.is_empty()).collect()
}

/// What an agent is shown for each live note of a core: the note that is current
/// instead of it, or its earlier values.
fn all_slots(m: &Machine) -> BTreeMap<i64, (Option<i64>, Vec<i64>)> {
    let sql = "SELECT i.id FROM insights i LEFT JOIN note_origin o ON o.note_id = i.id
                WHERE i.subject IS NOT NULL AND i.status = 'active' AND i.superseded_by IS NULL
                  AND COALESCE(o.core, 1) = 1";
    assert_eq!(m.core, 1);
    let mut slots = crate::subject::Slots::new(&m.conn).unwrap();
    let slots = numbers(m, sql).into_iter().map(|id| {
        let slot = crate::subject::slot(id, usize::MAX, &mut slots);
        let slot = slot.unwrap().unwrap();
        let current = slot.current.map(|note| note.id);
        let earlier = slot.earlier.iter().map(|note| note.id);
        (
            id,
            (current, earlier.filter(|_| current.is_none()).collect()),
        )
    });
    slots.collect()
}

/// How many rows this connection ever wrote.
fn written(m: &Machine) -> i64 {
    let sql = "SELECT total_changes()";
    m.conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

pub(super) fn assert_verifies(m: &Machine) -> Verified {
    let found = verify(&m.conn, m.core).unwrap();
    assert_eq!(found.damage, [] as [String; 0]);
    found
}

/// The number of the entry a note is signed by.
pub(super) fn entry_number(m: &Machine, id: i64) -> i64 {
    m.one("SELECT entry FROM note_origin WHERE note_id = ?1", id)
}

/// The notes `id` is signed over, and the one it is behind.
pub(super) fn place_of(m: &Machine, id: i64) -> (Vec<i64>, Option<i64>) {
    let header = header_of(&m.conn, entry_number(m, id)).unwrap();
    let (over, behind) = header.split();
    let mut over: Vec<i64> = over.into_iter().map(|id| m.number(id)).collect();
    over.sort_unstable();
    (over, behind.map(|id| m.number(id)))
}

pub(super) fn words_of(m: &Machine, id: i64) -> Note {
    let n = entry_number(m, id);
    let words = json::decode(&payload_of(&m.conn, n).unwrap().unwrap()).unwrap();
    let parents = header_of(&m.conn, n).unwrap().parents.len();
    match Payload::read(Kind::Note, &words, parents).unwrap() {
        Payload::Note(note) => note,
        _ => unreachable!(),
    }
}

pub(super) fn link(kind: &str, name: &str) -> Link {
    Link {
        kind: kind.into(),
        name: name.into(),
        vouched: None,
    }
}

/// [`assert_the_program_agrees`] for a core with subjects in several projects.
/// The program names a subject by its key alone.
fn assert_the_program_agrees_in(m: &Machine, project: &str) {
    let export = m.export();
    let Some((uncounted, _, heads)) = program(&export) else {
        return;
    };
    assert_eq!(uncounted, BTreeSet::new());
    for ((_, subject), ours) in all_heads(m).into_iter().filter(|((p, _), _)| p == project) {
        let ours: BTreeSet<String> = ours.iter().map(|id| m.entry(*id).short()).collect();
        // The first key is in two projects, and only one of them is printed. On
        // the second are notes put away here alone, which others see as live.
        if !["deploy.key", "odd"].contains(&subject.as_str()) {
            assert_eq!(heads[&subject], ours, "{subject} in\n{export}");
        }
    }
}

#[test]
fn the_notes_of_a_released_ledger_are_signed_and_nothing_a_user_sees_changes() {
    let m = released(RELEASED);
    let before = notes_but(&m, "6, 7");
    let current = current(&m);
    assert_eq!(current.len(), 10);
    assert_eq!(all_heads(&m), current, "before anything is signed");
    // One at a time, as if it was stopped after each.
    let mut signed = 0;
    loop {
        let entered = enter(&m.conn, &m.install, Scope::All, 1).unwrap();
        assert_eq!(entered.why, None);
        signed += entered.signed;
        let mut heads = all_heads(&m);
        heads.retain(|(_, subject), _| subject != "pair");
        assert_eq!(heads, current, "after {signed}");
        assert_eq!(notes_but(&m, "6, 7"), before, "after {signed}");
        if entered.left == 0 {
            break;
        }
    }
    // All but the deleted one and the file, which are not in the record.
    assert_eq!(signed, 25);
    let unsigned = "SELECT note_id FROM note_origin WHERE entry IS NULL";
    assert_eq!(numbers(&m, unsigned), [] as [i64; 0]);
    let status = "SELECT status FROM insights WHERE id = ?1";
    for id in [6, 7] {
        assert_eq!(m.one::<String>(status, id), "active");
    }

    // Every relation is in the record, and says what the ledger showed.
    let said = rows(
        &m,
        "SELECT note_id, ref_id, relation FROM note_refs
          WHERE entry IS NOT NULL AND declared_at IS NOT NULL ORDER BY 1, 2",
    );
    let says = |(id, to, relation): (i64, i64, &str)| {
        let relation = Value::Text(relation.into());
        vec![Value::Integer(id), Value::Integer(to), relation]
    };
    let expected = [
        (6, 7, "supersedes"),
        (7, 6, "supersedes"),
        (8, 9, "see"),
        (9, 1, "builds on"),
        (11, 10, "supersedes"),
        (13, 12, "supersedes"),
        (16, 15, "supersedes"),
        (22, 23, "see"),
        (23, 22, "builds on"),
        (26, 25, "supersedes"),
        (27, 25, "unrelated"),
        (27, 26, "supersedes"),
    ];
    assert_eq!(said, expected.map(says));
    let unstated = "SELECT note_id FROM note_refs WHERE entry IS NULL";
    assert_eq!(numbers(&m, unstated), [] as [i64; 0]);

    // Each is over the live note saved before it on its subject.
    assert_eq!(place_of(&m, 1), (vec![], None));
    assert_eq!(place_of(&m, 2), (vec![1], None));
    assert_eq!(place_of(&m, 3), (vec![2], None));
    assert_eq!(place_of(&m, 5), (vec![4], None));
    assert_eq!(place_of(&m, 24), (vec![], None));
    let first = words_of(&m, 1);
    assert_eq!(first.entered, Some(Late::Migration));
    let day = |text: &str| stamp::parse_iso_micros(text);
    assert_eq!(first.saved_at, day("2026-06-01T10:00:00Z"));
    assert_eq!(words_of(&m, 2).saved_at, day("2026-06-02T00:00:00Z"));
    assert_eq!(words_of(&m, 3).saved_at, day("2026-06-02T10:00:00Z"));
    assert_eq!(words_of(&m, 4).saved_at, None);
    assert_eq!(words_of(&m, 19).saved_at, None, "it says yesterday");
    assert_eq!(first.chain, [link("agent", "codex"), link("session", "s1")]);
    // A file outside any repository stays here, and one is named once.
    let file = crag_record::FileSeen {
        path: "src/a.rs".into(),
        sha256: None,
        commit: Some("16150a3b1f0c0d2f3a4b5c6d7e8f901234567890".into()),
    };
    assert_eq!(first.files, [file]);

    // Again there is nothing to do, and nothing is written.
    let writes = written(&m);
    assert_eq!(m.enter(), 0);
    assert_eq!(written(&m), writes);
    let found = assert_verifies(&m);
    assert_eq!((found.migrated, found.late, found.moved), (25, 0, 0));
    assert_eq!((found.wordless, found.waiting), (0, 0));
    assert_the_program_agrees_in(&m, "p");

    // In one go it ends the same.
    let other = released(RELEASED);
    assert_eq!(other.enter(), 25);
    assert_eq!(all_heads(&other), all_heads(&m));
    assert_eq!(notes_but(&other, "0"), notes_but(&m, "0"));
    // One without a date has the date of the entry that states it.
    let refs = "SELECT note_id, ref_id, relation, declared_at FROM note_refs
                 WHERE ref_id != 15 ORDER BY 1, 2";
    assert_eq!(rows(&other, refs), rows(&m, refs));

    // A later note that mentions one brings none back.
    let live = "SELECT id FROM insights WHERE status = 'active' AND superseded_by IS NULL
                  AND origin = 'ledger' AND id < 28 ORDER BY id";
    let was = numbers(&m, live);
    for id in (1..=27).filter(|id| ![20, 21].contains(id)) {
        let subject = format!("mentions.{id}");
        m.save(&subject, "see it", &[(Relation::See, m.entry(id))]);
        assert_eq!(numbers(&m, live), was, "after #{id}");
    }
}

/// A command can be the first thing that signs after an update, and what is signed
/// stays. So whoever signs says what the ledger shows as replaced, also where a
/// released crag wrote no relation for it, or another one over it.
#[test]
fn whoever_signs_first_signs_the_replacements_a_released_ledger_has() {
    let whole = |scope: Scope<'static>| {
        move |m: &Machine| {
            let entered = enter(&m.conn, &m.install, scope, usize::MAX).unwrap();
            assert_eq!((entered.signed, entered.left), (25, 0));
        }
    };
    let each = |ids: [i64; 4]| {
        move |m: &Machine| {
            for id in ids {
                enter(&m.conn, &m.install, Scope::Note(id), 1).unwrap();
            }
        }
    };
    let on = |subject: &'static str| {
        move |m: &Machine| {
            let scope = Scope::Subject(1, Some("p"), subject);
            enter(&m.conn, &m.install, scope, 9).unwrap();
        }
    };
    type Signs = Box<dyn Fn(&Machine)>;
    let ways: [Signs; 6] = [
        Box::new(whole(Scope::Core(1))),
        Box::new(whole(Scope::Ready(1))),
        Box::new(whole(Scope::All)),
        Box::new(each([13, 12, 11, 10])),
        Box::new(each([10, 11, 12, 13])),
        Box::new(move |m| {
            ["region", "limits"]
                .iter()
                .for_each(|subject| on(subject)(m))
        }),
    ];
    for (i, signs) in ways.iter().enumerate() {
        let m = released(RELEASED);
        let current = current(&m);
        signs(&m);
        for (id, to) in [(13, 12), (11, 10)] {
            let said = stated(&m, id, to);
            assert_eq!(said, ("supersedes".into(), Some(m.entry(id))), "{i}: #{id}");
        }
        // Whoever reads the file sees what is shown here, before anything else ever
        // ran.
        let export = m.export();
        let Some((_, _, heads)) = program(&export) else {
            continue;
        };
        for (subject, id) in [("region", 13), ("limits", 11)] {
            assert_eq!(current[&("p".to_string(), subject.to_string())], [id]);
            assert_eq!(
                heads[subject],
                [m.entry(id).short()].into(),
                "{i} in\n{export}"
            );
        }
        m.enter();
        assert_verifies(&m);
        assert_the_program_agrees_in(&m, "p");
    }
}

/// A ledger in which an entry says less of two notes than the replacement that is
/// shown. Only another entry can correct it.
#[test]
fn an_entry_that_says_less_than_a_replacement_is_corrected() {
    let m = released(RELEASED);
    m.enter();
    assert_eq!(stated(&m, 22, 23), ("see".into(), Some(m.entry(22))));
    let shown = "UPDATE insights SET status = 'superseded', superseded_by = 22 WHERE id = 23";
    m.conn.execute(shown, []).unwrap();
    let before = notes_but(&m, "0");
    let entries = m.entries().len();
    let entered = enter(&m.conn, &m.install, Scope::Core(1), 9).unwrap();
    assert_eq!((entered.signed, entered.left), (0, 0));
    assert_eq!(m.entries().len(), entries + 1);
    let (said, by) = stated(&m, 22, 23);
    assert_eq!(said, "supersedes");
    assert!(by.is_some() && by != Some(m.entry(22)));
    assert_eq!(notes_but(&m, "0"), before);
    if let Some((_, _, heads)) = program(&m.export()) {
        assert_eq!(heads.get("mutual"), None);
    }
    // Once is enough.
    let writes = written(&m);
    assert_eq!(m.enter(), 0);
    assert_eq!(written(&m), writes);
    assert_verifies(&m);
}

// --- What an older crag adds

/// Adds a note as crag 1.0.8 does, which knows nothing of the record.
fn add(m: &Machine, subject: &str, date: &str, refs: &[(i64, &str)]) -> i64 {
    m.conn
        .execute(
            "INSERT INTO insights (project, type, content, status, created_at, updated_at, subject)
             VALUES ('p', 'decision', 'by an older crag', 'active', ?2, ?2, ?1)",
            [subject, date],
        )
        .unwrap();
    let id = m.conn.last_insert_rowid();
    for (to, relation) in refs {
        say(m, id, *to, relation);
    }
    id
}

/// Declares a relation as crag 1.0.8 does. It puts a new row in place of the old
/// one, and with it an empty `entry`.
fn say(m: &Machine, id: i64, to: i64, relation: &str) {
    let sql = "INSERT OR REPLACE INTO note_refs (note_id, ref_id, relation, declared_at)
               VALUES (?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))";
    m.conn.execute(sql, params![id, to, relation]).unwrap();
}

/// How `id` relates to `to`, and the entry that says so.
fn stated(m: &Machine, id: i64, to: i64) -> (String, Option<Id>) {
    let sql = "SELECT r.relation, e.id FROM note_refs r LEFT JOIN record_entries e ON e.n = r.entry
                WHERE r.note_id = ?1 AND r.ref_id = ?2";
    let row = m.conn.query_row(sql, [id, to], |r| {
        Ok((r.get(0)?, r.get::<_, Option<[u8; 32]>>(1)?.map(Id)))
    });
    row.unwrap()
}

#[test]
fn what_an_older_crag_adds_later_is_signed_next_time() {
    let m = released(RELEASED);
    m.enter();
    let newest = add(
        &m,
        "deploy.key",
        "2026-07-01T10:00:00Z",
        &[(9, "builds on")],
    );
    let between = add(&m, "deploy.key", "2026-06-02 05:00:00", &[(9, "see")]);
    let oldest = add(&m, "deploy.key", "2026-05-01T10:00:00Z", &[]);
    let sql = "INSERT INTO save_attempts (at, harness, outcome, note_id)
               VALUES ('t', 'cursor', 'refs', ?1)";
    m.conn.execute(sql, [newest]).unwrap();
    let heads = all_heads(&m);
    let subject = ("p".to_string(), "deploy.key".to_string());
    assert_eq!(heads[&subject], [newest]);
    // It says something new about two signed notes, and about two others what
    // was said before.
    say(&m, 9, 1, "see");
    say(&m, 27, 25, "unrelated");
    assert_eq!(stated(&m, 27, 25).1, None);

    let entries = m.entries().len();
    assert_eq!(m.enter(), 3);
    assert_eq!(all_heads(&m), heads);
    assert_eq!(place_of(&m, newest), (vec![3, 9], None));
    assert_eq!(place_of(&m, between), (vec![2], Some(3)));
    assert_eq!(place_of(&m, oldest), (vec![], Some(1)));
    assert_eq!(words_of(&m, newest).chain, [link("agent", "cursor")]);
    // A note behind another has no room for what it says.
    assert_eq!(words_of(&m, between).refs, []);
    let (relation, by) = stated(&m, between, 9);
    assert_eq!(relation, "see");
    assert!(by.is_some() && by != Some(m.entry(between)));
    let (relation, by) = stated(&m, 9, 1);
    assert_eq!(relation, "see");
    assert!(by.is_some() && by != Some(m.entry(9)));
    assert_eq!(stated(&m, 27, 25).1, Some(m.entry(27)));
    // Three notes, and a relation for each of the two that needed one.
    assert_eq!(m.entries().len(), entries + 5);
    assert_eq!(m.enter(), 0);
    assert_verifies(&m);

    // Its one call that edits a note fails on a signed one.
    let edit = "UPDATE insights SET headline = 'x', subject = COALESCE(NULL, subject) WHERE id = 1";
    let refused = m.conn.execute(edit, []).unwrap_err().to_string();
    assert!(
        refused.contains("a signed note is never edited"),
        "{refused}"
    );
}

// --- Notes that cannot be signed

#[test]
fn a_note_that_cannot_be_signed_stops_no_other() {
    let long = "x".repeat(2 << 20);
    let m = released(&format!(
        "{RELEASED}
         UPDATE insights SET content = '{long}' WHERE id = 2;
         UPDATE insights SET content = CAST(x'61ff62' AS TEXT) WHERE id = 9;
         UPDATE insights SET created_at = '9999-01-01T00:00:00Z' WHERE id = 24;"
    ));
    let before = notes_but(&m, "6, 7");
    let heads = all_heads(&m);
    assert_eq!(m.enter(), 22);
    let mut after = all_heads(&m);
    after.remove(&("p".to_string(), "pair".to_string()));
    assert_eq!(after, heads);
    let cannot = || {
        let found = unsigned(&m.conn, &m.install, None).unwrap();
        assert_eq!((found.waiting, found.why), (0, None));
        found.cannot
    };
    let reasons = cannot();
    let [(2, long), (9, bytes), (24, date)] = &reasons[..] else {
        panic!("{reasons:?}")
    };
    assert!(long.ends_with("an entry of this kind holds at most 1048576"));
    assert_eq!(bytes, "its story is not valid UTF-8");
    assert_eq!(date, "its date is later than an entry can hold");
    // The next one links past it, to what it stands over.
    assert_eq!(place_of(&m, 3), (vec![1], None));

    // A new note on the same subject is signed as usual, and answers it.
    for (subject, over) in [("deploy.key", vec![3]), ("late", vec![])] {
        let id = m.save_unsigned(subject, "the new value", &[]);
        assert_eq!(heads_by_number(&m, subject), [id]);
        let entered = enter(&m.conn, &m.install, Scope::Note(id), 1).unwrap();
        assert_eq!((entered.signed, entered.left), (1, 0));
        assert_eq!(place_of(&m, id), (over, None));
        assert_eq!(heads_by_number(&m, subject), [id]);
    }
    assert_eq!(notes_but(&m, "6, 7, 28, 29"), before);
    assert_verifies(&m);

    // They are passed over next time, and tried again when somebody asks or a
    // new version comes.
    let writes = written(&m);
    assert_eq!(m.enter(), 0);
    assert_eq!(written(&m), writes);
    let shorter = "UPDATE insights SET content = 'short' WHERE id = 2";
    m.conn.execute(shorter, []).unwrap();
    try_again(&m.conn, Some(2)).unwrap();
    assert_eq!(cannot(), reasons, "another core was tried again");
    m.conn
        .execute(
            "DELETE FROM jobs_done WHERE name LIKE 'notes that could%'",
            [],
        )
        .unwrap();
    assert_eq!(m.enter(), 1);
    assert_eq!(place_of(&m, 2), (vec![1], Some(3)));
    assert_eq!(cannot(), reasons[1..]);
    // Their words can be erased like any other.
    let deleted = delete(&m.conn, &m.install, 9).unwrap();
    assert_eq!((deleted.signed, deleted.owed), (false, None));
    assert_eq!(cannot(), reasons[2..]);
    assert_verifies(&m);
}

/// A note this crag saved over an open subject, and that is too long to sign.
/// The notes saved over it speak for it, and nothing it settled opens again.
#[test]
fn what_a_note_settled_that_cannot_be_signed_stays_settled() {
    let m = Machine::new("laptop", 1);
    let ben = Machine::new("desktop", 2);
    m.let_in(public(2), "ben", Role::Writer);
    ben.pull(&m);
    let hers = m.save("s", "hers", &[]);
    let his = ben.save("s", "his", &[]);
    m.pull(&ben);
    assert_eq!(m.heads("s"), [hers, his].into());
    let long = m.save_unsigned("s", &"x".repeat(2 << 20), &[]);
    let enter = |id| enter(&m.conn, &m.install, Scope::Note(id), 1).unwrap();
    assert_eq!(enter(long).signed, 0);
    assert_eq!(heads_by_number(&m, "s"), [long]);
    let next = m.save_unsigned("s", "the next", &[]);
    assert_eq!(heads_by_number(&m, "s"), [next]);
    assert_eq!(enter(next).signed, 1);
    assert_eq!(heads_by_number(&m, "s"), [next]);
    let mut both = [hers, his].map(|id| m.number(id)).to_vec();
    both.sort_unstable();
    assert_eq!(place_of(&m, next), (both, None));
    // Another answer, by somebody who saw none of this.
    let other = ben.save("s", "his again", &[]);
    m.pull(&ben);
    assert_eq!(m.heads("s"), [m.entry(next), other].into());
}

// --- Late notes

#[test]
fn late_notes_under_one_head_leave_one_when_it_goes() {
    let m = Machine::new("laptop", 1);
    let old = |date: &str| {
        let id = add(&m, "s", date, &[]);
        assert_eq!(m.enter(), 1);
        id
    };
    let two = [old("2026-01-02T10:00:00Z"), old("2026-01-03T10:00:00Z")];
    let head = m.save("s", "the newest", &[]);
    for id in two {
        let moved = put(&m.conn, &m.install, id, m.core).unwrap();
        let (from, to) = ("personal".to_string(), "acme/backend".to_string());
        assert_eq!(
            moved,
            Moved {
                from,
                to,
                left: None,
                stands_again: vec![],
                asks_left: vec![],
            }
        );
    }
    let number = m.number(head);
    assert_eq!(place_of(&m, two[0]), (vec![], Some(number)));
    assert_eq!(place_of(&m, two[1]), (vec![two[0]], Some(number)));
    assert_eq!(m.heads("s"), [head].into());
    m.delete(head);
    assert_eq!(heads_by_number(&m, "s"), [two[1]]);
    assert_the_program_agrees(&m);
    assert_verifies(&m);
    let left = personal(m);
    assert_eq!(all_heads(&left), Heads::new());
    assert_verifies(&left);
}

#[test]
fn a_late_note_settles_no_open_subject() {
    let m = Machine::new("laptop", 1);
    let ben = Machine::new("desktop", 2);
    m.let_in(public(2), "ben", Role::Writer);
    ben.pull(&m);
    m.save("s", "hers", &[]);
    ben.save("s", "his", &[]);
    m.pull(&ben);
    let two = heads_by_number(&m, "s");
    let [newer, older] = two[..] else {
        panic!("{two:?}")
    };
    // It is newer than both, and names the older of them.
    let late = add(&m, "s", "2099-01-01T10:00:00Z", &[(older, "see")]);
    let sql = "INSERT INTO note_origin (note_id, core) VALUES (?1, ?2)";
    m.conn.execute(sql, [late, m.core]).unwrap();
    assert_eq!(heads_by_number(&m, "s"), [late, older]);
    m.sign(late);
    assert_eq!(heads_by_number(&m, "s"), [late, older]);
    assert_eq!(place_of(&m, late), (vec![newer], None));
    let (relation, by) = stated(&m, late, older);
    assert_eq!(relation, "see");
    assert_ne!(by, Some(m.entry(late)), "an entry of its own says it");
    assert_the_program_agrees(&m);
}

#[test]
fn a_note_waits_for_its_session_and_says_when_it_was_signed_late() {
    let m = Machine::new("laptop", 1);
    m.open();
    let waiting = m.save_unsigned("s", "just now", &[]);
    let known = m.save_unsigned("t", "with its session", &[]);
    let ago = |id: i64, seconds: u64| {
        let sql = "UPDATE insights SET created_at = ?2 WHERE id = ?1";
        let at = stamp::utc_iso_seconds_ago(seconds);
        m.conn.execute(sql, params![id, at]).unwrap();
    };
    let forget = "UPDATE note_origin SET session_id = NULL WHERE note_id = ?1";
    m.conn.execute(forget, [waiting]).unwrap();
    let enter = |scope| {
        let entered = enter(&m.conn, &m.install, scope, 10).unwrap();
        assert_eq!((entered.left, entered.why), (0, None));
        entered.signed
    };
    assert_eq!(enter(Scope::Held), 0);
    assert_eq!(enter(Scope::Ready(m.core)), 1);
    assert_eq!(words_of(&m, known).entered, None);
    ago(waiting, SESSION_WAIT.as_secs() + 1);
    assert_eq!(enter(Scope::Held), 1);
    // A clock that was a year ahead for a moment holds nothing up for a year.
    let ahead = m.save_unsigned("w", "saved under a wrong date", &[]);
    m.conn.execute(forget, [ahead]).unwrap();
    assert!(waits_for_a_session(&m.conn).unwrap());
    let at = stamp::iso_of_micros(stamp::now_micros() + 365 * 86_400_000_000);
    let sql = "UPDATE insights SET created_at = ?2 WHERE id = ?1";
    m.conn.execute(sql, params![ahead, at]).unwrap();
    assert!(!waits_for_a_session(&m.conn).unwrap());
    assert_eq!(enter(Scope::Held), 1);
    let words = words_of(&m, waiting);
    assert_eq!((words.entered, words.saved_at), (None, None));
    assert_eq!(words.chain, [link("agent", "codex")]);

    // The key was missing for most of an hour, or for longer.
    for (seconds, entered) in [(3_500, None), (3_700, Some(Late::Late))] {
        let id = m.save_unsigned("u", "a while ago", &[]);
        ago(id, seconds);
        assert_eq!(enter(Scope::Subject(m.core, Some("p"), "u")), 1);
        let words = words_of(&m, id);
        assert_eq!(words.entered, entered);
        let saved: String = m.one("SELECT created_at FROM insights WHERE id = ?1", id);
        let saved = stamp::parse_iso_micros(&saved).unwrap();
        let at = header_of(&m.conn, entry_number(&m, id)).unwrap().created_at;
        match entered {
            None => assert_eq!((at, words.saved_at), (saved, None)),
            Some(_) => {
                assert_eq!(words.saved_at, Some(saved));
                assert!(at > saved + 3_600_000_000);
            }
        }
    }
    assert_eq!(assert_verifies(&m).late, 1);
}

// --- Without a key, and where this ledger may not write

#[test]
fn a_ledger_that_can_sign_nothing_says_so_and_goes_on_later() {
    let mut m = released(RELEASED);
    m.install.given = None;
    let before = notes_but(&m, "0");
    let entered = enter(&m.conn, &m.install, Scope::All, 10).unwrap();
    assert_eq!((entered.signed, entered.left), (0, 0));
    let why = "this ledger is in the folder crag was started in, and no key is made there: \
               name a ledger with --db or CRAG_DB";
    assert_eq!(entered.why.as_deref(), Some(why));
    assert_eq!(core_id(&m.conn, 1).unwrap(), None);
    assert_eq!(notes_but(&m, "0"), before);
    let found = unsigned(&m.conn, &m.install, None).unwrap();
    assert_eq!((found.waiting, found.why.as_deref()), (25, Some(why)));
    // A note saved meanwhile keeps its place.
    let heads = heads_by_number(&m, "deploy.key");
    let id = m.save_unsigned("deploy.key", "the newest", &[]);
    m.install.given = Some(seed(1));
    assert_eq!(unsigned(&m.conn, &m.install, None).unwrap().why, None);
    assert_eq!(m.enter(), 26);
    assert_eq!(place_of(&m, id), (heads, None));
    assert_eq!(heads_by_number(&m, "deploy.key"), [id]);
}

/// A core this ledger was removed from keeps its notes, and holds up no other.
#[test]
fn a_core_that_is_closed_holds_up_no_other() {
    let ana = Machine::new("laptop", 1);
    let seat = ana.let_in(public(2), "ben", Role::Writer);
    let ben = Machine::new("desktop", 2);
    ben.pull(&ana);
    ben.save("s", "signed", &[]);
    let waits = ben.save_unsigned("s", "not signed yet", &[]);
    ana.pull(&ben);
    ana.remove(seat, None);
    ben.pull(&ana);
    let own = add(&ben, "mine", "2026-06-01T10:00:00Z", &[]);
    let entered = enter(&ben.conn, &ben.install, Scope::All, 1).unwrap();
    assert_eq!((entered.signed, entered.left), (1, 0));
    let why = entered.why.unwrap();
    assert!(why.contains("was removed from acme/backend"), "{why}");
    let core = crate::cores::of(&ben.conn, own).unwrap();
    assert_eq!(core.as_deref(), Some("personal"));
    // What it saved there can still go where it can write.
    let moved = put(&ben.conn, &ben.install, waits, 1).unwrap();
    assert_eq!((moved.from.as_str(), moved.left), ("acme/backend", None));
    let ben = personal(ben);
    assert_eq!(heads_by_number(&ben, "s"), [waits]);
    assert_verifies(&ben);
}

#[test]
fn a_note_over_more_than_a_header_holds_keeps_what_it_says() {
    let m = Machine::new("laptop", 1);
    let named: Vec<(Relation, Id)> = (0..260)
        .map(|i| (Relation::See, m.save(&format!("t{i}"), "a note", &[])))
        .collect();
    let id = m.number(m.save("s", "sees them all", &named));
    assert_eq!(words_of(&m, id).refs.len(), 255);
    let said = "SELECT COUNT(*) FROM note_refs WHERE note_id = ?1 AND entry IS NOT NULL";
    assert_eq!(m.one::<i64>(said, id), 260, "the others by relations");
    // Of as many heads, the ones with the highest places are linked to.
    for i in 0..260 {
        let id = m.save_unsigned("many", &format!("{i}"), &[]);
        let sql = "UPDATE note_origin SET held = '[]' WHERE note_id = ?1";
        m.conn.execute(sql, [id]).unwrap();
        m.sign(id);
    }
    let all = heads_by_number(&m, "many");
    assert_eq!(all.len(), 260);
    let last = m.save("many", "over what it can", &[named[0]]);
    let mut left = all[254..].to_vec();
    left.insert(0, m.number(last));
    assert_eq!(heads_by_number(&m, "many"), left);
    assert_verifies(&m);
}

// --- Relations

#[test]
fn a_relation_is_an_entry_once_both_notes_have_one() {
    use Relation::{BuildsOn, See, Supersedes};
    let mut m = Machine::new("laptop", 1);
    let [a, b] = ["a", "b"].map(|subject| m.number(m.save(subject, "a note", &[])));
    let c = m.save_unsigned("c", "not signed", &[]);
    let say = |m: &Machine, id: i64, relation: Relation, to: i64| {
        let refs = [Ref { relation, id: to }];
        declare(&m.conn, &m.install, id, &refs)
    };
    let live = |m: &Machine, id: i64| view::is_live(&m.conn, id).unwrap();
    assert!(say(&m, a, See, a).is_err());
    say(&m, a, See, b).unwrap();
    let (said, first) = stated(&m, a, b);
    assert_eq!(said, "see");
    // The same again needs no entry, and another one links to the one before.
    let entries = m.entries().len();
    say(&m, a, See, b).unwrap();
    assert_eq!(m.entries().len(), entries);
    say(&m, a, Supersedes, b).unwrap();
    assert!(!live(&m, b));
    let (_, second) = stated(&m, a, b);
    let parents = find(&m, second.unwrap()).header[148..].to_vec();
    assert_eq!(parents[64..], first.unwrap().0);

    // With a note that is not signed it is kept until it is.
    say(&m, c, Supersedes, a).unwrap();
    say(&m, a, BuildsOn, c).unwrap();
    assert!(!live(&m, a));
    say(&m, c, See, a).unwrap();
    assert!(live(&m, a), "it does not replace it any more");
    assert_eq!(stated(&m, c, a), ("see".into(), None));
    m.sign(c);
    assert_eq!(stated(&m, c, a), ("see".into(), Some(m.entry(c))));
    let (said, by) = stated(&m, a, c);
    assert_eq!(said, "builds on");
    assert!(by.is_some());

    // Without a key a new one is kept until there is one, and what an entry
    // says already cannot be corrected.
    let given = m.install.given.take();
    say(&m, b, See, c).unwrap();
    assert_eq!(stated(&m, b, c), ("see".into(), None));
    let why = say(&m, a, See, b).unwrap_err().to_string();
    assert!(why.contains("CRAG_WRITER_KEY"), "{why}");
    assert_eq!(stated(&m, a, b), ("supersedes".into(), second));
    m.install.given = given;
    assert_eq!(m.enter(), 0);
    assert!(stated(&m, b, c).1.is_some());
    assert_the_program_agrees(&m);
}

#[test]
fn a_headline_and_a_subject_are_set_only_before_a_note_is_signed() {
    let m = Machine::new("laptop", 1);
    let old = m.save("s", "the old value", &[]);
    let (old, other) = (m.number(old), m.number(m.save("t", "another", &[])));
    let id = m.save_unsigned("s", "the new value", &[]);
    let over_it = m.save_unsigned("s", "the newest value", &[]);
    label(&m.conn, id, Some("a headline"), None).unwrap();
    label(&m.conn, id, None, Some("s")).unwrap();
    assert_eq!(heads_by_number(&m, "s"), [over_it]);
    // It leaves its place, and gets the one it would have if it was saved now.
    label(&m.conn, id, None, Some("t")).unwrap();
    assert_eq!(heads_by_number(&m, "s"), [over_it]);
    assert_eq!(heads_by_number(&m, "t"), [id]);
    m.enter();
    assert_eq!(place_of(&m, over_it), (vec![old], None));
    assert_eq!(place_of(&m, id), (vec![other], None));
    assert_eq!(words_of(&m, id).headline.as_deref(), Some("a headline"));

    let before = notes_but(&m, "0");
    let why = format!(
        "#{id} is signed and never edited: save a new note with \
         refs [{{\"note\": {id}, \"rel\": \"replaces\"}}]"
    );
    for (headline, subject) in [(Some("x"), None), (None, Some("u")), (None, None)] {
        let refused = label(&m.conn, id, headline, subject).unwrap_err();
        assert_eq!(refused.to_string(), why);
    }
    assert!(label(&m.conn, 99, Some("x"), None).is_err());
    assert_eq!(notes_but(&m, "0"), before);
}

// --- Deleting

/// A note that replaced others says what they said. Of one whose words are gone
/// there is nothing to say, and what that one said of others went with them.
#[test]
fn a_replaced_note_without_words_is_not_quoted() {
    use Relation::{See, Supersedes};
    let m = Machine::new("laptop", 1);
    let first = m.save("s", "the first value", &[]);
    let gone = m.save("s", "a password", &[(Supersedes, first)]);
    let other = m.save("t", "something else", &[]);
    let id = m.save("s", "the new value", &[(Supersedes, gone), (See, other)]);
    let quoted = |limit: usize| -> Vec<(i64, String)> {
        let earlier = crate::later::earlier(&m.conn, m.number(id), limit, 200, None).unwrap();
        earlier.into_iter().map(|e| (e.id, e.story)).collect()
    };
    let says = |id: Id, story: &str| (m.number(id), story.to_string());
    let [gone_says, other_says] = [says(gone, "a password"), says(other, "something else")];
    assert_eq!(quoted(2), [gone_says, other_says.clone()]);
    m.delete(gone);
    // It does not take the place of one that has something to say.
    for limit in [1, 5] {
        assert_eq!(quoted(limit), std::slice::from_ref(&other_says));
    }
}

/// Nothing can be added to a note once it is signed. So whoever signs first, a
/// command or a save over an old note, waits until the transcripts were asked for
/// the sessions of old notes.
#[test]
fn nothing_is_signed_before_old_notes_have_their_sessions() {
    let conn = Connection::open_in_memory().unwrap();
    schema::before_the_record(&conn);
    conn.execute_batch(
        "INSERT INTO insights (id, project, type, content, status, created_at, origin, subject)
         VALUES (1, 'p', 'decision', 'an old note', 'active', '2026-06-01T10:00:00Z', 'ledger', 's')",
    )
    .unwrap();
    schema::ensure(&conn).unwrap();
    let m = personal(Machine::over(conn, install("laptop", Some(seed(1)), None)));
    let new = NewNote {
        session: Some("s2"),
        ..note_on("s", "saved over it")
    };
    let saved = save(&m.conn, &m.install, &new).unwrap();
    assert_eq!(saved.unsigned, None, "it only waits");
    for scope in [Scope::All, Scope::Core(1), Scope::Ready(1), Scope::Note(1)] {
        let entered = super::enter(&m.conn, &m.install, scope, 100).unwrap();
        assert_eq!((entered.signed, entered.why), (0, None), "{scope:?}");
        assert!(entered.left > 0, "{scope:?}");
    }
    assert_eq!(heads_by_number(&m, "s"), [saved.id]);

    let found = [crate::origin::SavedIn {
        note: 1,
        session: "s1".into(),
        harness: "codex",
        at: "2026-06-01T10:00:01Z".into(),
    }];
    let filled = crate::origin::settle_sessions(&m.conn, &found).unwrap();
    assert_eq!((filled, m.enter()), (1, 2));
    let chain = |id| words_of(&m, id).chain;
    assert_eq!(chain(1), [link("agent", "codex"), link("session", "s1")]);
    assert_eq!(chain(saved.id), [link("session", "s2")]);
    assert_eq!(place_of(&m, saved.id), (vec![1], None));

    // A ledger without old notes waits for nothing, also when an older crag adds
    // one later.
    assert!(!crate::origin::awaits_sessions(&ledger()).unwrap());
    assert!(!crate::origin::awaits_sessions(&m.conn).unwrap());
}

#[test]
fn deleting_a_note_that_is_not_signed_leaves_nothing_of_it() {
    use Relation::Supersedes;
    let m = Machine::new("laptop", 1);
    let old = m.save("s", "the old value", &[]);
    let id = m.save_unsigned("s", "a password", &[(Supersedes, old)]);
    let over_it = m.save_unsigned("s", "the new value", &[]);
    let entries = m.export();
    let old = m.number(old);
    let deleted = delete(&m.conn, &m.install, id).unwrap();
    let expected = Deleted {
        core: "acme/backend".into(),
        signed: false,
        stands_again: vec![old],
        owed: None,
        left: vec![],
    };
    assert_eq!(deleted, expected);
    assert_eq!(m.export(), entries, "nothing is signed for it");
    // What it led down to is still under the one saved over it.
    assert_eq!(heads_by_number(&m, "s"), [over_it]);
    m.enter();
    assert_eq!(place_of(&m, over_it), (vec![old], None));
    assert!(!m.export().contains("a password"));
    let words = "SELECT content || COALESCE(subject, '') FROM insights WHERE id = ?1";
    assert_eq!(m.one::<String>(words, id), "");
    let origin = "SELECT COUNT(*) FROM note_origin WHERE note_id = ?1";
    assert_eq!(m.one::<i64>(origin, id), 0);

    let why = delete(&m.conn, &m.install, id).unwrap_err().to_string();
    assert_eq!(why, format!("#{id} has no words here any more"));
    let why = delete(&m.conn, &m.install, 99).unwrap_err().to_string();
    assert_eq!(why, "there is no note #99");
}

/// A released crag could write a replacement without a relation.
#[test]
fn what_a_deleted_note_replaced_stands_again_whoever_wrote_that() {
    for signed in [false, true] {
        let m = released(RELEASED);
        if signed {
            m.enter();
        }
        for (id, again) in [(13, vec![12]), (11, vec![10]), (26, vec![25]), (27, vec![])] {
            let deleted = delete(&m.conn, &m.install, id).unwrap();
            assert_eq!(deleted.stands_again, again, "#{id}, {signed}");
            assert_eq!((deleted.signed, deleted.owed), (signed, None));
        }
        assert_eq!(heads_by_number(&m, "chain"), [25]);
        assert_verifies(&m);
    }
}

#[test]
fn a_deletion_that_is_owed_is_signed_when_it_is_asked_for_again() {
    let mut m = Machine::new("laptop", 1);
    let id = m.number(m.save("s", "a password", &[]));
    let given = m.install.given.take();
    let owed = delete(&m.conn, &m.install, id).unwrap().owed.unwrap();
    assert!(owed.contains("CRAG_WRITER_KEY"), "{owed}");
    assert_eq!(assert_verifies(&m).wordless, 0, "it is known why");
    let again = delete(&m.conn, &m.install, id).unwrap();
    assert_eq!(again.owed, Some(owed));
    m.install.given = given;
    assert_eq!(delete(&m.conn, &m.install, id).unwrap().owed, None);
    assert!(delete(&m.conn, &m.install, id).is_err());
    let kinds = "SELECT COUNT(*) FROM record_entries WHERE kind = ?1";
    assert_eq!(m.one::<i64>(kinds, Kind::Deletion as u8), 1);
}

// --- Another core

#[test]
fn a_note_put_in_another_core_keeps_its_number_and_says_nothing_of_the_first() {
    use Relation::{BuildsOn, See, Supersedes};
    let m = Machine::new("laptop", 1);
    let own = personal(Machine {
        conn: Connection::open_in_memory().unwrap(),
        install: install("laptop", Some(seed(1)), None),
        core: 1,
    });
    drop(own);
    // In the first core: one it replaced, one that names it, one saved over it.
    let here = |subject: &str, refs: &[(i64, &str)]| {
        let id = add(&m, subject, &stamp::utcnow_iso(), refs);
        assert_eq!(m.enter(), 1);
        id
    };
    let old = here("s", &[]);
    let id = here("s", &[(old, "supersedes")]);
    let sql = "UPDATE insights SET status = 'superseded', superseded_by = ?1 WHERE id = ?2";
    m.conn.execute(sql, [id, old]).unwrap();
    let names_it = here("t", &[(id, "builds on")]);
    let there = m.save("u", "in the other core", &[]);
    let there = m.number(there);
    declare(
        &m.conn,
        &m.install,
        id,
        &[Ref {
            relation: See,
            id: there,
        }],
    )
    .unwrap();
    assert_eq!(stated(&m, id, there), ("see".into(), None), "two cores");
    let first = m.entry(id);
    let before = notes_but(&m, "0");

    let moved = put(&m.conn, &m.install, id, m.core).unwrap();
    assert_eq!(moved.left, None);
    assert_eq!(notes_but(&m, "0"), before);
    let words = words_of(&m, id);
    assert_eq!(words.entered, Some(Late::Moved));
    let saved: String = m.one("SELECT created_at FROM insights WHERE id = ?1", id);
    assert_eq!(words.saved_at, stamp::parse_iso_micros(&saved));
    assert_eq!(words.written_by, []);
    assert_eq!(stated(&m, id, there), ("see".into(), Some(m.entry(id))));
    // What it says about notes it left behind is this machine's alone.
    for (id, to, relation) in [(id, old, Supersedes), (names_it, id, BuildsOn)] {
        assert_eq!(stated(&m, id, to), (relation.as_str().into(), None));
    }
    let export = m.export();
    for secret in [first, core_id(&m.conn, 1).unwrap().unwrap()] {
        assert!(!export.contains(&secret.to_string()));
        let in_base64 = crag_crypto::encoding::base64url(&secret.0);
        assert!(!export.contains(&in_base64[..40]));
    }
    // The old entry stays as a header without words, and verifies.
    let own = Machine { core: 1, ..m };
    let gone = "SELECT payload IS NULL AND blinder IS NULL FROM record_entries WHERE id = ?1";
    assert!(own.one::<bool>(gone, first.0));
    assert_eq!(assert_verifies(&own).wordless, 0);
    assert_eq!(assert_verifies(&Machine { core: 2, ..own }).moved, 1);
}

#[test]
fn a_note_goes_back_and_says_again_what_it_said() {
    let m = Machine::new("laptop", 1);
    let old = m.number(m.save("s", "the old value", &[]));
    let id = m.save(
        "s",
        "the new value",
        &[(Relation::Supersedes, m.entry(old))],
    );
    let id = m.number(id);
    let why = put(&m.conn, &m.install, id, m.core)
        .unwrap_err()
        .to_string();
    assert_eq!(why, format!("#{id} is in acme/backend already"));
    let moved = put(&m.conn, &m.install, id, 1).unwrap();
    assert_eq!(moved.stands_again, [old], "for everybody else");
    assert_eq!(stated(&m, id, old), ("supersedes".into(), None));
    assert_eq!(
        heads_by_number(&m, "s"),
        [] as [i64; 0],
        "still replaced here"
    );
    let back = put(&m.conn, &m.install, id, m.core).unwrap();
    assert_eq!(back.stands_again, [] as [i64; 0]);
    assert_eq!(stated(&m, id, old).1, Some(m.entry(id)));
    assert_eq!(heads_by_number(&m, "s"), [id]);
    assert_verifies(&m);
    m.delete(m.entry(id));
    let why = put(&m.conn, &m.install, id, 1).unwrap_err().to_string();
    assert!(why.contains("its words are gone"), "{why}");
}

/// The mover signs that it put the note there, and names who wrote it.
#[test]
fn a_moved_note_of_somebody_else_says_who_wrote_it() {
    let ana = Machine::new("laptop", 1);
    let seat = ana.let_in(public(2), "ben", Role::Writer);
    let mut ben = Machine::new("desktop", 2);
    ben.install.person = Some("ben".into());
    ben.pull(&ana);
    let his = ben.save("s", "by ben", &[]);
    ana.pull(&ben);
    let id = ana.number(his);
    let after = ana.save_unsigned("s", "saved over it", &[]);
    let moved = put(&ana.conn, &ana.install, id, 1).unwrap();
    assert_eq!(moved.left, None);
    let words = words_of(&ana, id);
    let by = |kind: &str, name: &str| (kind.to_string(), name.to_string());
    let who = [
        by("writer", "ben"),
        by("person", "ben"),
        by("machine", "desktop"),
        by("agent", "codex"),
        by("session", "s1"),
    ];
    assert_eq!(words.written_by, who);
    assert_eq!(words.chain, []);
    // It is gone for ben too, once he hears of it.
    ben.pull(&ana);
    assert_eq!(ben.status(his), "deleted");
    // Moved again, it still says who wrote it.
    let third = crate::cores::add(&ana.conn, "acme/third").unwrap();
    put(&ana.conn, &ana.install, id, third).unwrap();
    assert_eq!(words_of(&ana, id).written_by, who);
    // What was saved over it is over nothing, since it was over nothing.
    ana.enter();
    assert_eq!(place_of(&ana, after), (vec![], None));

    // From a core this ledger may not write to it is taken along, and stays.
    let hers = ana.save("t", "by ana", &[]);
    ben.pull(&ana);
    ana.remove(seat, None);
    ben.pull(&ana);
    let id = ben.number(hers);
    let left = put(&ben.conn, &ben.install, id, 1).unwrap().left.unwrap();
    assert!(left.contains("was removed from acme/backend"), "{left}");
    assert_eq!(ben.export(), ana.export(), "the others keep it");
    assert_verifies(&ben);
    assert_eq!(heads_by_number(&personal(ben), "t"), [id]);
}

/// The words of a note that was moved out of a core this ledger was removed from
/// are in the ledger twice. Deleting it erases both.
#[test]
fn deleting_a_moved_note_erases_what_it_left_behind() {
    let ana = Machine::new("laptop", 1);
    let seat = ana.let_in(public(2), "ben", Role::Writer);
    let hers = ana.save("t", "the password is Xylophon", &[]);
    let mut ben = Machine::new("desktop", 2);
    ben.pull(&ana);
    ana.remove(seat, None);
    ben.pull(&ana);
    let id = ben.number(hers);
    assert!(put(&ben.conn, &ben.install, id, 1).unwrap().left.is_some());
    assert_eq!(ben.export().matches("Xylophon").count(), 1);

    let removed = "acme/backend";
    let deleted = delete(&ben.conn, &ben.install, id).unwrap();
    assert_eq!((&deleted.core[..], &deleted.owed), ("personal", &None));
    assert_eq!(deleted.left, [removed]);
    assert!(!ben.export().contains("Xylophon"));
    let kept = "SELECT COUNT(*) FROM record_entries WHERE instr(payload, ?1) > 0";
    assert_eq!(ben.one::<i64>(kept, "Xylophon"), 0);
    let shown = "SELECT COUNT(*) FROM insights WHERE instr(content, ?1) > 0";
    assert_eq!(ben.one::<i64>(shown, "Xylophon"), 0);
    let found = assert_verifies(&ben);
    assert_eq!(found.wordless, 0, "a deletion is owed");
    // They do not come back with the next copy that has them.
    ben.pull(&ana);
    assert!(!ben.export().contains("Xylophon"));
    assert!(ana.export().contains("Xylophon"));
    // Asked again it says the same, and nothing is signed while nothing can be.
    let again = delete(&ben.conn, &ben.install, id).unwrap();
    assert_eq!(again.left, [removed]);

    // Let in again, this ledger signs the deletion before anything else, and
    // then the words go everywhere.
    ana.let_in(public(3), "ben", Role::Writer);
    ben.install.given = Some(format!("{} {}", seed(3), seed(2)));
    ben.pull(&ana);
    assert_eq!(ben.enter(), 0);
    ana.pull(&ben);
    assert_eq!(ana.status(hers), "deleted");
    assert_eq!(ana.export(), ben.export());
    let left = "SELECT COUNT(*) FROM note_left WHERE note_id = ?1";
    assert_eq!(ben.one::<i64>(left, id), 0);
    let done = delete(&ben.conn, &ben.install, id).unwrap_err().to_string();
    assert!(done.contains("has no words here any more"), "{done}");
    assert_verifies(&ben);
    assert_the_program_agrees(&ana);
}

/// Somebody else deletes the note in the core it is in now, and knows nothing of
/// the one it was moved out of.
#[test]
fn a_deletion_that_arrives_erases_what_a_moved_note_left_behind() {
    let ana = Machine::new("laptop", 1);
    let seat = ana.let_in(public(2), "ben", Role::Writer);
    let hers = ana.save("t", "the password is Xylophon", &[]);
    let ben = Machine::new("desktop", 2);
    ben.pull(&ana);
    ana.remove(seat, None);
    ben.pull(&ana);
    // Ben takes it along to a core he shares with Cleo.
    let theirs = crate::cores::add(&ben.conn, "acme/theirs").unwrap();
    let first = ben.core;
    let ben = Machine {
        core: theirs,
        ..ben
    };
    let id = ben.number(hers);
    assert!(put(&ben.conn, &ben.install, id, theirs)
        .unwrap()
        .left
        .is_some());
    ben.let_in(public(3), "cleo", Role::Writer);
    let cleo = Machine::new("tower", 3);
    cleo.pull(&ben);
    let kept = "SELECT COUNT(*) FROM record_entries WHERE instr(payload, ?1) > 0";
    assert_eq!(ben.one::<i64>(kept, "Xylophon"), 1);
    cleo.delete(ben.entry(id));
    ben.pull(&cleo);
    assert_eq!(ben.status(ben.entry(id)), "deleted");
    assert_eq!(ben.one::<i64>(kept, "Xylophon"), 0);
    let mut out = Vec::new();
    export(&ben.conn, first, &mut out).unwrap();
    assert!(!String::from_utf8(out).unwrap().contains("Xylophon"));
    let ben = Machine { core: first, ..ben };
    assert_eq!(assert_verifies(&ben).wordless, 0, "a deletion is owed");
    // Nor do they come back with the next copy that has them.
    ben.pull(&ana);
    assert_eq!(ben.one::<i64>(kept, "Xylophon"), 0);

    // A ledger that took the deletion in and kept the words can still be told to
    // erase them.
    let entry = find(&ana, hers);
    let whole = entry.body.unwrap();
    let sql = "UPDATE record_entries SET payload = ?2, blinder = ?3 WHERE id = ?1";
    ben.conn
        .execute(sql, params![hers.0, whole.payload, whole.blinder])
        .unwrap();
    ben.conn
        .execute("UPDATE note_left SET deletion_owed = NULL", [])
        .unwrap();
    assert_eq!(ben.one::<i64>(kept, "Xylophon"), 1);
    let deletions = "SELECT COUNT(*) FROM record_entries WHERE kind = ?1";
    let signed: i64 = ben.one(deletions, Kind::Deletion as u8);
    let deleted = delete(&ben.conn, &ben.install, id).unwrap();
    assert_eq!(
        (deleted.left, deleted.owed),
        (vec!["acme/backend".into()], None)
    );
    assert_eq!(ben.one::<i64>(kept, "Xylophon"), 0);
    assert_eq!(ben.one::<i64>(deletions, Kind::Deletion as u8), signed);
}

/// The first core starts again while a note is on its way out of it.
#[test]
fn a_note_leaves_a_core_whose_key_is_lost() {
    let folder = Folder::new();
    let ledger = folder.0.join("a.db");
    let m = Machine::on_disk("laptop", &ledger);
    let id = add(&m, "s", "2026-06-01T10:00:00Z", &[]);
    m.enter();
    std::fs::remove_file(file_of(&ledger)).unwrap();
    let moved = put(&m.conn, &m.install, id, m.core).unwrap();
    assert_eq!(moved.left, None);
    assert_eq!(started_again(&m.conn).unwrap(), ["personal"]);
    assert_eq!(m.heads("s"), [m.entry(id)].into());
    assert_verifies(&m);
    let old = "SELECT COUNT(*) FROM record_entries WHERE core = 1 AND kind = ?1";
    assert_eq!(m.one::<i64>(old, Kind::Note as u8), 0);
}

// --- Anything at all

/// Whatever is in a ledger, signing it changes no answer: not at the first note,
/// not half way, and not at the end. The dice save notes as this crag does and
/// as an older one does, and relate, label, delete and sign some of them.
fn signing_changes_no_answer(seed: u64) {
    let mut dice = Dice(seed);
    let m = personal(Machine::new("laptop", 1));
    for step in 0..40 {
        let any = "SELECT id FROM insights WHERE status IS NOT 'deleted' ORDER BY id";
        let any = numbers(&m, any);
        let pick = |dice: &mut Dice| (!any.is_empty()).then(|| any[dice.roll(any.len())]);
        let subject = ["a", "b", "c"][dice.roll(3)];
        let relation = Relation::ALL[dice.roll(4)];
        match (dice.roll(12), pick(&mut dice)) {
            (0..=2, _) | (_, None) => {
                m.save_unsigned(subject, &format!("step {step}"), &[]);
            }
            (3..=5, Some(to)) => {
                // Some with a date before notes that are there.
                let date = match dice.roll(3) {
                    0 => format!("2026-06-{:02}", 1 + dice.roll(28)),
                    _ => stamp::utcnow_iso(),
                };
                let refs = [(to, "builds on")];
                add(&m, subject, &date, &refs[..dice.roll(2)]);
            }
            (6 | 7, Some(id)) => {
                let to = pick(&mut dice).unwrap();
                let refs = [Ref { relation, id: to }];
                let declared = declare(&m.conn, &m.install, id, &refs);
                assert_eq!(declared.is_ok(), id != to);
            }
            (8, Some(id)) => {
                delete(&m.conn, &m.install, id).unwrap();
            }
            (9, Some(id)) => {
                let _ = label(&m.conn, id, Some("a headline"), Some(subject));
            }
            (_, Some(id)) => {
                let before = all_heads(&m);
                enter(&m.conn, &m.install, Scope::Note(id), 1).unwrap();
                assert_eq!(all_heads(&m), before, "seed {seed}, step {step}: #{id}");
            }
        }
    }
    let live = "SELECT id FROM insights WHERE status = 'active' AND superseded_by IS NULL";
    let (heads, notes) = (all_heads(&m), numbers(&m, live));
    let slots = all_slots(&m);
    loop {
        let limit = 1 + dice.roll(3);
        let entered = enter(&m.conn, &m.install, Scope::All, limit).unwrap();
        assert_eq!(all_heads(&m), heads, "seed {seed}");
        assert_eq!(numbers(&m, live), notes, "seed {seed}");
        assert_eq!(all_slots(&m), slots, "seed {seed}");
        if entered.left == 0 {
            break;
        }
    }
    let found = unsigned(&m.conn, &m.install, None).unwrap();
    assert_eq!((found.waiting, found.cannot), (0, vec![]), "seed {seed}");
    let unstated = "SELECT r.note_id FROM note_refs r JOIN note_origin a ON a.note_id = r.note_id
                      JOIN note_origin b ON b.note_id = r.ref_id WHERE r.entry IS NULL";
    assert_eq!(numbers(&m, unstated), [] as [i64; 0], "seed {seed}");
    let Some(id) = core_id(&m.conn, 1).unwrap() else {
        return;
    };
    assert_verifies(&m);
    assert_the_program_agrees_in(&m, "p");
    // Whoever is handed the core says the same of it.
    let other = Machine::new("other", 9);
    let export = m.export();
    let meant = Meant {
        id: Some(id),
        named: None,
    };
    let core = import(&other.conn, std::io::Cursor::new(&export), meant)
        .unwrap()
        .n;
    let other = Machine { core, ..other };
    let said = || format!("seed {seed}");
    other.snapshot().assert_is(&m.snapshot(), said);
    assert_eq!(other.export(), export);
}

#[test]
fn signing_what_is_there_changes_no_answer() {
    for seed in 0..40 {
        signing_changes_no_answer(seed);
    }
}

/// More of the same: `CRAG_RECORD_SEEDS=1000,500`.
#[test]
#[ignore = "a long run, by hand"]
fn signing_what_is_there_changes_no_answer_for_long() {
    let seeds = std::env::var("CRAG_RECORD_SEEDS").unwrap_or_else(|_| "1000,500".into());
    let (first, count) = seeds.split_once(',').unwrap();
    let first: u64 = first.parse().unwrap();
    for seed in first..first + count.parse::<u64>().unwrap() {
        signing_changes_no_answer(seed);
    }
}

// --- How long it takes

/// A ledger from before the record that has this many notes, on 900 subjects.
/// Every fifth of the later ones builds on an earlier one.
pub(super) fn released_with(notes: usize) -> Machine {
    released(&format!(
        "WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {notes})
         INSERT INTO insights (project, type, content, created_at, status, subject)
         SELECT 'p', 'decision', 'note number ' || i || ' ' || hex(randomblob(400)),
                strftime('%Y-%m-%dT%H:%M:%SZ', 1700000000 + i * 60, 'unixepoch'),
                'active', 'subject.' || (i % 900) FROM n;
         INSERT INTO note_refs (note_id, ref_id, relation)
         SELECT id, id - 700, 'builds on' FROM insights WHERE id > 700 AND id % 5 = 0;"
    ))
}

#[test]
fn five_thousand_notes_are_signed_in_seconds() {
    let m = released_with(5000);
    let current = current(&m);
    let start = std::time::Instant::now();
    assert_eq!(m.enter(), 5000);
    let took = start.elapsed();
    // It took 20 on four cores that ran the other tests beside it, unoptimised, and one that
    // grows with the square of the notes would take minutes.
    assert!(took.as_secs() < 60, "{took:?}");
    assert_eq!(all_heads(&m), current);
}

/// On a COPY of a real ledger, named by `CRAG_MIGRATE_COPY` and never the live
/// one: signs every note in it and prints how long that took and what it costs.
#[test]
#[ignore = "needs a copy of a real ledger"]
fn a_copy_of_a_real_ledger_is_signed_in_seconds() {
    let Ok(path) = std::env::var("CRAG_MIGRATE_COPY") else {
        panic!("CRAG_MIGRATE_COPY names no copy");
    };
    let path = PathBuf::from(path);
    let conn = Connection::open(&path).unwrap();
    let start = std::time::Instant::now();
    schema::ensure(&conn).unwrap();
    println!("migrated in {:?}", start.elapsed());
    let m = personal(Machine::over(conn, install("laptop", Some(seed(1)), None)));
    let circle = "SELECT a.id FROM insights a JOIN insights b ON b.id = a.superseded_by
                   WHERE b.superseded_by = a.id";
    let circle: Vec<String> = numbers(&m, circle).iter().map(i64::to_string).collect();
    let circle = format!(
        "0{}",
        circle
            .iter()
            .map(|id| format!(", {id}"))
            .collect::<String>()
    );
    let (before, current) = (notes_but(&m, &circle), current(&m));
    let recalled = || -> Vec<Vec<i64>> {
        let ask = |words: &&str| {
            let ask = crate::Ask {
                prompt: words,
                ..Default::default()
            };
            let hits = crate::recall::recall(&m.conn, &ask, 20).unwrap();
            hits.iter().map(|hit| hit.id).collect()
        };
        let questions = ["deploy server port", "which model", "release notes", "test"];
        questions.iter().map(ask).collect()
    };
    let found = recalled();
    // What this machine's transcripts say is asked in `crag`. Here nothing is.
    crate::origin::settle_sessions(&m.conn, &[]).unwrap();
    let size = "SELECT SUM(pgsize) FROM dbstat WHERE name LIKE 'record_%'
                   OR name LIKE 'sqlite_autoindex_record_%'";
    let size = || m.conn.query_row(size, [], |r| r.get::<_, Option<i64>>(0));

    let start = std::time::Instant::now();
    let mut signed = 0;
    loop {
        let entered = enter(&m.conn, &m.install, Scope::All, 500).unwrap();
        assert_eq!(entered.why, None);
        signed += entered.signed;
        if entered.left == 0 {
            break;
        }
    }
    let took = start.elapsed();
    println!("{signed} notes signed in {took:?}");
    if let Ok(Some(bytes)) = size() {
        println!("{} bytes a note", bytes / signed as i64);
    }
    let left = unsigned(&m.conn, &m.install, None).unwrap();
    println!("cannot be signed: {:?}", left.cannot);
    assert_eq!(left.waiting, 0);
    assert_eq!(notes_but(&m, &circle), before);
    let mut heads = all_heads(&m);
    println!("{} subjects, {} replace each other", heads.len(), circle);
    let open = heads.values().filter(|heads| heads.len() > 1).count();
    println!("{open} subjects are open");
    heads.retain(|subject, _| current.contains_key(subject));
    assert_eq!(heads, current);

    // Each note that has its words has one entry, which says when it was saved.
    let notes = "SELECT id FROM insights WHERE origin = 'ledger' AND status IS NOT 'deleted'";
    let notes = numbers(&m, notes);
    assert_eq!(notes.len(), signed + left.cannot.len());
    let entries = "SELECT COUNT(*) FROM record_entries WHERE kind = ?1";
    assert_eq!(m.one::<i64>(entries, Kind::Note as u8), signed as i64);
    let mut undated = 0;
    for id in notes {
        let entry = "SELECT entry FROM note_origin WHERE note_id = ?1";
        if m.one::<Option<i64>>(entry, id).is_none() {
            continue;
        }
        let saved = "SELECT created_at FROM insights WHERE id = ?1";
        let saved: Option<String> = m.one(saved, id);
        let words = words_of(&m, id);
        assert_eq!(words.entered, Some(Late::Migration), "#{id}");
        let expected = saved.as_deref().and_then(stamp::parse_iso_micros);
        assert_eq!(words.saved_at, expected, "#{id} saved {saved:?}");
        undated += usize::from(expected.is_none());
    }
    println!("{undated} notes have no date that can be read");
    // It is done: another call writes nothing.
    let rows = m.conn.total_changes();
    let again = enter(&m.conn, &m.install, Scope::All, 500).unwrap();
    assert_eq!((again.signed, again.left), (0, 0));
    assert_eq!(m.conn.total_changes(), rows);
    assert_eq!(recalled(), found, "a recall finds what it found");

    let start = std::time::Instant::now();
    let verified = assert_verifies(&m);
    println!(
        "{} entries verified in {:?}",
        verified.entries,
        start.elapsed()
    );
    if !cfg!(debug_assertions) {
        assert!(took.as_secs() < 5, "{took:?}");
    }
}
