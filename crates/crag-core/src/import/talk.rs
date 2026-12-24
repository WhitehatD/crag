//! What a reader says as it goes through a session, and the one place it
//! becomes entries: the same rules for every agent, and the same record live
//! hooks would have made. A prompt is a message, a call with its result is
//! one tool entry, and of what the agent wrote in a turn its last words are
//! the reply. What it said between two calls is not kept live either.

use super::{Entry, Record, Sink};
use crate::observe::call::{apply_patch_paths, canonical, APPLY_PATCH};
use crate::observe::{Observation, Seen};
use crate::store::stamp::iso_of_micros;
use anyhow::Result;
use serde_json::Value;

/// One event's place in its agent's history.
#[derive(Debug, Clone)]
pub struct Moment<'a> {
    /// The same at every read; unique among this agent's events.
    pub key: String,
    /// Microseconds since the epoch.
    pub at: u64,
    pub session: &'a str,
    pub folder: &'a str,
}

/// One conversation being read.
pub struct Talk<'a, 'b> {
    agent: String,
    record: Record,
    /// Whether what comes next has no time of its own ([`Entry::undated`]).
    pub(super) undated: bool,
    out: &'a mut Sink<'b>,
    /// The agent's words so far this turn, and which message they are of:
    /// only the last message of a turn becomes the reply.
    reply: Option<(String, Entry)>,
}

impl<'a, 'b> Talk<'a, 'b> {
    pub fn new(agent: &str, out: &'a mut Sink<'b>) -> Self {
        Self::of(Record::Own, agent, out)
    }

    /// The same, read from another record than the agent's own.
    pub fn of(record: Record, agent: &str, out: &'a mut Sink<'b>) -> Self {
        Talk {
            agent: agent.to_string(),
            record,
            undated: false,
            out,
            reply: None,
        }
    }

    /// A user turn, and who the agent's history says wrote it.
    pub fn prompt(&mut self, m: Moment<'_>, by: Option<&str>, text: &str) -> Result<()> {
        if text.trim().is_empty() {
            return Ok(());
        }
        self.end()?;
        let mut e = self.entry(m, Seen::Message, text);
        e.seen.said_by = by.map(str::to_string);
        (self.out)(e.trimmed())
    }

    /// Words of the agent. Pieces of one `message` are joined; a later
    /// message of the turn takes the place of an earlier one.
    pub fn reply(&mut self, m: Moment<'_>, message: &str, text: &str) -> Result<()> {
        if text.trim().is_empty() {
            return Ok(());
        }
        if let Some((of, e)) = &mut self.reply {
            if of == message {
                e.seen.text.push('\n');
                e.seen.text.push_str(text);
                return Ok(());
            }
        }
        let e = self.entry(m, Seen::Reply, text);
        self.reply = Some((message.to_string(), e));
        Ok(())
    }

    /// One tool call and what it returned. crag's own are left out: what
    /// they return is the memory itself.
    pub fn tool(
        &mut self,
        m: Moment<'_>,
        name: &str,
        arguments: &Value,
        result: &str,
        failed: bool,
    ) -> Result<()> {
        if name.is_empty() || crags_own(name, arguments) {
            return Ok(());
        }
        let mut e = self.entry(m, Seen::Tool, &shown(name, arguments, result, failed));
        e.seen.tool = Some(name.to_string());
        e.seen.subject = subject(arguments);
        e.arguments = crate::observe::call::strings(arguments);
        if e.seen.is_empty() {
            return Ok(());
        }
        (self.out)(e.trimmed())
    }

    /// The turn is over: what the agent said last is its reply.
    pub fn end(&mut self) -> Result<()> {
        match self.reply.take() {
            Some((_, e)) => (self.out)(e.trimmed()),
            None => Ok(()),
        }
    }

    fn entry(&self, m: Moment<'_>, seen: Seen, text: &str) -> Entry {
        let folder = if m.folder.trim().is_empty() {
            super::NO_FOLDER
        } else {
            m.folder
        };
        Entry {
            key: m.key,
            at: iso_of_micros(m.at),
            record: self.record,
            undated: self.undated,
            seen: Observation {
                folder: crate::paths::slash(folder),
                project: None,
                harness: Some(self.agent.clone()),
                session_id: Some(m.session.to_string()),
                seen,
                tool: None,
                subject: None,
                text: text.to_string(),
                said_by: None,
            },
            arguments: Vec::new(),
        }
    }
}

/// Whether a call is to crag's own tools, however the agent spells an MCP
/// tool, or passes one on through a tool of its own.
pub(super) fn crags_own(name: &str, arguments: &Value) -> bool {
    let named = |n: &str| {
        let n = n.to_ascii_lowercase();
        n.starts_with("mcp__crag__")
            || ["recall", "save"].iter().any(|t| {
                n.strip_suffix(t).is_some_and(|p| {
                    matches!(
                        p,
                        "mcp_crag_" | "crag_" | "crag__" | "crag." | "crag-" | "crag/"
                    )
                })
            })
    };
    named(name)
        || ["server", "server_name", "serverName"]
            .iter()
            .any(|k| arguments[*k] == "crag")
        || ["tool", "tool_name", "toolName", "name"]
            .iter()
            .any(|k| arguments[*k].as_str().is_some_and(named))
}

const COMMAND: [&str; 3] = ["command", "cmd", "CommandLine"];
const FILE: [&str; 8] = [
    "file_path",
    "filePath",
    "absolute_path",
    "target_file",
    "targetFile",
    "notebook_path",
    "relative_workspace_path",
    "path",
];
/// Arguments that say a path is where a search looked, not what it was about.
const SEARCH: [&str; 5] = ["pattern", "query", "glob_pattern", "regex", "patterns"];

/// What a call was about: its command, the files of its patch, its file, or
/// its arguments whole; as a live hook reads it from a payload.
pub(super) fn subject(arguments: &Value) -> Option<String> {
    if let Some(p) = patch(arguments) {
        let files = apply_patch_paths(p);
        if !files.is_empty() {
            return Some(files.join(" "));
        }
    }
    match arguments {
        Value::Null => None,
        Value::String(s) => Some(s.clone()).filter(|s| !s.trim().is_empty()),
        Value::Object(o) if o.is_empty() => None,
        _ => {
            let string = |keys: &[&str]| {
                keys.iter().find_map(|k| match &arguments[*k] {
                    Value::String(s) if !s.is_empty() => Some(s.clone()),
                    // A command as a list of words: the shell's own line is
                    // the last of them, after the shell and its flag.
                    Value::Array(a) => a.last()?.as_str().map(str::to_string),
                    _ => None,
                })
            };
            let searches = SEARCH.iter().any(|k| !arguments[*k].is_null());
            string(&COMMAND)
                .or_else(|| (!searches).then(|| string(&FILE)).flatten())
                .or_else(|| serde_json::to_string(&canonical(arguments.clone())).ok())
        }
    }
}

/// The patch text of a call that edits by patch.
fn patch(arguments: &Value) -> Option<&str> {
    let holds = |v: &'_ Value| v.as_str().is_some_and(|s| s.contains("*** Begin Patch"));
    if holds(arguments) {
        return arguments.as_str();
    }
    ["patch", "input", "patchText", "patch_text", "command"]
        .iter()
        .map(|k| &arguments[*k])
        .find(|v| holds(v))
        .and_then(Value::as_str)
}

/// What a call shows: what an edit or a write put in the file, a read's
/// lines without the numbers the agent added, and any other call's result.
fn shown(name: &str, arguments: &Value, result: &str, failed: bool) -> String {
    let lower = name.to_ascii_lowercase();
    if failed {
        return result.to_string();
    }
    if let Some(p) = patch(arguments) {
        return p.to_string();
    }
    let edited = |v: &Value| {
        [
            "new_string",
            "newString",
            "new_str",
            "newStr",
            "newText",
            "new_text",
            "code_edit",
        ]
        .iter()
        .find_map(|k| v[*k].as_str())
        .map(str::to_string)
    };
    let put = edited(arguments).or_else(|| {
        let parts: Vec<String> = arguments["edits"]
            .as_array()?
            .iter()
            .filter_map(edited)
            .collect();
        (!parts.is_empty()).then(|| parts.join("\n"))
    });
    let writes = [
        "write",
        "create",
        "write_file",
        "create_file",
        "createfile",
        "fs_write",
        "fs_append",
        "edit",
        "edit_file",
    ];
    let put = put.or_else(|| {
        writes.contains(&lower.as_str()).then_some(())?;
        ["content", "contents", "file_text", "text", "fileText"]
            .iter()
            .find_map(|k| arguments[*k].as_str())
            .map(str::to_string)
    });
    match put {
        Some(p) if !p.trim().is_empty() => p,
        _ if matches!(
            lower.as_str(),
            "read" | "read_file" | "view" | "fs_read" | "readfile"
        ) =>
        {
            unnumbered(result)
        }
        _ if lower == APPLY_PATCH && result.trim().is_empty() => {
            arguments.as_str().unwrap_or_default().to_string()
        }
        _ => result.to_string(),
    }
}

/// A file as it is, from the listing an agent shows its model: each line
/// after its number and a tab, an arrow, a bar or a colon. Only where most
/// lines have one: a line that merely starts with a number keeps it.
pub fn unnumbered(text: &str) -> String {
    fn rest(line: &str) -> Option<&str> {
        let t = line.trim_start();
        let digits = t.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let r = &t[digits..];
        ['\t', '→', '|']
            .iter()
            .find_map(|c| r.strip_prefix(*c))
            .or_else(|| r.strip_prefix(": "))
            .or_else(|| (r == ":").then_some(""))
    }
    let lines: Vec<&str> = text.lines().collect();
    let numbered = lines.iter().filter(|l| rest(l).is_some()).count();
    if numbered == 0 || numbered * 2 < lines.len() {
        return text.to_string();
    }
    lines
        .iter()
        .map(|l| rest(l).unwrap_or(l))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn collect(f: impl FnOnce(&mut Talk<'_, '_>)) -> Vec<Entry> {
        let mut got = Vec::new();
        let mut out = |e: Entry| {
            got.push(e);
            Ok(())
        };
        f(&mut Talk::new("an-agent", &mut out));
        got
    }

    fn m(key: &str, at: u64) -> Moment<'_> {
        Moment {
            key: key.into(),
            at: 1_790_000_000_000_000 + at,
            session: "s",
            folder: "D:\\w\\shop",
        }
    }

    #[test]
    fn the_last_message_of_a_turn_is_its_reply_and_its_pieces_are_joined() {
        let got = collect(|t| {
            t.prompt(m("1", 1), Some("operator"), "fix it").unwrap();
            t.reply(m("2", 2), "a", "Let me look.").unwrap();
            t.tool(m("3", 3), "Bash", &json!({"command":"ls"}), "a.rs", false)
                .unwrap();
            t.reply(m("4", 4), "b", "Fixed.").unwrap();
            t.reply(m("5", 5), "b", "It was the port.").unwrap();
            t.prompt(m("6", 6), Some("operator"), "thanks").unwrap();
            t.end().unwrap();
        });
        let said: Vec<_> = got
            .iter()
            .map(|e| (e.seen.seen, e.seen.text.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                (Seen::Message, "fix it"),
                (Seen::Tool, "a.rs"),
                (Seen::Reply, "Fixed.\nIt was the port."),
                (Seen::Message, "thanks"),
            ]
        );
        assert_eq!(got[0].seen.folder, "D:/w/shop");
        assert_eq!(got[2].key, "4");
    }

    #[test]
    fn crags_own_calls_are_left_out_however_they_are_spelled() {
        for (name, args) in [
            ("mcp__crag__recall", json!({})),
            ("mcp_crag_recall", json!({})),
            ("crag_save", json!({})),
            ("crag-recall", json!({})),
            ("crag.recall", json!({})),
            ("use_tool", json!({"tool_name":"crag__recall"})),
            ("CallMcpTool", json!({"server":"crag","toolName":"recall"})),
        ] {
            assert!(crags_own(name, &args), "{name}");
        }
        for (name, args) in [
            ("Bash", json!({"command":"crag status"})),
            ("mcp__crag_dev__save", json!({})),
            ("save", json!({})),
        ] {
            assert!(!crags_own(name, &args), "{name}");
        }
    }

    #[test]
    fn a_calls_subject_is_its_command_its_file_or_its_arguments() {
        for (args, want) in [
            (json!({"command":"npm test","timeout":5}), "npm test"),
            (json!({"command":["bash","-lc","npm test"]}), "npm test"),
            (json!({"file_path":"a.rs","content":"x"}), "a.rs"),
            (
                json!({"path":"src","pattern":"PORT"}),
                r#"{"path":"src","pattern":"PORT"}"#,
            ),
            (
                json!({"input":"*** Begin Patch\n*** Update File: src/a.rs\n@@\n-x\n+y\n*** End Patch"}),
                "src/a.rs",
            ),
        ] {
            assert_eq!(subject(&args).as_deref(), Some(want));
        }
        assert_eq!(subject(&json!({})), None);
    }

    #[test]
    fn an_edit_shows_what_it_wrote_and_a_failed_one_why() {
        let edit = json!({"file_path":"a","old_string":"1","new_string":"2"});
        assert_eq!(shown("Edit", &edit, "ok", false), "2");
        assert_eq!(shown("Edit", &edit, "no match", true), "no match");
        let write = json!({"path":"a","content":"all of it"});
        assert_eq!(shown("write", &write, "ok", false), "all of it");
        assert_eq!(
            shown("Read", &json!({}), "     1\tone\n     2\ttwo", false),
            "one\ntwo"
        );
        assert_eq!(
            unnumbered("Read file a lines 1-2\n1: x\n2: y\n3:"),
            "Read file a lines 1-2\nx\ny\n"
        );
        assert_eq!(unnumbered("3 apples\nand pears"), "3 apples\nand pears");
    }
}
