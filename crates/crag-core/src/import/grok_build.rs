//! Grok Build's sessions: `~/.grok/sessions/<folder>/<session>/`, the same
//! on every system. `updates.jsonl` is the record: a line per update, only
//! ever added to, words in chunks and a tool call as its start and its end.
//! `summary.json` beside it says the folder and what kind of session it is.
//!
//! Grok Build 2 keeps them somewhere else, `~/.grok/agent-host/sessions/
//! <session>/`: a database in the form of Cursor's command-line agent, and
//! `meta.json` beside it with the folder and the time.
//!
//! Another program (`grok-dev`) shares the folder and keeps a database of
//! its own there; it is not Grok Build and is not read.

use super::cursor::{conversation, Told};
use super::places::{above, changed, entries, name, stamp};
use super::talk::Moment;
use super::{
    get, lines, parts_text, percent_decoded, text, when, Found, Places, Reader, Readout, Sink,
    Source, Stores, Talk, SUBAGENT,
};
use crate::observe::OPERATOR;
use anyhow::Result;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

pub struct GrokBuild;

impl Reader for GrokBuild {
    fn agent(&self) -> &'static str {
        "grok-build"
    }

    fn find(&self, at: &Places, _: &Stores) -> Found {
        // The database is opened only to be read: what is needed to count is
        // beside it.
        let mut found = Found::default();
        let root = at.var_dir("GROK_HOME").unwrap_or_else(|| at.home(".grok"));
        for group in entries(&root.join("sessions")) {
            for s in entries(&group) {
                let log = s.join("updates.jsonl");
                if !log.is_file() {
                    continue;
                }
                let about = lines::json(&s.join("summary.json")).unwrap_or(Value::Null);
                let kind = text(&about, "session_kind").unwrap_or_default();
                found.sources.push(Source {
                    id: crate::paths::slash(&log),
                    stamp: stamp(&[&log]),
                    session: Some(name(&s).to_string()),
                    counted: !kind.starts_with("subagent"),
                    from: when(&about["created_at"]).or_else(|| changed(&log)),
                    folder: text(&about, "info.cwd")
                        .map(str::to_string)
                        .or_else(|| folder_of(&group)),
                });
            }
        }
        for s in entries(&root.join("agent-host/sessions")) {
            let db = s.join(STORE);
            if !db.is_file() {
                continue;
            }
            let about = lines::json(&s.join("meta.json")).unwrap_or(Value::Null);
            found.sources.push(Source {
                id: crate::paths::slash(&db),
                stamp: stamp(&[&db, &db.with_file_name("session.sqlite-wal")]),
                session: Some(name(&s).to_string()),
                counted: true,
                from: when(&about["createdAtMs"]).or_else(|| changed(&db)),
                folder: about["workspacePaths"][0].as_str().map(str::to_string),
            });
        }
        // A fork repeats its source's updates: the older session first.
        found
            .sources
            .sort_by(|a, b| (a.from, &a.id).cmp(&(b.from, &b.id)));
        found
    }

    fn read(
        &self,
        _: &Places,
        stores: &Stores,
        source: &Source,
        out: &mut Sink<'_>,
    ) -> Result<Readout> {
        match source.id.ends_with(STORE) {
            true => stored(stores, source, out),
            false => updates(source, out),
        }
    }
}

/// The database of a session of Grok Build 2.
const STORE: &str = "session.sqlite";

/// One session of Grok Build 2.
fn stored(stores: &Stores, source: &Source, out: &mut Sink<'_>) -> Result<Readout> {
    let db = Path::new(&source.id);
    let conn = stores.open(db)?;
    let about = lines::json(&db.with_file_name("meta.json")).unwrap_or(Value::Null);
    let blob = |id: &str| -> Option<Vec<u8>> {
        conn.prepare_cached("SELECT CAST(value AS BLOB) FROM cursorDiskKV WHERE key = ?1")
            .ok()?
            .query_row([format!("agentKv:blob:{id}")], |r| r.get(0))
            .ok()
    };
    let told = Told {
        agent: "grok-build",
        root: text(&about, "latestRootBlobIdHex"),
        began: when(&about["createdAtMs"]),
        of_agent: false,
    };
    conversation(&told, &blob, source, out)
}

/// The folder a group of sessions is of: kept in a file where its name was
/// too long, else the name itself, encoded.
fn folder_of(group: &Path) -> Option<String> {
    if let Ok(s) = std::fs::read_to_string(group.join(".cwd")) {
        return Some(s.trim().to_string());
    }
    let p = percent_decoded(name(group));
    (p.contains('/') || p.contains('\\')).then_some(p)
}

fn updates(source: &Source, out: &mut Sink<'_>) -> Result<Readout> {
    let path = Path::new(&source.id);
    let session = source
        .session
        .clone()
        .unwrap_or_else(|| above(path, 1).to_string());
    let folder = source.folder.clone().unwrap_or_default();
    let mut talk = Talk::new("grok-build", out);
    let mut calls: HashMap<String, (String, Value)> = HashMap::new();
    // A prompt can come in several chunks.
    let mut asked: Option<(String, u64, String)> = None;
    let mut message = 0;
    let mut known = 0;
    let mut got = lines::each(path, &|_| false, &mut |n, v| {
        // The oldest lines are the update alone.
        let p = if v["params"].is_object() {
            &v["params"]
        } else {
            &v
        };
        let u = &p["update"];
        let Some(kind) = text(u, "sessionUpdate") else {
            return Ok(());
        };
        known += 1;
        let at = when(get(p, "_meta.agentTimestampMs"))
            .or_else(|| when(&v["timestamp"]))
            .or(source.from)
            .unwrap_or(0);
        // The id a fork keeps when it copies the line; not every line has one.
        let key = text(p, "_meta.eventId")
            .map(str::to_string)
            .unwrap_or_else(|| format!("{session}:{n}"));
        let m = |key: String| Moment {
            key,
            at,
            session: &session,
            folder: &folder,
        };
        let by = if source.counted { OPERATOR } else { SUBAGENT };
        if kind != "user_message_chunk" {
            if let Some((key, at, words)) = asked.take() {
                message += 1;
                talk.prompt(Moment { at, ..m(key) }, Some(by), &unwrapped(&words))?;
            }
        }
        match kind {
            "user_message_chunk" => {
                let meta = &u["_meta"];
                if meta["hostTurn"] == true || meta["hideFromScrollback"] == true {
                    return Ok(());
                }
                let words = parts_text(&u["content"], None);
                match &mut asked {
                    Some((_, _, w)) => w.push_str(&words),
                    None => asked = Some((key, at, words)),
                }
            }
            "agent_message_chunk" => {
                let words = parts_text(&u["content"], None);
                talk.reply(m(key), &message.to_string(), &words)?;
            }
            "tool_call" => {
                message += 1;
                if let Some(id) = text(u, "toolCallId") {
                    let tool = u["_meta"]["x.ai/tool"]["name"]
                        .as_str()
                        .or_else(|| text(u, "title"))
                        .unwrap_or_default();
                    calls.insert(id.into(), (tool.into(), u["rawInput"].clone()));
                }
            }
            "tool_call_update" => {
                let failed = u["status"] == "failed";
                if !failed && u["status"] != "completed" {
                    return Ok(());
                }
                let id = text(u, "toolCallId").unwrap_or_default();
                if let Some((tool, input)) = calls.remove(id) {
                    talk.tool(m(key), &tool, &input, &returned(u), failed)?;
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    if let Some((key, at, words)) = asked {
        let by = if source.counted { OPERATOR } else { SUBAGENT };
        let m = Moment {
            key,
            at,
            session: &session,
            folder: &folder,
        };
        talk.prompt(m, Some(by), &unwrapped(&words))?;
    }
    talk.end()?;
    got.known = known;
    Ok(got)
}

/// The person's words, out of the tags the program sends them to the model in.
fn unwrapped(words: &str) -> String {
    match words.split_once("<user_query>") {
        Some((_, rest)) => rest
            .split("</user_query>")
            .next()
            .unwrap_or(rest)
            .trim()
            .into(),
        None => words.into(),
    }
}

/// What a finished call returned, as its text; the raw output only where
/// there is none, since it can be the bytes one number each.
fn returned(u: &Value) -> String {
    let shown: Vec<&str> = u["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| text(c, "content.text").or_else(|| text(c, "newText")))
        .collect();
    if !shown.is_empty() {
        return shown.join("\n");
    }
    let raw = &u["rawOutput"];
    text(raw, "output_for_prompt")
        .or_else(|| text(raw, "FileContent.raw_output"))
        .or_else(|| text(raw, "error"))
        .or_else(|| raw.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| crate::observe::call::response_text(raw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::Os;
    use rusqlite::{params, Connection};

    #[test]
    fn a_session_of_the_second_line_is_read_from_its_database() {
        let home = std::env::temp_dir().join(format!("crag-grok-2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let dir = home.join(".grok/agent-host/sessions/s-1");
        std::fs::create_dir_all(&dir).unwrap();
        let conn = Connection::open(dir.join(STORE)).unwrap();
        conn.execute_batch("CREATE TABLE cursorDiskKV (key TEXT UNIQUE, value BLOB)")
            .unwrap();
        // The root names each message by the 32 bytes of its id.
        let mut root = Vec::new();
        for (n, message) in [
            r#"{"role":"system","content":"You are an agent."}"#,
            r#"{"role":"user","content":[{"type":"text","text":"<user_query>\nuse postgres 16\n</user_query>"}]}"#,
            r#"{"role":"assistant","content":[{"type":"text","text":"Pinned."}]}"#,
        ]
        .iter()
        .enumerate()
        {
            let id = [n as u8 + 1; 32];
            root.extend([0x0a, 32]);
            root.extend(id);
            let key = format!("agentKv:blob:{}", crag_crypto::encoding::hex(&id));
            conn.execute("INSERT INTO cursorDiskKV VALUES (?1, ?2)", params![key, message])
                .unwrap();
        }
        conn.execute(
            "INSERT INTO cursorDiskKV VALUES ('agentKv:blob:ab', ?1)",
            [&root],
        )
        .unwrap();
        drop(conn);
        std::fs::write(
            dir.join("meta.json"),
            r#"{"createdAtMs":1796900000000,"workspacePaths":["/home/emily/shop"],"latestRootBlobIdHex":"ab"}"#,
        )
        .unwrap();
        let places = Places::new(&home, Os::Linux, []);
        let stores = Stores::reading(&home.join("copies"));
        let found = GrokBuild.find(&places, &stores);
        assert_eq!(found.sessions(), 1);
        let mut got = Vec::new();
        let read = GrokBuild.read(&places, &stores, &found.sources[0], &mut |e| {
            got.push(e);
            Ok(())
        });
        assert!(!read.unwrap().unknown_format());
        let said: Vec<_> = got
            .iter()
            .map(|e| (e.seen.text.as_str(), e.seen.said_by.as_deref()))
            .collect();
        assert_eq!(
            said,
            [("use postgres 16", Some(OPERATOR)), ("Pinned.", None)]
        );
        assert_eq!(got[0].seen.folder, "/home/emily/shop");
        assert_eq!(got[0].seen.harness.as_deref(), Some("grok-build"));
        assert!(got[0].at.starts_with("2026-12-10"), "{}", got[0].at);
        drop(stores);
        let _ = std::fs::remove_dir_all(&home);
    }
}
