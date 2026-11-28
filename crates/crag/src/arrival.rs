//! A session's first prompt: the session is recorded, and a resumed
//! conversation is linked to the one it continues. Nothing else is decided
//! here: a note carries no checks, so nothing is reconciled on arrival.

use anyhow::Result;
use crag_core::store::stamp::Session;

/// What the prompt hook sends when a session's first prompt arrives.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct FirstPrompt {
    /// The harness's id for the session.
    pub session: String,
    /// The projects the prompt stands in, innermost first.
    #[serde(default)]
    pub projects: Vec<String>,
    /// The root of the repository the prompt stands in.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Why the session started, when the harness's prompt payload says
    /// (`resume`, `startup`).
    #[serde(default)]
    pub source: Option<String>,
}

/// How soon after another session's last tool call a resumed session is
/// taken to continue it.
const RESUME_WINDOW_SECS: u64 = 30;

/// A session's first prompt: record the session in `session_meta`, with the
/// conversation it continues when its payload says it resumed one. Recorded
/// once: a second call for the same session changes nothing.
pub fn first_prompt(
    app: &crate::daemon::Engine,
    caller: &Session,
    body: &FirstPrompt,
) -> Result<()> {
    let Some(project) = body.projects.first() else {
        return Ok(());
    };
    let now = crag_core::store::stamp::utcnow_iso();
    let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
    let inserted = conn.execute(
        "INSERT INTO session_meta (session_uuid, project, cwd, started_at, last_seen_at, source)
         VALUES (?1, ?2, ?3, ?4, ?4, ?5)
         ON CONFLICT(session_uuid) DO NOTHING",
        rusqlite::params![
            body.session,
            project,
            body.cwd,
            now,
            caller.harness.as_deref().unwrap_or("unknown"),
        ],
    )?;
    if inserted > 0 && body.source.as_deref() == Some("resume") {
        link_resumed(&conn, &body.session, project, caller.harness.as_deref())?;
    }
    Ok(())
}

/// Record `session` as continuing the session of the same harness whose
/// last tool call in `project` came in the last [`RESUME_WINDOW_SECS`], so
/// every reader of "this session" ([`tool_log::conversation`]) sees both ids
/// as one. Measured on Claude Code (2026-10-01): a process that resumed
/// another conversation went on under the resumed conversation's id while
/// the harness kept the first. Nothing is linked when no session of the
/// harness is that recent.
fn link_resumed(
    conn: &rusqlite::Connection,
    session: &str,
    project: &str,
    harness: Option<&str>,
) -> Result<()> {
    use rusqlite::OptionalExtension;
    let since = crag_core::store::stamp::utc_iso_seconds_ago(RESUME_WINDOW_SECS);
    let ended: Option<String> = conn
        .query_row(
            "SELECT t.session_id FROM tool_calls t
               JOIN session_meta m ON m.session_uuid = t.session_id
              WHERE t.project = ?1 AND t.session_id != ?2 AND m.source = ?3 AND t.at >= ?4
              ORDER BY t.id DESC LIMIT 1",
            rusqlite::params![project, session, harness.unwrap_or("unknown"), since],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(ended) = ended {
        conn.execute(
            "UPDATE session_meta SET continues = ?2 WHERE session_uuid = ?1",
            rusqlite::params![session, ended],
        )?;
    }
    Ok(())
}
