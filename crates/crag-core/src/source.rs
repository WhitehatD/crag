//! A source — a text that makes claims — and its origin.
//!
//! Every check belongs to one source. A source of origin `ledger` is a note:
//! crag holds its text, and `save` is how the text changes. A source of
//! origin `repo` is an instruction file: the repository holds its text at
//! `path`, a person edits it, and `propose` reconciles its checks against
//! its sections. Everything downstream of a check — lanes, results, sites,
//! delivery, the status block — is the same for both.
//!
//! One rule follows from the origin and nothing else needs guarding: the
//! origin that owns the text owns its mutation. `save` only ever creates or
//! supersedes `ledger` sources; `propose` only ever reconciles `repo` ones.
//!
//! The physical table is still `insights`; `checks.insight_id` is a source
//! id, read as `source_id` in Rust.

use crate::store::stamp::utcnow_iso;
use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension};

/// Who holds a source's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Ledger,
    Repo,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Ledger => "ledger",
            Origin::Repo => "repo",
        }
    }

    /// The stored spelling. Anything that is not `repo` is a note — the
    /// column defaults to `ledger` and nothing else is ever written to it.
    pub fn parse(s: &str) -> Self {
        if s == "repo" {
            Origin::Repo
        } else {
            Origin::Ledger
        }
    }
}

/// The type a `repo` source is stored under.
pub const FILE_TYPE: &str = "file";

/// One source's header: what every caller that has only a source id needs
/// before it can decide what to do with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub id: i64,
    pub origin: Origin,
    pub project: Option<String>,
    /// Repo-relative, forward-slash. `Some` for a `repo` source, `None` for
    /// a note.
    pub path: Option<String>,
    /// The story of a note; empty for a `repo` source, whose text is on disk.
    pub text: String,
    pub note_type: String,
}

/// The one query that reads a source by id. `None` when there is no such row.
pub fn head(conn: &Connection, id: i64) -> Result<Option<Source>> {
    Ok(conn
        .query_row(
            "SELECT id, origin, project, path, content, type FROM insights WHERE id = ?1",
            [id],
            |r| {
                Ok(Source {
                    id: r.get(0)?,
                    origin: Origin::parse(&r.get::<_, String>(1)?),
                    project: r.get(2)?,
                    path: r.get(3)?,
                    text: r.get(4)?,
                    note_type: r.get(5)?,
                })
            },
        )
        .optional()?)
}

/// A file is its project and its path: the same path in another project is
/// another file. Backslashes are one spelling of the same path.
fn repo_key(path: &str) -> String {
    crate::paths::slash(path)
}

/// The `repo` source standing for one instruction file, if there is one.
/// Never creates.
pub fn find_repo(conn: &Connection, project: &str, path: &str) -> Option<i64> {
    conn.query_row(
        "SELECT id FROM insights
          WHERE origin = 'repo' AND project = ?1 AND path = ?2 AND status = 'active'
          ORDER BY id LIMIT 1",
        params![project, repo_key(path)],
        |r| r.get(0),
    )
    .ok()
}

/// The `repo` source for one instruction file, created once and found
/// forever after.
///
/// The row holds the path and nothing else: copying the file's text in would
/// make a second thing to keep true, when the file itself is on disk and
/// already read by every agent that opens the repository.
pub fn find_or_create_repo(conn: &Connection, project: &str, path: &str) -> Result<i64> {
    let path = repo_key(path);
    if path.trim().is_empty() {
        bail!("an instruction file with no path is not a file");
    }
    if let Some(id) = find_repo(conn, project, &path) {
        return Ok(id);
    }
    let now = utcnow_iso();
    conn.execute(
        "INSERT INTO insights (origin, path, project, type, content, status, created_at, updated_at)
         VALUES ('repo', ?1, ?2, ?3, '', 'active', ?4, ?4)",
        params![path, project, FILE_TYPE, now],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Mark `old` replaced by `new`.
///
/// The old source stays readable and linked, and stops being delivered on
/// its own: handing it over beside its replacement would deliver a story
/// already withdrawn. Its live checks move to the new source with identity
/// and lane history intact — they are the same questions about the same
/// world, and a corrected story is no reason to lose what they have
/// answered. Supersession never retires a check.
///
/// Only a `ledger` source can be superseded: a `repo` source's text is the
/// file, and the file is replaced by editing it. Moving its checks onto a
/// note would put them where no extraction ever reconciles them.
pub fn supersede(conn: &Connection, new: i64, old: i64) -> Result<()> {
    supersedable(conn, old)?;
    let now = utcnow_iso();
    conn.execute(
        "UPDATE insights SET superseded_by = ?1, superseded_at = ?2, status = 'superseded'
          WHERE id = ?3",
        params![new, now, old],
    )?;
    retire_checks(conn, new, old)
}

/// Retire the live checks of `old`, which `new` replaces. A check asks about
/// its own note's words, as of that note's date. The replacing note says what
/// it says and earns its own checks; the old note's are retired with it,
/// history kept, never moved across.
pub(crate) fn retire_checks(conn: &Connection, new: i64, old: i64) -> Result<()> {
    conn.execute(
        "UPDATE checks SET retired_at = ?1, updated_at = ?1, retired_reason = ?2
          WHERE insight_id = ?3 AND retired_at IS NULL",
        params![utcnow_iso(), replaced_reason(new), old],
    )?;
    Ok(())
}

/// What `checks.retired_reason` says of a check whose note was replaced.
pub fn replaced_reason(new: i64) -> String {
    format!("its note was replaced by #{new}")
}

/// The precondition [`supersede`] enforces, callable before anything is
/// written: `save` asks it first so a story that cannot replace its target
/// is never stored as an orphan beside it.
pub fn supersedable(conn: &Connection, old: i64) -> Result<()> {
    if let Some(src) = head(conn, old)? {
        if src.origin == Origin::Repo {
            bail!(
                "source {old} is an instruction file ({}) and cannot be superseded; \
                 its checks change only when its sections are proposed",
                src.path.unwrap_or_default()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recall::save_note;

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    #[test]
    fn a_note_is_a_ledger_source_and_a_file_is_a_repo_source() {
        let conn = ledger();
        let note = save_note(&conn, "a story", Some("crag"), "decision", None, None).unwrap();
        let file = find_or_create_repo(&conn, "crag", "AGENTS.md").unwrap();

        let n = head(&conn, note).unwrap().unwrap();
        assert_eq!(n.origin, Origin::Ledger);
        assert_eq!(n.path, None);
        assert_eq!(n.text, "a story");

        let f = head(&conn, file).unwrap().unwrap();
        assert_eq!(f.origin, Origin::Repo);
        assert_eq!(f.path.as_deref(), Some("AGENTS.md"));
        assert_eq!(f.text, "", "the file's text is on disk, not here");
        assert_eq!(f.note_type, FILE_TYPE);

        assert_eq!(head(&conn, 999).unwrap(), None);
    }

    #[test]
    fn scanning_the_same_file_twice_finds_one_source_not_two() {
        let conn = ledger();
        let first = find_or_create_repo(&conn, "crag", "AGENTS.md").unwrap();
        let second = find_or_create_repo(&conn, "crag", "AGENTS.md").unwrap();
        assert_eq!(first, second);
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM insights WHERE origin = 'repo'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(find_repo(&conn, "crag", "AGENTS.md"), Some(first));
        assert_eq!(find_repo(&conn, "crag", "CLAUDE.md"), None);
    }

    #[test]
    fn a_different_path_or_a_different_project_is_a_different_source() {
        let conn = ledger();
        let a = find_or_create_repo(&conn, "crag", "AGENTS.md").unwrap();
        let b = find_or_create_repo(&conn, "crag", "CLAUDE.md").unwrap();
        let c = find_or_create_repo(&conn, "leyoda", "AGENTS.md").unwrap();
        assert_ne!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn backslashes_do_not_split_one_file_into_two_identities() {
        let conn = ledger();
        let a = find_or_create_repo(&conn, "crag", "docs/AGENTS.md").unwrap();
        let b = find_or_create_repo(&conn, "crag", r"docs\AGENTS.md").unwrap();
        assert_eq!(a, b);
        assert_eq!(find_repo(&conn, "crag", r"docs\AGENTS.md"), Some(a));
    }

    #[test]
    fn an_empty_path_is_not_a_file() {
        let conn = ledger();
        assert!(find_or_create_repo(&conn, "crag", "").is_err());
    }

    #[test]
    fn a_repo_source_is_never_found_by_a_notes_search_text() {
        // A note whose story happens to be a path is still a note.
        let conn = ledger();
        save_note(&conn, "AGENTS.md", Some("crag"), "decision", None, None).unwrap();
        assert_eq!(find_repo(&conn, "crag", "AGENTS.md"), None);
    }

    #[test]
    fn a_superseded_repo_source_is_never_reused() {
        let conn = ledger();
        let old = find_or_create_repo(&conn, "crag", "AGENTS.md").unwrap();
        conn.execute(
            "UPDATE insights SET status = 'superseded' WHERE id = ?1",
            [old],
        )
        .unwrap();
        let fresh = find_or_create_repo(&conn, "crag", "AGENTS.md").unwrap();
        assert_ne!(fresh, old);
    }

    #[test]
    fn only_a_ledger_source_can_be_superseded() {
        let conn = ledger();
        let file = find_or_create_repo(&conn, "p", "AGENTS.md").unwrap();
        let note = save_note(&conn, "replace it", Some("p"), "decision", None, None).unwrap();

        let err = supersede(&conn, note, file).unwrap_err().to_string();
        assert!(err.contains("AGENTS.md"), "{err}");
        let status: String = conn
            .query_row("SELECT status FROM insights WHERE id = ?1", [file], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "active");

        let other = save_note(&conn, "the old story", Some("p"), "decision", None, None).unwrap();
        conn.execute(
            "INSERT INTO checks (insight_id, label, asks, proposition_fp, reads_json, kind, spec_json,
                                 trust, created_at, updated_at)
             VALUES (?1, 'q', 'q', 'fp', '[]', 'path', '{\"path\":\"x\"}', 'trusted', '2026-01-01', '2026-01-01')",
            [other],
        )
        .unwrap();
        supersede(&conn, note, other).unwrap();
        let status: String = conn
            .query_row("SELECT status FROM insights WHERE id = ?1", [other], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "superseded");
        // The old note's checks stay its own, retired with it.
        let (owner, reason): (i64, Option<String>) = conn
            .query_row(
                "SELECT insight_id, retired_reason FROM checks WHERE retired_at IS NOT NULL",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(owner, other);
        assert_eq!(reason.as_deref(), Some(replaced_reason(note).as_str()));
    }

    #[test]
    fn save_cannot_express_a_repo_source() {
        // `save_note` has no origin argument: whatever type or story it is
        // given, what it writes is a note.
        let conn = ledger();
        let id = save_note(&conn, "AGENTS.md", Some("crag"), "file", None, None).unwrap();
        assert_eq!(head(&conn, id).unwrap().unwrap().origin, Origin::Ledger);
        assert_eq!(find_repo(&conn, "crag", "AGENTS.md"), None);
    }
}
