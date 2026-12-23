//! Claude Code's transcripts: `<config>/projects/<project>/<session>.jsonl`,
//! one JSON object per line, on every system. A subagent has a file of its
//! own under `<session>/subagents/`, a tool result too long for a line one
//! under `<session>/tool-results/`. The terminal, the editor extension and
//! the desktop app write the same files.
//!
//! Lines are repeated between files with their `uuid` kept: a fork starts
//! with the original's messages, and a compaction leaves a copy of the whole
//! conversation (`agent-acompact-*`). The uuid is the key, and the original
//! is read first; the copies are still read, since a session's own file may
//! be gone.
//!
//! Claude Code deletes transcripts after a month by default and keeps
//! `history.jsonl`, every prompt ever typed, so the prompts of older
//! sessions are read from there.

use super::places::{above, changed, entries, files, name, stamp, stem};
use super::talk::{subject, Moment};
use super::{
    lines, parts_text, text, when, Found, Places, Reader, Readout, Record, Sink, Source, Stores,
    Talk, SUBAGENT,
};
use crate::first::outside::{Judged, Watch};
use crate::observe::records::CLAUDE_CODE_RECORD;
use crate::observe::rows::Row;
use crate::observe::{author::line_turns, OPERATOR};
use anyhow::Result;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub struct ClaudeCode;

/// [`crate::observe::Observation::said_by`] for a slash or shell command the
/// person ran, as Claude Code wrote it into the conversation.
pub(super) const COMMAND: &str = "command";

fn config(at: &Places) -> PathBuf {
    // The tool itself does not expand a leading `~` here; a person who wrote
    // one still has their sessions wherever it did put them.
    at.var("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| at.home(".claude"))
}

/// Lines Claude Code keeps for itself. A session opened and closed can hold
/// nothing else, and is not a form this reader does not know.
const KEEPS: [&str; 19] = [
    "agent-name",
    "ai-title",
    "atis-latch",
    "attribution-snapshot",
    "bridge-session",
    "continued-in",
    "cost-state",
    "custom-title",
    "file-history-delta",
    "file-history-snapshot",
    "last-prompt",
    "mode",
    "permission-mode",
    "pr-link",
    "progress",
    "queue-operation",
    "session-owner",
    "summary",
    "tools-used",
];

/// A session file's name is its id; what else is there (a set-aside copy) is
/// named after it.
fn is_session(p: &Path) -> bool {
    p.extension().is_some_and(|e| e == "jsonl")
        && stem(p).len() == 36
        && stem(p).bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn is_compaction_copy(p: &Path) -> bool {
    name(p).starts_with("agent-acompact-")
}

/// When the first line that says so was written.
fn began(p: &Path) -> Option<u64> {
    lines::head(p, 12)
        .iter()
        .find_map(|l| when(&l["timestamp"]))
        .or_else(|| changed(p))
}

impl Reader for ClaudeCode {
    fn agent(&self) -> &'static str {
        "claude-code"
    }

    fn find(&self, at: &Places, _: &Stores) -> Found {
        let config = config(at);
        let mut found = Found::default();
        let (mut sessions, mut agents, mut copies) = (Vec::new(), Vec::new(), Vec::new());
        for project in entries(&config.join("projects")) {
            for p in entries(&project) {
                if p.is_dir() {
                    for f in files(&p.join("subagents"), 4, &|f| {
                        name(f).starts_with("agent-") && f.extension().is_some_and(|e| e == "jsonl")
                    }) {
                        let source = Source {
                            id: crate::paths::slash(&f),
                            stamp: stamp(&[&f]),
                            session: Some(name(&p).to_string()),
                            counted: false,
                            from: began(&f),
                            folder: None,
                        };
                        if is_compaction_copy(&f) {
                            copies.push(source);
                        } else {
                            agents.push(source);
                        }
                    }
                } else if is_session(&p) {
                    sessions.push(Source {
                        id: crate::paths::slash(&p),
                        stamp: stamp(&[&p]),
                        session: Some(stem(&p).to_string()),
                        counted: true,
                        from: began(&p),
                        folder: None,
                    });
                }
            }
        }
        sessions.sort_by(|a, b| (a.from, &a.id).cmp(&(b.from, &b.id)));
        let with_file: HashSet<String> =
            sessions.iter().filter_map(|s| s.session.clone()).collect();
        found.sources.extend(sessions);
        found.sources.extend(agents);
        found.sources.extend(copies);

        let log = config.join("history.jsonl");
        if log.is_file() {
            let mut older = HashSet::new();
            let mut from = None;
            let _ = lines::each(&log, &|_| false, &mut |_, v| {
                if let Some(s) = text(&v, "sessionId").filter(|s| !with_file.contains(*s)) {
                    older.insert(s.to_string());
                    from = from
                        .min(when(&v["timestamp"]))
                        .or(from)
                        .or(when(&v["timestamp"]));
                }
                Ok(())
            });
            if !older.is_empty() {
                found.also.push(format!(
                    "the prompts of {} whose transcript is gone",
                    crate::words::plural(older.len(), "session")
                ));
            }
            // Read even so: a transcript can be there and hold nothing said.
            found.sources.push(Source {
                id: crate::paths::slash(&log),
                stamp: stamp(&[&log]),
                session: None,
                counted: false,
                from,
                folder: None,
            });
        }
        found
    }

    fn read(&self, _: &Places, _: &Stores, source: &Source, out: &mut Sink<'_>) -> Result<Readout> {
        let path = Path::new(&source.id);
        if name(path) == "history.jsonl" {
            return prompts(path, out);
        }
        transcript(path, source, out)
    }

    fn judged(
        &self,
        _: &Places,
        _: &Stores,
        source: &Source,
        may: &dyn Fn(&Row) -> bool,
    ) -> Option<Judged> {
        source.counted.then(|| judged(Path::new(&source.id), may))?
    }
}

/// Kinds of `system` lines that tell the person something, or count.
const TELLS: [&str; 8] = [
    "api_error",
    "away_summary",
    "bridge_status",
    "compact_boundary",
    "microcompact_boundary",
    "permission_retry",
    "stop_hook_summary",
    "turn_duration",
];

/// Kinds of attachments that hold what Claude Code itself says: its own lists, its
/// mode, what is left of a budget. A file or a server's words are none of them.
const REMINDS: [&str; 25] = [
    "agent_listing_delta",
    "auto_mode",
    "auto_mode_exit",
    "budget_usd",
    "command_permissions",
    "critical_system_reminder",
    "date",
    "date_change",
    "deferred_tools_delta",
    "environment",
    "model",
    "output_style",
    "plan_mode",
    "plan_mode_exit",
    "plan_mode_reentry",
    "prompt_snapshot",
    "remote_session_change",
    "session_context",
    "skill_listing",
    "task_reminder",
    "task_status",
    "todo",
    "todo_reminder",
    "token_usage",
    "total_tokens_reminder",
];

/// Commands of the person that only set something, and bring nothing in.
const SETS: [&str; 12] = [
    "/clear", "/config", "/context", "/cost", "/effort", "/exit", "/fast", "/help", "/login",
    "/model", "/status", "/theme",
];

/// Reads a session's file for what may have come into it, each line by a short
/// list of what is known to be harmless.
fn judged(path: &Path, may: &dyn Fn(&Row) -> bool) -> Option<Judged> {
    let mut watch = Watch::new(may);
    let mut now = 0;
    let mut folder = String::new();
    let mut calls: HashSet<String> = HashSet::new();
    let got = lines::each(path, &is_request, &mut |_, v| {
        if watch.is_over() {
            return Ok(());
        }
        now = when(&v["timestamp"]).unwrap_or(now).max(now);
        if let Some(cwd) = text(&v, "cwd") {
            folder = cwd.to_string();
        }
        watch.at(now, &folder);
        let kind = v["type"].as_str().unwrap_or_default();
        let blocks = v["message"]["content"].as_array();
        match kind {
            "assistant" => {
                for b in blocks.into_iter().flatten() {
                    match b["type"].as_str().unwrap_or_default() {
                        "text" | "thinking" | "redacted_thinking" => {}
                        "tool_use" => {
                            calls.extend(b["id"].as_str().map(str::to_string));
                            let name = b["name"].as_str().unwrap_or_default();
                            // crag's own answers hold what other sessions saw,
                            // and so does every server's: neither is known.
                            watch.call(now, &folder, name, subject(&b["input"]));
                        }
                        // A search its own server ran, or something newer.
                        _ => watch.outside(now),
                    }
                }
            }
            "user" => {
                let known = |b: &Value| match b["type"].as_str().unwrap_or_default() {
                    "text" => true,
                    "tool_result" => b["tool_use_id"].as_str().is_some_and(|i| calls.contains(i)),
                    _ => false,
                };
                let caveat = v["isMeta"] == true
                    && parts_text(&v["message"]["content"], Some("text"))
                        .trim_start()
                        .starts_with("<local-command-caveat>");
                if blocks.into_iter().flatten().any(|b| !known(b)) || v["isMeta"] == true && !caveat
                {
                    watch.outside(now);
                    return Ok(());
                }
                if caveat {
                    return Ok(());
                }
                for (_, said, by) in line_turns(&v, &CLAUDE_CODE_RECORD) {
                    let start = said.trim_start();
                    // What a command of Claude Code itself said, or where a turn
                    // was stopped.
                    let own = [
                        "<local-command-stdout>",
                        "<local-command-stderr>",
                        "[Request ",
                    ];
                    if own.iter().any(|o| start.starts_with(o)) {
                        continue;
                    }
                    let by = by.or_else(|| written_by(&v, &said));
                    let sets = by.as_deref() == Some(COMMAND)
                        && said
                            .split_once("<command-name>")
                            .and_then(|(_, r)| r.split_once("</command-name>"))
                            .is_some_and(|(name, _)| SETS.contains(&name.trim()));
                    if !sets {
                        watch.said(now, &folder, by.as_deref(), &said);
                    }
                }
            }
            "attachment" => {
                let a = &v["attachment"];
                match a["type"].as_str().unwrap_or_default() {
                    "queued_command" => {
                        for (_, said, by) in line_turns(&v, &CLAUDE_CODE_RECORD) {
                            watch.said(now, &folder, by.as_deref(), &said);
                        }
                    }
                    kind if REMINDS.contains(&kind) => {}
                    // What the person keeps for it to follow. What it wrote down
                    // for itself in another session is none of that.
                    "instructions"
                        if a["files"].as_array().is_some_and(|files| {
                            let own = ["Project", "User", "Local", "Managed"];
                            let is_own = |f: &Value| f["type"].as_str().map(|t| own.contains(&t));
                            files.iter().all(|f| is_own(f) == Some(true))
                        }) => {}
                    // A hook that said nothing to the model.
                    "hook_success" | "hook_non_blocking_error"
                        if a["content"].as_str().unwrap_or_default().trim().is_empty() => {}
                    _ => watch.outside(now),
                }
            }
            // Written before the call it is about.
            "call-started" => {
                let name = v["name"].as_str().unwrap_or_default();
                watch.call(now, &folder, name, subject(&v["input"]));
            }
            "system" if TELLS.contains(&v["subtype"].as_str().unwrap_or_default()) => {}
            kind if KEEPS.contains(&kind) => {}
            _ => watch.outside(now),
        }
        Ok(())
    });
    (got.ok()?.broken == 0).then(|| watch.end())
}

fn transcript(path: &Path, source: &Source, out: &mut Sink<'_>) -> Result<Readout> {
    let session = source.session.clone().unwrap_or_default();
    // A subagent's prompts were written by the agent that started it. In the
    // copy a compaction leaves, they are the conversation's own.
    let of_agent = !source.counted && !is_compaction_copy(path);
    let spilled = path
        .ancestors()
        .find(|p| name(p) == session)
        .map(|p| p.join("tool-results"))
        .unwrap_or_else(|| path.with_extension("").join("tool-results"));
    let record = if is_compaction_copy(path) {
        Record::Stretch
    } else {
        Record::Own
    };
    let mut talk = Talk::of(record, "claude-code", out);
    let mut calls: HashMap<String, (String, Value)> = HashMap::new();
    let mut known = 0;
    let mut got = lines::each(path, &is_request, &mut |n, v| {
        let kind = v["type"].as_str().unwrap_or_default();
        let words = matches!(kind, "user" | "assistant" | "attachment" | "system");
        known += usize::from(words || KEEPS.contains(&kind));
        let (Some(at), Some(folder)) = (when(&v["timestamp"]), text(&v, "cwd")) else {
            return Ok(());
        };
        let uuid = text(&v, "uuid")
            .map(str::to_string)
            .unwrap_or_else(|| format!("{session}:{}:{n}", stem(path)));
        let moment = |part: &str| Moment {
            key: format!("{uuid}{part}"),
            at,
            session: &session,
            folder,
        };
        match kind {
            "assistant" => {
                if v["isApiErrorMessage"] == true || v["message"]["model"] == "<synthetic>" {
                    return Ok(());
                }
                for b in v["message"]["content"].as_array().into_iter().flatten() {
                    match b["type"].as_str() {
                        Some("text") if !of_agent => talk.reply(
                            moment(""),
                            text(&v, "message.id").unwrap_or(&uuid),
                            b["text"].as_str().unwrap_or_default(),
                        )?,
                        Some("tool_use") => {
                            if let (Some(id), Some(tool)) = (b["id"].as_str(), b["name"].as_str()) {
                                calls.insert(id.into(), (tool.into(), b["input"].clone()));
                            }
                        }
                        _ => {}
                    }
                }
            }
            "user" | "attachment" => {
                let results = v["message"]["content"].as_array().into_iter().flatten();
                for (i, b) in results
                    .enumerate()
                    .filter(|(_, b)| b["type"] == "tool_result")
                {
                    let id = b["tool_use_id"].as_str().unwrap_or_default();
                    // A result whose call is not in this file cannot say what
                    // it is the result of.
                    let Some((tool, input)) = calls.remove(id) else {
                        continue;
                    };
                    let shown = parts_text(&b["content"], Some("text"));
                    let shown = unspilled(&shown, &spilled).unwrap_or(shown);
                    let failed = b["is_error"] == true;
                    talk.tool(moment(&format!(":{i}")), &tool, &input, &shown, failed)?;
                }
                if v["isMeta"] == true {
                    return Ok(());
                }
                for (_, said, by) in line_turns(&v, &CLAUDE_CODE_RECORD) {
                    if printed(&said) {
                        continue;
                    }
                    let by = if of_agent {
                        // Its task, unless the program says whose turn it is.
                        by.filter(|b| b != OPERATOR)
                            .or_else(|| Some(SUBAGENT.to_string()))
                    } else {
                        by.or_else(|| written_by(&v, &said))
                    };
                    talk.prompt(moment(""), by.as_deref(), &said)?;
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    talk.end()?;
    got.known = known;
    Ok(got)
}

/// A copy of what was sent to the model: the conversation again, whole, at
/// every call. Told from its first bytes on, so it is not even parsed.
fn is_request(line: &[u8]) -> bool {
    const KIND: &[u8] = b"\"type\":\"api-request";
    line.windows(KIND.len()).take(4096).any(|w| w == KIND)
}

/// Who wrote a user line that names no author, as builds before Claude Code
/// recorded one left it: a command writes itself in tags, and a line that
/// was submitted says in which permission mode.
fn written_by(line: &Value, said: &str) -> Option<String> {
    if ["<command-name>", "<command-message>", "<bash-input>"]
        .iter()
        .any(|t| said.trim_start().starts_with(t))
    {
        return Some(COMMAND.into());
    }
    text(line, "permissionMode").map(|_| OPERATOR.into())
}

/// Who wrote a user line of a copy another program made of a transcript: the
/// copy keeps the words alone, and what Claude Code itself puts in names
/// itself in a tag. `None` for what is nobody's words.
pub(super) fn copied_author(said: &str) -> Option<&'static str> {
    let said = said.trim_start();
    if printed(said) {
        return None;
    }
    Some(
        [
            ("<command-", COMMAND),
            ("<bash-input>", COMMAND),
            ("<task-notification>", "task-notification"),
            ("<system-reminder>", "meta"),
        ]
        .iter()
        .find(|(t, _)| said.starts_with(t))
        .map_or(OPERATOR, |(_, by)| by),
    )
}

/// What a command printed, or the mark of an interrupted turn: nobody's
/// words.
fn printed(said: &str) -> bool {
    [
        "<local-command-stdout>",
        "<local-command-stderr>",
        "<bash-stdout>",
        "<bash-stderr>",
        "[Request interrupted",
    ]
    .iter()
    .any(|t| said.trim_start().starts_with(t))
}

/// The whole of a result Claude Code moved to a file, leaving its first two
/// kilobytes and the file's name. The name is looked for in the session's
/// own folder: the path in the text is where that was then.
fn unspilled(shown: &str, folder: &Path) -> Option<String> {
    if !shown.trim_start().starts_with("<persisted-output>") {
        return None;
    }
    let (_, rest) = shown.split_once("saved to: ")?;
    let file = rest.lines().next()?.trim().rsplit(['/', '\\']).next()?;
    // A name, never a way out of the folder.
    if file.is_empty() || file == ".." {
        return None;
    }
    lines::spilled(&folder.join(file))
}

/// The prompts of `history.jsonl`, as a second record of each session.
fn prompts(path: &Path, out: &mut Sink<'_>) -> Result<Readout> {
    let mut talk = Talk::of(Record::Log, "claude-code", out);
    let mut known = 0;
    let mut got = lines::each(path, &|_| false, &mut |_, v| {
        let (Some(session), Some(at), Some(said)) = (
            text(&v, "sessionId"),
            when(&v["timestamp"]),
            text(&v, "display"),
        ) else {
            // The oldest entries name no session.
            known += usize::from(v["display"].is_string());
            return Ok(());
        };
        known += 1;
        let mut said = said.to_string();
        for (n, p) in v["pastedContents"].as_object().into_iter().flatten() {
            let content = text(p, "content").map(str::to_string).or_else(|| {
                let file = format!("{}.txt", text(p, "contentHash")?);
                lines::spilled(&path.with_file_name("paste-cache").join(file))
            });
            let mark = format!("[Pasted text #{n}");
            if let (Some(content), Some(start)) = (content, said.find(&mark)) {
                if let Some(end) = said[start..].find(']') {
                    said.replace_range(start..=start + end, &content);
                }
            }
        }
        talk.prompt(
            Moment {
                key: format!("log:{session}:{at}"),
                at,
                session,
                folder: v["project"].as_str().unwrap_or_default(),
            },
            Some(OPERATOR),
            &said,
        )
    })?;
    got.known = known;
    Ok(got)
}

/// The session a transcript under a config folder is of, for Codex's list of
/// the sessions it copied.
pub(super) fn session_of(path: &str) -> Option<String> {
    let p = Path::new(path);
    let main = above(p, 2) == "projects" && is_session(p);
    main.then(|| stem(p).to_string())
}
