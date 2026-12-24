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
    /// What its last reply means, once that was read.
    pub meant: Option<Meant>,
}

/// What a reply means, as one vector ([`crate::index::meant::vector_of`]), so that the
/// next prompt need not wait for it to be read. It is made of what was said in private, so
/// it lies in the row of its session and nowhere else, only that of the last reply is
/// kept, and it goes with the row. It says which reply it is of: [`write`] keeps none that
/// is of another one than the row has, so nobody who changes or erases the reply has to
/// think of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meant {
    of: u64,
    pub vector: Vec<u8>,
}

impl Meant {
    pub fn new(reply: &str, vector: Vec<u8>) -> Meant {
        Meant {
            of: given::hash(reply.bytes()),
            vector,
        }
    }

    fn is_of(&self, reply: &str) -> bool {
        !reply.is_empty() && self.of == given::hash(reply.bytes())
    }

    fn to_bytes(&self) -> Vec<u8> {
        [&self.of.to_le_bytes(), self.vector.as_slice()].concat()
    }

    fn from_bytes(bytes: &[u8]) -> Option<Meant> {
        let (of, vector) = bytes.split_first_chunk()?;
        Some(Meant {
            of: u64::from_le_bytes(*of),
            vector: vector.into(),
        })
    }
}

/// How long what the last reply meant is kept of a session that was not heard of any more,
/// in seconds. One that is taken up later has it again with its next reply.
const MEANT_STAYS: i64 = 3 * 86_400;

/// Takes out what the last reply meant of every session that is over that long, and what
/// is of another reply than the row has: an older crag that goes on running after an update
/// changes the one and leaves the other. Writes.
pub fn let_go(conn: &Connection, now: i64) -> Result<()> {
    let have = "SELECT session, at < ?1 FROM session_now WHERE meant IS NOT NULL";
    let goes = |conn: &Connection| -> Result<Vec<String>> {
        let mut have = conn.prepare_cached(have)?;
        let rows = have.query_map([now - MEANT_STAYS], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let mut goes = Vec::new();
        for row in rows {
            let (id, is_over): (String, bool) = row?;
            if is_over || read(conn, &id)?.is_none_or(|now| now.meant.is_none()) {
                goes.push(id);
            }
        }
        Ok(goes)
    };
    if goes(conn)?.is_empty() {
        return Ok(());
    }
    crate::store::together(conn, |conn| {
        crate::index::notes::overwriting(conn, |conn| {
            let mut gone =
                conn.prepare_cached("UPDATE session_now SET meant = NULL WHERE session = ?1")?;
            for id in goes(conn)? {
                gone.execute([id])?;
            }
            Ok(())
        })
    })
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
    #[serde(skip_serializing_if = "Folds::is_none")]
    pub folds: Folds,
}

/// When the context of a session was last folded: replaced by a summary, so that nothing it
/// was given before is in front of the agent any more. And how far its transcript, where that
/// is written down, was looked through for it, in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Folds {
    /// In microseconds since 1970; 0 when nobody saw that.
    pub last: u64,
    pub looked: u64,
    /// The part before that which was too long for one look, and is yet to be looked at:
    /// where it begins and ends. Nothing where that is the same.
    pub passed: (u64, u64),
}

impl Folds {
    /// A fold was seen. None before it says anything more, so nothing passed over is
    /// looked at.
    pub fn found(&mut self, fold: Option<u64>) {
        if let Some(when) = fold {
            self.last = self.last.max(when);
            self.passed = (0, 0);
        }
    }

    fn is_none(&self) -> bool {
        *self == Folds::default()
    }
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
    /// Its transcript was looked through for a fold of its context.
    pub folds: Option<Folds>,
}

impl State {
    fn take(&mut self, did: &Did) {
        for file in did.touched.iter().filter(|f| !f.1.is_empty()) {
            first(&mut self.files, file.clone(), FILES);
        }
        if let Some(query) = did.asked.as_ref().filter(|q| !q.trim().is_empty()) {
            let query = crate::observe::scrub_lines(query, usize::MAX);
            first(&mut self.asked, query, ASKED);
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
        if let Some(folds) = did.folds {
            let last = folds.last.max(self.folds.last);
            self.folds = Folds { last, ..folds };
        }
    }

    /// Whether nothing came of the session, or only a command to the agent's own program
    /// (`/resume`, `/login`).
    fn is_only_opened(&self) -> bool {
        let prompt = self.prompt.trim();
        let is_command = prompt.strip_prefix('/').is_some_and(|command| {
            let is_named = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | ':');
            !command.is_empty() && command.chars().all(is_named)
        });
        let was_asked = !prompt.is_empty() && !is_command;
        !was_asked && self.reply.is_empty() && self.files.is_empty() && self.asked.is_empty()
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

/// The last `most` characters of `text`, kept as [`start`] keeps the first. All of it is
/// looked at: a key is known by its first line, which can be long before its last.
fn last(text: &str, most: usize) -> String {
    let kept = crate::observe::scrub_lines(text, usize::MAX);
    end(&kept, most).to_string()
}

/// The last `most` characters of `text`.
fn end(text: &str, most: usize) -> &str {
    let from = text.char_indices().rev().nth(most.saturating_sub(1));
    &text[from.map_or(0, |(i, _)| i)..]
}

/// How many sessions in which nothing was done are passed over to find one that says
/// where work stopped.
const PASSED_OVER: usize = 8;

/// The last session heard of in `folder` or below it, other than `id`, whose own folder
/// crag `may` look into. One in which nothing was done is passed over: work did not stop
/// there.
pub fn before(
    conn: &Connection,
    folder: &str,
    id: &str,
    may: &dyn Fn(&str) -> bool,
) -> Result<Option<Now>> {
    // What is below a folder sorts between its name with a slash and its name
    // with the character after one. Both halves are read from the index alone.
    let mut last = conn.prepare_cached(
        "SELECT session FROM session_now
          WHERE (folder = ?1 OR (folder > ?1 || '/' AND folder < ?1 || '0')) AND session != ?2
          ORDER BY at DESC, session LIMIT ?3",
    )?;
    let last = last.query_map(params![folder, id, PASSED_OVER as i64], |r| r.get(0))?;
    for session in last.collect::<rusqlite::Result<Vec<String>>>()? {
        let Some(mut now) = read(conn, &session)?.filter(|now| may(&now.folder)) else {
            continue;
        };
        // A session an older crag recorded has a row without words. What it said was
        // kept all the same.
        if now.state.prompt.is_empty() && now.state.reply.is_empty() {
            now.state.heard(conn, &session)?;
        }
        // Nor does the row of such a session say which files it touched.
        let mut touched =
            conn.prepare_cached("SELECT 1 FROM working_set WHERE session_id = ?1 LIMIT 1")?;
        if !now.state.is_only_opened() || touched.exists([&session])? {
            return Ok(Some(now));
        }
    }
    Ok(None)
}

/// Session `id`, when it has a row.
pub fn read(conn: &Connection, id: &str) -> Result<Option<Now>> {
    let mut stmt = conn.prepare_cached(
        "SELECT session, folder, at, state, meant FROM session_now WHERE session = ?1",
    )?;
    let row = stmt.query_row([id], |r| {
        let state: State = serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default();
        let meant = r.get_ref(4)?.as_blob_or_null()?.and_then(Meant::from_bytes);
        Ok(Now {
            session: r.get(0)?,
            folder: r.get(1)?,
            at: r.get(2)?,
            meant: meant.filter(|meant| meant.is_of(&state.reply)),
            state,
        })
    });
    Ok(row.optional()?)
}

pub fn write(conn: &Connection, now: &Now) -> Result<()> {
    let state = serde_json::to_string(&now.state)?;
    let meant = now.meant.as_ref().filter(|m| m.is_of(&now.state.reply));
    let meant = meant.map(Meant::to_bytes);
    conn.prepare_cached(
        "INSERT INTO session_now (session, folder, at, state, meant) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (session) DO UPDATE SET folder = ?2, at = ?3, state = ?4, meant = ?5",
    )?
    .execute(params![now.session, now.folder, now.at, state, meant])?;
    Ok(())
}

/// Keeps what the last reply of session `id` means, if that is still its last one. A
/// session that was forgotten meanwhile has no row, and nothing is kept of it. Whether
/// it was. Writes.
pub fn keep_meant(conn: &Connection, id: &str, meant: Meant) -> Result<bool> {
    crate::store::together(conn, |conn| {
        let Some(mut now) = read(conn, id)?.filter(|now| meant.is_of(&now.state.reply)) else {
            return Ok(false);
        };
        now.meant = Some(meant);
        write(conn, &now)?;
        Ok(true)
    })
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
            meant: None,
        }
    }

    /// A key is known by its first line, and an agent can search for one.
    #[test]
    fn a_secret_in_the_end_of_a_reply_or_in_a_search_is_not_kept() {
        let (begin, end) = ("BEGIN RSA PRIVATE KEY", "END RSA PRIVATE KEY");
        let line = "MIIEpAIBAAKCAQEA7bq1T5cVYxk9m2Zr0pWnE4sUoGh8LdQyJfRt3iXvBaNcKz6M";
        let key = format!("{line}\n").repeat(40);
        let mut state = State::default();
        let token = format!("sk-ant-{}", "a1B2".repeat(12));
        state.take(&Did {
            replied: Some(format!("Here:\n-----{begin}-----\n{key}-----{end}-----")),
            asked: Some(format!("where is {token} used")),
            ..Default::default()
        });
        assert!(!state.reply.contains(line), "{}", state.reply);
        assert!(state.reply.starts_with("Here:"), "{}", state.reply);
        assert!(!state.asked[0].contains("a1B2"), "{}", state.asked[0]);
        assert!(state.asked[0].starts_with("where is "));
    }

    #[test]
    fn the_last_session_is_not_one_of_a_folder_that_was_kept_out_later() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        for (at, id, folder) in [(1, "a", "/w"), (2, "b", "/w/acme")] {
            let said = Did {
                typed: Some("x".into()),
                replied: Some("y".into()),
                ..Default::default()
            };
            did(&conn, id, folder, at, &said).unwrap();
        }
        let last = |may: &dyn Fn(&str) -> bool| {
            let last = before(&conn, "/w", "c", may).unwrap();
            last.map(|now| now.session)
        };
        assert_eq!(last(&|_| true).as_deref(), Some("b"));
        assert_eq!(last(&|f| f != "/w/acme").as_deref(), Some("a"));
        assert_eq!(last(&|_| false), None);
    }

    #[test]
    fn a_session_is_read_as_it_was_written_and_the_one_before_it_is_found() {
        let conn = ledger();
        for (id, when) in [("a", 1), ("b", 2), ("c", 3), ("b", 4)] {
            write(&conn, &at(id, "/w", when)).unwrap();
        }
        assert_eq!(read(&conn, "b").unwrap(), Some(at("b", "/w", 4)));
        assert_eq!(read(&conn, "z").unwrap(), None);
        assert_eq!(
            before(&conn, "/w", "b", &|_| true).unwrap(),
            Some(at("c", "/w", 3))
        );
        assert_eq!(before(&conn, "/elsewhere", "b", &|_| true).unwrap(), None);
    }

    #[test]
    fn a_session_that_was_only_opened_is_not_where_work_stopped() {
        let conn = ledger();
        write(&conn, &at("worked", "/w", 1)).unwrap();
        let opened = |id: &str, when: i64, prompt: &str| Now {
            state: State {
                prompt: prompt.into(),
                ..Default::default()
            },
            ..at(id, "/w", when)
        };
        write(&conn, &opened("a", 2, "/resume")).unwrap();
        write(&conn, &opened("b", 3, " /plugin:login ")).unwrap();
        write(&conn, &opened("c", 3, "")).unwrap();
        let last = || {
            before(&conn, "/w", "new", &|_| true)
                .unwrap()
                .unwrap()
                .session
        };
        assert_eq!(last(), "worked");
        // Something was asked, though nobody answered.
        for (n, asked) in ["/review the last commit", "/", "go on"].iter().enumerate() {
            let id = format!("asked {n}");
            write(&conn, &opened(&id, 4 + n as i64, asked)).unwrap();
            assert_eq!(last(), id, "{asked}");
        }
        let mut answered = opened("answered", 9, "/review");
        answered.state.reply = "It is fine.".into();
        write(&conn, &answered).unwrap();
        assert_eq!(last(), "answered");
    }

    #[test]
    fn what_a_reply_meant_goes_with_the_reply_whoever_changes_that() {
        let conn = ledger();
        let vector = |n: u8| vec![n; 384];
        let kept = |id| read(&conn, id).unwrap().and_then(|now| now.meant);
        let raw = "SELECT COUNT(*) FROM session_now WHERE meant IS NOT NULL";
        let raw = || conn.query_row(raw, [], |r| r.get::<_, i64>(0)).unwrap();
        let replied = |reply: &str, at| {
            let what = Did {
                replied: Some(reply.into()),
                ..Default::default()
            };
            did(&conn, "s", "/w", at, &what).unwrap();
        };
        let meant = |reply: &str, n| Meant::new(reply, vector(n));
        assert!(!keep_meant(&conn, "s", meant("Shall I?", 1)).unwrap());
        assert_eq!(read(&conn, "s").unwrap(), None, "no row is made for it");
        replied("Shall I?", 1);
        assert!(!keep_meant(&conn, "s", meant("Another", 1)).unwrap());
        assert!(keep_meant(&conn, "s", meant("Shall I?", 1)).unwrap());
        assert_eq!(kept("s").unwrap().vector, vector(1));
        // What else happens leaves it.
        did(&conn, "s", "/w", 2, &Did::default()).unwrap();
        assert_eq!(kept("s").unwrap().vector, vector(1));
        replied("Done.", 3);
        assert_eq!((kept("s"), raw()), (None, 0));
        // Somebody who erases the reply and writes the row as it was read.
        assert!(keep_meant(&conn, "s", meant("Done.", 2)).unwrap());
        let mut now = read(&conn, "s").unwrap().unwrap();
        now.state.reply = String::new();
        write(&conn, &now).unwrap();
        assert_eq!((kept("s"), raw()), (None, 0));
        // An older crag, which knows nothing of the column.
        assert!(!keep_meant(&conn, "s", meant("Done.", 2)).unwrap());
        replied("Done.", 3);
        assert!(keep_meant(&conn, "s", meant("Done.", 2)).unwrap());
        let_go(&conn, 4).unwrap();
        assert_eq!(raw(), 1);
        let other = serde_json::to_string(&State {
            reply: "Done again.".into(),
            ..Default::default()
        });
        conn.execute("UPDATE session_now SET state = ?1", [other.unwrap()])
            .unwrap();
        assert_eq!((kept("s"), raw()), (None, 1));
        let_go(&conn, 4).unwrap();
        assert_eq!(raw(), 0);
        // One that is over.
        replied("Done.", 4);
        assert!(keep_meant(&conn, "s", meant("Done.", 2)).unwrap());
        let_go(&conn, 4 + MEANT_STAYS).unwrap();
        assert_eq!(raw(), 1);
        let_go(&conn, 5 + MEANT_STAYS).unwrap();
        assert_eq!((kept("s"), raw()), (None, 0));
        let now = read(&conn, "s").unwrap().unwrap();
        assert_eq!(now.state.reply, "Done.", "the rest of the row stays");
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
        let last = |asking| {
            before(&conn, "/w/shop", asking, &|_| true)
                .unwrap()
                .unwrap()
                .session
        };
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
        crate::store::schema::add_column_if_missing(&conn, "session_now", "meant", "BLOB").unwrap();
        let last = before(&conn, "D:/w/shop", "new", &|_| true)
            .unwrap()
            .unwrap();
        assert_eq!(last.session, "old");
        assert_eq!(
            Some(last.at),
            crate::clock::unix_seconds("2026-01-02T00:00:00Z")
        );
        assert_eq!(last.state, State::default());
        assert_eq!(read(&conn, "nowhere").unwrap(), None);
    }
}
