//! Gemini CLI's chats: `~/.gemini/tmp/<project>/chats/`, on every system.
//! Until 0.39 a session was one JSON object, since then one record per line,
//! where the same message is written again as it grows and other lines take
//! messages back, shorten or mask them.
//!
//! What was said is what this reads, not what the program would load: a
//! message taken back was still said, and after a compression the program's
//! own view holds none of the person's prompts while the file holds them
//! all. So every message ever written counts, by the first form of it that
//! says anything, and every call by its first finished result.
//!
//! `<project>` is a digest of the folder's path, or a short name beside a
//! file with the path in lower case (on Windows). The true path is found by
//! comparing digests.

use super::places::{above, changed, entries, files, name, stamp};
use super::talk::Moment;
use super::{
    lines, text, when, Found, Places, Reader, Readout, Sink, Source, Stores, Talk, SUBAGENT,
};
use crate::observe::OPERATOR;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub struct GeminiCli;

/// The program's folder, wherever it may be: its own variable, home, and
/// where its macOS sandbox keeps it.
fn roots(at: &Places) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = at
        .var_dir("GEMINI_CLI_HOME")
        .map(|d| d.join(".gemini"))
        .into_iter()
        .chain([at.home(".gemini"), at.home(".cache/.gemini")])
        .collect();
    out.dedup();
    out
}

fn is_chat(f: &Path) -> bool {
    f.extension().is_some_and(|e| e == "json" || e == "jsonl")
}

impl Reader for GeminiCli {
    fn agent(&self) -> &'static str {
        "gemini-cli"
    }

    fn find(&self, at: &Places, _: &Stores) -> Found {
        let mut found = Found::default();
        let mut logs = Vec::new();
        let mut held = HashSet::new();
        let mut saved = 0;
        for root in roots(at) {
            for project in entries(&root.join("tmp")) {
                let chats = files(&project.join("chats"), 2, &is_chat);
                if chats.is_empty() {
                    saved += files(&project, 0, &|f| {
                        name(f).starts_with("checkpoint") && name(f).ends_with(".json")
                    })
                    .len();
                }
                for f in chats {
                    // One object over many lines before 0.39, else a line.
                    let head = lines::head(&f, 1).into_iter().next();
                    let head = head.or_else(|| lines::json(&f)).unwrap_or(Value::Null);
                    let sub = above(&f, 1) != "chats" || head["kind"] == "subagent";
                    let session = if above(&f, 1) != "chats" {
                        Some(above(&f, 1).to_string())
                    } else {
                        text(&head, "sessionId").map(str::to_string)
                    };
                    held.extend(session.clone());
                    found.sources.push(Source {
                        id: crate::paths::slash(&f),
                        stamp: stamp(&[&f]),
                        session,
                        counted: !sub,
                        from: when(&head["startTime"]).or_else(|| changed(&f)),
                        folder: None,
                    });
                }
                let log = project.join("logs.json");
                if log.is_file() {
                    logs.push(log);
                }
            }
        }
        // Prompts of sessions whose chat was deleted, or from before chats
        // were kept.
        let mut older = HashSet::new();
        for log in logs {
            let all = lines::json(&log).unwrap_or(Value::Null);
            let left: Vec<&Value> = all
                .as_array()
                .into_iter()
                .flatten()
                .filter(|e| text(e, "sessionId").is_some_and(|s| !held.contains(s)))
                .collect();
            if left.is_empty() {
                continue;
            }
            older.extend(
                left.iter()
                    .filter_map(|e| text(e, "sessionId"))
                    .map(str::to_string),
            );
            found.sources.push(Source {
                id: crate::paths::slash(&log),
                stamp: stamp(&[&log]),
                session: None,
                counted: false,
                from: left.iter().filter_map(|e| when(&e["timestamp"])).min(),
                folder: None,
            });
        }
        if !older.is_empty() {
            found.also.push(format!(
                "the prompts of {} whose chat is gone",
                crate::words::plural(older.len(), "session")
            ));
        }
        if saved > 0 {
            found.cannot(
                crate::words::plural(saved, "chat") + " saved with /chat save",
                "they say neither when they were nor which session they are from",
            );
        }
        found
    }

    fn read(&self, _: &Places, _: &Stores, source: &Source, out: &mut Sink<'_>) -> Result<Readout> {
        let path = Path::new(&source.id);
        if name(path) == "logs.json" {
            return prompts(path, out);
        }
        chat(path, source, out)
    }
}

/// The folder of a project, as its own file says it.
fn project_root(project: &Path) -> Option<String> {
    std::fs::read_to_string(project.join(".project_root"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// The project a file under `tmp/<project>/` is of.
fn project_of(path: &Path) -> &Path {
    path.ancestors()
        .find(|p| above(p, 1) == "tmp")
        .unwrap_or(path)
}

/// Every part's text; reasoning left out.
fn said(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(said).collect(),
        Value::Object(_) if v["thought"] == true => String::new(),
        _ => v["text"].as_str().unwrap_or_default().to_string(),
    }
}

/// What a call returned: the text inside its response.
fn returned(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .map(returned)
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => {
            let r = &v["functionResponse"]["response"];
            text(r, "output")
                .or_else(|| text(r, "error"))
                .or_else(|| text(v, "text"))
                .map(str::to_string)
                .unwrap_or_else(|| crate::observe::call::response_text(r))
        }
    }
}

/// The whole of a result cut for the model, from the file it names, looked
/// for among the project's own.
fn unspilled(shown: &str, project: &Path) -> Option<String> {
    if !shown.starts_with("Output too large. Showing first") {
        return None;
    }
    let (_, rest) = shown.split_once("For full output see: ")?;
    let mut parts = rest.lines().next()?.trim().rsplit(['/', '\\']);
    let (file, dir) = (parts.next()?, parts.next()?);
    if [file, dir].iter().any(|p| p.is_empty() || p.contains("..")) {
        return None;
    }
    lines::spilled(&project.join("tool-outputs").join(dir).join(file))
}

fn chat(path: &Path, source: &Source, out: &mut Sink<'_>) -> Result<Readout> {
    let mut hash = String::new();
    let mut order: Vec<String> = Vec::new();
    let mut messages: HashMap<String, Value> = HashMap::new();
    let mut calls: HashMap<String, Value> = HashMap::new();
    let mut directories: Vec<String> = Vec::new();
    let mut known = 0;
    let mut take = |v: Value| {
        let meta = if v["$set"].is_object() {
            known += 1;
            &v["$set"]
        } else {
            &v
        };
        if let Some(h) = text(meta, "projectHash") {
            known += 1;
            hash = h.to_string();
        }
        directories.extend(
            meta["directories"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|d| d.as_str().map(str::to_string)),
        );
        let listed = meta["messages"].as_array().into_iter().flatten();
        for m in listed.chain(v["id"].is_string().then_some(&v)) {
            let (Some(id), Some(_)) = (text(m, "id"), text(m, "type")) else {
                continue;
            };
            known += 1;
            for c in m["toolCalls"].as_array().into_iter().flatten() {
                let Some(call) = text(c, "id") else { continue };
                if !calls.get(call).is_some_and(finished) {
                    calls.insert(call.to_string(), c.clone());
                }
            }
            match messages.get_mut(id) {
                None => {
                    order.push(id.to_string());
                    messages.insert(id.to_string(), m.clone());
                }
                Some(old) => {
                    if said(&old["content"]).is_empty() && !said(&m["content"]).is_empty() {
                        old["content"] = m["content"].clone();
                    }
                    if !m["toolCalls"].is_null() {
                        old["toolCalls"] = m["toolCalls"].clone();
                    }
                }
            }
        }
    };
    let mut got = match lines::json(path) {
        Some(v) => {
            take(v);
            Readout {
                records: 1,
                ..Default::default()
            }
        }
        None => lines::each(path, &|_| false, &mut |_, v| {
            take(v);
            Ok(())
        })?,
    };
    got.known = known;

    let project = project_of(path);
    let folder = folder(project, &hash, &directories, &messages, &calls).unwrap_or_default();
    let session = source.session.clone().unwrap_or_default();
    let typed: HashSet<String> = lines::json(&project.join("logs.json"))
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|e| text(e, "sessionId") == Some(&session))
        .filter_map(|e| Some(text(e, "message")?.trim().to_string()))
        .collect();
    let mut talk = Talk::new("gemini-cli", out);
    let mut now = source.from.unwrap_or(0);
    for id in &order {
        let v = &messages[id];
        now = when(&v["timestamp"]).unwrap_or(now);
        let m = |part: &str, at: u64| Moment {
            key: format!("{session}:{id}{part}"),
            at,
            session: &session,
            folder: &folder,
        };
        match v["type"].as_str() {
            Some("user") => {
                let shown = said(&v["displayContent"]);
                let words = if shown.trim().is_empty() {
                    said(&v["content"])
                } else {
                    shown
                };
                let start = words.trim_start();
                if start.starts_with("<session_context>") || start.starts_with("<hook_context>") {
                    continue;
                }
                let by = if !source.counted {
                    Some(SUBAGENT)
                } else if start.starts_with("<state_snapshot>") {
                    Some("compact-summary")
                } else {
                    // Its log holds what was typed at its screen. What is
                    // not in it may be a script's or a person's: not said.
                    typed.contains(words.trim()).then_some(OPERATOR)
                };
                talk.prompt(m("", now), by, &words)?;
            }
            Some("gemini") => {
                for c in v["toolCalls"].as_array().into_iter().flatten() {
                    let Some(call) = text(c, "id") else { continue };
                    let c = calls.get(call).unwrap_or(c);
                    // Stopped before it was done: it returned nothing.
                    if !finished(c) {
                        continue;
                    }
                    let shown = returned(&c["result"]);
                    let shown = unspilled(&shown, project).unwrap_or(shown);
                    let at = when(&c["timestamp"]).unwrap_or(now);
                    talk.tool(
                        m(&format!(":{call}"), at),
                        text(c, "name").unwrap_or_default(),
                        &c["args"],
                        &shown,
                        c["status"] == "error",
                    )?;
                }
                if source.counted {
                    talk.reply(m("", now), id, &said(&v["content"]))?;
                }
            }
            _ => {}
        }
    }
    talk.end()?;
    Ok(got)
}

fn finished(call: &Value) -> bool {
    matches!(
        call["status"].as_str(),
        Some("success" | "error" | "cancelled")
    )
}

/// The project's folder in its true letters: the first path seen in the
/// chat whose digest is the project's, else the path as the program kept it.
fn folder(
    project: &Path,
    hash: &str,
    directories: &[String],
    messages: &HashMap<String, Value>,
    calls: &HashMap<String, Value>,
) -> Option<String> {
    let mut seen: Vec<String> = directories.to_vec();
    for m in messages.values() {
        let words = said(&m["content"]);
        if let Some((_, list)) = words.split_once("Workspace Directories:**") {
            seen.extend(
                list.lines()
                    .skip(1)
                    .map_while(|l| l.trim_end().strip_prefix("  - "))
                    .map(str::to_string),
            );
        }
    }
    let kept = project_root(project);
    for c in calls.values() {
        for k in ["file_path", "absolute_path", "dir_path", "path"] {
            if let Some(p) = text(&c["args"], k) {
                seen.extend(parents(p));
            }
        }
    }
    // The drive in capitals is how Windows itself writes it.
    if let Some(k) = &kept {
        let mut c = k.chars();
        if let Some(first) = c.next() {
            seen.push(first.to_ascii_uppercase().to_string() + c.as_str());
        }
    }
    seen.into_iter()
        .find(|p| {
            let d = crate::identity::author::sha256(p.as_bytes());
            crate::identity::author::hex(&d) == hash
        })
        .or(kept)
}

/// Every folder above `p`, as `p` spells them.
fn parents(p: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut p = p;
    while let Some(i) = p.rfind(['/', '\\']) {
        p = &p[..i];
        if !p.is_empty() {
            out.push(p.to_string());
        }
    }
    out
}

/// `logs.json`: what was typed at the program's screen, as a second record.
fn prompts(path: &Path, out: &mut Sink<'_>) -> Result<Readout> {
    let mut got = Readout::default();
    let Some(all) = lines::json(path) else {
        got.broken = 1;
        return Ok(got);
    };
    let folder = project_root(project_of(path)).unwrap_or_default();
    let mut talk = Talk::fallback("gemini-cli", out);
    for e in all.as_array().into_iter().flatten() {
        got.records += 1;
        let (Some(session), Some(at), Some(said)) = (
            text(e, "sessionId"),
            when(&e["timestamp"]),
            text(e, "message"),
        ) else {
            continue;
        };
        got.known += 1;
        let m = Moment {
            key: format!("log:{session}:{}", e.get("messageId").unwrap_or(&json!(at))),
            at,
            session,
            folder: &folder,
        };
        talk.prompt(m, Some(OPERATOR), said)?;
    }
    Ok(got)
}
