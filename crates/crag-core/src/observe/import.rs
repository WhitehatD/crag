//! Bring a Claude Code transcript into the observation stream, at the times
//! its events were seen: what a session saw before crag was attached, so a
//! machine's history is evidence from the first day, not only from install.
//!
//! A transcript is JSONL. A user line whose content is a string is the
//! operator's prompt; an assistant `tool_use` block paired with the next
//! user `tool_result` block of the same id is one tool call and what it
//! returned. Sidechains (subagents) are kept: what a subagent read is
//! evidence too.

use super::{insert, Observation, Seen};
use crate::index::seen::{newest, Which};
use anyhow::Result;
use rusqlite::Connection;
use serde_json::Value;
use std::collections::HashMap;
use std::io::BufRead;

/// How many observations one transcript produced, and how many lines could
/// not be read as JSON.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Imported {
    pub observations: usize,
    pub unreadable: usize,
}

/// Read `path` and append what it saw, each event at its own timestamp. A
/// transcript already imported is imported again only if the caller asks:
/// the stream has no notion of a duplicate, so [`imported_before`] is how a
/// caller keeps it idempotent.
///
/// What a user line said, and who wrote it, is read by `record`: the
/// harness's declaration of its transcripts ([`super::author::Record`]).
pub fn transcript(
    conn: &Connection,
    path: &std::path::Path,
    record: &super::author::Record,
) -> Result<Imported> {
    let file = std::fs::File::open(path)?;
    let mut out = Imported::default();
    let mut calls: HashMap<String, (String, Option<String>, Value)> = HashMap::new();
    crate::store::together(conn, |conn| {
        for line in std::io::BufReader::new(file).lines() {
            let Ok(line) = line else { continue };
            let Ok(o) = serde_json::from_str::<Value>(&line) else {
                out.unreadable += 1;
                continue;
            };
            let (Some(at), Some(cwd)) = (o["timestamp"].as_str(), o["cwd"].as_str()) else {
                continue;
            };
            let session = o["sessionId"].as_str().map(str::to_string);
            let content = &o["message"]["content"];
            // Every user turn is kept, with who the transcript says wrote it: a
            // harness's own turn is recorded as that harness's, never dropped or
            // judged by its words.
            for (_, prompt, said_by) in super::author::line_turns(&o, record) {
                let obs = Observation {
                    said_by,
                    folder: cwd.into(),
                    project: None,
                    harness: Some("claude-code".into()),
                    session_id: session.clone(),
                    seen: Seen::Message,
                    tool: None,
                    subject: None,
                    text: prompt,
                };
                out.observations += usize::from(insert(conn, &obs, at)?.is_some());
            }
            match (o["type"].as_str(), content) {
                (Some("assistant"), Value::Array(blocks)) => {
                    for b in blocks.iter().filter(|b| b["type"] == "tool_use") {
                        let (Some(id), Some(name)) = (b["id"].as_str(), b["name"].as_str()) else {
                            continue;
                        };
                        calls.insert(
                            id.to_string(),
                            (name.to_string(), session.clone(), b["input"].clone()),
                        );
                    }
                }
                (Some("user"), Value::Array(blocks)) => {
                    for b in blocks.iter().filter(|b| b["type"] == "tool_result") {
                        let Some((tool, session, input)) =
                            b["tool_use_id"].as_str().and_then(|id| calls.remove(id))
                        else {
                            continue;
                        };
                        if tool.starts_with("mcp__crag__") {
                            continue;
                        }
                        let subject = ["file_path", "command", "path", "pattern", "url", "query"]
                            .iter()
                            .find_map(|k| input[*k].as_str())
                            .map(str::to_string);
                        let text = match tool.as_str() {
                            // What an edit or a write put in the file is what it says.
                            "Edit" | "MultiEdit" => {
                                input["new_string"].as_str().unwrap_or("").to_string()
                            }
                            "Write" => input["content"].as_str().unwrap_or("").to_string(),
                            _ => result_text(&b["content"]),
                        };
                        let text = if tool == "Read" {
                            strip_line_numbers(&text)
                        } else {
                            text
                        };
                        let obs = Observation {
                            folder: cwd.into(),
                            project: None,
                            harness: Some("claude-code".into()),
                            session_id: session,
                            seen: Seen::Tool,
                            said_by: None,
                            tool: Some(tool),
                            subject,
                            text,
                        };
                        out.observations += usize::from(insert(conn, &obs, at)?.is_some());
                    }
                }
                _ => {}
            }
        }
        Ok(out)
    })
}

/// Whether the stream already holds anything from `session`.
pub fn imported_before(conn: &Connection, session: &str) -> Result<bool> {
    let mut any = false;
    let which = Which {
        session: Some(session),
        ..Default::default()
    };
    newest(conn, &which, |_| {
        any = true;
        Ok(false)
    })?;
    Ok(any)
}

fn result_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|x| x["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// A `Read` result as the file says it: Claude Code prefixes each line with
/// its number and a tab (or an arrow).
fn strip_line_numbers(text: &str) -> String {
    text.lines()
        .map(|l| {
            let t = l.trim_start();
            let digits = t.chars().take_while(char::is_ascii_digit).count();
            if digits > 0 {
                let rest = &t[digits..];
                rest.strip_prefix('\t')
                    .or_else(|| rest.strip_prefix('→'))
                    .unwrap_or(l)
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A user line's text and author, the way Claude Code writes them.
    const USER_LINES: crate::observe::author::Record = {
        use crate::observe::author::{Record, Said, Session, Shape, Text};
        Record {
            kept_in: &[],
            path_at: &[],
            turn_at: &[],
            stores: &[],
            session: Session::EachLine("sessionId"),
            timestamp_at: "timestamp",
            shapes: &[Shape {
                when: &[("type", "user")],
                turn_at: Some("promptId"),
                text: Text::Blocks {
                    at: "message.content",
                    kind: Some(("type", "text")),
                    text_at: "text",
                },
                said: Said {
                    flags: &[],
                    kind_at: &["origin.kind"],
                    person: &["human"],
                    fixed: None,
                },
            }],
        }
    };

    #[test]
    fn a_transcript_becomes_prompts_and_tool_results_at_their_own_times() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let dir = std::env::temp_dir().join(format!("crag-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.jsonl");
        let lines = [
            serde_json::json!({"type":"user","timestamp":"2026-10-01T10:00:00Z","cwd":"D:/w/crag","sessionId":"s",
                "origin":{"kind":"human"},"message":{"content":"what port does it use"}}),
            serde_json::json!({"type":"assistant","timestamp":"2026-10-01T10:00:01Z","cwd":"D:/w/crag","sessionId":"s",
                "message":{"content":[{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"D:/w/crag/a.rs"}}]}}),
            serde_json::json!({"type":"user","timestamp":"2026-10-01T10:00:02Z","cwd":"D:/w/crag","sessionId":"s",
                "message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"     1\tconst PORT: u16 = 8786;"}]}}),
        ];
        std::fs::write(&path, lines.map(|l| l.to_string()).join("\n")).unwrap();
        let got = transcript(&conn, &path, &USER_LINES).unwrap();
        assert_eq!(got.observations, 2);
        let said_by: Option<String> = conn
            .query_row(
                "SELECT said_by FROM observations WHERE seen = 'message'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(said_by.as_deref(), Some(crate::observe::OPERATOR));
        assert!(imported_before(&conn, "s").unwrap());
        let (at, text): (String, String) = conn
            .query_row(
                "SELECT seen_at, text FROM observations WHERE tool = 'Read'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(at, "2026-10-01T10:00:02Z");
        assert_eq!(text, "const PORT: u16 = 8786;");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
