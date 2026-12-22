//! What a session is doing, in one row, so that a hook reads one row: where it
//! stands, its last reply, the files it touched, what it searched for, and the
//! notes it was shown.
//!
//! The row is a summary. What it is made from (`observations`, `working_set`,
//! `notes_shown`) stays the record, and a session with no row is one that has
//! just begun.

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

/// Migration 67.
pub fn ensure(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_now (
             session TEXT PRIMARY KEY,
             folder  TEXT NOT NULL,
             at      INTEGER NOT NULL,
             state   TEXT NOT NULL
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS idx_session_now_folder ON session_now (folder, at);",
    )?;
    Ok(())
}

/// A session as it is now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Now {
    pub session: String,
    /// Where it stands ([`crate::observe::folder_key`]).
    pub folder: String,
    /// When it was last heard of, in seconds since 1970.
    pub at: i64,
    pub state: State,
}

/// What the row holds besides. A field an older crag did not write is empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct State {
    /// Project and path of the files it touched, the last first.
    pub files: Vec<(String, String)>,
    /// What it asked memory for, the last first.
    pub asked: Vec<String>,
    /// The end of its last reply.
    pub reply: String,
    /// The notes it was shown.
    pub shown: Vec<i64>,
    /// How many prompts it has had.
    pub prompts: u32,
    /// How many notes it was given after tool calls since its last prompt.
    pub given: u32,
}

/// Session `id`, when it has a row.
pub fn read(conn: &Connection, id: &str) -> Result<Option<Now>> {
    one(conn, "session = ?1", &[&id])
}

/// The last session heard of in `folder` other than `id`.
pub fn before(conn: &Connection, folder: &str, id: &str) -> Result<Option<Now>> {
    let which = "folder = ?1 AND session != ?2 ORDER BY at DESC, session LIMIT 1";
    one(conn, which, &[&folder, &id])
}

fn one(conn: &Connection, which: &str, of: &[&dyn rusqlite::ToSql]) -> Result<Option<Now>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT session, folder, at, state FROM session_now WHERE {which}"
    ))?;
    let row = stmt.query_row(of, |r| {
        Ok(Now {
            session: r.get(0)?,
            folder: r.get(1)?,
            at: r.get(2)?,
            state: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
        })
    });
    Ok(row.optional()?)
}

pub fn write(conn: &Connection, now: &Now) -> Result<()> {
    let state = serde_json::to_string(&now.state)?;
    conn.prepare_cached(
        "INSERT INTO session_now (session, folder, at, state) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (session) DO UPDATE SET folder = ?2, at = ?3, state = ?4",
    )?
    .execute(params![now.session, now.folder, now.at, state])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_read_as_it_was_written_and_the_one_before_it_is_found() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let at = |session: &str, at| Now {
            session: session.into(),
            folder: "/w".into(),
            at,
            state: State {
                files: vec![("p".into(), "src/kettle.rs".into())],
                shown: vec![3, 5],
                ..Default::default()
            },
        };
        for now in [at("a", 1), at("b", 2), at("c", 3), at("b", 4)] {
            write(&conn, &now).unwrap();
        }
        assert_eq!(read(&conn, "b").unwrap(), Some(at("b", 4)));
        assert_eq!(read(&conn, "z").unwrap(), None);
        assert_eq!(before(&conn, "/w", "b").unwrap(), Some(at("c", 3)));
        assert_eq!(before(&conn, "/elsewhere", "b").unwrap(), None);
    }
}
