//! The log of what each tool call did, and the files it touched: part of
//! everything a session saw. Recorded by the post-tool hook, read to follow
//! one conversation across the ids a harness gave it.

use crate::store::stamp::{utc_iso_days_ago, utcnow_iso};
use anyhow::Result;
use rusqlite::{params, Connection};

/// How long a recorded tool call is kept.
pub const RETENTION_DAYS: u64 = 30;

/// Characters kept of one call's subject.
pub const SUBJECT_CAP: usize = 500;

/// One recorded tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    pub seq: i64,
    pub tool: String,
    pub subject: Option<String>,
    /// When it was recorded, as stored; `None` where the log kept no time.
    pub at: Option<String>,
    /// Whether it succeeded; `None` where the harness did not say.
    pub ok: Option<bool>,
}

/// Append one call to a session's log, and return its sequence number.
///
/// The sequence is allocated inside the same statement that inserts, so two
/// hooks for one session firing at once cannot be handed the same number. The
/// first call of a session also sweeps rows older than [`RETENTION_DAYS`] — at
/// most once per session, over an indexed column.
pub fn record_call(
    conn: &Connection,
    session_id: &str,
    project: Option<&str>,
    tool: &str,
    subject: Option<&str>,
    ok: Option<bool>,
) -> Result<i64> {
    // What the reading of the first notes hands over is not kept a second time.
    let subject = subject
        .map(|s| match crate::first::reads::is_call(s) {
            true => "crag first-notes",
            false => s,
        })
        .map(|s| crate::read::redact::scrub_capped(s, SUBJECT_CAP))
        .filter(|s| !s.is_empty());
    conn.execute(
        "INSERT INTO tool_calls (session_id, project, seq, tool, subject, at, ok)
         SELECT ?1, ?2, COALESCE(MAX(seq), 0) + 1, ?3, ?4, ?5, ?6
           FROM tool_calls WHERE session_id = ?1",
        params![session_id, project, tool, subject, utcnow_iso(), ok],
    )?;
    let seq: i64 = conn.query_row(
        "SELECT seq FROM tool_calls WHERE id = ?1",
        [conn.last_insert_rowid()],
        |r| r.get(0),
    )?;
    if seq == 1 {
        conn.execute(
            "DELETE FROM tool_calls WHERE at < ?1",
            [utc_iso_days_ago(RETENTION_DAYS)],
        )?;
    }
    Ok(seq)
}

/// What one tool call left behind: the call itself, for the session's tool
/// log, and what it touched, for the working set. The post-tool hook builds
/// it; the daemon (or the hook itself, when no daemon answers) records it
/// with [`record_touch`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Touch {
    pub session_id: String,
    /// The call, logged under `project` — `None` for a session whose calls
    /// are not logged.
    #[serde(default)]
    pub call: Option<LoggedCall>,
    #[serde(default)]
    pub touched: Vec<Touched>,
}

/// One call as the tool log records it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LoggedCall {
    #[serde(default)]
    pub project: Option<String>,
    pub tool: String,
    #[serde(default)]
    pub subject: Option<String>,
    /// Whether the call succeeded; `None` where the harness does not say.
    #[serde(default)]
    pub ok: Option<bool>,
}

/// One `working_set` row: a repo-relative, forward-slash path the session
/// touched, or `""` for a call that reached a project without a path.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Touched {
    #[serde(default)]
    pub project: Option<String>,
    pub path: String,
    pub tool: String,
}

impl Touch {
    pub fn is_empty(&self) -> bool {
        self.call.is_none() && self.touched.is_empty()
    }
}

/// Record one [`Touch`] in one transaction: the call appended to the tool log
/// ([`record_call`]), then one `working_set` row per touched path that names
/// its project, all stamped now. A touched path with no project is dropped:
/// no check and no recall can ever key on it.
pub fn record_touch(conn: &Connection, touch: &Touch) -> Result<()> {
    crate::store::atomically(conn, |tx| {
        if let Some(call) = &touch.call {
            record_call(
                tx,
                &touch.session_id,
                call.project.as_deref(),
                &call.tool,
                call.subject.as_deref(),
                call.ok,
            )?;
        }
        let now = utcnow_iso();
        for t in touch
            .touched
            .iter()
            .filter(|t| t.project.as_deref().is_some_and(|p| !p.is_empty()))
        {
            tx.execute(
                "INSERT INTO working_set (session_id, project, path, tool, touched_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![touch.session_id, t.project, t.path, t.tool, now],
            )?;
        }
        Ok(())
    })
}

/// The most ids one conversation is followed through.
const CONVERSATION_MAX_IDS: usize = 32;

/// Every session id that names the same conversation as `session_id`,
/// `session_id` first.
///
/// `session_meta.continues` links an id to the one it continues; the links
/// are followed in both directions, transitively, up to
/// [`CONVERSATION_MAX_IDS`] ids. An id with no links is a conversation of one.
pub fn conversation(conn: &Connection, session_id: &str) -> Result<Vec<String>> {
    let mut ids = vec![session_id.to_string()];
    let mut next = 0;
    let mut stmt = conn.prepare(
        "SELECT continues FROM session_meta
          WHERE session_uuid = ?1 AND continues IS NOT NULL AND continues != ''
         UNION
         SELECT session_uuid FROM session_meta WHERE continues = ?1",
    )?;
    while next < ids.len() && ids.len() < CONVERSATION_MAX_IDS {
        let linked = stmt
            .query_map([&ids[next]], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in linked {
            if !ids.contains(&id) && ids.len() < CONVERSATION_MAX_IDS {
                ids.push(id);
            }
        }
        next += 1;
    }
    Ok(ids)
}

/// `?N, ?N+1, …` for `n` placeholders starting at `first`.
fn placeholders(first: usize, n: usize) -> String {
    (first..first + n)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Every call one conversation made in `project`, in the order they were
/// recorded: the calls of `session_id` and of every id linked to it
/// ([`conversation`]). Each call keeps the `seq` its own id gave it.
pub fn calls_of(conn: &Connection, project: &str, session_id: &str) -> Result<Vec<ToolCall>> {
    let ids = conversation(conn, session_id)?;
    let sql = format!(
        "SELECT seq, tool, subject, at, ok FROM tool_calls
          WHERE project = ?1 AND session_id IN ({}) ORDER BY id",
        placeholders(2, ids.len())
    );
    let mut stmt = conn.prepare(&sql)?;
    let args = std::iter::once(project.to_string()).chain(ids);
    let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
        Ok(ToolCall {
            seq: r.get(0)?,
            tool: r.get(1)?,
            subject: r.get(2)?,
            at: r.get(3)?,
            ok: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}
