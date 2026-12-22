//! OpenCode's sessions, in the forms it has kept them in, all under
//! `~/.local/share/opencode` on every system.
//!
//! Since 2.0 `opencode.db` holds `session_v2`, `session_message` and
//! `session_part`; from 1.2 to 1.19 the same file held `session`, `message`
//! and `part`; before that each object was a JSON file under `storage/`, and
//! at first under a folder per project, `project/<name>/storage/session/`,
//! where the parts of a message were once inside it. An update copied the old
//! form into the new one once, so a session can be in two of them, and one an
//! older version wrote afterwards only in the old. The first files were not
//! copied for a folder that was gone or was no repository. The newest form is
//! read first and the others for what it lacks.
//!
//! The database also has tables of accounts and credentials. None of them
//! is ever asked for.

use super::places::{above, changed, entries, files, name, stamp, stem};
use super::store::{column, has_column, has_table, json};
use super::talk::Moment;
use super::{
    get, lines, parts_text, text, when, Found, Places, Reader, Readout, Sink, Source, Stores, Talk,
    SUBAGENT,
};
use crate::observe::OPERATOR;
use anyhow::Result;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub struct OpenCode;

fn data(at: &Places) -> PathBuf {
    at.xdg_data().join("opencode")
}

/// The database the person named, or every one a release channel left.
fn databases(at: &Places) -> Vec<PathBuf> {
    let data = data(at);
    if let Some(named) = at.var("OPENCODE_DB").filter(|n| *n != ":memory:") {
        return Some(data.join(named))
            .filter(|p| p.is_file())
            .into_iter()
            .collect();
    }
    let mut all = files(&data, 0, &|f| {
        name(f).starts_with("opencode") && name(f).ends_with(".db")
    });
    // The released program's own first: another channel's copy adds only
    // what is not in it.
    all.sort_by_key(|p| (name(p) != "opencode.db", p.clone()));
    all
}

impl Reader for OpenCode {
    fn agent(&self) -> &'static str {
        "opencode"
    }

    fn find(&self, at: &Places, stores: &Stores) -> Found {
        let mut found = Found::default();
        let mut held = HashSet::new();
        for db in databases(at) {
            let got = in_database(&db, stores);
            let what = format!("OpenCode's {}", name(&db));
            for s in found.looked_into(stores, &db, what, got) {
                if held.insert(s.session.clone()) {
                    found.sources.push(s);
                }
            }
        }
        let storage = data(at).join("storage");
        for f in files(&storage.join("session"), 1, &|f| {
            f.extension().is_some_and(|e| e == "json")
        }) {
            let id = Some(stem(&f).to_string());
            if !held.insert(id.clone()) {
                continue;
            }
            let v = lines::json(&f).unwrap_or(Value::Null);
            found.sources.push(Source {
                id: crate::paths::slash(&f),
                stamp: format!(
                    "{}+{}",
                    stamp(&[&f]),
                    entries(&storage.join("message").join(stem(&f))).len()
                ),
                session: id,
                counted: text(&v, "parentID").is_none(),
                from: when(get(&v, "time.created")),
                folder: text(&v, "directory").map(str::to_string),
            });
        }
        for project in entries(&data(at).join("project")) {
            let first = project.join("storage").join("session");
            for f in files(&first.join("info"), 0, &|f| {
                f.extension().is_some_and(|e| e == "json")
            }) {
                let id = Some(stem(&f).to_string());
                if !held.insert(id.clone()) {
                    continue;
                }
                let messages = entries(&first.join("message").join(stem(&f))).len();
                // Opened and never used.
                if messages == 0 {
                    continue;
                }
                let v = lines::json(&f).unwrap_or(Value::Null);
                found.sources.push(Source {
                    id: crate::paths::slash(&f),
                    stamp: format!("{}+{messages}", stamp(&[&f])),
                    session: id,
                    counted: text(&v, "parentID").is_none(),
                    from: when(get(&v, "time.created")).or_else(|| changed(&f)),
                    folder: None,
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
        let mut r = Reading {
            session: source.session.clone().unwrap_or_default(),
            folder: source.folder.clone().unwrap_or_default(),
            of_agent: !source.counted,
            got: Readout::default(),
            talk: Talk::new("opencode", out),
        };
        match source.id.rsplit_once('#') {
            Some((db, session)) => {
                let conn = stores.open(Path::new(db))?;
                let newest = has_table(&conn, "session_message");
                if newest {
                    r.second(&conn, session)?;
                }
                if has_table(&conn, "message") {
                    r.first(&conn, session, newest)?;
                }
            }
            None => r.files(Path::new(&source.id))?,
        }
        r.talk.end()?;
        Ok(r.got)
    }
}

fn in_database(db: &Path, stores: &Stores) -> Result<Vec<Source>> {
    let conn = stores.open(db)?;
    let mut out: Vec<Source> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    let tables = [("session_v2", "session_message"), ("session", "message")];
    if !tables.iter().any(|(s, _)| has_table(&conn, s)) {
        anyhow::bail!("its database has no sessions in a form this crag knows");
    }
    for (sessions, messages) in tables {
        if !has_table(&conn, sessions) || !has_table(&conn, messages) {
            continue;
        }
        let worktree = if has_table(&conn, "project") {
            "(SELECT p.worktree FROM project p WHERE p.id = s.project_id)"
        } else {
            "NULL"
        };
        let mut stmt = conn.prepare(&format!(
            "SELECT s.id, s.parent_id, COALESCE(NULLIF(s.directory, ''), {worktree}),
                    s.time_created, s.time_updated,
                    (SELECT COUNT(*) FROM {messages} m WHERE m.session_id = s.id)
               FROM {sessions} s ORDER BY s.time_created, s.id"
        ))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    column(r, 0)?.unwrap_or_default(),
                    column(r, 1)?,
                    column(r, 2)?,
                    column(r, 3)?,
                    column(r, 4)?,
                    r.get::<_, i64>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, parent, folder, created, updated, n) in rows {
            let looks = format!("{}:{n}", updated.unwrap_or_default());
            if let Some(i) = at.get(&id) {
                // In both forms: one session, that looks like the two.
                out[*i].stamp.push_str(&format!("+{looks}"));
                continue;
            }
            if n == 0 {
                continue;
            }
            at.insert(id.clone(), out.len());
            out.push(Source {
                id: format!("{}#{id}", crate::paths::slash(db)),
                stamp: looks,
                session: Some(id),
                counted: parent.is_none(),
                from: created.and_then(|c| when(&json!(c))),
                folder,
            });
        }
    }
    Ok(out)
}

struct Reading<'a, 'b> {
    session: String,
    folder: String,
    of_agent: bool,
    got: Readout,
    talk: Talk<'a, 'b>,
}

impl Reading<'_, '_> {
    /// 2.x: a row per message, in order, the pieces of an answer beside it
    /// or, before they had a table, inside it.
    fn second(&mut self, conn: &Connection, session: &str) -> Result<()> {
        let fork = has_column(conn, "session_v2", "fork_session_id")
            && conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM session_v2 WHERE id = ?1 AND fork_session_id IS NOT NULL)",
                [session],
                |r| r.get(0),
            )?;
        let messages = conn
            .prepare(
                "SELECT id, type, seq, time_created, data FROM session_message
                  WHERE session_id = ?1 ORDER BY seq",
            )?
            .query_map([session], |r| {
                Ok((
                    column(r, 0)?.unwrap_or_default(),
                    column(r, 1)?.unwrap_or_default(),
                    r.get::<_, i64>(2)?,
                    json(r, 3)?,
                    json(r, 4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // A folder changed mid-session: the messages before were elsewhere.
        let moved = messages
            .iter()
            .find(|m| m.1 == "location-switched")
            .and_then(|m| text(&m.4, "previous.location.directory").map(str::to_string));
        let last = self.folder.clone();
        if let Some(first) = moved {
            self.folder = first;
        }
        let parts = has_table(conn, "session_part");
        for (id, kind, seq, created, v) in messages {
            self.got.records += 1;
            // A fork starts with its source's messages, renamed: told by
            // the name, `msg_<event>_<its place>`.
            let copied = fork
                && id
                    .strip_suffix(&format!("_{seq}"))
                    .is_some_and(|s| s.starts_with("msg_") && s.len() > 4);
            let at = when(&created).unwrap_or(0);
            let known = self.message(&id, &kind, at, &v, copied)?;
            self.got.known += usize::from(known);
            if kind != "assistant" || copied {
                continue;
            }
            let mut pieces: Vec<(i64, Value)> = Vec::new();
            if parts {
                pieces = conn
                    .prepare_cached(
                        "SELECT ordinal, data FROM session_part WHERE message_id = ?1 ORDER BY ordinal",
                    )?
                    .query_map([&id], |r| Ok((r.get(0)?, json(r, 1)?)))?
                    .collect::<rusqlite::Result<_>>()?;
            }
            let inline = v["content"].as_array().into_iter().flatten().cloned();
            pieces.extend(inline.enumerate().map(|(i, p)| (100_000 + i as i64, p)));
            for (n, p) in pieces {
                self.piece(&id, n, at, &p)?;
            }
        }
        self.folder = last;
        Ok(())
    }

    /// One 2.x message that is no answer; whether its kind is known.
    fn message(&mut self, id: &str, kind: &str, at: u64, v: &Value, copied: bool) -> Result<bool> {
        let (session, folder) = (self.session.clone(), self.folder.clone());
        let m = Moment {
            key: id.to_string(),
            at,
            session: &session,
            folder: &folder,
        };
        let words = v["text"].as_str().unwrap_or_default();
        match kind {
            _ if copied => {}
            "user" => {
                let by = if self.of_agent { SUBAGENT } else { OPERATOR };
                self.talk.prompt(m, Some(by), words)?;
            }
            // What OpenCode itself put in: a background result, a restart.
            "synthetic" => {
                let by = text(v, "metadata.source")
                    .unwrap_or("synthetic")
                    .to_string();
                self.talk.prompt(m, Some(&by), words)?;
            }
            "compaction" => {
                let words = v["summary"].as_str().unwrap_or_default();
                self.talk.prompt(m, Some("compact-summary"), words)?;
            }
            // A command the person ran.
            "shell" => {
                let shown = text(v, "output.output").unwrap_or_default();
                let asked = json!({ "command": v["command"] });
                self.talk.tool(m, "shell", &asked, shown, false)?;
            }
            "location-switched" => {
                if let Some(d) = text(v, "location.directory") {
                    self.folder = d.into();
                }
            }
            "assistant" | "system" | "skill" | "idle" | "model-switched" | "agent-switched" => {}
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn piece(&mut self, message: &str, n: i64, at: u64, p: &Value) -> Result<()> {
        let done = when(get(p, "time.completed")).unwrap_or(at);
        let (session, folder) = (self.session.clone(), self.folder.clone());
        let m = Moment {
            key: format!("{message}:{n}"),
            at: done,
            session: &session,
            folder: &folder,
        };
        match p["type"].as_str() {
            Some("text") => self
                .talk
                .reply(m, message, p["text"].as_str().unwrap_or_default()),
            Some("tool") => {
                let s = &p["state"];
                let failed = s["status"] == "error";
                if !failed && s["status"] != "completed" {
                    return Ok(());
                }
                let shown = if failed {
                    text(s, "error.message").unwrap_or_default().to_string()
                } else {
                    whole(s, parts_text(&s["content"], Some("text")))
                };
                self.call(m, text(p, "name").unwrap_or_default(), s, &shown, failed)
            }
            _ => Ok(()),
        }
    }

    fn call(
        &mut self,
        m: Moment<'_>,
        tool: &str,
        state: &Value,
        shown: &str,
        failed: bool,
    ) -> Result<()> {
        // 2.x calls every MCP tool from inside a script: crag's own among
        // them are what the memory said, not what the session found.
        let inner = get(state, "metadata.toolCalls").as_array();
        if inner.is_some_and(|c| {
            c.iter()
                .any(|c| text(c, "tool").is_some_and(|t| t.starts_with("crag.")))
        }) {
            return Ok(());
        }
        let shown = shown_file(tool, shown);
        self.talk.tool(m, tool, &state["input"], &shown, failed)
    }

    /// 1.2 to 1.19: a message has no text of its own, only parts. With the
    /// newer form beside it, what that lacks: a session written after the
    /// move, or messages added since.
    fn first(&mut self, conn: &Connection, session: &str, newest: bool) -> Result<()> {
        let mut beyond = 0;
        if newest {
            let held: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM session_message WHERE session_id = ?1)",
                [session],
                |r| r.get(0),
            )?;
            if held {
                // Older messages the newer form lacks, OpenCode left out of
                // it on purpose.
                beyond = if has_table(conn, "kv") {
                    conn.query_row(
                        "SELECT COALESCE(MAX(time_updated), 0) FROM kv WHERE key = 'migration.v1-v2'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap_or(i64::MAX)
                } else {
                    i64::MAX
                };
            }
        }
        let missing = if newest {
            "AND NOT EXISTS (SELECT 1 FROM session_message n WHERE n.id = m.id)"
        } else {
            ""
        };
        let messages = conn
            .prepare(&format!(
                "SELECT id, time_created, data FROM message m
                  WHERE session_id = ?1 AND time_created > ?2 {missing} ORDER BY time_created, id"
            ))?
            .query_map(rusqlite::params![session, beyond - 1], |r| {
                Ok((column(r, 0)?.unwrap_or_default(), json(r, 1)?, json(r, 2)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, created, v) in messages {
            let parts = conn
                .prepare_cached("SELECT id, data FROM part WHERE message_id = ?1 ORDER BY id")?
                .query_map([&id], |r| {
                    Ok((column(r, 0)?.unwrap_or_default(), json(r, 1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            self.old_message(&id, when(&created).unwrap_or(0), &v, parts)?;
        }
        Ok(())
    }

    fn old_message(
        &mut self,
        id: &str,
        at: u64,
        v: &Value,
        parts: Vec<(String, Value)>,
    ) -> Result<()> {
        self.got.records += 1;
        self.got.known += usize::from(v["role"].is_string());
        let person = v["role"] == "user";
        let session = self.session.clone();
        let folder = text(v, "path.cwd").unwrap_or(&self.folder).to_string();
        for (part, p) in parts {
            if p["ignored"] == true {
                continue;
            }
            let m = Moment {
                key: part,
                at: when(get(&p, "state.time.end"))
                    .or_else(|| when(get(&p, "time.end")))
                    .unwrap_or(at),
                session: &session,
                folder: &folder,
            };
            let words = p["text"].as_str().unwrap_or_default();
            match p["type"].as_str() {
                Some("text") if person => {
                    let by = if p["synthetic"] == true {
                        "synthetic"
                    } else if self.of_agent {
                        SUBAGENT
                    } else {
                        OPERATOR
                    };
                    self.talk.prompt(m, Some(by), words)?;
                }
                Some("text") if v["summary"] == true => {
                    self.talk.prompt(m, Some("compact-summary"), words)?;
                }
                Some("text") => self.talk.reply(m, id, words)?,
                Some("tool") => {
                    let s = &p["state"];
                    let failed = s["status"] == "error";
                    if !failed && s["status"] != "completed" {
                        continue;
                    }
                    let shown = if failed {
                        text(s, "error").unwrap_or_default().to_string()
                    } else {
                        whole(s, text(s, "output").unwrap_or_default().to_string())
                    };
                    self.call(m, text(&p, "tool").unwrap_or_default(), s, &shown, failed)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Before 1.2: the same messages and parts, a file each.
    fn files(&mut self, session: &Path) -> Result<()> {
        // The first files had their sessions under `info`, beside the
        // messages and the parts, and the parts of a session together.
        let first = above(session, 1) == "info";
        let Some(storage) = session.ancestors().nth(2 + usize::from(!first)) else {
            return Ok(());
        };
        let parts_of = storage.join("part");
        let parts_of = if first {
            parts_of.join(stem(session))
        } else {
            parts_of
        };
        let mut messages: Vec<(u64, String, Value)> = Vec::new();
        for f in entries(&storage.join("message").join(stem(session))) {
            match lines::json(&f) {
                Some(v) => {
                    let v = message_first_form(v);
                    let at = when(get(&v, "time.created")).unwrap_or(0);
                    messages.push((at, stem(&f).to_string(), v));
                }
                None => self.got.broken += 1,
            }
        }
        messages.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        // A session said no folder then; its answers did.
        if self.folder.is_empty() {
            let mut folders = messages.iter().filter_map(|m| text(&m.2, "path.cwd"));
            self.folder = folders.next().unwrap_or_default().to_string();
        }
        for (at, id, v) in messages {
            let inside = v["parts"].as_array().into_iter().flatten().cloned();
            let mut parts: Vec<(String, Value)> = inside
                .enumerate()
                .map(|(i, p)| (format!("{id}:{i}"), p))
                .collect();
            for f in entries(&parts_of.join(&id)) {
                match lines::json(&f) {
                    Some(p) => parts.push((stem(&f).to_string(), p)),
                    None => self.got.broken += 1,
                }
            }
            self.old_message(&id, at, &v, parts)?;
        }
        Ok(())
    }
}

/// A message of OpenCode's first weeks as the ones after it are: what was at
/// `metadata` beside the role, and a call as a `tool` part.
fn message_first_form(v: Value) -> Value {
    let more = &v["metadata"];
    if !more.is_object() {
        return v;
    }
    let parts: Vec<Value> = v["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            let c = &p["toolInvocation"];
            if !c.is_object() {
                return p.clone();
            }
            let id = c["toolCallId"].as_str().unwrap_or_default();
            // One that returned nothing was never finished.
            let status = if c["state"] == "result" {
                "completed"
            } else {
                "running"
            };
            json!({
                "type": "tool",
                "tool": c["toolName"],
                "state": {
                    "status": status, "input": c["args"], "output": c["result"],
                    "time": more["tool"][id]["time"],
                },
            })
        })
        .collect();
    json!({
        "role": v["role"],
        "time": more["time"],
        "path": more["assistant"]["path"],
        "summary": more["assistant"]["summary"],
        "parts": parts,
    })
}

/// The whole of a result that was cut, while the file it went to is there.
fn whole(state: &Value, shown: String) -> String {
    if get(state, "metadata.truncated") != true {
        return shown;
    }
    text(state, "metadata.outputPath")
        .and_then(|p| lines::spilled(Path::new(p)))
        .unwrap_or(shown)
}

/// A file as it is, out of what OpenCode shows its model: a header line, or
/// tags, around numbered lines.
fn shown_file<'a>(tool: &str, shown: &'a str) -> std::borrow::Cow<'a, str> {
    if tool != "read" {
        return shown.into();
    }
    if let Some((_, rest)) = shown.split_once("<content>") {
        return rest
            .split("</content>")
            .next()
            .unwrap_or(rest)
            .trim()
            .into();
    }
    match shown.split_once('\n') {
        Some((head, rest)) if head.starts_with("Read file ") => rest.into(),
        _ => shown.into(),
    }
}
