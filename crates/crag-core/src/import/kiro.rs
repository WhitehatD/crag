//! Kiro's stores: the terminal's (`~/.kiro/sessions/cli/<session>.jsonl`
//! with a header beside it), the editor's
//! (`~/.kiro/sessions/<window>/sess_<id>/messages.jsonl`), and the database
//! the terminal keeps chats without a screen in (`kiro-cli/data.sqlite3`,
//! a row per conversation). What the editor kept before 1.0 is elsewhere
//! ([`super::kiro_editor`]).
//!
//! Only a prompt has a time in the first and the last: what follows it takes
//! that time, a moment apart to keep the order.

use super::places::{above, changed, files, name, stamp, stem};
use super::store::{column, has_table, json};
use super::talk::Moment;
use super::{
    get, kiro_editor, lines, local_path, parts_text, text, when, Found, Places, Reader, Readout,
    Sink, Source, Stores, Talk, SUBAGENT,
};
use crate::observe::call::response_text;
use crate::observe::OPERATOR;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

pub struct Kiro;

impl Reader for Kiro {
    fn agent(&self) -> &'static str {
        "kiro"
    }

    fn find(&self, at: &Places, stores: &Stores) -> Found {
        let mut found = Found::default();
        let root = at.home(".kiro/sessions");
        for f in files(&root, 2, &|f| f.extension().is_some_and(|e| e == "jsonl")) {
            let editor = name(&f) == "messages.jsonl" && above(&f, 1).starts_with("sess_");
            if !editor && above(&f, 1) != "cli" {
                continue;
            }
            let head = if editor {
                f.with_file_name("session.json")
            } else {
                f.with_extension("json")
            };
            let head = lines::json(&head).unwrap_or(Value::Null);
            let (id, folder) = if editor {
                (text(&head, "id"), head["workspacePaths"][0].as_str())
            } else {
                (text(&head, "session_id"), text(&head, "cwd"))
            };
            let named = if editor { above(&f, 1) } else { stem(&f) };
            found.sources.push(Source {
                id: crate::paths::slash(&f),
                stamp: stamp(&[&f]),
                session: Some(id.unwrap_or(named).to_string()),
                counted: text(&head, "parent_session_id").is_none(),
                from: when(&head["createdAt"])
                    .or_else(|| when(&head["created_at"]))
                    .or_else(|| {
                        lines::head(&f, 3).iter().find_map(|l| {
                            when(&l["timestamp"]).or_else(|| when(get(l, "data.meta.timestamp")))
                        })
                    })
                    .or_else(|| changed(&f)),
                folder: folder.map(local_path),
            });
        }
        let db = at.local().join("kiro-cli").join("data.sqlite3");
        if db.is_file() {
            let got = in_database(&db, stores);
            let got = found.looked_into(stores, &db, "Kiro's data.sqlite3", got);
            found.sources.extend(got);
        }
        kiro_editor::find(at, &mut found);
        found
    }

    fn read(
        &self,
        _: &Places,
        stores: &Stores,
        source: &Source,
        out: &mut Sink<'_>,
    ) -> Result<Readout> {
        if kiro_editor::holds(source) {
            return kiro_editor::read(source, out);
        }
        if let Some((db, id)) = source.id.split_once("data.sqlite3#") {
            let conn = stores.open(&Path::new(db).join("data.sqlite3"))?;
            let history = conn.query_row(
                "SELECT json_extract(value, '$.history') FROM conversations_v2
                  WHERE conversation_id = ?1 AND json_valid(value)",
                [id],
                |r| json(r, 0),
            )?;
            return conversation(source, &history, out);
        }
        if name(Path::new(&source.id)) == "messages.jsonl" {
            editor(source, out)
        } else {
            terminal(source, out)
        }
    }
}

fn in_database(db: &Path, stores: &Stores) -> Result<Vec<Source>> {
    let conn = stores.open(db)?;
    // The table comes with the first chat without a screen.
    if !has_table(&conn, "conversations_v2") {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT conversation_id, key, created_at, updated_at FROM conversations_v2
          WHERE json_valid(value) AND json_array_length(value, '$.history') > 0
          ORDER BY created_at",
    )?;
    let rows = stmt.query_map([], |r| {
        let id = column(r, 0)?.unwrap_or_default();
        Ok(Source {
            id: format!("{}#{id}", crate::paths::slash(db)),
            stamp: column(r, 3)?.unwrap_or_default(),
            session: Some(id),
            counted: true,
            from: when(&json!(column(r, 2)?)),
            folder: column(r, 1)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A result's text: words as they are, a command's output without the
/// object around it.
fn returned(content: &Value) -> String {
    let mut out = Vec::new();
    for p in content.as_array().into_iter().flatten() {
        let v = ["data", "Text", "Json"]
            .iter()
            .map(|k| &p[*k])
            .find(|v| !v.is_null())
            .unwrap_or(p);
        let printed: Vec<&str> = ["stdout", "stderr"]
            .iter()
            .filter_map(|k| text(v, k))
            .collect();
        if printed.is_empty() {
            out.push(response_text(v));
        } else {
            out.extend(printed.into_iter().map(str::to_string));
        }
    }
    out.join("\n")
}

/// The terminal's transcript.
fn terminal(source: &Source, out: &mut Sink<'_>) -> Result<Readout> {
    let session = source.session.clone().unwrap_or_default();
    let folder = source.folder.clone().unwrap_or_default();
    let mut talk = Talk::new("kiro", out);
    let mut calls: HashMap<String, (String, Value)> = HashMap::new();
    let mut now = source.from.unwrap_or(0);
    let mut known = 0;
    let mut got = lines::each(Path::new(&source.id), &|_| false, &mut |n, v| {
        let kind = v["kind"].as_str().unwrap_or_default();
        let d = &v["data"];
        if !matches!(kind, "Prompt" | "AssistantMessage" | "ToolResults") {
            return Ok(());
        }
        known += 1;
        now = when(get(d, "meta.timestamp")).unwrap_or(now + 1000);
        let m = |part: String| Moment {
            key: format!("{session}:{n}{part}"),
            at: now,
            session: &session,
            folder: &folder,
        };
        let mut words = Vec::new();
        for (i, p) in d["content"].as_array().into_iter().flatten().enumerate() {
            let inner = &p["data"];
            match p["kind"].as_str() {
                None | Some("text") => words.extend(inner.as_str()),
                Some("toolUse") => {
                    if let (Some(id), Some(tool)) = (text(inner, "toolUseId"), text(inner, "name"))
                    {
                        calls.insert(id.into(), (tool.into(), inner["input"].clone()));
                    }
                }
                Some("toolResult") => {
                    let id = text(inner, "toolUseId").unwrap_or_default();
                    if let Some((tool, input)) = calls.remove(id) {
                        let failed = matches!(inner["status"].as_str(), Some("error" | "failed"));
                        let shown = returned(&inner["content"]);
                        talk.tool(m(format!(":{i}")), &tool, &input, &shown, failed)?;
                    }
                }
                _ => {}
            }
        }
        let words = words.join("\n");
        let words = if words.is_empty() {
            d["content"].as_str().unwrap_or_default()
        } else {
            &words
        };
        match kind {
            "Prompt" => {
                let by = if source.counted { OPERATOR } else { SUBAGENT };
                talk.prompt(m(String::new()), Some(by), words)
            }
            // An answer comes in pieces under one id.
            "AssistantMessage" => {
                let id = text(d, "message_id").map(str::to_string);
                let id = id.unwrap_or_else(|| n.to_string());
                talk.reply(m(String::new()), &id, words)
            }
            _ => Ok(()),
        }
    })?;
    talk.end()?;
    got.known = known;
    Ok(got)
}

/// The editor's transcript: `payload.type` says what a line is; before it
/// was wrapped, `role`.
fn editor(source: &Source, out: &mut Sink<'_>) -> Result<Readout> {
    let session = source.session.clone().unwrap_or_default();
    let folder = source.folder.clone().unwrap_or_default();
    let mut talk = Talk::new("kiro", out);
    let mut calls: Vec<(String, String, Value)> = Vec::new();
    let mut now = source.from.unwrap_or(0);
    let mut known = 0;
    let mut got = lines::each(Path::new(&source.id), &|_| false, &mut |n, v| {
        let p = if v["payload"].is_object() {
            &v["payload"]
        } else {
            &v
        };
        let Some(kind) = text(p, "type").or_else(|| text(p, "role")) else {
            return Ok(());
        };
        known += 1;
        now = when(&v["timestamp"]).unwrap_or(now + 1000);
        let m = |part: &str| Moment {
            key: format!("{session}:{n}{part}"),
            at: now,
            session: &session,
            folder: &folder,
        };
        let words = parts_text(&p["content"], None);
        match kind {
            "user" | "human" | "prompt" => {
                let by = if source.counted { OPERATOR } else { SUBAGENT };
                talk.prompt(m(""), Some(by), &words)?;
            }
            "assistant" | "bot" | "response" if p["operationType"] != "Reasoning" => {
                talk.reply(m(""), &n.to_string(), &words)?;
            }
            "tool_call" => {
                // Written again for every state it goes through: only how it
                // ended counts, and its result follows on a line of its own.
                let over = matches!(p["status"].as_str(), Some("completed" | "failed"));
                if p["actionType"].is_null() || over {
                    let id = text(p, "toolCallId").or_else(|| text(p, "id"));
                    let tool = text(p, "toolName").unwrap_or_default();
                    let failed = p["status"] == "failed";
                    calls.push((
                        id.unwrap_or_default().into(),
                        tool.into(),
                        p["args"].clone(),
                    ));
                    if failed {
                        let (_, tool, input) = calls.pop().expect("pushed above");
                        let why = text(p, "error").unwrap_or_default();
                        talk.tool(m(":call"), &tool, &input, why, true)?;
                    }
                }
            }
            "tool_result" => {
                let id = text(p, "toolCallId").or_else(|| text(p, "id"));
                let which = calls
                    .iter()
                    .position(|(i, ..)| Some(i.as_str()) == id)
                    .or_else(|| (!calls.is_empty()).then_some(0));
                if let Some(i) = which {
                    let (_, tool, input) = calls.remove(i);
                    talk.tool(m(""), &tool, &input, &words, false)?;
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    // Calls whose result was never written still say what was done.
    for (i, (_, tool, input)) in calls.into_iter().enumerate() {
        let m = Moment {
            key: format!("{session}:open:{i}"),
            at: now,
            session: &session,
            folder: &folder,
        };
        talk.tool(m, &tool, &input, "", false)?;
    }
    talk.end()?;
    got.known = known;
    Ok(got)
}

/// A conversation of the database: turns, each a user side and an answer.
fn conversation(source: &Source, history: &Value, out: &mut Sink<'_>) -> Result<Readout> {
    let session = source.session.clone().unwrap_or_default();
    let folder = source.folder.clone().unwrap_or_default();
    let mut got = Readout::default();
    let mut talk = Talk::new("kiro", out);
    let mut calls: HashMap<String, (String, Value)> = HashMap::new();
    let mut now = source.from.unwrap_or(0);
    for (n, turn) in history.as_array().into_iter().flatten().enumerate() {
        got.records += 1;
        now = when(get(turn, "user.timestamp")).unwrap_or(now + 1000);
        let m = |part: String, after: u64| Moment {
            key: format!("{session}:{n}{part}"),
            at: now + after,
            session: &session,
            folder: &folder,
        };
        for side in get(turn, "user.content")
            .as_object()
            .into_iter()
            .flat_map(|o| o.values())
        {
            got.known += 1;
            let results = side["tool_use_results"].as_array();
            for (i, r) in results.into_iter().flatten().enumerate() {
                let id = text(r, "tool_use_id").unwrap_or_default();
                if let Some((tool, input)) = calls.remove(id) {
                    let shown = returned(&r["content"]);
                    talk.tool(m(format!(":{i}"), 0), &tool, &input, &shown, false)?;
                }
            }
            let said = side["prompt"].as_str().unwrap_or_default();
            talk.prompt(m(String::new(), 0), Some(OPERATOR), said)?;
        }
        for a in turn["assistant"]
            .as_object()
            .into_iter()
            .flat_map(|o| o.values())
        {
            let said = a["content"].as_str().unwrap_or_default();
            talk.reply(m(":reply".into(), 500), &n.to_string(), said)?;
            for c in a["tool_uses"].as_array().into_iter().flatten() {
                if let (Some(id), Some(tool)) = (text(c, "id"), text(c, "name")) {
                    calls.insert(id.into(), (tool.into(), c["args"].clone()));
                }
            }
        }
    }
    talk.end()?;
    Ok(got)
}
