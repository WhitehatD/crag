//! Cursor's three stores.
//!
//! The editor keeps everything in one SQLite database,
//! `<User>/globalStorage/state.vscdb`: a row per session
//! (`composerData:<session>`, which holds the order of its messages) and a
//! row per message, thought or tool call (`bubbleId:<session>:<message>`).
//! Which folder a session was in is kept apart, per window.
//!
//! The command-line agent keeps a database per session under its own config
//! folder (`chats/<folder>/<session>/store.db`), a tree of blobs whose root
//! lists the messages in order.
//!
//! Both also write a plain transcript, `agent-transcripts/<session>.jsonl`,
//! without times or results and deleted after a month: read only for a
//! session the databases do not hold.
//!
//! The global database holds sign-in tokens too, in another table. Only
//! rows of conversations are ever asked for.

use super::places::{above, changed, entries, files, name, stamp, stem};
use super::store::{column, has_table, json};
use super::talk::Moment;
use super::{
    decoded, get, lines, parts_text, text, uri_path, when, without_blocks, Found, Places, Reader,
    Readout, Sink, Source, Stores, Talk, SUBAGENT,
};
use crate::observe::call::response_text;
use crate::observe::OPERATOR;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub struct Cursor;

fn user(at: &Places) -> PathBuf {
    at.config().join("Cursor").join("User")
}

/// Where the command-line agent keeps its sessions.
fn command_line(at: &Places) -> PathBuf {
    at.var_dir("CURSOR_CONFIG_DIR")
        .or_else(|| at.var_dir("XDG_CONFIG_HOME").map(|d| d.join("cursor")))
        .unwrap_or_else(|| at.home(".cursor"))
}

impl Reader for Cursor {
    fn agent(&self) -> &'static str {
        "cursor"
    }

    fn find(&self, at: &Places, stores: &Stores) -> Found {
        let mut found = Found::default();
        let user = user(at);
        let global = user.join("globalStorage").join("state.vscdb");
        let mut held = HashSet::new();
        let mut folders = Folders::default();
        if global.is_file() {
            let read = stores.open(&global).and_then(|conn| {
                folders = Folders::read(&user, &conn, stores);
                editor_sessions(&conn, &global, &folders)
            });
            match read {
                Ok(s) => {
                    held.extend(s.iter().filter_map(|s| s.session.clone()));
                    found.sources.extend(s);
                }
                Err(e) => found.cannot("Cursor's editor history", format!("{e:#}")),
            }
        }
        let config = command_line(at);
        for db in files(&config.join("chats"), 2, &is_store)
            .into_iter()
            .chain(files(&config.join("acp-sessions"), 1, &is_store))
        {
            let session = above(&db, 1).to_string();
            let meta = lines::json(&db.with_file_name("meta.json")).unwrap_or(Value::Null);
            held.insert(session.clone());
            found.sources.push(Source {
                id: crate::paths::slash(&db),
                stamp: stamp(&[&db, &db.with_file_name("store.db-wal")]),
                session: Some(session),
                counted: true,
                from: when(&meta["createdAtMs"]).or_else(|| changed(&db)),
                folder: text(&meta, "cwd").map(str::to_string),
            });
        }
        let data = at
            .var_dir("CURSOR_DATA_DIR")
            .unwrap_or_else(|| at.home(".cursor"));
        for project in entries(&data.join("projects")) {
            for f in files(&project.join("agent-transcripts"), 3, &|f| {
                f.extension().is_some_and(|e| e == "jsonl")
            }) {
                if held.contains(stem(&f)) {
                    continue;
                }
                found.sources.push(Source {
                    id: crate::paths::slash(&f),
                    stamp: stamp(&[&f]),
                    session: Some(stem(&f).to_string()),
                    counted: above(&f, 1) != "subagents",
                    from: changed(&f),
                    folder: folders.slugged(name(&project)),
                });
            }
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
        match source.id.split_once("state.vscdb#") {
            Some((dir, session)) => {
                let conn = stores.open(&Path::new(dir).join("state.vscdb"))?;
                editor(&conn, source, session, out)
            }
            None if source.id.ends_with("store.db") => {
                let conn = stores.open(Path::new(&source.id))?;
                agent(&conn, source, out)
            }
            None => transcript(source, out),
        }
    }
}

fn is_store(f: &Path) -> bool {
    name(f) == "store.db"
}

/// Which folder each session was in: from every window's own list, from the
/// one list that replaced them, and from the table that replaced that. After
/// an update the newer ones are missing the older sessions.
#[derive(Default)]
struct Folders {
    of: HashMap<String, String>,
    all: HashSet<String>,
}

impl Folders {
    fn read(user: &Path, global: &Connection, stores: &Stores) -> Self {
        let mut f = Folders::default();
        let mut windows = HashMap::new();
        for w in entries(&user.join("workspaceStorage")) {
            let Some(j) = lines::json(&w.join("workspace.json")) else {
                continue;
            };
            let Some(uri) = text(&j, "folder").or_else(|| text(&j, "workspace")) else {
                continue;
            };
            let folder = uri_path(uri);
            windows.insert(name(&w).to_string(), folder.clone());
            f.all.insert(folder.clone());
            let db = w.join("state.vscdb");
            if !db.is_file() {
                continue;
            }
            let Ok(conn) = stores.open(&db) else { continue };
            for id in composers(&conn, "composer.composerData") {
                if let Some(id) = text(&id, "composerId") {
                    f.of.entry(id.into()).or_insert_with(|| folder.clone());
                }
            }
        }
        let mut place = |c: &Value, id: Option<&str>| {
            let w = &c["workspaceIdentifier"];
            let folder = text(w, "uri.fsPath")
                .or_else(|| text(w, "uri.path"))
                .map(str::to_string)
                .or_else(|| windows.get(text(w, "id")?).cloned())
                .or_else(|| text(w, "configPath.fsPath").map(str::to_string));
            if let (Some(id), Some(folder)) = (id.or_else(|| text(c, "composerId")), folder) {
                f.of.entry(id.into()).or_insert(folder);
            }
        };
        for c in composers(global, "composer.composerHeaders") {
            place(&c, None);
        }
        if has_table(global, "composerHeaders") {
            let rows = global
                .prepare("SELECT composerId, value FROM composerHeaders")
                .and_then(|mut s| {
                    s.query_map([], |r| Ok((column(r, 0)?, json(r, 1)?)))?
                        .collect::<rusqlite::Result<Vec<_>>>()
                });
            for (id, value) in rows.unwrap_or_default() {
                place(&value, id.as_deref());
            }
        }
        f
    }

    /// The folder Cursor names `slug`: every character but letters and
    /// digits a dash. It cannot be read backwards, only compared.
    fn slugged(&self, slug: &str) -> Option<String> {
        self.all
            .iter()
            .find(|f| {
                let dashed: String = f
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                    .collect();
                let parts: Vec<&str> = dashed.split('-').filter(|p| !p.is_empty()).collect();
                parts.join("-").eq_ignore_ascii_case(slug)
            })
            .cloned()
    }
}

/// The sessions listed under `key` of a window's settings table.
fn composers(conn: &Connection, key: &str) -> Vec<Value> {
    conn.query_row("SELECT value FROM ItemTable WHERE key = ?1", [key], |r| {
        json(r, 0)
    })
    .ok()
    .and_then(|v| v["allComposers"].as_array().cloned())
    .unwrap_or_default()
}

fn editor_sessions(conn: &Connection, db: &Path, folders: &Folders) -> Result<Vec<Source>> {
    if !has_table(conn, "cursorDiskKV") {
        anyhow::bail!("its database has no table of conversations this crag knows");
    }
    let mut stmt = conn.prepare(
        "SELECT substr(key, 14),
                json_extract(value, '$.createdAt'),
                json_extract(value, '$.lastUpdatedAt'),
                COALESCE(json_array_length(value, '$.fullConversationHeadersOnly'), 0)
                    + COALESCE(json_array_length(value, '$.conversation'), 0),
                json_extract(value, '$.subagentInfo.parentComposerId')
           FROM (SELECT key, CAST(value AS TEXT) AS value FROM cursorDiskKV
                  WHERE key >= 'composerData:' AND key < 'composerData;' AND value IS NOT NULL)
          WHERE json_valid(value)",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            column(r, 0)?.unwrap_or_default(),
            column(r, 1)?,
            column(r, 2)?,
            r.get::<_, i64>(3)?,
            column(r, 4)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (session, created, updated, messages, parent) = row?;
        // Opened and never used.
        if messages == 0 {
            continue;
        }
        out.push(Source {
            id: format!("{}#{session}", crate::paths::slash(db)),
            stamp: format!("{}:{messages}", updated.unwrap_or_default()),
            from: created.and_then(|c| when(&json!(c))),
            counted: parent.is_none(),
            folder: folders.of.get(&session).cloned(),
            session: Some(session),
        });
    }
    out.sort_by(|a, b| (a.from, &a.id).cmp(&(b.from, &b.id)));
    Ok(out)
}

fn row(conn: &Connection, key: &str) -> rusqlite::Result<Option<Value>> {
    conn.prepare_cached("SELECT value FROM cursorDiskKV WHERE key = ?1 AND value IS NOT NULL")?
        .query_row([key], |r| json(r, 0))
        .optional()
}

/// One session of the editor.
fn editor(
    conn: &Connection,
    source: &Source,
    session: &str,
    out: &mut Sink<'_>,
) -> Result<Readout> {
    let mut got = Readout::default();
    let Some(c) = row(conn, &format!("composerData:{session}"))? else {
        return Ok(got);
    };
    let headers = c["fullConversationHeadersOnly"].as_array();
    let mut bubbles = Vec::new();
    match headers.filter(|h| !h.is_empty()) {
        Some(headers) => {
            for h in headers {
                let Some(id) = text(h, "bubbleId") else {
                    continue;
                };
                got.records += 1;
                // A message deleted since is named with no row.
                if let Some(b) = row(conn, &format!("bubbleId:{session}:{id}"))? {
                    bubbles.push((id.to_string(), b));
                }
            }
        }
        // The oldest sessions, never opened since: messages in the session's
        // own row, tool calls beside them.
        None => {
            let tools: HashMap<String, Value> = c["capabilities"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|x| x["type"] == 15)
                .filter_map(|x| decoded(get(x, "data.bubbleDataMap")).as_object().cloned())
                .flatten()
                .collect();
            for b in c["conversation"].as_array().into_iter().flatten() {
                got.records += 1;
                let Some(id) = text(b, "bubbleId") else {
                    continue;
                };
                let mut b = b.clone();
                if let Some(t) = tools.get(id) {
                    b["toolFormerData"] = t.clone();
                }
                bubbles.push((id.to_string(), b));
            }
        }
    }
    let of_agent = text(&c, "subagentInfo.parentComposerId").is_some();
    let folder = source.folder.clone().unwrap_or_default();
    let mut now = when(&c["createdAt"]).or(source.from).unwrap_or(0);
    let mut talk = Talk::new("cursor", out);
    for (i, (id, b)) in bubbles.iter().enumerate() {
        // Messages before October 2025 have no time: a turn was sent when
        // its first answer says the request went out.
        let sent = |b: &Value| when(get(b, "timingInfo.clientRpcSendTime"));
        let at = when(&b["createdAt"]).or_else(|| match b["type"].as_i64() {
            Some(1) => bubbles.get(i + 1).and_then(|(_, n)| sent(n)),
            _ => sent(b),
        });
        // Never back in time: neighbours can be a millisecond out of order.
        now = at.unwrap_or(now).max(now);
        let m = |part: &str| Moment {
            key: format!("{session}:{id}{part}"),
            at: now,
            session,
            folder: &folder,
        };
        let said = b["text"].as_str().unwrap_or_default();
        match b["type"].as_i64() {
            Some(1) => {
                got.known += 1;
                let by = if of_agent { SUBAGENT } else { OPERATOR };
                talk.prompt(m(""), Some(by), said)?;
            }
            Some(2) => {
                got.known += 1;
                let t = &b["toolFormerData"];
                if let Some(tool) = text(t, "name") {
                    let raw = decoded(&t["rawArgs"]);
                    let asked = if raw.is_object() {
                        raw
                    } else {
                        decoded(&t["params"])
                    };
                    let failed = t["status"] == "error";
                    let shown = if failed {
                        let e = decoded(&t["error"]);
                        text(&e, "modelVisibleErrorMessage")
                            .or_else(|| text(&e, "clientVisibleErrorMessage"))
                            .unwrap_or_default()
                            .to_string()
                    } else {
                        result(&decoded(&t["result"]))
                    };
                    talk.tool(m(":tool"), tool, &asked, &shown, failed)?;
                }
                talk.reply(m(""), id, said)?;
            }
            _ => {}
        }
    }
    talk.end()?;
    Ok(got)
}

/// A tool's result as the text in it.
fn result(v: &Value) -> String {
    for k in ["output", "contents", "resultForModel"] {
        if let Some(t) = text(v, k) {
            return t.to_string();
        }
    }
    if let Some(chunks) = get(v, "diff.chunks").as_array() {
        return chunks
            .iter()
            .filter_map(|c| c["diffString"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
    }
    response_text(v)
}

/// What the person typed, out of the tags the agent wraps it in.
fn asked(said: &str) -> String {
    if let Some((_, rest)) = said.split_once("<user_query>") {
        return rest
            .split("</user_query>")
            .next()
            .unwrap_or(rest)
            .trim()
            .to_string();
    }
    without_blocks(
        said,
        &[
            "user_info",
            "rules",
            "attached_files",
            "system_reminder",
            "timestamp",
            "git_status",
            "agent_skills",
            "open_and_recently_viewed_files",
        ],
    )
}

/// One session of the command-line agent. The root blob is a protobuf
/// message: field 1 the messages in order, each the id of a blob of plain
/// JSON; 13 what a summary replaced, which comes first; 14 the turns' times.
fn agent(conn: &Connection, source: &Source, out: &mut Sink<'_>) -> Result<Readout> {
    let mut got = Readout::default();
    let meta: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = '0'", [], |r| {
            column(r, 0)
        })
        .optional()?
        .flatten();
    let meta: Value = meta
        .and_then(|h| unhex(&h))
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let Some(root) = text(&meta, "latestRootBlobId").map(str::to_string) else {
        got.broken = 1;
        return Ok(got);
    };
    let blob = |id: &str| -> Option<Vec<u8>> {
        conn.prepare_cached("SELECT data FROM blobs WHERE id = ?1")
            .ok()?
            .query_row([id], |r| r.get(0))
            .ok()
    };
    let root = blob(&root).unwrap_or_default();
    let mut ids = Vec::new();
    let mut turns = Vec::new();
    for (field, value) in Fields(&root) {
        match (field, value) {
            (13, Wire::Bytes(b)) => {
                let archive = blob(&hex(b)).unwrap_or_default();
                ids.splice(0..0, blob_ids(&archive, 1));
            }
            (1, Wire::Bytes(b)) => ids.push(hex(b)),
            (14, Wire::Bytes(b)) => {
                turns.extend(Fields(b).find_map(|f| match f {
                    (2, Wire::Number(n)) => when(&json!(n)),
                    _ => None,
                }));
            }
            _ => {}
        }
    }
    let session = source.session.clone().unwrap_or_default();
    let folder = source.folder.clone().unwrap_or_default();
    let of_agent = text(&meta, "subagentInfo.parentAgentId").is_some();
    let mut turn = 0;
    let mut now = when(&meta["createdAt"]).or(source.from).unwrap_or(0);
    let mut calls: HashMap<String, (String, Value)> = HashMap::new();
    let mut talk = Talk::new("cursor", out);
    for (i, id) in ids.iter().enumerate() {
        got.records += 1;
        let Some(v) = blob(id).and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else {
            got.broken += 1;
            continue;
        };
        got.known += usize::from(v["role"].is_string());
        if get(&v, "providerOptions.cursor.isSummary") == true {
            continue;
        }
        if v["role"] == "user" {
            now = turns.get(turn).copied().unwrap_or(now).max(now);
            turn += 1;
        }
        // Messages have only their turn's time; a moment apart keeps order.
        now += 1000;
        let m = |part: String| Moment {
            key: format!("{session}:{i}:{}{part}", &id[..id.len().min(16)]),
            at: now,
            session: &session,
            folder: &folder,
        };
        match v["role"].as_str() {
            Some("user") => {
                let by = if of_agent { SUBAGENT } else { OPERATOR };
                let said = asked(&parts_text(&v["content"], Some("text")));
                talk.prompt(m(String::new()), Some(by), &said)?;
            }
            Some("assistant") => {
                talk.reply(
                    m(String::new()),
                    id,
                    &parts_text(&v["content"], Some("text")),
                )?;
                for p in v["content"].as_array().into_iter().flatten() {
                    if let (true, Some(call)) = (p["type"] == "tool-call", text(p, "toolCallId")) {
                        let tool = text(p, "toolName").unwrap_or_default().to_string();
                        calls.insert(call.into(), (tool, p["args"].clone()));
                    }
                }
            }
            Some("tool") => {
                for (j, p) in v["content"].as_array().into_iter().flatten().enumerate() {
                    let id = text(p, "toolCallId").unwrap_or_default();
                    let Some((tool, asked)) = calls.remove(id) else {
                        continue;
                    };
                    let shown = result(&decoded(&p["result"]));
                    let shown = if shown.is_empty() {
                        response_text(&p["result"])
                    } else {
                        shown
                    };
                    talk.tool(m(format!(":{j}")), &tool, &asked, &shown, false)?;
                }
            }
            _ => {}
        }
    }
    talk.end()?;
    Ok(got)
}

/// A transcript, for a session no database holds: everything in it happened
/// when it was last written, as far as it can say.
fn transcript(source: &Source, out: &mut Sink<'_>) -> Result<Readout> {
    let path = Path::new(&source.id);
    let session = source.session.clone().unwrap_or_default();
    let folder = source.folder.clone().unwrap_or_default();
    let mut talk = Talk::fallback("cursor", out);
    let mut known = 0;
    let mut got = lines::each(path, &|_| false, &mut |n, v| {
        let m = |part: String| Moment {
            key: format!("transcript:{session}:{n}{part}"),
            at: source.from.unwrap_or(0) + n as u64 * 1000,
            session: &session,
            folder: &folder,
        };
        let content = &v["message"]["content"];
        match v["role"].as_str() {
            Some("user") => {
                known += 1;
                let by = if source.counted { OPERATOR } else { SUBAGENT };
                let said = asked(&parts_text(content, Some("text")));
                talk.prompt(m(String::new()), Some(by), &said)?;
            }
            Some("assistant") => {
                known += 1;
                let said = parts_text(content, Some("text"));
                talk.reply(m(String::new()), &n.to_string(), &said)?;
                for (i, p) in content.as_array().into_iter().flatten().enumerate() {
                    if p["type"] == "tool_use" {
                        let tool = text(p, "name").unwrap_or_default();
                        talk.tool(m(format!(":{i}")), tool, &p["input"], "", false)?;
                    }
                }
            }
            _ => known += usize::from(v["type"].is_string()),
        }
        Ok(())
    })?;
    talk.end()?;
    got.known = known;
    Ok(got)
}

fn hex(b: &[u8]) -> String {
    crate::identity::author::hex(b)
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok())
        .collect()
}

fn blob_ids(message: &[u8], field: u64) -> Vec<String> {
    Fields(message)
        .filter_map(|f| match f {
            (n, Wire::Bytes(b)) if n == field => Some(hex(b)),
            _ => None,
        })
        .collect()
}

/// The fields of a protobuf message, as they come; it ends where the bytes
/// stop making sense.
struct Fields<'a>(&'a [u8]);

enum Wire<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

impl<'a> Fields<'a> {
    fn varint(&mut self) -> Option<u64> {
        let mut n = 0u64;
        for shift in (0..64).step_by(7) {
            let (b, rest) = self.0.split_first()?;
            self.0 = rest;
            n |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Some(n);
            }
        }
        None
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
}

impl<'a> Iterator for Fields<'a> {
    type Item = (u64, Wire<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        let tag = self.varint()?;
        let value = match tag & 7 {
            0 => Wire::Number(self.varint()?),
            1 => Wire::Bytes(self.take(8)?),
            2 => {
                let n = usize::try_from(self.varint()?).ok()?;
                Wire::Bytes(self.take(n)?)
            }
            5 => Wire::Bytes(self.take(4)?),
            _ => return None,
        };
        Some((tag >> 3, value))
    }
}
