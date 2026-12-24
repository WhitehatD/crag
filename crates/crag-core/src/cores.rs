//! Memory cores: which named memory each note belongs to.
//!
//! A core is a named set of notes: `personal` (everything by default, what a
//! ledger held before cores), or a shared one such as `acme/backend`. Every
//! core a machine has lives in the machine's one ledger, so recall ranks all
//! of them with one index and keeps using the session records that never
//! leave the machine. What makes a core a unit is that each note belongs to
//! exactly one, and that a core is what is exported, imported and synced.
//!
//! A repository chooses its core with a committed file, `.crag/core`:
//!
//! ```text
//! acme/backend
//! id 7040a48beeffe7e0cf38118b6871c5c364d77888bb14e4e8c975da882797cbc3
//! project backend
//! ```
//!
//! The first line is the core's name. The second is its id, which says which
//! core of that name is meant: anyone can make one with any name. The third is
//! what everybody calls this repository in that core, whatever folder each of
//! them has it in. Every agent working in that repository, on any machine and
//! for any teammate, saves to that core. Without the file a note goes to
//! `personal`. So does a note whose core it cannot be put in ([`open_to`]), and
//! the ledger keeps the name of the core it is wanted in ([`want`]).

use crate::record::{self, Install};
use anyhow::{bail, Context, Result};
use crag_record::Id;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};

/// The core a note goes to when nothing names another.
pub const PERSONAL: &str = "personal";

/// Where a repository names its core, relative to the repository's top.
pub const CORE_FILE: &str = ".crag/core";

/// A core name as crag stores it: `name` or `owner/name`, each part 1 to 64
/// of `a-z 0-9 - _ .`, starting with a letter or digit. Upper case is folded.
pub fn normalise(raw: &str) -> Result<String> {
    let name = raw.trim().to_ascii_lowercase();
    let parts: Vec<&str> = name.split('/').collect();
    if name.is_empty() || parts.len() > 2 {
        bail!("a core is named `name` or `owner/name`, not {raw:?}");
    }
    for p in &parts {
        let ok = (1..=64).contains(&p.len())
            && p.starts_with(|c: char| c.is_ascii_alphanumeric())
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !ok {
            bail!(
                "{raw:?} is not a core name: each part is 1 to 64 of a-z 0-9 - _ ., \
                 starting with a letter or digit"
            );
        }
    }
    Ok(name)
}

/// What a member of a core is called: 1 to 64 characters on one line. It stays in
/// the record for good.
pub fn label(raw: &str) -> Result<String> {
    let label = raw.trim();
    let count = label.chars().count();
    if !(1..=64).contains(&count) || label.chars().any(char::is_control) {
        bail!("a member is called by 1 to 64 characters on one line, not {raw:?}");
    }
    Ok(label.into())
}

/// The core a repository names, as its `.crag/core` says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub name: String,
    /// Which core of that name.
    pub id: Option<Id>,
    /// What this repository is called in it.
    pub project: Option<String>,
    /// The file that says so.
    pub file: PathBuf,
}

impl Named {
    /// Reads the text of `file`. `None` when it names no valid core. A line that
    /// starts with another word is one of a later version, and left out.
    fn read(text: &str, file: PathBuf) -> Option<Named> {
        let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
        let name = normalise(lines.next()?).ok()?;
        let mut named = Named {
            name,
            id: None,
            project: None,
            file,
        };
        for line in lines {
            match line.split_once(char::is_whitespace) {
                // One nobody can read is no core's. Its name alone must not
                // stand in for it.
                Some(("id", id)) => named.id = Some(id.trim().parse().unwrap_or(Id::NONE)),
                Some(("project", project)) => named.project = Some(project.trim().into()),
                _ => {}
            }
        }
        Some(named)
    }
}

/// What the text of a `.crag/core` says that is in no folder here: one out of a
/// commit.
pub fn read_named(text: &str) -> Option<Named> {
    Named::read(text, PathBuf::from(CORE_FILE))
}

/// The core `dir` works in: what the nearest `.crag/core` at `dir` or above
/// says, looking no higher than the top of the repository holding `dir`, or than
/// `dir` itself outside any repository. `None` when no file names one, or the
/// file names no valid core.
pub fn for_folder(dir: &Path) -> Option<Named> {
    let top = crate::read::gitdir::discover(dir).map(|r| r.work);
    let mut at = Some(dir);
    while let Some(d) = at {
        let file = d.join(CORE_FILE);
        if let Some(text) = crate::files::small_text(&file) {
            return Named::read(&text, file);
        }
        match &top {
            Some(t) if same_dir(d, t) => return None,
            None => return None,
            Some(_) => at = d.parent(),
        }
    }
    None
}

/// The core of this machine that a repository names. By its id when the file
/// has one, and never by the name then. By name only a core that somebody here
/// made, shared, joined or named by its id: anyone can send a file whose core is
/// called like this one, and that must not make a repository save to it.
pub fn resolve(conn: &Connection, named: &Named) -> Result<Option<i64>> {
    match &named.id {
        Some(id) => with_id(conn, id),
        None => Ok(conn
            .query_row(
                "SELECT n FROM cores WHERE name = ?1 AND confirmed = 1",
                [&named.name],
                |r| r.get(0),
            )
            .optional()?),
    }
}

/// Why no note goes to the core a repository names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shut {
    /// This machine does not have it.
    Missing,
    /// One of that name came in a file, and nothing says that it is the one.
    Unsure,
    /// This machine may not write to it any more.
    Removed,
    /// This machine never could.
    NeverOpened,
}

impl Shut {
    /// What follows the name of the core, `name`, in a sentence.
    pub fn why(self, name: &str) -> String {
        match self {
            Shut::Missing => "is not on this machine".into(),
            Shut::Unsure => format!(
                "came in a file, and {CORE_FILE} does not say which core it means: run crag core \
                 use {name}"
            ),
            Shut::Removed => "has removed this machine".into(),
            Shut::NeverOpened => {
                "was never opened to this machine: ask its owner for an invite".into()
            }
        }
    }
}

/// The core a note goes to that is saved where `.crag/core` names this one, or
/// why it goes to none but `personal`.
///
/// This ledger can write to a core it made and has not signed yet, and to one it
/// has written to by a seat that was not removed. No key is needed to know that:
/// a note that cannot be signed today is still in the right core.
pub fn open_to(conn: &Connection, named: &Named) -> Result<std::result::Result<i64, Shut>> {
    let Some(n) = resolve(conn, named)? else {
        let came = named.id.is_none() && find(conn, &named.name)?.is_some();
        return Ok(Err(if came { Shut::Unsure } else { Shut::Missing }));
    };
    let (is_new, removed): (bool, Option<bool>) = conn.query_row(
        "SELECT id IS NULL,
                (SELECT MIN(s.cut) FROM record_writers w JOIN record_entries e ON e.n = w.tip
                   JOIN record_seats s ON s.n = e.seat WHERE w.core = c.n)
           FROM cores c WHERE n = ?1",
        [n],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(match removed {
        _ if is_new => Ok(n),
        Some(false) => Ok(n),
        Some(true) => Err(Shut::Removed),
        None => Err(Shut::NeverOpened),
    })
}

/// The project a note saved in `folder` is about: what the core the repository
/// names calls it there, when this machine has that core, else `standing`, the
/// name this machine has for the folder. Two members can have a repository in
/// folders with different names, and without this every subject would be two.
pub fn project_for(
    conn: &Connection,
    folder: Option<&Path>,
    standing: Option<String>,
) -> Result<Option<String>> {
    let Some(named) = folder.and_then(for_folder) else {
        return Ok(standing);
    };
    match &named.project {
        Some(project) if !project.is_empty() && resolve(conn, &named)?.is_some() => {
            Ok(Some(project.clone()))
        }
        _ => Ok(standing),
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| crate::paths::slash(p).trim_end_matches('/').to_lowercase();
    norm(a) == norm(b)
}

/// Write `.crag/core` at the top of the repository holding `dir`, or in `dir`
/// outside any repository: the core's name, its id, and `project`, what the
/// repository is called here. A project the file has already stays: everybody
/// else uses it. Returns the file written.
pub fn use_in(dir: &Path, name: &str, id: &Id, project: Option<&str>) -> Result<PathBuf> {
    let name = normalise(name)?;
    let top = crate::read::gitdir::discover(dir)
        .map(|r| r.work)
        .unwrap_or_else(|| dir.to_path_buf());
    let file = top.join(CORE_FILE);
    let before = std::fs::read_to_string(&file).ok();
    let before = before.and_then(|text| Named::read(&text, file.clone()));
    let kept = before.and_then(|named| named.project);
    let mut text = format!("{name}\nid {id}\n");
    if let Some(project) = kept.as_deref().or(project).filter(|p| is_one_line(p)) {
        text.push_str(&format!("project {project}\n"));
    }
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&file, text)?;
    Ok(file)
}

fn is_one_line(text: &str) -> bool {
    !text.trim().is_empty() && !text.contains(['\n', '\r'])
}

/// The core this machine calls `name`, made when there is none, with its first
/// entry signed. Returns its number and its id. An error, and nothing made, when
/// this ledger can sign nothing.
pub fn make(conn: &Connection, install: &Install, name: &str) -> Result<(i64, Id)> {
    let change = record::begin(conn)?;
    let n = match find(&change, name)? {
        Some(n) => n,
        None => add(&change, name)?,
    };
    let id = |conn: &Connection| -> Result<Option<Id>> {
        let id: Option<[u8; 32]> =
            conn.query_row("SELECT id FROM cores WHERE n = ?1", [n], |r| r.get(0))?;
        Ok(id.map(Id))
    };
    if id(&change)?.is_none() {
        record::writer(&change, install, n)?;
    }
    let id = id(&change)?.context("the core has no first entry")?;
    change.commit()?;
    Ok((n, id))
}

/// Takes back core `n`, which was made a moment ago for something that did not come about.
/// One that has more than its first entry and who made it, or that a server can have, stays.
pub fn take_back(conn: &Connection, n: i64) -> Result<()> {
    let change = record::begin(conn)?;
    let is_bare: bool = change.query_row(
        "SELECT NOT EXISTS (SELECT 1 FROM record_entries WHERE core = ?1 AND kind NOT IN (0, 6))
            AND NOT EXISTS (SELECT 1 FROM note_origin WHERE core = ?1)
            AND NOT EXISTS (SELECT 1 FROM core_remotes WHERE core = ?1)",
        [n],
        |r| r.get(0),
    )?;
    if is_bare {
        for table in ["record_seats", "record_writers", "record_entries"] {
            change.execute(&format!("DELETE FROM {table} WHERE core = ?1"), [n])?;
        }
        change.execute("DELETE FROM cores WHERE n = ?1", [n])?;
    }
    change.commit()
}

/// Make core `name` known on this machine, without an entry yet. Making one that
/// exists changes nothing.
pub(crate) fn add(conn: &Connection, name: &str) -> Result<i64> {
    let name = normalise(name)?;
    conn.execute(
        "INSERT OR IGNORE INTO cores (name, created_at) VALUES (?1, ?2)",
        params![name, crate::store::stamp::utcnow_iso()],
    )?;
    find(conn, &name)?.context("the core was not made")
}

/// Says that core `n` is the one a repository means by its name: somebody here
/// made it, or named it.
pub fn confirm(conn: &Connection, n: i64) -> Result<()> {
    conn.execute("UPDATE cores SET confirmed = 1 WHERE n = ?1", [n])?;
    Ok(())
}

/// Whether somebody here made core `n`, shared or joined it, or named it.
pub fn is_confirmed(conn: &Connection, n: i64) -> Result<bool> {
    let sql = "SELECT confirmed FROM cores WHERE n = ?1";
    Ok(conn.query_row(sql, [n], |r| r.get(0))?)
}

/// Adds the core with this id, which came from somewhere else and calls itself
/// `name`. When this machine already has one of that name, or it is no name,
/// the start of the id is added: `acme/backend~7040`. A name a person gives has
/// no `~`, so the two never collide. Nobody here said yet that it is the one a
/// repository means by its name.
pub fn arrive(conn: &Connection, id: &Id, name: &str) -> Result<i64> {
    let name = normalise(name).unwrap_or_else(|_| "core".into());
    let hex = id.to_string();
    let others = [4, 8, 16, 32, 64].map(|n| format!("{name}~{}", &hex[..n]));
    let plain = (name != "core").then_some(name);
    for name in plain.iter().chain(&others) {
        if find(conn, name)?.is_none() {
            conn.execute(
                "INSERT INTO cores (id, name, confirmed, created_at) VALUES (?1, ?2, 0, ?3)",
                params![id.0, name, crate::store::stamp::utcnow_iso()],
            )?;
            return Ok(conn.last_insert_rowid());
        }
    }
    bail!("no name is left for core {id}")
}

/// The core this machine calls `name`.
pub fn find(conn: &Connection, name: &str) -> Result<Option<i64>> {
    let name = name.trim().to_ascii_lowercase();
    Ok(conn
        .query_row("SELECT n FROM cores WHERE name = ?1", [name], |r| r.get(0))
        .optional()?)
}

/// What this machine calls core `n`.
pub fn name_of(conn: &Connection, n: i64) -> Result<String> {
    Ok(conn
        .prepare_cached("SELECT name FROM cores WHERE n = ?1")?
        .query_row([n], |r| r.get(0))?)
}

/// The core of this machine with this id.
pub fn with_id(conn: &Connection, id: &Id) -> Result<Option<i64>> {
    Ok(conn
        .query_row("SELECT n FROM cores WHERE id = ?1", [id.0], |r| r.get(0))
        .optional()?)
}

/// The id of the core this machine calls `name`: that of its first entry in the
/// record. `None` while that is not signed, and for a core that is not here.
pub fn id_of(conn: &Connection, name: &str) -> Result<Option<Id>> {
    let id: Option<Option<[u8; 32]>> = conn
        .query_row("SELECT id FROM cores WHERE name = ?1", [name], |r| r.get(0))
        .optional()?;
    Ok(id.flatten().map(Id))
}

/// Record which core the repository names that note `id` was saved in, and what
/// it is called there, for a note that stays in `personal` because it could not
/// go there.
pub fn want(conn: &Connection, id: i64, named: &Named) -> Result<()> {
    conn.execute(
        "UPDATE note_origin SET wanted = ?2, wanted_id = ?3, wanted_project = ?4
          WHERE note_id = ?1",
        params![
            id,
            named.name,
            named.id.map(|id| id.0),
            named.project.as_deref().filter(|name| !name.is_empty()),
        ],
    )?;
    Ok(())
}

/// The notes of `personal` that have their words, for a query about the cores they
/// are wanted in.
const WANTED: &str = "SELECT o.note_id FROM note_origin o JOIN insights i ON i.id = o.note_id
      WHERE o.core = 1 AND i.status IS NOT 'deleted'";

/// The notes of `personal` that belong in the core with this id, because their
/// repository names it.
pub(crate) fn wanted(conn: &Connection, id: &Id) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare(&format!("{WANTED} AND o.wanted_id = ?1 ORDER BY 1"))?;
    let notes = stmt.query_map([id.0], |r| r.get(0))?;
    Ok(notes.collect::<rusqlite::Result<_>>()?)
}

/// The notes whose repository names a core only as `name`, or with an id nobody
/// can read. Two cores can have one name, so a person has to say which it is.
pub fn wanted_by_name(conn: &Connection, name: &str) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare(&format!(
        "{WANTED} AND o.wanted = ?1 AND (o.wanted_id IS NULL OR o.wanted_id = ?2) ORDER BY 1"
    ))?;
    let notes = stmt.query_map(params![name, Id::NONE.0], |r| r.get(0))?;
    Ok(notes.collect::<rusqlite::Result<_>>()?)
}

/// The core note `id` belongs to.
pub fn of(conn: &Connection, id: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT c.name FROM note_origin o JOIN cores c ON c.n = o.core WHERE o.note_id = ?1",
            [id],
            |r| r.get(0),
        )
        .optional()?)
}

/// One core as `crag core list` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    pub notes: i64,
    pub newest: Option<String>,
}

/// Every core on this machine with how many current notes it holds, personal
/// first, then by name.
pub fn list(conn: &Connection) -> Result<Vec<Listed>> {
    let mut stmt = conn.prepare(
        "SELECT c.name,
                COUNT(CASE WHEN i.status = 'active' AND i.superseded_by IS NULL THEN 1 END),
                MAX(i.created_at)
           FROM cores c
           LEFT JOIN note_origin o ON o.core = c.n
           LEFT JOIN insights i ON i.id = o.note_id
          GROUP BY c.n
          ORDER BY c.name != 'personal', c.name",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Listed {
            name: r.get(0)?,
            notes: r.get(1)?,
            newest: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::NewNote;

    const ID: Id = Id([0x70; 32]);

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    fn install() -> Install {
        Install {
            key_file: None,
            given: Some("01".repeat(32)),
            person: None,
            machine: Some("laptop".into()),
        }
    }

    /// What a `.crag/core` with this text says.
    fn named(text: &str, more: &str) -> Named {
        Named::read(&format!("{text}{more}\n"), PathBuf::from(CORE_FILE)).unwrap()
    }

    /// An empty repository, removed with it.
    struct Repository(PathBuf);

    impl Repository {
        fn new(name: &str) -> Repository {
            let name = format!("crag-cores-{name}-{}", std::process::id());
            let path = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(path.join(".git")).unwrap();
            std::fs::write(path.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
            Repository(path)
        }
    }

    impl Drop for Repository {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn names_are_one_or_two_parts_of_a_small_alphabet() {
        assert_eq!(normalise(" Acme/Backend ").unwrap(), "acme/backend");
        assert_eq!(normalise("crag").unwrap(), "crag");
        for bad in ["", "a/b/c", "/x", "x/", "-x", "a b", "ä", &"x".repeat(65)] {
            assert!(normalise(bad).is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn a_member_is_called_by_one_short_line() {
        assert_eq!(label(" Ana's laptop ").unwrap(), "Ana's laptop");
        assert_eq!(label(&"é".repeat(64)).unwrap().chars().count(), 64);
        for bad in ["", "  ", "a\nb", "a\u{1b}[2J", &"x".repeat(65)] {
            assert!(label(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_note_is_personal_and_keeps_the_name_of_the_core_it_is_wanted_in() {
        let conn = ledger();
        let note = |story: &str| {
            crate::recall::save_note(
                &conn,
                &NewNote {
                    story,
                    project: Some("p"),
                    note_type: "decision",
                    ..NewNote::default()
                },
            )
            .unwrap()
        };
        let (here, there) = (note("one"), note("two"));
        let named = named("acme/backend\nid ", &ID.to_string());
        want(&conn, there, &named).unwrap();
        assert_eq!(super::wanted(&conn, &ID).unwrap(), [there]);
        let by_name = || wanted_by_name(&conn, "acme/backend").unwrap();
        assert_eq!(by_name(), [] as [i64; 0]);
        let wanted = |id: i64| -> (Option<String>, Option<[u8; 32]>) {
            conn.query_row(
                "SELECT wanted, wanted_id FROM note_origin WHERE note_id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
        };
        assert_eq!(wanted(here), (None, None));
        assert_eq!(wanted(there), (Some("acme/backend".into()), Some(ID.0)));
        for id in [here, there] {
            assert_eq!(of(&conn, id).unwrap().as_deref(), Some(PERSONAL));
        }
        assert_eq!(of(&conn, 99).unwrap(), None);

        // Without an id, or with one nobody can read, a name is all there is.
        want(&conn, here, &self::named("acme/backend", "\nproject ")).unwrap();
        want(&conn, there, &self::named("acme/backend\nid ", "x")).unwrap();
        assert_eq!(by_name(), [here, there]);
        let project = "SELECT COUNT(wanted_project) FROM note_origin";
        let named: i64 = conn.query_row(project, [], |r| r.get(0)).unwrap();
        assert_eq!(named, 0, "a project without a name is none");
    }

    #[test]
    fn cores_are_listed_personal_first_with_their_current_notes() {
        let conn = ledger();
        let n = add(&conn, "Acme/Backend").unwrap();
        assert_eq!(add(&conn, "acme/backend").unwrap(), n);
        let id = crate::recall::save_note(
            &conn,
            &NewNote {
                story: "story",
                project: Some("p"),
                note_type: "decision",
                ..NewNote::default()
            },
        )
        .unwrap();
        let new = NewNote {
            story: "newer",
            refs: &[crate::refs::Ref {
                relation: crate::refs::Relation::Supersedes,
                id,
            }],
            ..NewNote::default()
        };
        record::save(&conn, &Install::default(), &new).unwrap();
        let newest: String = conn
            .query_row("SELECT MAX(created_at) FROM insights", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            list(&conn).unwrap(),
            [
                Listed {
                    name: PERSONAL.into(),
                    notes: 1,
                    newest: Some(newest)
                },
                Listed {
                    name: "acme/backend".into(),
                    notes: 0,
                    newest: None
                },
            ]
        );
    }

    #[test]
    fn a_repository_names_its_core_and_a_subfolder_finds_it() {
        let repository = Repository::new("names");
        let sub = repository.0.join("src/deep");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(for_folder(&sub), None);
        let file = use_in(&sub, "acme/backend", &ID, Some("backend")).unwrap();
        assert!(same_dir(
            file.parent().unwrap().parent().unwrap(),
            &repository.0
        ));
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, format!("acme/backend\nid {ID}\nproject backend\n"));
        let found = for_folder(&sub).unwrap();
        assert_eq!(
            found,
            Named {
                name: "acme/backend".into(),
                id: Some(ID),
                project: Some("backend".into()),
                file: file.clone(),
            }
        );
        // What everybody else calls the repository stays, whatever its folder is
        // called here and whichever core it names.
        let other = Id([0x71; 32]);
        use_in(&sub, "acme/other", &other, Some("backend-2")).unwrap();
        let found = for_folder(&repository.0).unwrap();
        assert_eq!((found.name.as_str(), found.id), ("acme/other", Some(other)));
        assert_eq!(found.project.as_deref(), Some("backend"));
        std::fs::write(&file, "not a valid / core / name\n").unwrap();
        assert_eq!(for_folder(&sub), None, "an invalid name names no core");
        use_in(&sub, "acme/other", &other, None).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, format!("acme/other\nid {other}\n"));
    }

    #[test]
    fn a_core_file_is_read_whatever_later_versions_add() {
        let with = |more: &str| named("Acme/Backend\n", more);
        assert_eq!(with("").name, "acme/backend");
        assert_eq!((with("").id, with("").project), (None, None));
        let found = with(&format!(
            "\n  id   {ID}  \r\npolicy strict\nid: x\nproject the back end"
        ));
        assert_eq!(found.id, Some(ID));
        assert_eq!(found.project.as_deref(), Some("the back end"));
        // An id that cannot be read is no core's, and not one that is missing.
        for bad in ["7040", &"AB".repeat(32)] {
            assert_eq!(with(&format!("id {bad}")).id, Some(Id::NONE));
        }
    }

    #[test]
    fn a_core_that_only_came_in_a_file_is_not_found_by_its_name() {
        let conn = ledger();
        let by_name = named("acme/backend", "");
        let by_id = named("something/else\nid ", &ID.to_string());
        assert_eq!(resolve(&conn, &by_name).unwrap(), None);
        let came = arrive(&conn, &ID, "acme/backend").unwrap();
        assert_eq!(resolve(&conn, &by_name).unwrap(), None);
        assert_eq!(resolve(&conn, &by_id).unwrap(), Some(came));
        confirm(&conn, came).unwrap();
        assert_eq!(resolve(&conn, &by_name).unwrap(), Some(came));
        // An id that is another core's, or nobody's, is not made up for by the
        // name.
        let other = named("acme/backend\nid ", &Id([1; 32]).to_string());
        assert_eq!(resolve(&conn, &other).unwrap(), None);
        let broken = named("acme/backend\nid ", "7040");
        assert_eq!(resolve(&conn, &broken).unwrap(), None);
    }

    #[test]
    fn two_cores_with_one_name_have_two_names_here() {
        let conn = ledger();
        let name = |n: i64| -> String {
            let sql = "SELECT name FROM cores WHERE n = ?1";
            conn.query_row(sql, [n], |r| r.get(0)).unwrap()
        };
        let mut id = ID;
        for (of, here) in [
            ("acme/backend", "acme/backend"),
            ("Acme/Backend", "acme/backend~7070"),
            ("acme/backend", "acme/backend~70707070"),
            ("personal", "personal~7070"),
            ("../../etc", "core~7070"),
            ("core", "core~70707070"),
        ] {
            id.0[31] += 1;
            assert_eq!(name(arrive(&conn, &id, of).unwrap()), here);
        }
        let there = find(&conn, " acme/backend~7070 ").unwrap().unwrap();
        assert_eq!(name(there), "acme/backend~7070");
        assert!(normalise("acme/backend~7070").is_err());
    }

    #[test]
    fn making_a_core_signs_its_first_entry_once() {
        let conn = ledger();
        let (n, id) = make(&conn, &install(), "Acme/Backend").unwrap();
        assert_eq!(id_of(&conn, "acme/backend").unwrap(), Some(id));
        assert_eq!(make(&conn, &install(), "acme/backend").unwrap(), (n, id));
        assert!(is_confirmed(&conn, n).unwrap());
        assert!(make(&conn, &install(), "a b").is_err());
        // Without a key nothing is made.
        let nobody = Install {
            given: None,
            ..install()
        };
        assert!(make(&ledger(), &nobody, "acme/other").is_err());
        assert_eq!(find(&conn, "acme/other").unwrap(), None);
        // Nor is anything signed in a core that came from somewhere else.
        let came = arrive(&conn, &ID, "acme/theirs").unwrap();
        assert_eq!(make(&conn, &install(), "acme/theirs").unwrap(), (came, ID));
        assert!(!is_confirmed(&conn, came).unwrap());
    }

    #[test]
    fn a_shared_core_calls_a_repository_the_same_for_everybody() {
        let conn = ledger();
        let repository = Repository::new("project");
        let folder = Some(repository.0.as_path());
        let here = || Some("backend-2".to_string());
        let project = || project_for(&conn, folder, here()).unwrap();
        assert_eq!(project(), here());
        use_in(&repository.0, "acme/backend", &ID, Some("backend")).unwrap();
        assert_eq!(project(), here(), "this machine does not have that core");
        arrive(&conn, &ID, "acme/backend").unwrap();
        assert_eq!(project().as_deref(), Some("backend"));
        assert_eq!(project_for(&conn, None, here()).unwrap(), here());
        assert_eq!(project_for(&conn, folder, None).unwrap(), project());
        std::fs::write(
            repository.0.join(CORE_FILE),
            format!("acme/backend\nid {ID}\nproject \n"),
        )
        .unwrap();
        assert_eq!(project(), here());
    }
}
