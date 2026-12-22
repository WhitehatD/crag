//! Factory Droid's sessions: `~/.factory/sessions/<folder>/<session>.jsonl`,
//! the same on every system; in the oldest versions straight in `sessions/`.
//! The first line says the folder and where the session came from, every
//! other is a message in Anthropic's shape or a mark between them.

use super::places::{changed, files, name, stamp, stem};
use super::talk::Moment;
use super::{
    lines, parts_text, text, when, without_blocks, Found, Places, Reader, Readout, Sink, Source,
    Stores, Talk, SUBAGENT,
};
use crate::observe::OPERATOR;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

pub struct FactoryDroid;

/// What Droid puts into a prompt around the person's words.
const ADDED: [&str; 6] = [
    "system-reminder",
    "system-notification",
    "remote-delegation-instructions",
    "user-delegation-instructions",
    "slack-image-manifest",
    "imessage-attachment-manifest",
];

impl Reader for FactoryDroid {
    fn agent(&self) -> &'static str {
        "factory-droid"
    }

    fn find(&self, at: &Places, _: &Stores) -> Found {
        let mut found = Found::default();
        let home = at
            .var_dir("FACTORY_HOME_OVERRIDE")
            .unwrap_or_else(|| at.home.clone());
        let root = home.join(".factory").join("sessions");
        for f in files(&root, 1, &|f| {
            f.extension().is_some_and(|e| e == "jsonl")
                && !f.parent().is_some_and(|d| name(d).starts_with('.'))
        }) {
            let head = lines::head(&f, 2);
            let first = head.first().unwrap_or(&Value::Null);
            found.sources.push(Source {
                id: crate::paths::slash(&f),
                stamp: stamp(&[&f]),
                session: Some(stem(&f).to_string()),
                counted: text(first, "callingSessionId").is_none(),
                from: head
                    .iter()
                    .find_map(|l| when(&l["timestamp"]))
                    .or_else(|| changed(&f)),
                folder: text(first, "lastCwd")
                    .or_else(|| text(first, "cwd"))
                    .map(str::to_string),
            });
        }
        found
            .sources
            .sort_by(|a, b| (a.from, &a.id).cmp(&(b.from, &b.id)));
        found
    }

    fn read(&self, _: &Places, _: &Stores, source: &Source, out: &mut Sink<'_>) -> Result<Readout> {
        let path = Path::new(&source.id);
        let session = source.session.clone().unwrap_or_default();
        let folder = source.folder.clone().unwrap_or_default();
        // A fork starts with its source's lines, their ids kept, so what the
        // source brought in is known by its key and this adds only its own.
        let mut talk = Talk::new("factory-droid", out);
        let mut calls: HashMap<String, (String, Value)> = HashMap::new();
        let mut now = source.from.unwrap_or(0);
        let mut known = 0;
        let mut got = lines::each(path, &|_| false, &mut |n, v| {
            let kind = v["type"].as_str().unwrap_or_default();
            known += usize::from(matches!(
                kind,
                "session_start"
                    | "message"
                    | "compaction_state"
                    | "message_reaction"
                    | "todo_state"
            ));
            now = when(&v["timestamp"]).unwrap_or(now);
            let id = text(&v, "id")
                .map(str::to_string)
                .unwrap_or_else(|| format!("{session}:{n}"));
            let m = |part: String| Moment {
                key: format!("{id}{part}"),
                at: now,
                session: &session,
                folder: &folder,
            };
            if kind == "compaction_state" {
                let words = v["summaryText"].as_str().unwrap_or_default();
                return talk.prompt(m(String::new()), Some("compact-summary"), words);
            }
            let hidden = |v: &Value| {
                v["hiddenFromUserViews"] == true
                    || v["isUserVisible"] == false
                    || v["visibility"] == "llm_only"
                    || v["systemNotice"] == true
                    || !v["hookEventName"].is_null()
            };
            if kind != "message" || hidden(&v) || hidden(&v["message"]) {
                return Ok(());
            }
            let content = &v["message"]["content"];
            let blocks = || content.as_array().into_iter().flatten().enumerate();
            match v["message"]["role"].as_str() {
                Some("assistant") => {
                    for (_, b) in blocks().filter(|(_, b)| b["type"] == "tool_use") {
                        if let (Some(id), Some(tool)) = (text(b, "id"), text(b, "name")) {
                            calls.insert(id.into(), (tool.into(), b["input"].clone()));
                        }
                    }
                    let words = parts_text(content, Some("text"));
                    talk.reply(m(String::new()), &id, &words)?;
                }
                Some("user" | "tool") => {
                    for (i, b) in blocks().filter(|(_, b)| b["type"] == "tool_result") {
                        let call = text(b, "tool_use_id").or_else(|| text(b, "toolUseId"));
                        if let Some((tool, input)) = calls.remove(call.unwrap_or_default()) {
                            let shown = parts_text(&b["content"], Some("text"));
                            let failed = b["is_error"] == true;
                            talk.tool(m(format!(":{i}")), &tool, &input, &shown, failed)?;
                        }
                    }
                    let words = parts_text(content, Some("text"));
                    // A command the person ran with `!`.
                    if let Some(ran) = serde_json::from_str::<Value>(&words)
                        .ok()
                        .filter(|r| r["type"] == "bash_result")
                    {
                        let shown = ["stdout", "stderr"]
                            .iter()
                            .filter_map(|k| text(&ran, k))
                            .collect::<Vec<_>>()
                            .join("\n");
                        let asked = json!({ "command": ran["command"] });
                        return talk.tool(m(String::new()), "bash", &asked, &shown, false);
                    }
                    let by = if source.counted { OPERATOR } else { SUBAGENT };
                    let words = without_blocks(&words, &ADDED);
                    talk.prompt(m(String::new()), Some(by), &words)?;
                }
                _ => {}
            }
            Ok(())
        })?;
        talk.end()?;
        got.known = known;
        Ok(got)
    }
}
