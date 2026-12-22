//! Devin's sessions, of its command line and its desktop app (once
//! Windsurf) alike: `<root>/cli/sessions.db`, a SQLite database, or with an
//! experimental setting a folder per session with a line per message.
//!
//! Its table of messages is no list. Before every call to the model the
//! context is written again as a new tree, so a message has a row per copy,
//! all with its `message_id`. A message is read once, by its newest copy,
//! and in the order it was written, not the order rows were saved. A tree
//! that starts from a subagent's system prompt is that subagent's.
//!
//! The chats of the older Cascade agent are encrypted, with the key inside
//! the vendor's program. They are counted and said to be left.

use super::places::{entries, files, name, stamp};
use super::store::{column, has_column, has_table, json};
use super::talk::{unnumbered, Moment};
use super::{
    decoded, get, lines, parts_text, text, when, Found, Places, Reader, Readout, Sink, Source,
    Stores, Talk, SUBAGENT,
};
use crate::observe::OPERATOR;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub struct Devin;

/// Every folder that may hold a store, each once however it is linked.
fn stores_at(at: &Places) -> Vec<PathBuf> {
    let root = match at.os {
        super::Os::Windows => at.config().join("devin"),
        _ => at.xdg_data().join("devin"),
    };
    let mut dirs = Vec::new();
    if let Some(d) = at.var_dir("DEVIN_SESSIONS_DIR") {
        dirs.extend([d.join("cli"), d]);
    }
    dirs.extend(["cli", "cli-next", "cli-federal"].map(|d| root.join(d)));
    dirs.push(at.home(".local/share/cognition/cli"));
    let mut seen = HashSet::new();
    dirs.retain(|d| d.is_dir() && seen.insert(d.canonicalize().unwrap_or_else(|_| d.clone())));
    dirs
}

impl Reader for Devin {
    fn agent(&self) -> &'static str {
        "devin"
    }

    fn find(&self, at: &Places, stores: &Stores) -> Found {
        let mut found = Found::default();
        for dir in stores_at(at) {
            for file in ["sessions.db", "cli_sessions.db"] {
                let db = dir.join(file);
                if !db.is_file() {
                    continue;
                }
                match in_database(&db, stores) {
                    Ok(s) => found.sources.extend(s),
                    Err(e) => found.cannot(format!("Devin's {file}"), format!("{e:#}")),
                }
            }
            for s in entries(&dir.join("sessions")) {
                let log = s.join("log.jsonl");
                let meta = lines::json(&s.join("meta.json")).unwrap_or(Value::Null);
                if !log.is_file() || meta["hidden"] == true {
                    continue;
                }
                found.sources.push(Source {
                    id: crate::paths::slash(&log),
                    stamp: stamp(&[&log]),
                    session: Some(name(&s).to_string()),
                    counted: true,
                    from: when(&meta["created_at"]),
                    folder: text(&meta, "working_directory").map(str::to_string),
                });
            }
        }
        // A fork repeats its source's messages: the older session first.
        found
            .sources
            .sort_by(|a, b| (a.from, &a.id).cmp(&(b.from, &b.id)));
        let old = files(&at.home(".codeium/windsurf/cascade"), 1, &|f| {
            f.extension().is_some_and(|e| e == "pb")
        });
        if !old.is_empty() {
            found.cannot(
                crate::words::plural(old.len(), "old Cascade chat") + " of Windsurf",
                "encrypted by Windsurf, with a key only its own program is meant to use",
            );
        }
        found
    }

    fn read(
        &self,
        _: &Places,
        stores: &Stores,
        source: &Source,
        out: &mut Sink<'_>,
    ) -> Result<Readout> {
        let mut got = Readout::default();
        let nodes = match source.id.rsplit_once("#") {
            Some((db, session)) => {
                let conn = stores.open(Path::new(db))?;
                let mut stmt = conn.prepare(
                    "SELECT node_id, parent_node_id, chat_message, metadata FROM message_nodes
                      WHERE session_id = ?1 ORDER BY node_id",
                )?;
                let nodes = stmt
                    .query_map([session], |r| {
                        Ok(Node {
                            id: r.get(0)?,
                            parent: r.get(1)?,
                            message: json(r, 2)?,
                            meta: json(r, 3)?,
                        })
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                got.records = nodes.len();
                nodes
            }
            None => {
                let mut last: std::collections::BTreeMap<i64, Node> = Default::default();
                got = lines::each(Path::new(&source.id), &|_| false, &mut |_, v| {
                    let n = &v["node"];
                    if let (true, Some(id)) = (v["kind"] == "node", n["id"].as_i64()) {
                        let node = Node {
                            id,
                            parent: n["parent_id"].as_i64(),
                            message: n["message"].clone(),
                            meta: n["metadata"].clone(),
                        };
                        last.insert(id, node);
                    }
                    Ok(())
                })?;
                last.into_values().collect()
            }
        };
        got.known = nodes
            .iter()
            .filter(|n| n.message["role"].is_string())
            .count();
        session(source, &nodes, out)?;
        Ok(got)
    }
}

fn in_database(db: &Path, stores: &Stores) -> Result<Vec<Source>> {
    let conn = stores.open(db)?;
    if !has_table(&conn, "message_nodes") {
        anyhow::bail!(
            "written by a Devin too old for this crag to read: update Devin and open it once"
        );
    }
    let hidden = if has_column(&conn, "sessions", "hidden") {
        "COALESCE(s.hidden, 0)"
    } else {
        "0"
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT s.id, s.working_directory, s.created_at, s.last_activity_at,
                (SELECT COUNT(*) FROM message_nodes n WHERE n.session_id = s.id)
           FROM sessions s WHERE {hidden} = 0"
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok((
            column(r, 0)?.unwrap_or_default(),
            column(r, 1)?,
            column(r, 2)?,
            column(r, 3)?,
            r.get::<_, i64>(4)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, folder, created, last, nodes) = row?;
        if nodes == 0 {
            continue;
        }
        out.push(Source {
            id: format!("{}#{id}", crate::paths::slash(db)),
            stamp: format!("{}:{nodes}", last.unwrap_or_default()),
            session: Some(id),
            counted: true,
            from: created.and_then(|c| when(&json!(c))),
            folder,
        });
    }
    Ok(out)
}

/// One copy of a message, in the tree it was written in.
struct Node {
    id: i64,
    parent: Option<i64>,
    message: Value,
    meta: Value,
}

fn session(source: &Source, nodes: &[Node], out: &mut Sink<'_>) -> Result<()> {
    // Nodes come by number and a parent's is lower than its children's, so
    // one pass finds every node's root.
    let ids: HashSet<i64> = nodes.iter().map(|n| n.id).collect();
    let mut root: HashMap<i64, i64> = HashMap::new();
    let mut of_agent: HashSet<i64> = HashSet::new();
    for n in nodes {
        let r = n
            .parent
            .filter(|p| ids.contains(p))
            .and_then(|p| root.get(&p).copied())
            .unwrap_or(n.id);
        root.insert(n.id, r);
        let m = &n.message;
        if r == n.id {
            let op = text(m, "metadata.telemetry.operation").unwrap_or_default();
            let started =
                m["role"] == "system" && op.starts_with("subagent_") && op != "subagent_profiles";
            // The task a subagent was given is written with no parent.
            if started || (m["role"] == "user" && n.parent.is_none()) {
                of_agent.insert(r);
            }
        }
        if m["metadata"]["extensions"]["subagent/handoff"] == true {
            of_agent.insert(r);
        }
    }
    let mut newest: HashMap<&str, &Node> = HashMap::new();
    let mut main: HashSet<&str> = HashSet::new();
    let mut dropped: HashSet<&str> = HashSet::new();
    let mut calls: HashMap<&str, (&str, Value)> = HashMap::new();
    for n in nodes {
        let Some(id) = text(&n.message, "message_id") else {
            continue;
        };
        newest.insert(id, n);
        if !of_agent.contains(&root[&n.id]) {
            main.insert(id);
        }
        // The system prompt written again, and what a compaction summed up.
        if n.meta["is_system_prefix"] == true || !n.meta["summarized_from"].is_null() {
            dropped.insert(id);
        }
        for c in n.message["tool_calls"].as_array().into_iter().flatten() {
            if let (Some(id), Some(tool)) = (text(c, "id"), text(c, "name")) {
                calls.insert(id, (tool, decoded(&c["arguments"])));
            }
        }
    }
    let mut kept: Vec<(&str, u64, &Node)> = newest
        .into_iter()
        .filter(|(id, _)| !dropped.contains(id))
        .map(|(id, n)| {
            let at = when(get(&n.message, "metadata.created_at"));
            (id, at.or(source.from).unwrap_or(0), n)
        })
        .collect();
    kept.sort_by_key(|(_, at, n)| (*at, n.id));
    let session = source.session.clone().unwrap_or_default();
    let folder = source.folder.clone().unwrap_or_default();
    // The conversation, then the subagents': their words never end a turn of
    // the person's.
    for own in [true, false] {
        let mut talk = Talk::new("devin", &mut *out);
        for (id, at, n) in kept.iter().filter(|(id, ..)| main.contains(id) == own) {
            let v = &n.message;
            let m = Moment {
                key: (*id).to_string(),
                at: *at,
                session: &session,
                folder: &folder,
            };
            let words = parts_text(&v["content"], None);
            match v["role"].as_str() {
                Some("user") => {
                    let by = if !own {
                        SUBAGENT
                    } else if get(v, "metadata.is_user_input") == true {
                        OPERATOR
                    } else {
                        "system"
                    };
                    talk.prompt(m, Some(by), &words)?;
                }
                Some("assistant") if own => talk.reply(m, id, &words)?,
                Some("tool") => {
                    let call = text(v, "tool_call_id").unwrap_or_default();
                    let Some((tool, asked)) = calls.get(call) else {
                        continue;
                    };
                    let more = &v["metadata"]["extensions"];
                    let shown = more["chisel/terminal_output"]["text"]
                        .as_str()
                        .filter(|t| !t.trim().is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| viewed(&words));
                    let failed = !more["chisel/tool_failure"].is_null();
                    talk.tool(m, tool, asked, &shown, failed)?;
                }
                _ => {}
            }
        }
        talk.end()?;
    }
    Ok(())
}

/// A file as it is, out of the `<file-view>` Devin shows its model.
fn viewed(words: &str) -> String {
    let t = words.trim();
    let inner = t
        .strip_prefix("<file-view")
        .and_then(|r| r.split_once('>'))
        .and_then(|(_, r)| r.strip_suffix("</file-view>"));
    match inner {
        Some(i) => unnumbered(i.trim_matches('\n')),
        None => words.to_string(),
    }
}
