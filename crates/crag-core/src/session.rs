//! What a session is doing, in one row, so that a hook reads one row: where it
//! stands, its last prompt and reply, the files it touched, and what it searched
//! for.
//!
//! The row is a summary. What it is made from (what was seen, `working_set`,
//! `notes_shown`) stays the record, and a session with no row is one that has
//! just begun.
//!
//! Hooks of one session run side by side when its agent calls several tools at
//! once. So a hook never writes back the row it read before it answered: it
//! says what happened ([`Did`]), and that is applied to the row as it is then.

pub mod given;
mod goes_on;

pub use goes_on::goes_on;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

/// Sessions an older crag recorded get a row without a state, so
/// that the next one in the same folder is told where work stopped. And two
/// things every hook looks up get an index: the project at a folder
/// ([`crate::store::DeviceRoots::said_to_be_at`]), and the notes that name the
/// file a tool is about to act on ([`crate::files::may_be_declared`]).
pub fn ensure(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_now (
             session TEXT PRIMARY KEY,
             folder  TEXT NOT NULL,
             at      INTEGER NOT NULL,
             state   TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_session_now_folder ON session_now (folder, at, session);
         CREATE INDEX IF NOT EXISTS idx_note_files_rel ON note_files (rel);
         CREATE INDEX IF NOT EXISTS idx_session_meta_cwd ON session_meta (cwd COLLATE NOCASE, project);
         INSERT OR IGNORE INTO session_now (session, folder, at, state)
         SELECT m.session_uuid, rtrim(replace(m.cwd, '\\', '/'), '/'),
                MAX(COALESCE(unixepoch(m.last_seen_at), 0),
                    COALESCE((SELECT unixepoch(MAX(w.touched_at)) FROM working_set w
                               WHERE w.session_id = m.session_uuid), 0),
                    COALESCE((SELECT unixepoch(MAX(t.at)) FROM tool_calls t
                               WHERE t.session_id = m.session_uuid), 0)),
                '{}'
           FROM session_meta m WHERE COALESCE(m.cwd, '') != '';",
    )?;
    Ok(())
}

/// A session as it is now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Now {
    pub session: String,
    /// Where it stands: the top of its repository, or its folder where there is
    /// none ([`crate::observe::folder_key`]).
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
    /// The start of the last prompt a person typed.
    pub prompt: String,
    /// The end of its last reply.
    pub reply: String,
    /// How many prompts it has had.
    pub prompts: u32,
    /// How many notes it was given after tool calls since its last prompt.
    pub given: u32,
    /// The turn whose prompt has no author yet, by its harness's id: at the
    /// turn's end the transcript says who wrote it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unsigned: Option<String>,
    /// The marks it was told of while it worked ([`crate::record::asks`]): the note and
    /// who asked, the last ones last.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub told: Vec<(i64, String)>,
    /// What it put in the background and was not heard to end, the last first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub started: Vec<Started>,
    /// Where its harness writes the session down, once something was started: an
    /// end that no hook is told of is found there.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub transcript: String,
}

/// A run that goes on by itself: another agent, a command nobody waits for.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Started {
    /// What its harness calls it.
    pub id: String,
    /// What it is for, in a few words.
    pub what: String,
    /// When it began, in seconds since 1970.
    pub at: i64,
}

/// How many runs the row keeps.
const STARTED: usize = 8;

/// How many files, and how many searches, the row keeps.
const FILES: usize = 12;
const ASKED: usize = 2;

/// How many marks the row keeps. A session that was told of more hears of one again.
const TOLD: usize = 100;

/// The most characters of a prompt that are kept: its start, where a person says
/// what it is about.
const PROMPT_CHARS: usize = 300;

/// The most characters of a reply that are kept: its end, where the question it
/// asked or the result it gave is.
const REPLY_CHARS: usize = 800;

/// How many of its files are named in [`State::record`].
const NAMED: usize = 5;

/// What happened in one moment of a session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Did {
    /// Project and path of each file that was touched.
    pub touched: Vec<(String, String)>,
    /// What memory was asked for.
    pub asked: Option<String>,
    /// What a person typed, as it was typed.
    pub typed: Option<String>,
    /// What the agent answered.
    pub replied: Option<String>,
    /// A prompt came: a turn began.
    pub prompted: bool,
    /// How many notes a tool call was answered with.
    pub given: u32,
    /// The turn whose prompt has no author yet; `Some(None)` once it has one.
    pub unsigned: Option<Option<String>>,
    /// The marks it was told of: the note and who asked.
    pub told: Vec<(i64, String)>,
    /// A run began that goes on by itself, and where the session is written down.
    pub started: Option<(Started, String)>,
    /// The runs that were heard to end.
    pub ended: Vec<String>,
}

impl State {
    fn take(&mut self, did: &Did) {
        for file in did.touched.iter().filter(|f| !f.1.is_empty()) {
            first(&mut self.files, file.clone(), FILES);
        }
        if let Some(query) = did.asked.as_ref().filter(|q| !q.trim().is_empty()) {
            first(&mut self.asked, query.clone(), ASKED);
        }
        if let Some(typed) = did.typed.as_ref().filter(|t| !t.trim().is_empty()) {
            self.prompt = start(typed.trim(), PROMPT_CHARS);
        }
        if let Some(reply) = &did.replied {
            self.reply = last(reply.trim(), REPLY_CHARS);
        }
        if did.prompted {
            self.prompts = self.prompts.saturating_add(1);
            self.given = 0;
        }
        self.given = self.given.saturating_add(did.given);
        if let Some(turn) = &did.unsigned {
            self.unsigned.clone_from(turn);
        }
        for told in &did.told {
            if !self.told.contains(told) {
                self.told.push(told.clone());
            }
        }
        self.told.drain(..self.told.len().saturating_sub(TOLD));
        if let Some((run, transcript)) = &did.started {
            first(&mut self.started, run.clone(), STARTED);
            self.transcript.clone_from(transcript);
        }
        self.started.retain(|s| !did.ended.contains(&s.id));
    }

    /// Take what session `id` was last asked and last answered from its record.
    pub fn heard(&mut self, conn: &Connection, id: &str) -> Result<()> {
        if let Some(left) = crate::observe::session(conn, id, None, crate::observe::Depth::LAST)? {
            self.prompt = left.asked.unwrap_or_default();
            let reply = left.replied.last().map(|r| end(r.trim(), REPLY_CHARS));
            self.reply = reply.unwrap_or_default().to_string();
        }
        Ok(())
    }

    /// What the session has been doing, as words to search with: its last files,
    /// each by its folder and its name without the ending, then what it searched
    /// for. `None` when it did nothing yet.
    pub fn record(&self) -> Option<String> {
        let mut words: Vec<String> = Vec::new();
        for (_, path) in &self.files {
            let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
            let folder = folder.rsplit('/').next().unwrap_or_default();
            let file = Path::new(file).file_stem().unwrap_or_default();
            let name = format!("{folder} {}", file.to_string_lossy());
            let name = name.trim();
            if words.len() < NAMED && !words.iter().any(|w| w == name) {
                words.push(name.to_string());
            }
        }
        words.extend(self.asked.iter().cloned());
        let record = words.join(" ");
        (!record.trim().is_empty()).then_some(record)
    }
}

/// `item` first in `list`, once, and `list` no longer than `most`.
fn first<T: PartialEq>(list: &mut Vec<T>, item: T, most: usize) {
    list.retain(|x| *x != item);
    list.insert(0, item);
    list.truncate(most);
}

/// The first `most` characters of `text`, without the lines that carry a
/// credential, as the record keeps it. The line it is cut in is looked at whole.
fn start(text: &str, most: usize) -> String {
    let cut = text.char_indices().nth(most).map_or(text.len(), |(i, _)| i);
    let line = text[cut..].find('\n').map_or(text.len(), |n| cut + n);
    let kept = crate::observe::scrub_lines(&text[..line], usize::MAX);
    kept.chars().take(most).collect()
}

/// The last `most` characters of `text`, kept as [`start`] keeps the first.
fn last(text: &str, most: usize) -> String {
    let cut = text.len() - end(text, most).len();
    let line = text[..cut].rfind('\n').map_or(0, |n| n + 1);
    let kept = crate::observe::scrub_lines(&text[line..], usize::MAX);
    end(&kept, most).to_string()
}

/// The last `most` characters of `text`.
fn end(text: &str, most: usize) -> &str {
    let from = text.char_indices().rev().nth(most.saturating_sub(1));
    &text[from.map_or(0, |(i, _)| i)..]
}

/// Session `id`, when it has a row.
pub fn read(conn: &Connection, id: &str) -> Result<Option<Now>> {
    one(conn, "session = ?1", &[&id])
}

/// The last session heard of in `folder` or below it, other than `id`.
pub fn before(conn: &Connection, folder: &str, id: &str) -> Result<Option<Now>> {
    // What is below a folder sorts between its name with a slash and its name
    // with the character after one. Both halves are read from the index alone.
    let which = "rowid = (SELECT rowid FROM session_now
                           WHERE (folder = ?1 OR (folder > ?1 || '/' AND folder < ?1 || '0'))
                             AND session != ?2
                           ORDER BY at DESC, session LIMIT 1)";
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

/// `did` happened in session `id`, which stands in `folder`: its row as it is
/// now, with that added. Inside the caller's transaction, so that nothing
/// another hook of the session writes meanwhile is lost.
pub fn did(conn: &Connection, id: &str, folder: &str, at: i64, did: &Did) -> Result<()> {
    crate::store::together(conn, |conn| {
        let mut now = read(conn, id)?.unwrap_or_default();
        now.session = id.to_string();
        now.folder = folder.to_string();
        // A clock that was set back does not make a session older than it was.
        now.at = now.at.max(at);
        now.state.take(did);
        write(conn, &now)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    fn at(session: &str, folder: &str, at: i64) -> Now {
        Now {
            session: session.into(),
            folder: folder.into(),
            at,
            state: State {
                files: vec![("p".into(), "src/kettle.rs".into())],
                ..Default::default()
            },
        }
    }

    #[test]
    fn a_session_is_read_as_it_was_written_and_the_one_before_it_is_found() {
        let conn = ledger();
        for (id, when) in [("a", 1), ("b", 2), ("c", 3), ("b", 4)] {
            write(&conn, &at(id, "/w", when)).unwrap();
        }
        assert_eq!(read(&conn, "b").unwrap(), Some(at("b", "/w", 4)));
        assert_eq!(read(&conn, "z").unwrap(), None);
        assert_eq!(before(&conn, "/w", "b").unwrap(), Some(at("c", "/w", 3)));
        assert_eq!(before(&conn, "/elsewhere", "b").unwrap(), None);
    }

    #[test]
    fn a_session_below_a_folder_worked_there_and_one_beside_it_did_not() {
        let conn = ledger();
        for (id, folder, when) in [
            ("here", "/w/shop", 1),
            ("below", "/w/shop/api", 2),
            ("beside", "/w/shop-old", 3),
            ("above", "/w", 4),
        ] {
            write(&conn, &at(id, folder, when)).unwrap();
        }
        let last = |asking| before(&conn, "/w/shop", asking).unwrap().unwrap().session;
        assert_eq!(last("me"), "below");
        assert_eq!(last("below"), "here");
        let plan: Vec<String> = conn
            .prepare(
                "EXPLAIN QUERY PLAN SELECT rowid FROM session_now
                  WHERE (folder = 'a' OR (folder > 'a/' AND folder < 'a0')) AND session != 'b'
                  ORDER BY at DESC, session LIMIT 1",
            )
            .unwrap()
            .query_map([], |r| r.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(!plan.iter().any(|p| p.starts_with("SCAN")), "{plan:?}");
    }

    #[test]
    fn what_two_hooks_of_one_session_did_at_once_is_all_kept() {
        let conn = ledger();
        let touched = |path: &str| Did {
            touched: vec![("p".into(), path.into())],
            given: 1,
            ..Default::default()
        };
        // Both read the row before either wrote it.
        let (_a, _b) = (read(&conn, "s").unwrap(), read(&conn, "s").unwrap());
        did(&conn, "s", "/w", 5, &touched("src/a.rs")).unwrap();
        did(&conn, "s", "/w", 4, &touched("src/b.rs")).unwrap();
        let now = read(&conn, "s").unwrap().unwrap();
        let paths: Vec<&str> = now.state.files.iter().map(|f| f.1.as_str()).collect();
        assert_eq!(paths, ["src/b.rs", "src/a.rs"]);
        assert_eq!((now.state.given, now.at), (2, 5));
        let prompted = Did {
            prompted: true,
            ..Default::default()
        };
        did(&conn, "s", "/w", 6, &prompted).unwrap();
        let now = read(&conn, "s").unwrap().unwrap();
        assert_eq!((now.state.prompts, now.state.given), (1, 0));
    }

    #[test]
    fn a_record_names_the_last_files_and_searches_once_each() {
        let mut state = State::default();
        assert_eq!(state.record(), None);
        for path in [
            "Cargo.toml",
            "src/old.rs",
            "deep/src/hook.rs",
            "src/old.rs",
            "src/hook.rs",
        ] {
            state.take(&Did {
                touched: vec![("p".into(), path.into())],
                ..Default::default()
            });
        }
        for query in ["first", "deploy key", "deploy key", "port"] {
            state.take(&Did {
                asked: Some(query.into()),
                ..Default::default()
            });
        }
        assert_eq!(
            state.record().as_deref(),
            Some("src hook src old Cargo port deploy key")
        );
    }

    #[test]
    fn a_long_reply_keeps_its_end() {
        let mut state = State::default();
        let said = format!("{} Shall I rotate the kéy?\n", "é".repeat(2000));
        state.take(&Did {
            replied: Some(said),
            ..Default::default()
        });
        assert_eq!(state.reply.chars().count(), REPLY_CHARS);
        assert!(state.reply.ends_with("Shall I rotate the kéy?"));
        assert_eq!(end("abc", 5), "abc");
        assert_eq!(end("", 5), "");
    }

    #[test]
    fn a_prompt_keeps_its_start_and_no_credential() {
        let mut state = State::default();
        let mut type_in = |text: &str| {
            state.take(&Did {
                typed: Some(text.into()),
                ..Default::default()
            });
            state.prompt.clone()
        };
        assert_eq!(type_in(" fix the kettle \n"), "fix the kettle");
        assert_eq!(type_in(" "), "fix the kettle", "nobody typed anything");
        assert_eq!(type_in(&"é".repeat(2000)).chars().count(), PROMPT_CHARS);
        let key = ["sk", "abcdefghijklmnopqrstuvwxyz0123"].join("-");
        for before in [10, PROMPT_CHARS - 12] {
            let kept = type_in(&format!(
                "{}\nOPENAI_API_KEY={key}\nend",
                "x ".repeat(before / 2)
            ));
            assert!(!kept.contains("sk-abc"), "{kept}");
        }
        // The end of a reply is kept the same way, and may begin in that line.
        for after in [10, REPLY_CHARS - 12] {
            let said = format!("so:\nOPENAI_API_KEY={key}\n{}", "x ".repeat(after / 2));
            state.take(&Did {
                replied: Some(said),
                ..Default::default()
            });
            let kept = &state.reply;
            assert!(!kept.contains("0123"), "{kept}");
        }
    }

    #[test]
    fn sessions_an_older_crag_recorded_say_where_work_stopped() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn.execute_batch(
            "DROP TABLE session_now;
             INSERT INTO session_meta (session_uuid, project, cwd, started_at, last_seen_at)
             VALUES ('old', 'shop', 'D:\\w\\shop\\', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
                    ('nowhere', 'shop', NULL, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
             INSERT INTO working_set (session_id, project, path, tool, touched_at)
             VALUES ('old', 'shop', 'a.rs', 'Edit', '2026-01-02T00:00:00.5+00:00');",
        )
        .unwrap();
        ensure(&conn).unwrap();
        let last = before(&conn, "D:/w/shop", "new").unwrap().unwrap();
        assert_eq!(last.session, "old");
        assert_eq!(
            Some(last.at),
            crate::clock::unix_seconds("2026-01-02T00:00:00Z")
        );
        assert_eq!(last.state, State::default());
        assert_eq!(read(&conn, "nowhere").unwrap(), None);
    }
}
