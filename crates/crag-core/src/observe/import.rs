//! Bring a Claude Code transcript into the observation stream, at the times
//! its events were seen: what a session saw before crag was attached, so a
//! machine's history is evidence from the first day, not only from install.
//!
//! A transcript is JSONL. A user line whose content is a string is the
//! operator's prompt; an assistant `tool_use` block paired with the next
//! user `tool_result` block of the same id is one tool call and what it
//! returned. Sidechains (subagents) are kept: what a subagent read is
//! evidence too.

use super::{insert, Observation, Seen, OPERATOR};
use crate::keep::{self, Moment, Past, Rules, Said};
use anyhow::Result;
use rusqlite::Connection;
use serde_json::Value;
use std::collections::HashMap;
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// How many observations one transcript produced, and how many lines could
/// not be read as JSON.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Imported {
    pub observations: usize,
    pub unreadable: usize,
}

/// Read the transcripts at `paths` and append what they saw, each event at its own
/// timestamp. A transcript already imported is imported again only if the caller asks:
/// the stream has no notion of a duplicate, so [`imported_before`] is how a caller
/// keeps it idempotent.
///
/// What a user line said, and who wrote it, is read by `record`: the harness's
/// declaration of its transcripts ([`super::author::Record`]).
///
/// What crag was told to leave alone is left out ([`Past`]): folders it is kept out
/// of, what happened in a pause, and what was forgotten. That is decided over all files
/// at once, with the lines of all of them in the order they were written. A subagent
/// has a file of its own, and what it read in such a folder comes back in the file of
/// the session it worked for.
pub fn transcripts(
    conn: &Connection,
    paths: &[PathBuf],
    record: &super::author::Record,
    rules: &Rules,
) -> Result<Imported> {
    let mut past = Past::new(rules);
    let mut out = Imported::default();
    let mut calls: Calls = HashMap::new();
    let tx = conn.unchecked_transaction()?;
    let mut lines = Lines::of(paths)?;
    while let Some(o) = lines.next() {
        out.observations += line(&tx, &o, record, &mut past, &mut calls)?;
    }
    out.unreadable = lines.unreadable;
    tx.commit()?;
    Ok(out)
}

/// [`transcripts`] for one file.
pub fn transcript(
    conn: &Connection,
    path: &Path,
    record: &super::author::Record,
    rules: &Rules,
) -> Result<Imported> {
    transcripts(conn, &[path.into()], record, rules)
}

/// The lines of some transcripts in the order of their times. A file is opened when
/// its first line is next and closed after its last.
struct Lines {
    /// Not begun yet, the one that begins last first.
    waiting: Vec<(u64, PathBuf)>,
    open: Vec<Open>,
    unreadable: usize,
}

struct Open {
    lines: std::io::Lines<std::io::BufReader<std::fs::File>>,
    /// The line that is next, and its time.
    next: (u64, Value),
}

impl Lines {
    fn of(paths: &[PathBuf]) -> Result<Lines> {
        let mut lines = Lines {
            waiting: Vec::new(),
            open: Vec::new(),
            unreadable: 0,
        };
        for path in paths {
            let mut unread = 0;
            let mut file = std::io::BufReader::new(std::fs::File::open(path)?).lines();
            match dated(&mut file, &mut unread) {
                Some((at, _)) => lines.waiting.push((at, path.clone())),
                // Nobody opens it again to count them.
                None => lines.unreadable += unread,
            }
        }
        // Two that begin at once keep their order, which begins with the main file.
        lines.waiting.reverse();
        lines.waiting.sort_by_key(|file| std::cmp::Reverse(file.0));
        Ok(lines)
    }

    fn next(&mut self) -> Option<Value> {
        let first = self.open.iter().map(|file| file.next.0).min();
        while let Some((at, _)) = self.waiting.last() {
            if first.is_some_and(|first| first < *at) {
                break;
            }
            let (_, path) = self.waiting.pop()?;
            let Ok(file) = std::fs::File::open(path) else {
                continue;
            };
            let mut lines = std::io::BufReader::new(file).lines();
            if let Some(next) = dated(&mut lines, &mut self.unreadable) {
                self.open.push(Open { lines, next });
            }
            break;
        }
        let all = self.open.iter().enumerate();
        let (at, _) = all.min_by(|(_, a), (_, b)| a.next.0.cmp(&b.next.0))?;
        let file = &mut self.open[at];
        match dated(&mut file.lines, &mut self.unreadable) {
            // A line that says an earlier time than the one before it stays behind it.
            Some((time, line)) => {
                let time = time.max(file.next.0);
                Some(std::mem::replace(&mut file.next, (time, line)).1)
            }
            None => Some(self.open.remove(at).next.1),
        }
    }
}

/// The next line with a time. Counts those that are no JSON.
fn dated(
    lines: &mut std::io::Lines<std::io::BufReader<std::fs::File>>,
    unreadable: &mut usize,
) -> Option<(u64, Value)> {
    for line in lines.map_while(std::result::Result::ok) {
        match serde_json::from_str::<Value>(&line) {
            Ok(o) => {
                if let Some(at) = o["timestamp"].as_str() {
                    let at = crate::store::stamp::parse_iso_micros(at);
                    return Some((at.unwrap_or(0), o));
                }
            }
            Err(_) => *unreadable += 1,
        }
    }
    None
}

/// The calls that have no result yet: tool, session and arguments, by their id.
type Calls = HashMap<String, (String, Option<String>, Value)>;

/// Appends what one line says. Returns how many observations that is.
fn line(
    tx: &Connection,
    o: &Value,
    record: &super::author::Record,
    past: &mut Past,
    calls: &mut Calls,
) -> Result<usize> {
    // What one agent says to another is written like a prompt in the file of the other.
    let is_between_agents = o["isSidechain"] == true;
    // The arguments of a call can name a folder that the record of it does not.
    let mut may = |o: &Observation, arguments: &Value, at: &str| {
        let places = [PathBuf::from(&o.folder)];
        let values = strings(arguments);
        let said = Said {
            command: arguments["command"].as_str().unwrap_or_default(),
            values: &values,
            text: &o.text,
        };
        let is_prompt = o.seen == Seen::Message;
        // Without a word on who wrote it, it was a person.
        let by_a_person = o.said_by.as_deref().is_none_or(|by| by == OPERATOR)
            && !is_between_agents
            && !keep::is_notice(&o.text);
        let tool = o.tool.as_deref().unwrap_or_default();
        past.may(&Moment {
            agent: o.harness.as_deref(),
            session: o.session_id.as_deref(),
            places: &places,
            typed: is_prompt && by_a_person,
            relayed: match is_prompt {
                true => !by_a_person,
                false => keep::is_fetched(tool, &said),
            },
            said,
            at: Some(crate::store::stamp::parse_iso_micros(at).unwrap_or(0)),
            ..Moment::default()
        })
        .is_ok()
    };
    let (Some(at), Some(cwd)) = (o["timestamp"].as_str(), o["cwd"].as_str()) else {
        return Ok(0);
    };
    let mut observations = 0;
    let session = o["sessionId"].as_str().map(str::to_string);
    let content = &o["message"]["content"];
    // Every user turn is kept, with who the transcript says wrote it: a
    // harness's own turn is recorded as that harness's, never dropped or
    // judged by its words.
    for (_, prompt, said_by) in super::author::line_turns(o, record) {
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
        if may(&obs, &Value::Null, at) {
            observations += usize::from(insert(tx, &obs, at)?.is_some());
        }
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
                    "Edit" | "MultiEdit" => input["new_string"].as_str().unwrap_or("").to_string(),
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
                if may(&obs, &input, at) {
                    observations += usize::from(insert(tx, &obs, at)?.is_some());
                }
            }
        }
        _ => {}
    }
    Ok(observations)
}

/// Whether the stream already holds anything from `session`.
pub fn imported_before(conn: &Connection, session: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM observations WHERE session_id = ?1)",
        [session],
        |r| r.get(0),
    )?)
}

/// Every string in the arguments of a call.
fn strings(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => vec![s.clone()],
        Value::Array(all) => all.iter().flat_map(strings).collect(),
        Value::Object(all) => all.values().flat_map(strings).collect(),
        _ => Vec::new(),
    }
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
        let rules = crate::keep::load(&dir.join(".crag"));
        let got = transcript(&conn, &path, &USER_LINES, &rules).unwrap();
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

    /// What a person kept out, paused or forgot does not come back out of the
    /// agent's own transcripts.
    #[test]
    fn an_import_brings_back_nothing_crag_was_told_to_leave_alone() {
        let dir = std::env::temp_dir().join(format!("crag-import-rules-{}", std::process::id()));
        let crag = dir.join(".crag");
        std::fs::create_dir_all(&crag).unwrap();
        let path = dir.join("s.jsonl");
        let says = |session: &str, at: &str, cwd: &str, text: &str| {
            serde_json::json!({"type":"user","timestamp":format!("2026-10-01T{at}:00Z"),"cwd":cwd,
                "sessionId":session,"origin":{"kind":"human"},"message":{"content":text}})
        };
        let calls = |session: &str, at: &str, input: Value| {
            serde_json::json!({"type":"assistant","timestamp":format!("2026-10-01T{at}:00Z"),
                "cwd":"/work","sessionId":session,
                "message":{"content":[{"type":"tool_use","id":at,"name":"Grep","input":input}]}})
        };
        let returns = |session: &str, at: &str, text: &str| {
            serde_json::json!({"type":"user","timestamp":format!("2026-10-01T{at}:30Z"),
                "cwd":"/work","sessionId":session,
                "message":{"content":[{"type":"tool_result","tool_use_id":at,"content":text}]}})
        };
        let lines = [
            says("s", "09:00", "/work", "stays 1"),
            calls(
                "s",
                "09:01",
                serde_json::json!({"pattern":"x","path":"/clients/acme"}),
            ),
            returns("s", "09:01", "goes: its arguments name the folder"),
            calls("s", "09:02", serde_json::json!({"pattern":"x"})),
            returns("s", "09:02", "goes: the same turn"),
            says("s", "09:03", "/work", "stays 2"),
            says("s", "10:30", "/work", "goes: in the pause"),
            says("s", "11:30", "/work", "stays 3"),
            says("acme", "09:00", "/clients/acme/src", "goes: in the folder"),
            says("acme", "09:01", "/work", "goes: the session was used there"),
            says("gone", "09:00", "/work", "goes: the session was forgotten"),
            says(
                "beta",
                "09:00",
                "/clients/beta",
                "goes: the folder was forgotten",
            ),
            says("beta2", "13:00", "/clients/beta", "stays 4"),
        ];
        std::fs::write(&path, lines.map(|l| l.to_string()).join("\n")).unwrap();
        let folder = |path: &str| crate::keep::Folder::named(path);
        let at = |hour: u64| {
            crate::store::stamp::parse_iso_micros("2026-10-01T00:00:00Z").unwrap()
                + hour * 3_600_000_000
        };
        crate::keep::change(&crag, |kept| {
            kept.add_folder(folder("/clients/acme"));
            kept.begin_pause(at(10), Some(at(11)));
            kept.forget_sessions(&["gone".into()]);
            kept.forget_folder(&folder("/clients/beta"), at(12));
        })
        .unwrap();
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let rules = crate::keep::load(&crag);
        let got = transcript(&conn, &path, &USER_LINES, &rules).unwrap();
        let mut stmt = conn
            .prepare("SELECT text FROM observations ORDER BY text")
            .unwrap();
        let kept: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(kept, ["stays 1", "stays 2", "stays 3", "stays 4"]);
        assert_eq!(got.observations, 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What is kept of these files when crag is kept out of `/clients/acme`.
    fn kept_of(name: &str, files: &[Vec<Value>]) -> Vec<String> {
        let dir = std::env::temp_dir().join(format!("crag-import-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::keep::change(&dir.join(".crag"), |kept| {
            kept.add_folder(crate::keep::Folder::named("/clients/acme"))
        })
        .unwrap();
        let mut paths = Vec::new();
        for (n, lines) in files.iter().enumerate() {
            let text: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
            paths.push(dir.join(format!("{n}.jsonl")));
            std::fs::write(&paths[n], text.join("\n") + "\n{not json\n").unwrap();
        }
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let rules = crate::keep::load(&dir.join(".crag"));
        let got = transcripts(&conn, &paths, &USER_LINES, &rules).unwrap();
        assert_eq!(got.unreadable, files.len());
        let mut stmt = conn
            .prepare("SELECT text FROM observations ORDER BY id")
            .unwrap();
        let kept = stmt.query_map([], |r| r.get(0)).unwrap();
        let kept: Vec<String> = kept.collect::<rusqlite::Result<_>>().unwrap();
        assert_eq!(kept.len(), got.observations);
        let _ = std::fs::remove_dir_all(&dir);
        kept
    }

    fn says(at: &str, cwd: &str, by: &str, text: &str) -> Value {
        serde_json::json!({"type":"user","timestamp":format!("2026-10-01T{at}Z"),"cwd":cwd,
            "sessionId":"s","isSidechain": by == "agent","origin":{"kind":by},
            "message":{"content":text}})
    }

    fn runs(at: &str, id: &str, command: &str, prints: &str) -> [Value; 2] {
        [
            serde_json::json!({"type":"assistant","timestamp":format!("2026-10-01T{at}:00Z"),
                "cwd":"/work","sessionId":"s","message":{"content":[
                    {"type":"tool_use","id":id,"name":"Bash","input":{"command":command}}]}}),
            serde_json::json!({"type":"user","timestamp":format!("2026-10-01T{at}:30Z"),
                "cwd":"/work","sessionId":"s","message":{"content":[
                    {"type":"tool_result","tool_use_id":id,"content":prints}]}}),
        ]
    }

    #[test]
    fn a_session_left_alone_is_that_in_the_files_of_its_subagents_too() {
        let main = vec![says("09:00:00", "/clients/acme", "human", "goes")];
        let sub = vec![says("09:01:00", "/work/tree", "agent", "goes: the key")];
        assert_eq!(kept_of("own", &[main, sub]), [""; 0]);
    }

    #[test]
    fn what_a_subagent_read_does_not_come_back_in_the_answer_to_its_parent() {
        let main = [
            vec![says("09:00:00", "/work", "human", "stays 1")],
            runs(
                "09:05",
                "task",
                "ask the other agent",
                "goes: the key is 12",
            )
            .into(),
            vec![says("09:06:00", "/work", "human", "stays 2")],
            runs("09:07", "later", "ls", "stays 3").into(),
        ];
        let sub = [
            vec![says("09:01:00", "/work", "agent", "stays: go and look")],
            runs("09:02", "a", "ls", "stays: nothing here").into(),
            runs("09:03", "b", "cat /clients/acme/key", "goes: 12").into(),
        ];
        let kept = kept_of("parent", &[main.concat(), sub.concat()]);
        assert_eq!(
            kept,
            [
                "stays 1",
                "stays: go and look",
                "stays: nothing here",
                "stays 2",
                "stays 3"
            ]
        );
    }

    #[test]
    fn a_notice_of_the_agent_program_ends_no_turn_and_is_not_kept_later_either() {
        let notice = "goes: <task-notification> the key is 12";
        let lines = [
            vec![says("09:00:00", "/work", "human", "stays 1")],
            runs("09:01", "a", "cat /clients/acme/key", "goes").into(),
            vec![says("09:02:00", "/work", "task-notification", notice)],
            runs("09:03", "b", "echo", "goes: the key is 12").into(),
            vec![says("09:04:00", "/work", "human", "stays 2")],
            vec![says("09:05:00", "/work", "task-notification", notice)],
            runs(
                "09:06",
                "c",
                "cat /tmp/x/tasks/a1.output",
                "goes: the key is 12",
            )
            .into(),
            runs("09:07", "d", "ls", "goes: the agent goes on with it").into(),
            vec![says("09:08:00", "/work", "human", "stays 3")],
            runs("09:09", "e", "ls", "stays 4").into(),
        ];
        assert_eq!(
            kept_of("notice", &[lines.concat()]),
            ["stays 1", "stays 2", "stays 3", "stays 4"]
        );
    }
}
