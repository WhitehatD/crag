//! GitHub Copilot's two stores: VS Code's chat and the command line's.
//!
//! VS Code keeps a file per session, `chatSessions/<session>.jsonl` under
//! the window's storage folder. It is not a list of messages but of edits to
//! one object, replayed from the first line before anything in it is read;
//! until 1.109 it was that object itself, as `<session>.json`.
//!
//! The command line keeps a folder per session,
//! `~/.copilot/session-state/<session>/`, with an event per line in
//! `events.jsonl`. A long log is cut into numbered parts, and the newest
//! starts with copies of older events, marked as such.
//!
//! The JetBrains plugin keeps its chats in a Java database this crag has no
//! reader for: they are counted and said to be left.

use super::places::{above, changed, entries, files, name, stamp, stem};
use super::talk::Moment;
use super::{
    decoded, get, lines, text, uri_path, when, Found, Places, Reader, Readout, Sink, Source,
    Stores, Talk, SUBAGENT,
};
use crate::observe::OPERATOR;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub struct Copilot;

const EDITORS: [&str; 2] = ["Code", "Code - Insiders"];

fn command_line(at: &Places) -> PathBuf {
    at.var_dir("COPILOT_HOME")
        .unwrap_or_else(|| at.home(".copilot"))
}

impl Reader for Copilot {
    fn agent(&self) -> &'static str {
        "copilot"
    }

    fn find(&self, at: &Places, _: &Stores) -> Found {
        let mut found = Found::default();
        let mut chats = HashSet::new();
        let mut logs = Vec::new();
        for editor in EDITORS {
            let user = at.config().join(editor).join("User");
            let empty = user.join("globalStorage").join("emptyWindowChatSessions");
            let mut folders = vec![(empty, None)];
            for w in entries(&user.join("workspaceStorage")) {
                let folder = window_folder(&w);
                let kept = w.join("GitHub.copilot-chat").join("transcripts");
                logs.extend(
                    files(&kept, 0, &is_jsonl)
                        .into_iter()
                        .map(|f| (f, folder.clone())),
                );
                folders.push((w.join("chatSessions"), folder));
            }
            for (dir, folder) in folders {
                for f in files(&dir, 0, &|f| {
                    f.extension().is_some_and(|e| e == "jsonl" || e == "json")
                }) {
                    // VS Code reads the newer form where both are there.
                    let old = f.extension().is_some_and(|e| e == "json");
                    if old && f.with_extension("jsonl").is_file() || !was_used(&f) {
                        continue;
                    }
                    let first = lines::head(&f, 1);
                    let first = first.first().unwrap_or(&Value::Null);
                    let began = when(&first["v"]["creationDate"])
                        .or_else(|| when(&first["creationDate"]))
                        .or_else(|| changed(&f));
                    chats.insert(stem(&f).to_string());
                    found.sources.push(Source {
                        id: crate::paths::slash(&f),
                        stamp: stamp(&[&f]),
                        session: Some(stem(&f).to_string()),
                        counted: true,
                        from: began,
                        folder: folder.clone(),
                    });
                }
            }
        }
        for (f, folder) in logs {
            if !chats.contains(stem(&f)) {
                found.sources.push(Source {
                    id: crate::paths::slash(&f),
                    stamp: stamp(&[&f]),
                    session: Some(stem(&f).to_string()),
                    counted: true,
                    from: log_began(&f),
                    folder,
                });
            }
        }
        let home = command_line(at);
        for s in entries(&home.join("session-state")) {
            let (parts, session) = if s.is_dir() {
                (parts(&s), name(&s))
            } else if is_jsonl(&s) {
                (vec![s.clone()], stem(&s))
            } else {
                continue;
            };
            if parts.is_empty() || session.starts_with('.') {
                continue;
            }
            let paths: Vec<&Path> = parts.iter().map(PathBuf::as_path).collect();
            found.sources.push(Source {
                id: crate::paths::slash(&s),
                stamp: stamp(&paths),
                session: Some(session.to_string()),
                counted: true,
                from: log_began(&parts[0]),
                folder: None,
            });
        }
        let old = entries(&home.join("history-session-state")).len();
        if old > 0 {
            found.cannot(
                crate::words::plural(old, "Copilot CLI session") + " from before October 2025",
                "kept in an older format this crag has no reader for",
            );
        }
        let jetbrains = match at.os {
            super::Os::Windows => at.local(),
            _ => at.home(".config"),
        };
        let stores = files(&jetbrains.join("github-copilot"), 3, &|f| {
            // A store never written to is a hundred kilobytes of nothing.
            name(f).ends_with("nitrite.db") && std::fs::metadata(f).is_ok_and(|m| m.len() > 100_000)
        });
        if !stores.is_empty() {
            found.cannot(
                crate::words::plural(stores.len(), "chat store") + " of Copilot in JetBrains",
                "kept in a Java database this crag has no reader for",
            );
        }
        found
    }

    fn read(&self, _: &Places, _: &Stores, source: &Source, out: &mut Sink<'_>) -> Result<Readout> {
        let path = Path::new(&source.id);
        if above(path, 1) == "transcripts" {
            return events(&[path.to_path_buf()], source, None, out);
        }
        if above(path, 1) == "session-state" {
            let parts = if path.is_dir() {
                parts(path)
            } else {
                vec![path.to_path_buf()]
            };
            return events(&parts, source, workspace_folder(path), out);
        }
        chat(path, source, out)
    }
}

fn is_jsonl(f: &Path) -> bool {
    f.extension().is_some_and(|e| e == "jsonl")
}

/// The folder of a window: its own, or the first of its workspace file.
fn window_folder(window: &Path) -> Option<String> {
    let j = lines::json(&window.join("workspace.json"))?;
    if let Some(f) = text(&j, "folder") {
        return Some(uri_path(f));
    }
    let file = uri_path(text(&j, "workspace")?);
    let list = lines::json(Path::new(&file));
    let first = list
        .as_ref()
        .and_then(|l| text(&l["folders"][0], "path").map(str::to_string));
    let dir = Path::new(&file).parent()?;
    Some(match first {
        Some(p) if Path::new(&p).is_absolute() => p,
        Some(p) if p != "." => crate::paths::slash(dir.join(p)),
        _ => crate::paths::slash(dir),
    })
}

/// Whether anything was ever asked in it: most of these files are a panel
/// opened and closed.
fn was_used(f: &Path) -> bool {
    const ASKED: &[u8] = b"\"requestId\"";
    std::fs::read(f).is_ok_and(|b| b.windows(ASKED.len()).any(|w| w == ASKED))
}

/// The object a file of edits comes to. `None` when its first line is not
/// one, or an edit is of a kind that cannot be followed: half a replay is
/// not what was said.
fn replayed(path: &Path) -> Result<(Option<Value>, Readout)> {
    let mut whole: Option<Value> = None;
    let mut lost = false;
    let got = lines::each(path, &|_| false, &mut |_, line| {
        let kind = line["kind"].as_i64();
        if line["requests"].is_array() || kind == Some(0) {
            whole = Some(if kind == Some(0) {
                line["v"].clone()
            } else {
                line
            });
            return Ok(());
        }
        let Some(root) = whole.as_mut() else {
            return Ok(());
        };
        let Some((last, keys)) = line["k"].as_array().and_then(|k| k.split_last()) else {
            lost = true;
            return Ok(());
        };
        let mut at = root;
        for k in keys {
            at = match (k.as_u64(), k.as_str()) {
                (Some(i), _) => match at.get_mut(i as usize) {
                    Some(v) => v,
                    None => return Ok(()),
                },
                (_, Some(k)) => match at.as_object_mut() {
                    Some(o) => o.entry(k).or_insert_with(|| json!({})),
                    None => return Ok(()),
                },
                _ => return Ok(()),
            };
        }
        match kind {
            Some(1) => set(at, last, line["v"].clone()),
            Some(2) => {
                let list = match (last.as_u64(), last.as_str()) {
                    (Some(i), _) => at.get_mut(i as usize),
                    (_, Some(k)) => at
                        .as_object_mut()
                        .map(|o| o.entry(k).or_insert_with(|| json!([]))),
                    _ => None,
                };
                if let Some(list) = list {
                    if !list.is_array() {
                        *list = json!([]);
                    }
                    let list = list.as_array_mut().expect("made one above");
                    if let Some(i) = line["i"].as_u64() {
                        list.truncate(i as usize);
                    }
                    list.extend(line["v"].as_array().cloned().unwrap_or_default());
                }
            }
            Some(3) => match (last.as_u64(), last.as_str()) {
                (Some(i), _) => {
                    if let Some(a) = at.as_array_mut().filter(|a| (i as usize) < a.len()) {
                        a.remove(i as usize);
                    }
                }
                (_, Some(k)) => {
                    if let Some(o) = at.as_object_mut() {
                        o.remove(k);
                    }
                }
                _ => {}
            },
            _ => lost = true,
        }
        Ok(())
    })?;
    Ok((whole.filter(|_| !lost), got))
}

fn set(at: &mut Value, key: &Value, v: Value) {
    match (key.as_u64(), key.as_str()) {
        (Some(i), _) => {
            if let Some(a) = at.as_array_mut() {
                let i = i as usize;
                if i < a.len() {
                    a[i] = v;
                } else if i == a.len() {
                    a.push(v);
                }
            }
        }
        (_, Some(k)) => {
            if let Some(o) = at.as_object_mut() {
                o.insert(k.to_string(), v);
            }
        }
        _ => {}
    }
}

/// One session of VS Code's chat.
fn chat(path: &Path, source: &Source, out: &mut Sink<'_>) -> Result<Readout> {
    let (whole, mut got) = if path.extension().is_some_and(|e| e == "json") {
        // One object over many lines.
        let v = lines::json(path);
        let got = Readout {
            records: usize::from(v.is_some()),
            broken: usize::from(v.is_none()),
            known: 0,
        };
        (v, got)
    } else {
        replayed(path)?
    };
    let Some(s) = whole.filter(|w| w["requests"].is_array()) else {
        got.known = 0;
        return Ok(got);
    };
    got.known = 1;
    let session = text(&s, "sessionId")
        .map(str::to_string)
        .or_else(|| source.session.clone())
        .unwrap_or_default();
    let folder = text(&s, "workingDirectory")
        .map(uri_path)
        .or_else(|| source.folder.clone())
        .unwrap_or_default();
    let mut talk = Talk::new("copilot", out);
    for (n, r) in s["requests"].as_array().into_iter().flatten().enumerate() {
        let turn = text(r, "requestId")
            .map(str::to_string)
            .unwrap_or_else(|| n.to_string());
        let asked_at = when(&r["timestamp"]).or(source.from).unwrap_or(0);
        let m = |part: String, at: u64| Moment {
            key: format!("{session}:{turn}{part}"),
            at,
            session: &session,
            folder: &folder,
        };
        let by = if [
            "isSystemInitiated",
            "hiddenFromTranscript",
            "requestHiddenFromTranscript",
        ]
        .iter()
        .any(|k| r[*k] == true)
        {
            "system"
        } else {
            OPERATOR
        };
        // The text alone in the oldest files.
        let said = text(r, "message.text")
            .or_else(|| r["message"].as_str())
            .unwrap_or_default();
        talk.prompt(m(String::new(), asked_at), Some(by), said)?;
        let meta = &r["result"]["metadata"];
        let rounds = meta["toolCallRounds"].as_array();
        for (i, round) in rounds.into_iter().flatten().enumerate() {
            let at = when(&round["timestamp"]).unwrap_or(asked_at).max(asked_at);
            let said = round["response"].as_str().unwrap_or_default();
            talk.reply(m(format!(":r{i}"), at), &format!("{turn}:{i}"), said)?;
            for c in round["toolCalls"].as_array().into_iter().flatten() {
                let id = text(c, "id").unwrap_or_default();
                let shown: String = meta["toolCallResults"][id]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|p| match p["value"].as_str() {
                        Some(t) => t.to_string(),
                        None => drawn(&p["value"]["node"]),
                    })
                    .collect();
                talk.tool(
                    m(format!(":{}", plain_id(id)), at),
                    text(c, "name").unwrap_or_default(),
                    &decoded(&c["arguments"]),
                    &shown,
                    false,
                )?;
            }
        }
        // What the panel showed: all there is of an older turn, and the last
        // words of one that was stopped.
        let done = when(&r["modelState"]["completedAt"])
            .unwrap_or(asked_at)
            .max(asked_at);
        let stopped = r["modelState"]["value"] == 2;
        if rounds.is_none_or(|r| r.is_empty()) || stopped {
            let mut words = String::new();
            for part in r["response"].as_array().into_iter().flatten() {
                let kind = part["kind"].as_str();
                if kind == Some("toolInvocationSerialized") {
                    // What was said before a call is not the reply.
                    words.clear();
                    if rounds.is_none_or(|r| r.is_empty()) {
                        shown_call(&mut talk, part, |p| m(p, done))?;
                    }
                } else if kind.is_none() {
                    let t = part
                        .as_str()
                        .or_else(|| part["value"].as_str())
                        .or_else(|| part["value"]["value"].as_str());
                    words.push_str(t.unwrap_or_default());
                }
            }
            talk.reply(m(":shown".into(), done), &format!("{turn}:shown"), &words)?;
        }
    }
    talk.end()?;
    Ok(got)
}

/// A call as the panel showed it.
fn shown_call<'m>(
    talk: &mut Talk<'_, '_>,
    part: &'m Value,
    m: impl Fn(String) -> Moment<'m>,
) -> Result<()> {
    let id = text(part, "toolCallId").unwrap_or_default();
    let data = &part["toolSpecificData"];
    let asked = match text(data, "commandLine.original") {
        Some(c) => json!({ "command": c }),
        None => {
            let about = text(part, "invocationMessage.value")
                .or_else(|| part["invocationMessage"].as_str())
                .unwrap_or_default();
            json!(about)
        }
    };
    let shown = text(data, "terminalCommandOutput.text")
        .map(str::to_string)
        .unwrap_or_else(|| crate::observe::call::response_text(&part["resultDetails"]));
    let tool = text(part, "toolId").unwrap_or_default();
    talk.tool(m(format!(":{}", plain_id(id))), tool, &asked, &shown, false)
}

/// A call's id without what VS Code adds to it in one of its two places.
fn plain_id(id: &str) -> &str {
    id.split("__vscode-").next().unwrap_or(id)
}

/// The text of a drawn result: a tree whose leaves are the pieces.
fn drawn(node: &Value) -> String {
    let mut out = String::new();
    let mut open = vec![node];
    while let Some(n) = open.pop() {
        if n["type"] == 2 {
            if n["lineBreakBefore"] == true {
                out.push('\n');
            }
            out.push_str(n["text"].as_str().unwrap_or_default());
        }
        open.extend(n["children"].as_array().into_iter().flatten().rev());
    }
    out
}

/// A command-line session's log, oldest part first.
fn parts(session: &Path) -> Vec<PathBuf> {
    let number = |f: &Path| -> Option<u64> {
        name(f)
            .strip_prefix("events.")?
            .strip_suffix("jsonl")?
            .trim_end_matches('.')
            .parse()
            .ok()
    };
    let mut out = files(session, 0, &|f| {
        name(f) == "events.jsonl" || number(f).is_some()
    });
    out.sort_by_key(|f| number(f).unwrap_or(u64::MAX));
    out
}

fn log_began(f: &Path) -> Option<u64> {
    lines::head(f, 3)
        .iter()
        .find_map(|l| when(&l["occurredAt"]).or_else(|| when(&l["timestamp"])))
        .or_else(|| changed(f))
}

/// `cwd` of `workspace.yaml`, whose every line is `key: value`.
fn workspace_folder(session: &Path) -> Option<String> {
    let y = std::fs::read_to_string(session.join("workspace.yaml")).ok()?;
    y.lines()
        .find_map(|l| l.strip_prefix("cwd:"))
        .map(|v| v.trim().trim_matches(['"', '\'']).replace("\\\\", "\\"))
        .filter(|v| !v.is_empty())
}

/// A command-line session.
fn events(
    parts: &[PathBuf],
    source: &Source,
    folder: Option<String>,
    out: &mut Sink<'_>,
) -> Result<Readout> {
    let session = source.session.clone().unwrap_or_default();
    let mut folder = folder.or_else(|| source.folder.clone()).unwrap_or_default();
    let mut talk = Talk::new("copilot", out);
    let mut calls: HashMap<String, (String, Value)> = HashMap::new();
    let mut total = Readout::default();
    let mut known = 0;
    let mut last = source.from.unwrap_or(0);
    for path in parts {
        let got = lines::each(path, &|_| false, &mut |n, v| {
            let kind = v["type"].as_str().unwrap_or_default();
            let d = &v["data"];
            known += usize::from(
                ["session.", "user.", "assistant.", "tool.", "subagent."]
                    .iter()
                    .any(|k| kind.starts_with(k)),
            );
            if v["checkpoint"] == true || v["ephemeral"] == true {
                return Ok(());
            }
            let at = when(&v["occurredAt"])
                .or_else(|| when(&v["timestamp"]))
                .unwrap_or(last);
            last = at;
            let of_agent = !v["agentId"].is_null()
                || !d["agentId"].is_null()
                || !d["parentToolCallId"].is_null();
            let key = text(&v, "id")
                .map(str::to_string)
                .unwrap_or_else(|| format!("{session}:{}:{n}", name(path)));
            let place = folder.clone();
            let m = || Moment {
                key: key.clone(),
                at,
                session: &session,
                folder: &place,
            };
            match kind {
                "session.start" | "session.resume" => {
                    if let Some(c) = text(d, "context.cwd") {
                        folder = c.into();
                    }
                }
                "session.context_changed" => {
                    if let Some(c) = text(d, "cwd") {
                        folder = c.into();
                    }
                }
                "user.message" => {
                    let source = text(d, "source").unwrap_or_default();
                    let by = if of_agent || source.starts_with("agent-") {
                        SUBAGENT
                    } else if d["isAutopilotContinuation"] == true
                        || d["agentAuthored"] == true
                        || source.starts_with("skill-")
                    {
                        "system"
                    } else {
                        OPERATOR
                    };
                    talk.prompt(m(), Some(by), d["content"].as_str().unwrap_or_default())?;
                }
                // A subagent's words come back as its call's result.
                "assistant.message" if !of_agent => {
                    let message = text(d, "messageId").unwrap_or(&key);
                    talk.reply(m(), message, d["content"].as_str().unwrap_or_default())?;
                }
                "tool.execution_start" => {
                    if let Some(id) = text(d, "toolCallId") {
                        let tool = match (text(d, "mcpServerName"), text(d, "mcpToolName")) {
                            (Some(s), Some(t)) => format!("mcp__{s}__{t}"),
                            _ => text(d, "toolName").unwrap_or_default().to_string(),
                        };
                        calls.insert(id.into(), (tool, decoded(&d["arguments"])));
                    }
                }
                "tool.execution_complete" => {
                    let id = text(d, "toolCallId").unwrap_or_default();
                    if let Some((tool, asked)) = calls.remove(id) {
                        let failed = d["success"] == false;
                        let shown = text(d, "result.content")
                            .or_else(|| text(d, "result.detailedContent"))
                            .or_else(|| text(d, "error.message"))
                            .unwrap_or_default();
                        talk.tool(m(), &tool, &asked, shown, failed)?;
                    }
                }
                "session.compaction_complete" => {
                    let said = get(d, "summaryContent").as_str().unwrap_or_default();
                    talk.prompt(m(), Some("compact-summary"), said)?;
                }
                _ => {}
            }
            Ok(())
        })?;
        total.broken += got.broken;
        total.records += got.records;
    }
    talk.end()?;
    total.known = known;
    Ok(total)
}
