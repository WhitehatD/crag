//! Qwen Code's chats: `~/.qwen/projects/<project>/chats/<session>.jsonl`
//! (`~/.qwen/tmp/...` before), the same on every system. It came from Gemini
//! CLI and keeps its messages in that shape, a record per line that is only
//! ever added to, as Claude Code does. A subagent has a file of its own
//! under `subagents/<session>/`.

use super::places::{above, changed, files, name, stamp, stem};
use super::talk::Moment;
use super::{
    lines, text, when, without_blocks, Found, Places, Reader, Readout, Sink, Source, Stores, Talk,
    SUBAGENT,
};
use crate::observe::{author::line_turns, records::QWEN_CODE_RECORD};
use anyhow::Result;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct QwenCode;

fn roots(at: &Places) -> Vec<PathBuf> {
    let own = at.var_dir("QWEN_HOME").unwrap_or_else(|| at.home(".qwen"));
    let mut out: Vec<PathBuf> = at.var_dir("QWEN_RUNTIME_DIR").into_iter().collect();
    // Sessions from before the variable was set stay where they were.
    out.push(own);
    out.dedup();
    out
}

impl Reader for QwenCode {
    fn agent(&self) -> &'static str {
        "qwen-code"
    }

    fn find(&self, at: &Places, _: &Stores) -> Found {
        let mut found = Found::default();
        for root in roots(at) {
            for dir in ["projects", "tmp"] {
                for f in files(&root.join(dir), 4, &|f| {
                    f.extension().is_some_and(|e| e == "jsonl")
                }) {
                    let chat = [above(&f, 1), above(&f, 2)].contains(&"chats");
                    let sub = above(&f, 2) == "subagents" && name(&f).starts_with("agent-");
                    if !chat && !sub {
                        continue;
                    }
                    let session = if sub { above(&f, 1) } else { stem(&f) };
                    found.sources.push(Source {
                        id: crate::paths::slash(&f),
                        stamp: stamp(&[&f]),
                        session: Some(session.to_string()),
                        counted: chat,
                        from: lines::head(&f, 3)
                            .iter()
                            .find_map(|l| when(&l["timestamp"]))
                            .or_else(|| changed(&f)),
                        folder: None,
                    });
                }
            }
        }
        found
            .sources
            .sort_by(|a, b| (!a.counted, a.from, &a.id).cmp(&(!b.counted, b.from, &b.id)));
        found
    }

    fn read(&self, _: &Places, _: &Stores, source: &Source, out: &mut Sink<'_>) -> Result<Readout> {
        let session = source.session.clone().unwrap_or_default();
        let mut talk = Talk::new("qwen-code", out);
        let mut calls: HashMap<String, (String, Value)> = HashMap::new();
        let mut known = 0;
        let mut got = lines::each(Path::new(&source.id), &|_| false, &mut |n, v| {
            let kind = v["type"].as_str().unwrap_or_default();
            if !matches!(kind, "user" | "assistant" | "tool_result" | "system") {
                return Ok(());
            }
            known += 1;
            // Copied from the session this one was branched from.
            if v["forkedFrom"].is_object() {
                return Ok(());
            }
            let at = when(&v["timestamp"]).or(source.from).unwrap_or(0);
            // An answer's records share an id: the line tells them apart.
            let id = text(&v, "uuid").unwrap_or(&session).to_string();
            let m = |part: String| Moment {
                key: format!("{id}:{n}{part}"),
                at,
                session: &session,
                folder: v["cwd"].as_str().unwrap_or_default(),
            };
            let parts = || {
                v["message"]["parts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
            };
            match kind {
                "user" => {
                    for (_, words, by) in line_turns(&v, &QWEN_CODE_RECORD) {
                        // The words as they were typed, where it keeps them.
                        let words = text(&v, "systemPayload.displayText")
                            .map(str::to_string)
                            .unwrap_or_else(|| {
                                let added = ["system-reminder", "qwen:user-prompt-submit-context"];
                                without_blocks(&words, &added)
                            });
                        let by = if source.counted {
                            by.or_else(|| {
                                // A record from before it named who wrote it.
                                v["subtype"]
                                    .is_null()
                                    .then(|| crate::observe::OPERATOR.to_string())
                            })
                            .or_else(|| text(&v, "subtype").map(str::to_string))
                        } else {
                            Some(SUBAGENT.to_string())
                        };
                        talk.prompt(m(String::new()), by.as_deref(), &words)?;
                    }
                }
                "assistant" => {
                    let mut words = String::new();
                    for (_, p) in parts() {
                        if p["thought"] != true {
                            words.push_str(p["text"].as_str().unwrap_or_default());
                        }
                        let c = &p["functionCall"];
                        if let Some(tool) = text(c, "name") {
                            let call = text(c, "id").unwrap_or(tool);
                            calls.insert(call.into(), (tool.into(), c["args"].clone()));
                        }
                    }
                    if source.counted && words.trim() != "(empty content)" {
                        talk.reply(m(String::new()), &id, &words)?;
                    }
                }
                "tool_result" => {
                    for (i, p) in parts() {
                        let r = &p["functionResponse"];
                        let named = text(r, "name");
                        let call = text(r, "id")
                            .or_else(|| text(&v, "toolCallResult.callId"))
                            .or(named)
                            .unwrap_or_default();
                        let (tool, asked) = calls
                            .remove(call)
                            .or_else(|| Some((named?.to_string(), Value::Null)))
                            .unwrap_or_default();
                        let shown = text(r, "response.output")
                            .or_else(|| text(r, "response.error"))
                            .or_else(|| text(&v, "toolCallResult.resultDisplay"))
                            .unwrap_or_default();
                        let failed = text(&v, "toolCallResult.status") == Some("error");
                        talk.tool(m(format!(":{i}")), &tool, &asked, shown, failed)?;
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
}
