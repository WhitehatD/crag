//! Memory cores: which named memory each note belongs to.
//!
//! A core is a named set of notes: `personal` (everything by default, what a
//! ledger held before cores), or a shared one such as `acme/backend`. Every
//! core a machine has lives in the machine's one ledger, so recall ranks all
//! of them with one index and keeps using the session records that never
//! leave the machine. What makes a core a unit is that each note belongs to
//! exactly one, and that a core is what is exported, imported and synced.
//!
//! A repository chooses its core with a committed file, `.crag/core`, whose
//! first line is the core's name. Every agent working in that repository, on
//! any machine and for any teammate, saves to that core. Without the file a
//! note goes to `personal`. So does a note whose core it cannot be put in, and
//! the ledger keeps the name of the core it is wanted in ([`want`]).

use anyhow::{bail, Result};
use rusqlite::{params, Connection};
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

/// The core `dir` works in, and the file that names it: the nearest
/// `.crag/core` at `dir` or above, looking no higher than the top of the
/// repository holding `dir`, or than `dir` itself outside any repository.
/// `None` when no file names one, or the file names no valid core.
pub fn for_folder(dir: &Path) -> Option<(String, PathBuf)> {
    let top = crate::read::gitdir::discover(dir).map(|r| r.work);
    let mut at = Some(dir);
    while let Some(d) = at {
        let file = d.join(CORE_FILE);
        if let Ok(text) = std::fs::read_to_string(&file) {
            let first = text.lines().map(str::trim).find(|l| !l.is_empty())?;
            return normalise(first).ok().map(|n| (n, file));
        }
        match &top {
            Some(t) if same_dir(d, t) => return None,
            None => return None,
            Some(_) => at = d.parent(),
        }
    }
    None
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| crate::paths::slash(p).trim_end_matches('/').to_lowercase();
    norm(a) == norm(b)
}

/// Write `.crag/core` naming `name` at the top of the repository holding
/// `dir`, or in `dir` outside any repository. Returns the file written.
pub fn use_in(dir: &Path, name: &str) -> Result<PathBuf> {
    let name = normalise(name)?;
    let top = crate::read::gitdir::discover(dir)
        .map(|r| r.work)
        .unwrap_or_else(|| dir.to_path_buf());
    let file = top.join(CORE_FILE);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&file, format!("{name}\n"))?;
    Ok(file)
}

/// Make core `name` known on this machine. Making one that exists changes
/// nothing.
pub fn ensure(conn: &Connection, name: &str) -> Result<String> {
    let name = normalise(name)?;
    conn.execute(
        "INSERT OR IGNORE INTO cores (name, created_at) VALUES (?1, ?2)",
        params![name, crate::store::stamp::utcnow_iso()],
    )?;
    Ok(name)
}

/// The id of the core this machine calls `name`: that of its first entry in the
/// record. `None` while that is not signed, and for a core that is not here.
pub fn id_of(conn: &Connection, name: &str) -> Result<Option<crag_record::Id>> {
    use rusqlite::OptionalExtension;
    let id: Option<Option<[u8; 32]>> = conn
        .query_row("SELECT id FROM cores WHERE name = ?1", [name], |r| r.get(0))
        .optional()?;
    Ok(id.flatten().map(crag_record::Id))
}

/// Record that the repository note `id` was saved in names core `name`, for a
/// note that stays in `personal` because it could not go there.
pub fn want(conn: &Connection, id: i64, name: &str) -> Result<()> {
    conn.execute(
        "UPDATE note_origin SET wanted = ?2 WHERE note_id = ?1",
        params![id, name],
    )?;
    Ok(())
}

/// The core note `id` belongs to.
pub fn of(conn: &Connection, id: i64) -> Result<Option<String>> {
    use rusqlite::OptionalExtension;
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

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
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
    fn a_note_is_personal_and_keeps_the_name_of_the_core_it_is_wanted_in() {
        let conn = ledger();
        let note = |story: &str| {
            crate::recall::save_note(&conn, story, Some("p"), "decision", None, None).unwrap()
        };
        let (here, there) = (note("one"), note("two"));
        want(&conn, there, "acme/backend").unwrap();
        let wanted = |id: i64| -> Option<String> {
            conn.query_row(
                "SELECT wanted FROM note_origin WHERE note_id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(wanted(here), None);
        assert_eq!(wanted(there).as_deref(), Some("acme/backend"));
        for id in [here, there] {
            assert_eq!(of(&conn, id).unwrap().as_deref(), Some(PERSONAL));
        }
        assert_eq!(of(&conn, 99).unwrap(), None);
    }

    #[test]
    fn cores_are_listed_personal_first_with_their_current_notes() {
        let conn = ledger();
        assert_eq!(ensure(&conn, "Acme/Backend").unwrap(), "acme/backend");
        ensure(&conn, "acme/backend").unwrap();
        let id =
            crate::recall::save_note(&conn, "story", Some("p"), "decision", None, None).unwrap();
        crate::recall::save_note(&conn, "newer", Some("p"), "decision", None, Some(id)).unwrap();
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
        let tmp = std::env::temp_dir().join(format!("crag-cores-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join(".git")).unwrap();
        std::fs::write(tmp.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let sub = tmp.join("src/deep");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(for_folder(&sub), None);
        let file = use_in(&sub, "acme/backend").unwrap();
        assert!(same_dir(file.parent().unwrap().parent().unwrap(), &tmp));
        let (name, found) = for_folder(&sub).unwrap();
        assert_eq!(name, "acme/backend");
        assert_eq!(found, file);
        std::fs::write(&file, "not a valid / core / name\n").unwrap();
        assert_eq!(for_folder(&sub), None, "an invalid name names no core");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
