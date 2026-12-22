//! What Kiro's editor kept before its 1.0, in the folder of its own extension
//! (`<settings>/Kiro/User/globalStorage/kiro.kiroagent`), in two forms:
//!
//! - `workspace-sessions/<folder>/<session>.json`: a session's prompts, and
//!   for each answer the id of the run that gave it. A run is a file without
//!   an extension, `<digest>/<group>/<run>`, and holds what the agent said
//!   and did, action by action. `<digest>` is of the folder's path.
//! - `<digest>/<run>.chat`, the first form: the whole conversation again at
//!   every run, words only. A later file starts with all of the earlier one,
//!   so an event is told by its words and how often they were said before.
//!
//! While one gave way to the other both were written. A `.chat` file is read
//! only where no session has its run or its prompts, and a run no session
//! names is read by itself.

use super::places::{changed, entries, files, name, stamp, stem};
use super::talk::Moment;
use super::{
    lines, local_path, parts_text, text, uri_path, when, without_blocks, Found, Places, Readout,
    Sink, Source, Talk,
};
use crate::observe::call::response_text;
use crate::observe::OPERATOR;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

const FOLDER: &str = "kiro.kiroagent";

/// On this computer, and where Kiro's server keeps it on a remote one.
fn roots(at: &Places) -> Vec<PathBuf> {
    [
        at.config().join("Kiro"),
        at.home(".kiro-server").join("data"),
    ]
    .map(|p| p.join("User").join("globalStorage").join(FOLDER))
    .to_vec()
}

pub fn holds(source: &Source) -> bool {
    source.id.contains(&format!("/{FOLDER}/"))
}

/// The names the folder of `path`'s runs can have: a digest of the path as
/// Kiro spelled it, which is not said anywhere.
fn digests(path: &str) -> Vec<String> {
    let there = local_path(path);
    let mut spelled = vec![path.to_string(), there.clone()];
    if there.as_bytes().get(1) == Some(&b':') {
        let small = there[..1].to_ascii_lowercase() + &there[1..];
        spelled.extend([there.replace('/', "\\"), small.replace('/', "\\"), small]);
    }
    spelled
        .iter()
        .map(|p| {
            let d = crate::identity::author::sha256(p.as_bytes());
            crate::identity::author::hex(&d[..16])
        })
        .collect()
}

fn is_chat(f: &Path) -> bool {
    f.extension().is_some_and(|e| e == "chat")
}

/// The runs and first-form chats under `<digest>`.
fn kept_in(dir: &Path) -> Vec<PathBuf> {
    files(dir, 1, &|f| {
        !name(f).starts_with('.') && (f.extension().is_none() || is_chat(f))
    })
}

/// The id of a run, from the start of its file: a run can be many megabytes.
/// `None` for a list of runs, which names theirs.
fn run_id(f: &Path) -> Option<String> {
    let mut head = Vec::new();
    let file = std::fs::File::open(f).ok()?;
    file.take(4096).read_to_end(&mut head).ok()?;
    let head = String::from_utf8_lossy(&head);
    let (before, rest) = head.split_once("\"executionId\"")?;
    if before.contains("\"executions\"") {
        return None;
    }
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    let id = rest.strip_prefix('"')?.split_once('"')?.0;
    Some(id.to_string()).filter(|s| !s.is_empty())
}

/// What the person asked in a message of the first form; `None` for what the
/// program put there in their name.
fn asked(content: &Value) -> Option<String> {
    const PROGRAM: [&str; 5] = [
        "# System Prompt",
        "# Identity",
        "<identity>",
        "## Included Rules",
        "You are operating in a workspace",
    ];
    let said = parts_text(content, Some("text"));
    let said = said.trim();
    if PROGRAM.iter().any(|p| said.starts_with(p)) {
        return None;
    }
    let said = said
        .strip_prefix("<kiro-ide-message>")
        .map(|s| s.trim_end().trim_end_matches("</kiro-ide-message>"))
        .unwrap_or(said);
    Some(said.trim().to_string()).filter(|s| !s.is_empty())
}

fn items<'a>(v: &'a Value, at: &str) -> impl Iterator<Item = &'a Value> {
    v[at].as_array().into_iter().flatten()
}

pub fn find(at: &Places, found: &mut Found) {
    for root in roots(at).into_iter().filter(|r| r.is_dir()) {
        find_in(&root, found);
    }
}

fn find_in(root: &Path, found: &mut Found) {
    let mut folders: HashMap<String, String> = HashMap::new();
    let mut learn = |path: &str| {
        for d in digests(path) {
            folders.entry(d).or_insert_with(|| local_path(path));
        }
    };
    let user = root.ancestors().nth(2).unwrap_or(root);
    for w in entries(&user.join("workspaceStorage")) {
        let w = lines::json(&w.join("workspace.json")).unwrap_or(Value::Null);
        if let Some(uri) = text(&w, "folder") {
            learn(&uri_path(uri));
        }
    }
    let mut sessions = HashSet::new();
    // What the sessions have, so the other files are not read for it.
    let mut runs = HashSet::new();
    let mut prompts = HashSet::new();
    for dir in entries(&root.join("workspace-sessions")) {
        let list = lines::json(&dir.join("sessions.json")).unwrap_or(Value::Null);
        for f in files(&dir, 0, &|f| {
            f.extension().is_some_and(|e| e == "json") && name(f) != "sessions.json"
        }) {
            let v = lines::json(&f).unwrap_or(Value::Null);
            // Opened and never used. One that cannot be parsed is said when
            // it is read.
            if v.is_object() && items(&v, "history").next().is_none() {
                continue;
            }
            let id = text(&v, "sessionId").unwrap_or(stem(&f)).to_string();
            let mut rows = list.as_array().into_iter().flatten();
            let row = rows
                .find(|r| text(r, "sessionId") == Some(&id))
                .unwrap_or(&Value::Null);
            let folder = text(&v, "workspaceDirectory").or(text(row, "workspaceDirectory"));
            let near = folder.map(digests).unwrap_or_default();
            if let Some(folder) = folder {
                learn(folder);
            }
            for h in items(&v, "history") {
                runs.extend(text(h, "executionId").map(str::to_string));
                if h["message"]["role"] == "user" {
                    if let Some(said) = asked(&h["message"]["content"]) {
                        prompts.extend(near.iter().map(|d| (d.clone(), said.clone())));
                    }
                }
            }
            sessions.insert(id.clone());
            found.sources.push(Source {
                id: crate::paths::slash(&f),
                stamp: stamp(&[&f]),
                session: Some(id),
                counted: true,
                from: when(&row["dateCreated"]).or_else(|| changed(&f)),
                folder: folder.map(local_path),
            });
        }
    }
    let mut chats = Vec::new();
    for dir in entries(root) {
        let digest = name(&dir);
        if digest.len() != 32 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        for f in kept_in(&dir) {
            if !is_chat(&f) && run_id(&f).is_some_and(|id| runs.contains(&id)) {
                continue;
            }
            let v = lines::json(&f).unwrap_or(Value::Null);
            let run = text(&v, "executionId");
            let (session, from) = if is_chat(&f) {
                let mut said = items(&v, "chat")
                    .filter(|m| m["role"] == "human")
                    .filter_map(|m| asked(&m["content"]))
                    .map(|t| (digest.to_string(), t))
                    .peekable();
                let nothing = v.is_object() && said.peek().is_none();
                if nothing
                    || run.is_some_and(|r| runs.contains(r))
                    || v.is_object() && said.all(|t| prompts.contains(&t))
                {
                    continue;
                }
                (text(&v, "metadata.workflowId"), &v["metadata"]["startTime"])
            } else {
                // A list of runs, not one.
                if v["executions"].is_array() {
                    continue;
                }
                (text(&v, "chatSessionId"), &v["startTime"])
            };
            let session = session.or(run).unwrap_or(stem(&f)).to_string();
            chats.push(Source {
                id: crate::paths::slash(&f),
                stamp: stamp(&[&f]),
                counted: !sessions.contains(&session),
                session: Some(session),
                from: when(from).or_else(|| changed(&f)),
                folder: folders.get(digest).cloned(),
            });
        }
    }
    chats.sort_by(|a, b| (a.from, &a.id).cmp(&(b.from, &b.id)));
    found.sources.extend(chats);
}

pub fn read(source: &Source, out: &mut Sink<'_>) -> Result<Readout> {
    let path = Path::new(&source.id);
    let Some(v) = lines::json(path) else {
        return Ok(Readout {
            broken: 1,
            ..Default::default()
        });
    };
    let mut r = Reading {
        session: source.session.clone().unwrap_or_default(),
        folder: source.folder.clone().unwrap_or_default(),
        now: source.from.unwrap_or(0),
        talk: Talk::new("kiro", out),
    };
    let mut got = Readout {
        records: 1,
        ..Default::default()
    };
    if is_chat(path) {
        got.known = usize::from(v["chat"].is_array());
        r.chat(&v)?;
    } else if v["history"].is_array() {
        got.known = 1;
        r.history(&v, path)?;
    } else {
        got.known = usize::from(v["actions"].is_array());
        r.run(&v)?;
    }
    r.talk.end()?;
    Ok(got)
}

struct Reading<'a, 'b> {
    session: String,
    folder: String,
    /// When what was read last happened: nothing later is put before it.
    now: u64,
    talk: Talk<'a, 'b>,
}

impl Reading<'_, '_> {
    fn moment<'m>(&self, key: String, session: &'m str, folder: &'m str) -> Moment<'m> {
        Moment {
            key,
            at: self.now,
            session,
            folder,
        }
    }

    fn history(&mut self, v: &Value, path: &Path) -> Result<()> {
        let root = path.ancestors().nth(3).unwrap_or(path);
        let mut runs: HashMap<String, PathBuf> = HashMap::new();
        for d in digests(&self.folder) {
            for f in kept_in(&root.join(d)).into_iter().filter(|f| !is_chat(f)) {
                if let Some(id) = run_id(&f) {
                    runs.insert(id, f);
                }
            }
        }
        let (session, folder) = (self.session.clone(), self.folder.clone());
        let all: Vec<&Value> = items(v, "history").collect();
        // The run read for its time, kept for the answer that follows.
        let mut ahead: Option<(String, Value)> = None;
        for (i, h) in all.iter().enumerate() {
            let m = &h["message"];
            let key = text(m, "id").map_or_else(|| i.to_string(), str::to_string);
            let key = format!("{session}:{key}");
            if m["role"] == "user" {
                let answer = all[i + 1..]
                    .iter()
                    .take_while(|n| n["message"]["role"] != "user")
                    .find_map(|n| text(n, "executionId"));
                ahead = answer.and_then(|id| {
                    let run = lines::json(&runs.remove(id)?)?;
                    Some((id.to_string(), run))
                });
                let sent = ahead.as_ref().and_then(|(_, r)| when(&r["startTime"]));
                self.now = sent.unwrap_or(self.now + 1000).max(self.now);
                if let Some(said) = asked(&m["content"]) {
                    let by = match m["isHidden"] == true {
                        false => OPERATOR,
                        true if said.starts_with("# Conversation Summary") => "compact-summary",
                        true => "synthetic",
                    };
                    let at = self.moment(key, &session, &folder);
                    self.talk.prompt(at, Some(by), &said)?;
                }
                continue;
            }
            if m["role"] != "assistant" {
                continue;
            }
            let named = text(h, "executionId");
            let run = match ahead.take() {
                Some((id, r)) if named == Some(&id) => Some(r),
                other => {
                    ahead = other;
                    named
                        .and_then(|id| runs.remove(id))
                        .and_then(|f| lines::json(&f))
                }
            };
            if let Some(run) = run {
                if self.run(&run)? {
                    continue;
                }
            }
            // What stands here where a run has the answer.
            let words = parts_text(&m["content"], Some("text"));
            let words = if words.trim().is_empty() || words.trim() == "On it." {
                items(h, "promptLogs")
                    .filter_map(|l| text(l, "completion"))
                    .collect::<Vec<_>>()
                    .join("\n\n")
            } else {
                words
            };
            self.now += 1000;
            let at = self.moment(key.clone(), &session, &folder);
            self.talk.reply(at, &key, &words)?;
        }
        Ok(())
    }

    /// One run's actions; whether the agent said anything in it.
    fn run(&mut self, v: &Value) -> Result<bool> {
        let (session, folder) = (self.session.clone(), self.folder.clone());
        let run = text(v, "executionId").unwrap_or(&session).to_string();
        self.now = when(&v["startTime"]).unwrap_or(self.now).max(self.now);
        let mut spoke = false;
        for (i, a) in items(v, "actions").enumerate() {
            let sent = when(&a["emittedAt"]).unwrap_or(self.now + 1000);
            self.now = sent.max(self.now);
            let id = text(a, "actionId").map_or_else(|| i.to_string(), str::to_string);
            let key = format!("{run}:{id}");
            let m = self.moment(key.clone(), &session, &folder);
            let out = &a["output"];
            match a["actionType"].as_str().unwrap_or_default() {
                "say" => {
                    let words = text(out, "message").or_else(|| text(out, "text"));
                    spoke |= words.is_some();
                    self.talk.reply(m, &key, words.unwrap_or_default())?;
                }
                "summarization" => {
                    let words = text(out, "content").or_else(|| text(out, "message"));
                    let words = words.unwrap_or_default();
                    self.talk.prompt(m, Some("compact-summary"), words)?;
                }
                // The program's own steps, and what the agent thought.
                ""
                | "model"
                | "reasoning"
                | "intentClassification"
                | "displayError"
                | "userInput" => {}
                kind => {
                    let (tool, asked) = called(kind, a);
                    let failed = text(a, "errorMessage");
                    let shown = failed.map_or_else(|| returned(out), str::to_string);
                    self.talk.tool(m, &tool, &asked, &shown, failed.is_some())?;
                }
            }
        }
        Ok(spoke)
    }

    fn chat(&mut self, v: &Value) -> Result<()> {
        let (session, folder) = (self.session.clone(), self.folder.clone());
        let mut before: HashMap<String, usize> = HashMap::new();
        for c in items(v, "chat") {
            let person = c["role"] == "human";
            let words = if person {
                asked(&c["content"]).unwrap_or_default()
            } else if c["role"] == "bot" {
                let said = parts_text(&c["content"], Some("text"));
                without_blocks(&said, &["tool_use"])
            } else {
                // A result, with nothing that says what it is the result of.
                continue;
            };
            // The model's answer to its own instructions.
            if words.is_empty() || words == "I will follow these instructions." {
                continue;
            }
            let d = crate::identity::author::sha256(format!("{person}\0{words}").as_bytes());
            let d = crate::identity::author::hex(&d[..12]);
            let n = before.entry(d.clone()).or_default();
            *n += 1;
            let key = format!("{session}:{d}:{n}");
            self.now += 1000;
            let m = self.moment(key.clone(), &session, &folder);
            if person {
                self.talk.prompt(m, Some(OPERATOR), &words)?;
            } else {
                self.talk.reply(m, &key, &words)?;
            }
        }
        Ok(())
    }
}

/// An action as a call: its tool, and its arguments under the names the other
/// agents' tools have for them.
fn called(kind: &str, a: &Value) -> (String, Value) {
    let input = [&a["input"], &a["rawInput"]]
        .into_iter()
        .find(|i| i.as_object().is_some_and(|o| !o.is_empty()))
        .cloned()
        .unwrap_or(Value::Null);
    if let (Some(server), Some(tool)) = (text(&input, "serverName"), text(&input, "toolName")) {
        return (format!("mcp__{server}__{tool}"), input["toolArgs"].clone());
    }
    let file = text(&input, "file")
        .or_else(|| text(&input, "targetFile"))
        .map(str::to_string)
        .or_else(|| {
            let all: Vec<&str> = items(&input, "files")
                .filter_map(|f| f.as_str().or_else(|| text(f, "path")))
                .collect();
            (!all.is_empty()).then(|| all.join(" "))
        });
    let Some(file) = file else {
        return (kind.to_string(), input);
    };
    let asked = match input["modifiedContent"].as_str() {
        Some(new) => json!({ "file_path": file, "new_string": new }),
        None => json!({ "file_path": file }),
    };
    (kind.to_string(), asked)
}

/// What an action returned, as the text in it.
fn returned(out: &Value) -> String {
    ["output", "content", "message", "response", "result.content"]
        .iter()
        .find_map(|k| text(out, k))
        .map_or_else(|| response_text(out), str::to_string)
}
