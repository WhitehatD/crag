//! Where a note came from: the tool and the session that saved it.
//!
//! `note_origin` keeps both until the note is signed, when they go into what is
//! signed; from then on neither changes here. The session is only named: its
//! record stays on the machine where it ran.

use crate::store::stamp::parse_iso_micros;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

/// Record the session that saved note `id`, said by that session's hook after
/// the save. The first session said is kept, and a signed note is left as it
/// is.
pub fn record_session(conn: &Connection, id: i64, session: &str) -> Result<()> {
    conn.execute(
        "UPDATE note_origin SET session_id = ?2
          WHERE note_id = ?1 AND session_id IS NULL AND entry IS NULL",
        params![id, session],
    )?;
    Ok(())
}

/// Record the tool a note was saved from, said by the save's caller. A signed
/// note is left as it is.
pub fn record_harness(conn: &Connection, id: i64, harness: &str) -> Result<()> {
    conn.execute(
        "UPDATE note_origin SET harness = ?2
          WHERE note_id = ?1 AND harness IS NULL AND entry IS NULL",
        params![id, harness],
    )?;
    Ok(())
}

/// This machine's name: the computer name, else the host name, else nothing.
/// Read once per process.
pub fn this_machine() -> Option<String> {
    static NAME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    NAME.get_or_init(read_machine).clone()
}

fn read_machine() -> Option<String> {
    let name = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        })?;
    let name: String = name.trim().chars().take(64).collect();
    (!name.is_empty()).then_some(name)
}

/// One crag save a harness's transcript records: the note number its reply
/// named, the session that made it, and when the reply came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedIn {
    pub note: i64,
    pub session: String,
    pub harness: &'static str,
    pub at: String,
}

/// `N` from a save's reply, `Saved #N in ...`.
fn saved_number(reply: &str) -> Option<i64> {
    let at = reply.find("Saved #")? + "Saved #".len();
    let digits: String = reply[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    reply[at + digits.len()..]
        .starts_with(" in ")
        .then(|| digits.parse().ok())
        .flatten()
}

/// Every crag save in a Claude Code transcript: a `tool_use` of a tool named
/// `...crag__save`, matched by its id to the `tool_result` that answered it.
/// A `Saved #N` anywhere else (quoted, read from a file) is not a save.
pub fn saves_in_claude_code(transcript: &str) -> Vec<SavedIn> {
    let mut calls = std::collections::HashSet::new();
    let mut out = Vec::new();
    for line in transcript.lines() {
        if !line.contains("crag__save") && !line.contains("Saved #") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        for item in v["message"]["content"].as_array().into_iter().flatten() {
            match item["type"].as_str() {
                Some("tool_use")
                    if item["name"]
                        .as_str()
                        .is_some_and(|n| n.ends_with("crag__save")) =>
                {
                    if let Some(id) = item["id"].as_str() {
                        calls.insert(id.to_string());
                    }
                }
                Some("tool_result")
                    if item["tool_use_id"]
                        .as_str()
                        .is_some_and(|id| calls.contains(id)) =>
                {
                    let text = match &item["content"] {
                        serde_json::Value::String(s) => s.clone(),
                        c => c
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|p| p["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n"),
                    };
                    if let (Some(note), Some(session), Some(at)) = (
                        saved_number(&text),
                        v["sessionId"].as_str(),
                        v["timestamp"].as_str(),
                    ) {
                        out.push(SavedIn {
                            note,
                            session: session.to_string(),
                            harness: "claude-code",
                            at: at.to_string(),
                        });
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// Every crag save in a Codex rollout: an `McpToolCall` to server `crag`,
/// tool `save`, with the reply it got.
pub fn saves_in_codex(rollout: &str) -> Vec<SavedIn> {
    let mut out = Vec::new();
    for line in rollout.lines() {
        if !line.contains("McpToolCall") || !line.contains("Saved #") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let item = &v["payload"]["item"];
        if item["type"] != "McpToolCall" || item["server"] != "crag" || item["tool"] != "save" {
            continue;
        }
        let text: String = item["result"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if let (Some(note), Some(session), Some(at)) = (
            saved_number(&text),
            v["payload"]["thread_id"].as_str(),
            v["timestamp"].as_str(),
        ) {
            out.push(SavedIn {
                note,
                session: session.to_string(),
                harness: "codex",
                at: at.to_string(),
            });
        }
    }
    out
}

/// How far a save's reply may be from the note's own save time and still be
/// the save of that note: a reply from a save into another ledger (a copy, a
/// benchmark) names a number this ledger gave a different note at another
/// time. In microseconds.
pub const SAVE_REPLY_GAP: u64 = 120_000_000;

/// Give each note a transcript says was saved, and that has no session yet and
/// is not signed, the session and tool that saved it. Returns how many notes
/// were given one.
pub fn fill_sessions(conn: &Connection, found: &[SavedIn]) -> Result<usize> {
    let mut saved_at = conn.prepare(
        "SELECT i.created_at FROM note_origin o JOIN insights i ON i.id = o.note_id
          WHERE o.note_id = ?1 AND o.session_id IS NULL AND o.entry IS NULL",
    )?;
    let mut filled = 0;
    for f in found {
        let saved: Option<Option<String>> =
            saved_at.query_row([f.note], |r| r.get(0)).optional()?;
        let (Some(saved), Some(reply)) = (
            saved.flatten().as_deref().and_then(parse_iso_micros),
            parse_iso_micros(&f.at),
        ) else {
            continue;
        };
        if saved.abs_diff(reply) > SAVE_REPLY_GAP {
            continue;
        }
        record_session(conn, f.note, &f.session)?;
        record_harness(conn, f.note, f.harness)?;
        filled += 1;
    }
    Ok(filled)
}

/// What `jobs_done` says once this machine's transcripts were asked for the
/// sessions of the notes older than the record, or there was nothing to ask.
/// Migration 63 says it of a ledger without such notes.
pub(crate) const SETTLED: &str = "sessions_from_transcripts";

/// Whether notes that were saved before crag kept their session still wait to be
/// given it. Nothing can be added to a note once it is signed, so until then
/// [`crate::record::enter`] signs none, whoever asks.
pub fn awaits_sessions(conn: &Connection) -> Result<bool> {
    let settled = "SELECT 1 FROM jobs_done WHERE name = ?1";
    if conn.prepare_cached(settled)?.exists([SETTLED])? {
        return Ok(false);
    }
    let old = "SELECT 1 FROM note_origin
                WHERE entry IS NULL AND held IS NULL AND session_id IS NULL";
    Ok(conn.prepare_cached(old)?.exists([])?)
}

/// Gives old notes the sessions that transcripts show ([`fill_sessions`]), and
/// lets everything be signed: a ledger waits for this once.
pub fn settle_sessions(conn: &Connection, found: &[SavedIn]) -> Result<usize> {
    let change = crate::record::begin(conn)?;
    let filled = fill_sessions(&change, found)?;
    change.execute(
        "INSERT OR IGNORE INTO jobs_done (name, done_at) VALUES (?1, ?2)",
        [SETTLED, &crate::store::stamp::utcnow_iso()],
    )?;
    change.commit()?;
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::NewNote;

    #[test]
    fn only_a_reply_to_a_crag_save_names_the_session_that_saved_a_note() {
        let cc = [
            r#"{"type":"assistant","sessionId":"S1","timestamp":"2026-12-21T10:00:00Z","message":{"content":[{"type":"tool_use","id":"t1","name":"mcp__crag__save","input":{}}]}}"#,
            r#"{"type":"user","sessionId":"S1","timestamp":"2026-12-21T10:00:01Z","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"Saved #42 in crag. Recorded: ..."}]}]}}"#,
            r#"{"type":"user","sessionId":"S1","timestamp":"2026-12-21T10:05:00Z","message":{"content":[{"type":"tool_result","tool_use_id":"t9","content":"cat notes.txt: Saved #43 in crag."}]}}"#,
        ]
        .join("\n");
        assert_eq!(
            saves_in_claude_code(&cc),
            vec![SavedIn {
                note: 42,
                session: "S1".into(),
                harness: "claude-code",
                at: "2026-12-21T10:00:01Z".into()
            }]
        );
        let codex = r#"{"timestamp":"2026-12-17T23:21:56.348Z","type":"event_msg","payload":{"type":"item_completed","thread_id":"T1","item":{"type":"McpToolCall","server":"crag","tool":"save","result":{"content":[{"type":"text","text":"Saved #6466 in hesperus."}]}}}}"#;
        assert_eq!(saves_in_codex(codex)[0].note, 6466);
        assert_eq!(saves_in_codex(codex)[0].session, "T1");
        assert_eq!(saved_number("Saved #12 in x"), Some(12));
        assert_eq!(saved_number("Saved #12."), None);
    }

    /// The tool and the session recorded for note `id`.
    fn from(conn: &Connection, id: i64) -> (Option<String>, Option<String>) {
        conn.query_row(
            "SELECT harness, session_id FROM note_origin WHERE note_id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    }

    /// A ledger with one note, saved at 10:00.
    fn ledger() -> (Connection, i64) {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let id = crate::recall::save_note(
            &conn,
            &NewNote {
                story: "a story",
                project: Some("p"),
                note_type: "decision",
                ..NewNote::default()
            },
        )
        .unwrap();
        conn.execute(
            "UPDATE insights SET created_at = '2026-12-21T10:00:00.000000+00:00' WHERE id = ?1",
            [id],
        )
        .unwrap();
        (conn, id)
    }

    #[test]
    fn a_reply_far_from_the_note_s_save_time_is_another_ledger_s_note() {
        let (conn, id) = ledger();
        let reply = |at: &str| SavedIn {
            note: id,
            session: "S1".into(),
            harness: "claude-code",
            at: at.into(),
        };
        assert_eq!(
            fill_sessions(&conn, &[reply("2026-12-21T11:00:00Z")]).unwrap(),
            0
        );
        assert_eq!(from(&conn, id), (None, None));
        let near = reply("2026-12-21T10:00:01.5Z");
        assert_eq!(
            fill_sessions(&conn, std::slice::from_ref(&near)).unwrap(),
            1
        );
        assert_eq!(
            from(&conn, id),
            (Some("claude-code".into()), Some("S1".into()))
        );
        assert_eq!(
            fill_sessions(&conn, &[near]).unwrap(),
            0,
            "a session is given once"
        );
    }

    #[test]
    fn the_first_session_said_is_kept() {
        let (conn, id) = ledger();
        record_harness(&conn, id, "codex").unwrap();
        record_session(&conn, id, "s1").unwrap();
        record_harness(&conn, id, "claude-code").unwrap();
        record_session(&conn, id, "s2").unwrap();
        assert_eq!(from(&conn, id), (Some("codex".into()), Some("s1".into())));
    }

    #[test]
    fn a_signed_note_is_given_no_tool_and_no_session() {
        let (conn, id) = ledger();
        conn.execute("UPDATE note_origin SET entry = 1 WHERE note_id = ?1", [id])
            .unwrap();
        record_harness(&conn, id, "codex").unwrap();
        record_session(&conn, id, "s1").unwrap();
        let near = SavedIn {
            note: id,
            session: "S1".into(),
            harness: "claude-code",
            at: "2026-12-21T10:00:01Z".into(),
        };
        assert_eq!(fill_sessions(&conn, &[near]).unwrap(), 0);
        assert_eq!(from(&conn, id), (None, None));
    }
}
