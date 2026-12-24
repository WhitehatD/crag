//! Codex's rollouts: `<root>/sessions/<y>/<m>/<d>/rollout-<time>-<id>.jsonl`,
//! the same on every system, written by the terminal, the editor extension
//! and the desktop app. Older ones are compressed (`.jsonl.zst`).
//!
//! The first line says how the rest is written. In a `paginated` file every
//! finished thing is one `item_completed` record; in a `legacy` one what was
//! said is `user_message` and `agent_message` events and a tool call is a
//! pair of `response_item`s. Codex rewrites old files into the new form and
//! leaves their shell calls as pairs, so those are read in both, where no
//! item stands for them. Before either there were bare records with no time
//! of their own, and one JSON file per session before that.
//!
//! Codex's desktop app also copies other agents' sessions in here, as turns
//! named `external-import-turn-<n>`. They are not Codex's: a copy is left
//! out while its original is on disk, and where it is gone the copy is read
//! as the session of the agent it came from.

use super::places::{files, name, stamp};
use super::talk::{subject, Moment};
use super::{
    decoded, lines, parts_text, text, uri_path, when, Found, Places, Reader, Readout, Record, Sink,
    Source, Stores, Talk, SUBAGENT,
};
use crate::first::outside::{Judged, Watch};
use crate::observe::rows::Row;
use crate::observe::OPERATOR;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub struct Codex;

fn root(at: &Places) -> PathBuf {
    at.var_dir("CODEX_HOME")
        .unwrap_or_else(|| at.home(".codex"))
}

/// Turns copied in from another agent's session.
const COPIED: &str = "external-import-turn-";

/// Where the session a copied thread came from is, by the thread's id.
fn originals(root: &Path) -> HashMap<String, String> {
    let list = lines::json(&root.join("external_agent_session_imports.json"));
    list.as_ref()
        .and_then(|l| l["records"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let from = text(r, "source_path")?;
            let from = crate::identity::strip_verbatim(from).to_string();
            Some((text(r, "imported_thread_id")?.to_string(), from))
        })
        .collect()
}

/// The agent and session a copied file belongs to, from where it was.
fn copied_from(path: &str) -> Option<(&'static str, String)> {
    let slashed = crate::paths::slash(path);
    if slashed.contains("/.cursor/") {
        let id = super::places::stem(Path::new(&slashed)).to_string();
        return Some(("cursor", id));
    }
    super::claude_code::session_of(&slashed).map(|s| ("claude-code", s))
}

/// The thread's id: the end of `rollout-<time>-<id>[_<rollout>]`.
fn thread_of(p: &Path) -> Option<String> {
    let n = name(p);
    let n = n
        .strip_suffix(".zst")
        .unwrap_or(n)
        .trim_end_matches(".jsonl");
    let n = n.trim_end_matches(".json").strip_prefix("rollout-")?;
    let n = n.split('_').next()?;
    n.len()
        .checked_sub(36)
        .and_then(|i| n.get(i..))
        .map(str::to_string)
}

impl Reader for Codex {
    fn agent(&self) -> &'static str {
        "codex"
    }

    fn find(&self, at: &Places, _: &Stores) -> Found {
        let root = root(at);
        let originals = originals(&root);
        let mut found = Found::default();
        let mut all = Vec::new();
        for dir in ["sessions", "archived_sessions"] {
            all.extend(files(&root.join(dir), 6, &|f| {
                let n = name(f);
                n.starts_with("rollout-")
                    && (n.ends_with(".jsonl") || n.ends_with(".jsonl.zst") || n.ends_with(".json"))
            }));
        }
        let plain: HashSet<PathBuf> = all.iter().cloned().collect();
        let (mut kept, mut gone) = (0, 0);
        for f in all {
            // Codex reads the plain file where both are there.
            if name(&f).ends_with(".zst") && plain.contains(&f.with_extension("")) {
                continue;
            }
            let thread = thread_of(&f);
            let original = thread.as_ref().and_then(|t| originals.get(t));
            let first = lines::head(&f, 2);
            let meta = first.first().map(|l| &l["payload"]).unwrap_or(&Value::Null);
            // Codex's own reviewer of another thread: nobody's session.
            if meta["source"]["subagent"]["other"] == "guardian" {
                continue;
            }
            let copy = original.is_some();
            if copy {
                if original.is_some_and(|o| Path::new(o).exists()) {
                    kept += 1;
                } else {
                    gone += 1;
                }
            }
            let turn = first.get(1).map(|l| &l["payload"]["started_at"]);
            let from = turn
                .filter(|_| copy)
                .and_then(when)
                .or_else(|| when(&meta["timestamp"]))
                .or_else(|| first.first().and_then(|l| when(&l["timestamp"])));
            found.sources.push(Source {
                id: crate::paths::slash(&f),
                stamp: stamp(&[&f]),
                session: thread,
                counted: !copy && meta["source"]["subagent"].is_null(),
                from: from.filter(|_| !copy || original.is_some_and(|o| !Path::new(o).exists())),
                folder: None,
            });
        }
        if gone > 0 {
            found.also.push(format!(
                "{} it copied from other agents and their own files are gone",
                crate::words::plural(gone, "session")
            ));
        }
        if kept > 0 {
            found.also.push(format!(
                "{} it copied from other agents, read from those agents",
                crate::words::plural(kept, "session")
            ));
        }
        found
    }

    fn read(
        &self,
        at: &Places,
        _: &Stores,
        source: &Source,
        out: &mut Sink<'_>,
    ) -> Result<Readout> {
        let path = Path::new(&source.id);
        if name(path).ends_with(".json") {
            return oldest(path, source, out);
        }
        let original = source
            .session
            .as_ref()
            .and_then(|t| originals(&root(at)).remove(t));
        rollout(path, source, original.as_deref(), out)
    }

    fn judged(
        &self,
        _: &Places,
        _: &Stores,
        source: &Source,
        may: &dyn Fn(&Row) -> bool,
    ) -> Option<Judged> {
        let path = Path::new(&source.id);
        // The first releases wrote no time with what happened.
        let is_old = name(path).ends_with(".json");
        (source.counted && !is_old).then(|| judged(path, may))?
    }
}

/// Events that say how far a turn is, or what it cost.
const TELLS: [&str; 16] = [
    "agent_message",
    "agent_reasoning",
    "agent_reasoning_raw_content",
    "agent_reasoning_section_break",
    "context_compacted",
    "exec_command_begin",
    "exec_command_end",
    "patch_apply_begin",
    "patch_apply_end",
    "plan_update",
    "task_complete",
    "task_started",
    "token_count",
    "turn_aborted",
    "thread_name_updated",
    "thread_settings_applied",
];

/// How what Codex itself puts into a conversation begins: where it runs, what it
/// may do, and the instructions the person keeps.
const PUTS: [&str; 15] = [
    "You are Codex, an agent based on ",
    "<multi_agent_role>",
    "<multi_agent_mode>",
    "<environment_context>",
    "<permissions instructions>",
    "<collaboration_mode>",
    "<model_switch>",
    "<personality_spec>",
    "<user_instructions>",
    "<INSTRUCTIONS>",
    "# AGENTS.md instructions",
    "<skills_instructions>",
    "<turn_aborted>",
    "<token_budget>",
    "<current_date>",
];

/// Reads a rollout for what may have come into it, each record by a short list of
/// what is known to be harmless. Its own web search runs no hook and is only seen
/// here.
fn judged(path: &Path, may: &dyn Fn(&Row) -> bool) -> Option<Judged> {
    // What the person typed stands in a record of its own, after the message to
    // the model. Every other message was put there by something else.
    let mut typed: HashSet<String> = HashSet::new();
    let mut paginated = false;
    let mut whole = true;
    let first = lines::each(path, &|_| false, &mut |n, v| {
        let p = &v["payload"];
        if p.is_null() || n == 0 && v["type"] != "session_meta" {
            whole = false;
        }
        if n == 0 {
            paginated = p["history_mode"] == "paginated";
            // A thread that goes on from another one repeats it, or only names it.
            let from = ["forked_from_id", "forked_from_ordinal_exclusive"];
            whole &= p["source"]["subagent"].is_null()
                && p["subagent_history_start_ordinal"].is_null()
                && from.iter().all(|k| p[*k].is_null());
        }
        let said = match p["type"].as_str().unwrap_or_default() {
            "user_message" => &p["message"],
            "item_completed" if p["item"]["type"] == "UserMessage" => &p["item"]["content"],
            _ => return Ok(()),
        };
        typed.insert(parts_text(said, Some("text")).trim().to_string());
        Ok(())
    });
    if first.ok()?.broken > 0 || !whole {
        return None;
    }
    let mut watch = Watch::new(may);
    let mut now = 0;
    let mut folder = String::new();
    let got = lines::each(path, &|_| false, &mut |_, v| {
        if watch.is_over() {
            return Ok(());
        }
        now = when(&v["timestamp"]).unwrap_or(now).max(now);
        let p = &v["payload"];
        let what = p["type"].as_str().unwrap_or_default();
        let only_text = |content: &Value| match content {
            Value::Array(a) => a.iter().all(|b| {
                b["type"]
                    .as_str()
                    .is_some_and(|t| t.ends_with("text") || t == "Text")
            }),
            other => other.is_string() || other.is_null(),
        };
        let none = |v: &Value| v.is_null() || v.as_array().is_some_and(Vec::is_empty);
        match v["type"].as_str().unwrap_or_default() {
            "session_meta" | "turn_context" => {
                if let Some(cwd) = text(p, "cwd") {
                    folder = cwd.to_string();
                }
                watch.at(now, &folder);
            }
            "event_msg" => match what {
                "user_message" => {
                    let images = none(&p["images"]) && none(&p["local_images"]);
                    let said = p["message"].as_str().unwrap_or_default();
                    match images {
                        true => watch.said(now, &folder, Some(OPERATOR), super::codex::typed(said)),
                        false => watch.outside(now),
                    }
                }
                "item_completed" => item(&mut watch, now, &folder, &p["item"], &only_text),
                "item_started" | "item_updated" => {}
                what if TELLS.contains(&what) => watch.at(now, ""),
                _ => watch.outside(now),
            },
            "response_item" => match what {
                "message" if p["role"] == "assistant" => watch.at(now, ""),
                "message" => {
                    // Each part by itself: what a hook adds could stand behind one
                    // of Codex's own.
                    let whole = parts_text(&p["content"], None);
                    let puts = |said: &str| {
                        let said = said.trim_start();
                        PUTS.iter().any(|t| said.starts_with(t))
                            // What other servers say of themselves is theirs.
                            || said.starts_with("<tools>") && !said.contains("mcp__")
                    };
                    let parts = p["content"].as_array();
                    let own = parts.is_some_and(|parts| {
                        parts.iter().all(|b| b["text"].as_str().is_some_and(puts))
                    });
                    if !(own || typed.contains(whole.trim())) || !only_text(&p["content"]) {
                        watch.outside(now);
                    }
                }
                // What the tools it is given say of themselves. Those of other servers
                // are theirs.
                "additional_tools" if !names_a_server(&p["tools"]) => watch.at(now, ""),
                "reasoning"
                | "compaction"
                | "context_compaction"
                | "ghost_snapshot"
                | "function_call_output"
                | "custom_tool_call_output" => watch.at(now, ""),
                "function_call" | "custom_tool_call" | "local_shell_call" => {
                    called(&mut watch, now, &folder, p, paginated);
                }
                // `web_search_call` among them.
                _ => watch.outside(now),
            },
            "compacted" | "token_usage_record" | "world_state" => watch.at(now, ""),
            _ => watch.outside(now),
        }
        Ok(())
    });
    (got.ok()?.broken == 0).then(|| watch.end())
}

/// Whether one of these tools, or of those inside them, is of another server.
fn names_a_server(tools: &Value) -> bool {
    tools.as_array().into_iter().flatten().any(|t| {
        let name = t["name"].as_str().unwrap_or_default();
        name.starts_with("mcp__") || names_a_server(&t["tools"])
    })
}

/// A finished item of a session whose file has one for everything that finished.
fn item(
    watch: &mut Watch<'_>,
    now: u64,
    folder: &str,
    item: &Value,
    only_text: &dyn Fn(&Value) -> bool,
) {
    let cwd = text(item, "cwd").map_or_else(|| folder.to_string(), uri_path);
    match item["type"].as_str().unwrap_or_default() {
        "UserMessage" => {
            let said = parts_text(&item["content"], Some("text"));
            match only_text(&item["content"]) {
                true => watch.said(now, folder, Some(OPERATOR), typed(&said)),
                false => watch.outside(now),
            }
        }
        "AgentMessage" | "Reasoning" | "Plan" | "ContextCompaction" => watch.at(now, ""),
        "CommandExecution" => {
            let about = subject(&json!({ "command": item["command"] }));
            watch.call(now, &cwd, "Bash", about);
        }
        "FileChange" => {
            for file in item["changes"].as_object().into_iter().flatten() {
                watch.call(now, &cwd, "apply_patch", Some(file.0.clone()));
            }
        }
        _ => watch.outside(now),
    }
}

/// A call as the model made it.
fn called(watch: &mut Watch<'_>, now: u64, folder: &str, p: &Value, paginated: bool) {
    let arguments = if p["arguments"].is_null() {
        p["input"].clone()
    } else {
        decoded(&p["arguments"])
    };
    let name = text(p, "name").unwrap_or("local_shell");
    let of_server = text(p, "namespace").is_some_and(|n| n != "functions");
    let cwd = text(&arguments, "workdir").unwrap_or(folder);
    match name {
        _ if of_server => watch.outside(now),
        "update_plan" => watch.at(now, ""),
        // Waiting for a command that was judged when it began. A `wait` for
        // another agent names that one.
        "write_stdin" if arguments["chars"].as_str().unwrap_or_default().is_empty() => {
            watch.at(now, "");
        }
        "wait" if !arguments["cell_id"].is_null() => watch.at(now, ""),
        // A script. What it calls has an item each where the file has items, and
        // there alone it can be known.
        "exec" if paginated => watch.at(now, ""),
        "exec" => watch.outside(now),
        "shell" | "shell_command" | "exec_command" | "local_shell" => {
            let arguments = match p["action"]["command"].is_null() {
                true => arguments.clone(),
                false => p["action"].clone(),
            };
            // `cmd` here, `command` there.
            watch.call(now, cwd, "Bash", subject(&arguments));
        }
        name => watch.call(now, cwd, name, subject(&arguments)),
    }
}

/// One call whose result, or whose item, may still come.
struct Call {
    name: String,
    arguments: Value,
    at: u64,
    turn: String,
    result: Option<String>,
}

struct Reading {
    thread: String,
    folder: String,
    turn: String,
    turn_at: u64,
    paginated: bool,
    /// Written by another agent: this is a thread it started.
    of_agent: bool,
    /// Below this record a fork or a subagent repeats its parent.
    own_from: u64,
    /// How often each text was said, so the same words twice are two events
    /// and the same file read twice is not.
    said: HashMap<String, usize>,
    calls: Vec<(String, Call)>,
    items: HashSet<String>,
    /// Turns whose scripts' own calls are items.
    scripted: HashSet<String>,
    known: usize,
}

impl Reading {
    /// The key of something said: by its words and how many times they were
    /// said before, since Codex rewrites a file into its new form with new
    /// ids.
    fn key(&mut self, is_message: bool, words: &str) -> String {
        let n = self
            .said
            .entry(said_key("", is_message, words, 0))
            .or_default();
        *n += 1;
        said_key(&self.thread, is_message, words, *n)
    }
}

/// The key of what was said in `thread` for the `n`th time.
pub(super) fn said_key(thread: &str, is_message: bool, words: &str, n: usize) -> String {
    let kind = if is_message { "user" } else { "agent" };
    let of = crate::identity::sha256_hex(format!("{kind}\0{words}").as_bytes());
    format!("{thread}:{kind}:{}:{n}", &of[..24])
}

fn rollout(
    path: &Path,
    source: &Source,
    original: Option<&str>,
    out: &mut Sink<'_>,
) -> Result<Readout> {
    let mut r = Reading {
        thread: source.session.clone().unwrap_or_default(),
        folder: String::new(),
        turn: String::new(),
        turn_at: source.from.unwrap_or(0),
        paginated: false,
        of_agent: false,
        own_from: 0,
        said: HashMap::new(),
        calls: Vec::new(),
        items: HashSet::new(),
        scripted: HashSet::new(),
        known: 0,
    };
    let mut copied: Vec<(u64, String, bool, String)> = Vec::new();
    let mut talk = Talk::new("codex", out);
    let mut got = lines::each(path, &|_| false, &mut |n, v| {
        let kind = v["type"].as_str().unwrap_or_default();
        let p = &v["payload"];
        if p.is_null() {
            // A record of before there were envelopes: itself the payload.
            return bare(&mut r, &mut talk, n, &v);
        }
        if v["ordinal"].as_u64().is_some_and(|o| o < r.own_from) && kind != "session_meta" {
            return Ok(());
        }
        let at = when(&v["timestamp"]).unwrap_or(r.turn_at);
        let what = p["type"].as_str().unwrap_or_default();
        match kind {
            "session_meta" => {
                // Only the first is this thread's; a fork repeats others'.
                if r.known == 0 {
                    r.known += 1;
                    if let Some(id) = text(p, "id") {
                        r.thread = id.into();
                    }
                    r.folder = text(p, "cwd").unwrap_or_default().into();
                    r.paginated = p["history_mode"] == "paginated";
                    r.of_agent = !p["source"]["subagent"].is_null();
                    r.own_from = p["subagent_history_start_ordinal"]
                        .as_u64()
                        .or_else(|| p["forked_from_ordinal_exclusive"].as_u64())
                        .unwrap_or(0);
                }
            }
            "turn_context" => {
                r.known += 1;
                if let Some(cwd) = text(p, "cwd") {
                    r.folder = cwd.into();
                }
            }
            "event_msg" => {
                r.known += 1;
                if what == "task_started" {
                    r.turn = text(p, "turn_id").unwrap_or_default().into();
                    r.turn_at = when(&p["started_at"]).unwrap_or(at);
                    return Ok(());
                }
                let turn = text(p, "turn_id").unwrap_or(&r.turn).to_string();
                let item = &p["item"];
                let said = match what {
                    "user_message" if !r.paginated => Some((true, p["message"].clone())),
                    "agent_message" if !r.paginated => Some((false, p["message"].clone())),
                    "item_completed" if item["type"] == "UserMessage" => {
                        Some((true, item["content"].clone()))
                    }
                    "item_completed" if item["type"] == "AgentMessage" => {
                        Some((false, item["content"].clone()))
                    }
                    "item_completed" => None,
                    _ => return Ok(()),
                };
                let at = when(&p["completed_at_ms"]).unwrap_or(at);
                if let Some((user, content)) = said {
                    let words = parts_text(&content, Some("text"));
                    if turn.starts_with(COPIED) {
                        copied.push((r.turn_at, turn, user, words));
                        return Ok(());
                    }
                    let folder = r.folder.clone();
                    let thread = r.thread.clone();
                    let key = r.key(user, &words);
                    let m = Moment {
                        key: key.clone(),
                        at,
                        session: &thread,
                        folder: &folder,
                    };
                    return if user {
                        let by = if r.of_agent { SUBAGENT } else { OPERATOR };
                        talk.prompt(m, Some(by), typed(&words))
                    } else {
                        talk.reply(m, &key, &words)
                    };
                }
                return completed(&mut r, &mut talk, &turn, at, item);
            }
            "response_item" => {
                r.known += 1;
                call(&mut r, at, p);
            }
            "compacted" | "world_state" | "inter_agent_communication" => r.known += 1,
            _ => {}
        }
        Ok(())
    })?;
    talk.end()?;
    // What was called and has no item of its own: kept until here, since the
    // item is written after the call.
    let (thread, folder) = (r.thread.clone(), r.folder.clone());
    for (id, c) in std::mem::take(&mut r.calls) {
        let inner = c.name == "exec" && r.scripted.contains(&c.turn);
        if r.items.contains(&id) || inner || c.turn.starts_with(COPIED) || quiet(&c.name) {
            continue;
        }
        let Some(result) = c.result else { continue };
        let name = if ["shell", "shell_command", "exec_command", "local_shell"]
            .contains(&c.name.as_str())
        {
            "Bash"
        } else {
            &c.name
        };
        let m = Moment {
            key: format!("{thread}:call:{id}"),
            at: c.at,
            session: &thread,
            folder: text(&c.arguments, "workdir").unwrap_or(&folder),
        };
        talk.tool(m, name, &c.arguments, &result, false)?;
    }
    drop(talk);
    if !copied.is_empty() && !original.is_some_and(|o| Path::new(o).exists()) {
        copies(&r, original, copied, out)?;
    }
    got.known = r.known;
    Ok(got)
}

/// Calls that say nothing about the work.
fn quiet(name: &str) -> bool {
    matches!(
        name,
        "wait" | "update_plan" | "write_stdin" | "spawn_agent" | "close_agent"
    ) || name.starts_with("collaboration.")
}

/// A finished item that is a tool call, its result in it.
fn completed(
    r: &mut Reading,
    talk: &mut Talk<'_, '_>,
    turn: &str,
    at: u64,
    item: &Value,
) -> Result<()> {
    let id = item["id"].as_str().unwrap_or_default().to_string();
    if id.starts_with("exec-") {
        r.scripted.insert(turn.to_string());
    }
    r.items.insert(id.clone());
    let thread = r.thread.clone();
    let folder = text(item, "cwd").map_or_else(|| r.folder.clone(), uri_path);
    let m = Moment {
        key: format!("{thread}:call:{id}"),
        at,
        session: &thread,
        folder: &folder,
    };
    match item["type"].as_str().unwrap_or_default() {
        "CommandExecution" => talk.tool(
            m,
            "Bash",
            &json!({ "command": item["command"] }),
            item["aggregated_output"].as_str().unwrap_or_default(),
            false,
        ),
        "FileChange" => {
            let mut patch = String::from("*** Begin Patch\n");
            for (file, change) in item["changes"].as_object().into_iter().flatten() {
                let (head, body) = match change["type"].as_str() {
                    Some("add") => ("Add", &change["content"]),
                    Some("delete") => ("Delete", &Value::Null),
                    _ => ("Update", &change["unified_diff"]),
                };
                patch.push_str(&format!("*** {head} File: {file}\n"));
                if let Some(to) = text(change, "move_path") {
                    patch.push_str(&format!("*** Move to: {to}\n"));
                }
                patch.push_str(body.as_str().unwrap_or_default());
                patch.push('\n');
            }
            let failed = item["status"] == "failed";
            let why = item["stderr"].as_str().unwrap_or_default();
            talk.tool(m, "apply_patch", &json!({ "patch": patch }), why, failed)
        }
        "McpToolCall" => {
            let name = format!(
                "mcp__{}__{}",
                item["server"].as_str().unwrap_or_default(),
                item["tool"].as_str().unwrap_or_default()
            );
            let shown = parts_text(&item["result"]["content"], None);
            let error = parts_text(&item["error"], None);
            let error = if error.is_empty() {
                item["error"]["message"].as_str().unwrap_or_default()
            } else {
                &error
            };
            let shown = if shown.is_empty() { error } else { &shown };
            talk.tool(m, &name, &item["arguments"], shown, false)
        }
        "WebSearch" | "Extension" if !item["query"].is_null() || !item["results"].is_null() => {
            let shown: Vec<String> = item["results"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|x| {
                    ["title", "url", "snippet"]
                        .iter()
                        .filter_map(|k| x[*k].as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .collect();
            let asked = json!({ "query": item["query"] });
            talk.tool(m, "web_search", &asked, &shown.join("\n\n"), false)
        }
        "DynamicToolCall" => {
            let name = item["tool"].as_str().unwrap_or_default().to_string();
            let shown = parts_text(&item["content_items"], None);
            talk.tool(m, &name, &item["arguments"], &shown, false)
        }
        _ => Ok(()),
    }
}

/// A call or its result, written as the model's own record of it.
fn call(r: &mut Reading, at: u64, p: &Value) {
    let Some(id) = text(p, "call_id") else { return };
    match p["type"].as_str().unwrap_or_default() {
        "function_call" | "custom_tool_call" | "local_shell_call" => {
            let arguments = if p["arguments"].is_null() {
                p["input"].clone()
            } else {
                decoded(&p["arguments"])
            };
            let name = match (text(p, "namespace"), text(p, "name")) {
                (Some(ns), Some(n)) if ns.starts_with("mcp__") => {
                    format!("{}__{n}", ns.trim_end_matches('_'))
                }
                (_, n) => n.unwrap_or("local_shell").to_string(),
            };
            r.calls.push((
                id.to_string(),
                Call {
                    name,
                    arguments,
                    at,
                    turn: r.turn.clone(),
                    result: None,
                },
            ));
        }
        "function_call_output" | "custom_tool_call_output" => {
            if let Some((_, c)) = r.calls.iter_mut().rev().find(|(i, _)| i == id) {
                let shown = parts_text(&p["output"], None);
                // `shell` answers JSON holding the output.
                let inner = decoded(&json!(shown));
                let shown = text(&inner, "output").map(str::to_string).unwrap_or(shown);
                // Held until the file ends: no more than is kept.
                c.result = Some(crate::observe::scrub_lines(
                    &shown,
                    crate::observe::TEXT_CAP,
                ));
                c.at = at;
            }
        }
        _ => {}
    }
}

/// What the person typed, without what the editor put before it.
fn typed(said: &str) -> &str {
    const MARK: &str = "## My request for Codex:";
    match said.split_once(MARK) {
        Some((before, rest)) if before.trim_start().starts_with('#') => rest.trim(),
        _ => said,
    }
}

/// A record of the first Codex versions, with no time and no turn: all of a
/// session happened when it began, a moment apart to keep the order.
fn bare(r: &mut Reading, talk: &mut Talk<'_, '_>, n: usize, v: &Value) -> Result<()> {
    if let (Some(id), Some(at)) = (text(v, "id"), when(&v["timestamp"])) {
        if v["type"].is_null() {
            r.known += 1;
            r.thread = id.into();
            r.turn_at = at;
            return Ok(());
        }
    }
    let at = r.turn_at + n as u64 * 1000;
    match v["type"].as_str().unwrap_or_default() {
        "message" => {
            r.known += 1;
            let said = parts_text(&v["content"], None);
            if let Some(cwd) = environment_folder(&said) {
                r.folder = cwd;
            }
            let user = v["role"] == "user";
            // Context Codex put before the first prompt.
            if said.trim_start().starts_with('<') && user || v["role"] == "system" {
                return Ok(());
            }
            let key = r.key(user, &said);
            let (thread, folder) = (r.thread.clone(), r.folder.clone());
            let m = Moment {
                key: key.clone(),
                at,
                session: &thread,
                folder: &folder,
            };
            if user {
                talk.prompt(m, Some(OPERATOR), typed(&said))
            } else {
                talk.reply(m, &key, &said)
            }
        }
        "function_call" | "function_call_output" | "local_shell_call" => {
            r.known += 1;
            call(r, at, v);
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The folder in the context Codex gave the model with the first prompt.
fn environment_folder(said: &str) -> Option<String> {
    let after = said
        .split_once("<cwd>")
        .map(|(_, r)| r.split("</cwd>").next().unwrap_or(r))
        .or_else(|| {
            said.split_once("Current working directory: ")
                .map(|(_, r)| r.lines().next().unwrap_or(r))
        })?;
    Some(after.trim().to_string()).filter(|s| !s.is_empty())
}

/// The first releases' `{"session": {...}, "items": [...]}`.
fn oldest(path: &Path, source: &Source, out: &mut Sink<'_>) -> Result<Readout> {
    let mut got = Readout::default();
    let Some(v) = lines::json(path) else {
        got.broken = 1;
        return Ok(got);
    };
    let mut r = Reading {
        thread: text(&v, "session.id")
            .map(str::to_string)
            .or_else(|| source.session.clone())
            .unwrap_or_default(),
        folder: String::new(),
        turn: String::new(),
        turn_at: when(&v["session"]["timestamp"]).unwrap_or(0),
        paginated: false,
        of_agent: false,
        own_from: 0,
        said: HashMap::new(),
        calls: Vec::new(),
        items: HashSet::new(),
        scripted: HashSet::new(),
        known: 0,
    };
    let mut talk = Talk::new("codex", out);
    for (n, item) in v["items"].as_array().into_iter().flatten().enumerate() {
        got.records += 1;
        bare(&mut r, &mut talk, n, item)?;
    }
    talk.end()?;
    for (id, c) in std::mem::take(&mut r.calls) {
        let m = Moment {
            key: format!("{}:call:{id}", r.thread),
            at: c.at,
            session: &r.thread,
            folder: &r.folder,
        };
        talk.tool(
            m,
            "Bash",
            &c.arguments,
            &c.result.unwrap_or_default(),
            false,
        )?;
    }
    got.records = got.records.max(1);
    got.known = r.known;
    Ok(got)
}

/// Another agent's session, from the copy Codex made. Its times are the
/// turns', to the second, and its tool calls were written out as text.
fn copies(
    r: &Reading,
    original: Option<&str>,
    copied: Vec<(u64, String, bool, String)>,
    out: &mut Sink<'_>,
) -> Result<()> {
    let from = original.and_then(copied_from);
    let (agent, session) = from.unwrap_or(("codex", r.thread.clone()));
    let mut talk = Talk::of(Record::Copy, agent, out);
    let mut open: std::collections::VecDeque<(String, Value)> = Default::default();
    let mut turn_was = String::new();
    let mut n = 0;
    for (i, (at, turn, user, said)) in copied.into_iter().enumerate() {
        if turn != turn_was {
            turn_was = turn;
            n = 0;
        }
        n += 1;
        let m = |part: &str| Moment {
            key: format!("codex-copy:{}:{i}{part}", r.thread),
            // A moment apart, to keep the turn's order.
            at: at + n * 1000,
            session: &session,
            folder: &r.folder,
        };
        if said.trim() == "<EXTERNAL SESSION IMPORTED>" {
            continue;
        }
        if user {
            if let Some(by) = super::claude_code::copied_author(&said) {
                talk.prompt(m(""), Some(by), &said)?;
            }
            continue;
        }
        for (j, part) in noted(&said).into_iter().enumerate() {
            match part {
                Note::Said(t) => talk.reply(m(&format!(":{j}")), &format!("{i}"), &t)?,
                Note::Called(tool, input) => open.push_back((tool, input)),
                Note::Returned(shown, failed) => {
                    if let Some((tool, input)) = open.pop_front() {
                        talk.tool(m(&format!(":{j}")), &tool, &input, &shown, failed)?;
                    }
                }
            }
        }
    }
    talk.end()
}

#[derive(Debug, PartialEq)]
enum Note {
    Said(String),
    Called(String, Value),
    Returned(String, bool),
}

/// A copied message as what it was made from: text, calls, results.
fn noted(said: &str) -> Vec<Note> {
    const CALL: &str = "[external_agent_tool_call: ";
    const RESULT: &str = "[external_agent_tool_result";
    let mut out = Vec::new();
    let mut rest = said;
    while !rest.trim().is_empty() {
        let at = [CALL, RESULT].iter().filter_map(|t| rest.find(t)).min();
        let Some(at) = at else {
            out.push(Note::Said(rest.trim().into()));
            break;
        };
        if !rest[..at].trim().is_empty() {
            out.push(Note::Said(rest[..at].trim().into()));
        }
        rest = &rest[at..];
        let called = rest.starts_with(CALL);
        let end = if called {
            "[/external_agent_tool_call]"
        } else {
            "[/external_agent_tool_result]"
        };
        let (block, after) = rest.split_once(end).unwrap_or((rest, ""));
        rest = after;
        let (head, body) = block.split_once('\n').unwrap_or((block, ""));
        let body = body.trim_end();
        if called {
            let tool = head[CALL.len()..].trim_end_matches(']').to_string();
            let field = |name: &str| {
                let (_, v) = format!("\n{body}")
                    .split_once(&format!("\n{name}: "))
                    .map(|(a, b)| (a.to_string(), b.to_string()))?;
                Some(v)
            };
            let input = if let Some(command) = field("command") {
                json!({ "command": command.split("\nfile: ").next().unwrap_or(&command) })
            } else if let Some(file) = field("file") {
                json!({ "file_path": file })
            } else {
                decoded(&json!(field("input").unwrap_or_default()))
            };
            out.push(Note::Called(tool, input));
        } else {
            out.push(Note::Returned(body.into(), head.contains(": error]")));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copied_message_is_the_text_calls_and_results_it_was_made_from() {
        assert_eq!(
            noted("On it.\n\n[external_agent_tool_call: Bash]\ndescription: list\ncommand: ls\n-la\n[/external_agent_tool_call]"),
            [
                Note::Said("On it.".into()),
                Note::Called("Bash".into(), json!({"command":"ls\n-la"})),
            ]
        );
        assert_eq!(
            noted(
                "[external_agent_tool_result: error]\nno such file\n[/external_agent_tool_result]"
            ),
            [Note::Returned("no such file".into(), true)]
        );
        assert_eq!(
            noted("[external_agent_tool_call: Read]\nfile: a.rs\n[/external_agent_tool_call]"),
            [Note::Called("Read".into(), json!({"file_path":"a.rs"}))]
        );
    }

    #[test]
    fn a_threads_id_is_read_from_either_file_name() {
        let id = "01998e17-5262-7201-8804-8f079a9c5b2c";
        for n in [
            format!("rollout-2025-09-28T04-11-57-{id}.jsonl.zst"),
            format!("rollout-2025-09-28T04-11-57-{id}_01998e17.jsonl"),
            format!("rollout-2025-09-28-{id}.json"),
        ] {
            assert_eq!(thread_of(Path::new(&n)).as_deref(), Some(id), "{n}");
        }
        assert_eq!(thread_of(Path::new("rollout-x.jsonl")), None);
    }

    #[test]
    fn what_the_editor_put_before_a_prompt_is_not_part_of_it() {
        assert_eq!(
            typed("# Context from my IDE setup:\n\n## Open tabs:\n- a.rs\n\n## My request for Codex:\nfix a.rs"),
            "fix a.rs"
        );
        assert_eq!(
            typed("say \"## My request for Codex:\" back"),
            "say \"## My request for Codex:\" back"
        );
    }
}
