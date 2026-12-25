//! Where a note came from: the tool and the session that saved it.
//!
//! `note_origin` keeps both until the note is signed, when they go into what is
//! signed; from then on neither changes here. The session is only named: its
//! record stays on the machine where it ran.

use crate::store::stamp::parse_iso_micros;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use std::io::{BufRead, Read};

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
        .or_else(host_name)?;
    let name: String = name.trim().chars().take(64).collect();
    (!name.is_empty()).then_some(name)
}

/// The host name as the system has it. No program is started for it: every hook asks, and
/// one that hangs would hold them all.
#[cfg(unix)]
fn host_name() -> Option<String> {
    let mut name = [0u8; 256];
    // SAFETY: the system writes at most as many bytes as it is told there is room for.
    let failed = unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len()) } != 0;
    // One that is cut short may come without the zero at its end.
    let name = name.split(|b| *b == 0).next()?;
    (!failed).then(|| String::from_utf8_lossy(name).into_owned())
}

/// Windows gives every process `COMPUTERNAME`.
#[cfg(not(unix))]
fn host_name() -> Option<String> {
    None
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

/// The longest line of a transcript that is looked at. A save and its reply are
/// far below it. What is longer is an image or a whole file somebody read.
const LINE_MAX: usize = 4 << 20;

/// Gives `f` each line of a transcript. It holds one of them at a time, however
/// long the transcript is: months of work are more than a small machine has
/// memory. A line that is too long or no text is passed over, and what cannot be
/// read ends it.
fn each_line(mut transcript: impl BufRead, mut f: impl FnMut(&str)) {
    let mut line = Vec::new();
    loop {
        line.clear();
        let most = LINE_MAX as u64;
        match transcript.by_ref().take(most).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(LINE_MAX) if !line.ends_with(b"\n") => {
                if transcript.skip_until(b'\n').is_err() {
                    return;
                }
            }
            Ok(_) => {
                if let Ok(line) = std::str::from_utf8(&line) {
                    f(line);
                }
            }
        }
    }
}

/// Every crag save in a Claude Code transcript: a `tool_use` of a tool named
/// `...crag__save`, matched by its id to the `tool_result` that answered it.
/// A `Saved #N` anywhere else (quoted, read from a file) is not a save.
pub fn saves_in_claude_code(transcript: impl BufRead) -> Vec<SavedIn> {
    let mut calls = std::collections::HashSet::new();
    let mut out = Vec::new();
    each_line(transcript, |line| {
        if !line.contains("crag__save") && !line.contains("Saved #") {
            return;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            return;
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
    });
    out
}

/// Every crag save in a Codex rollout: an `McpToolCall` to server `crag`,
/// tool `save`, with the reply it got.
pub fn saves_in_codex(rollout: impl BufRead) -> Vec<SavedIn> {
    let mut out = Vec::new();
    each_line(rollout, |line| {
        if !line.contains("McpToolCall") || !line.contains("Saved #") {
            return;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            return;
        };
        let item = &v["payload"]["item"];
        if item["type"] != "McpToolCall" || item["server"] != "crag" || item["tool"] != "save" {
            return;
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
    });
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
            saves_in_claude_code(cc.as_bytes()),
            vec![SavedIn {
                note: 42,
                session: "S1".into(),
                harness: "claude-code",
                at: "2026-12-21T10:00:01Z".into()
            }]
        );
        let codex = r#"{"timestamp":"2026-12-17T23:21:56.348Z","type":"event_msg","payload":{"type":"item_completed","thread_id":"T1","item":{"type":"McpToolCall","server":"crag","tool":"save","result":{"content":[{"type":"text","text":"Saved #6466 in harbor."}]}}}}"#;
        assert_eq!(saves_in_codex(codex.as_bytes())[0].note, 6466);
        assert_eq!(saves_in_codex(codex.as_bytes())[0].session, "T1");
        assert_eq!(saved_number("Saved #12 in x"), Some(12));
        assert_eq!(saved_number("Saved #12."), None);
    }

    /// However long a transcript is, one line of it is held at a time, and never
    /// one that is longer than a save can be.
    #[test]
    fn a_transcript_is_read_a_line_at_a_time_and_a_huge_line_not_at_all() {
        let call = r#"{"sessionId":"S1","timestamp":"2026-12-21T10:00:00Z","message":{"content":[{"type":"tool_use","id":"t1","name":"mcp__crag__save","input":{}}]}}"#;
        let reply = |n: u32| {
            format!(
                r#"{{"sessionId":"S1","timestamp":"2026-12-21T10:00:01Z","message":{{"content":[{{"type":"tool_result","tool_use_id":"t1","content":"Saved #{n} in crag."}}]}}}}"#
            )
        };
        // Longer than the most, just as long, and one byte below it, each with
        // something in it that looks like a save.
        let filled = |size: usize| {
            let line = reply(7);
            line.replacen(
                "Saved",
                &format!("{}Saved", "x".repeat(size - line.len())),
                1,
            )
        };
        let mut transcript = Vec::new();
        for line in [
            call.to_string(),
            reply(1),
            filled(3 * LINE_MAX),
            reply(2),
            filled(LINE_MAX),
            reply(3),
            filled(LINE_MAX - 1),
        ] {
            transcript.extend(line.as_bytes());
            transcript.push(b'\n');
        }
        transcript.extend(b"\xff\xfe Saved #8 in crag\n");
        // The last line need not end.
        transcript.extend(reply(4).as_bytes());
        let saves = saves_in_claude_code(&transcript[..]);
        let found: Vec<i64> = saves.iter().map(|saved| saved.note).collect();
        assert_eq!(found, [1, 2, 3, 7, 4]);

        let mut longest = 0;
        let mut lines = 0;
        each_line(&transcript[..], |line| {
            longest = longest.max(line.len());
            lines += 1;
        });
        assert_eq!((longest, lines), (LINE_MAX, 6));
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

    #[cfg(target_os = "linux")]
    #[test]
    fn the_host_name_is_the_one_the_system_has() {
        let kept = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap();
        assert_eq!(host_name().unwrap(), kept.trim());
    }
}
