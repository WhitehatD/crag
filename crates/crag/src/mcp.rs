//! The MCP bridge — stdio in, the memory's two calls out.
//!
//! MCP over stdio is newline-delimited JSON-RPC 2.0: one message per line, both
//! directions, no `Content-Length` framing. The bridge lives as long as its
//! agent's session and holds nothing between two calls but the open ledger. Each
//! call is one of [`crate::calls`]; what the agent need not wait for (the notes it
//! was shown, the encoder reading what it saved, a shared core catching up)
//! comes after the reply.
//!
//! Nothing here waits without a limit. A call has [`CALL`] for all it reads and
//! writes, and a server that shares a core is spoken to on a thread of its own
//! ([`crate::sync::InStep`]).

use crate::calls::recall::{recall, Recall};
use crate::calls::save::{save, Save};
use crate::calls::{moments, Caller, Ledger};
use crate::say::*;
use crate::sync::InStep;
use anyhow::Result;
use crag_core::observe::Observation;
use crag_core::record::{self, Install, Scope};
use crag_core::store::open::{self, Opened, Who};
use crag_core::store::DeviceRoots;
use crag_core::{index, usage, Deadline};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// The longest a call may take before it answers with what it has.
const CALL: Duration = Duration::from_secs(10);

/// Serve the ledger at `db` to the one client on stdin and stdout, until it
/// closes them. `in_json` it is a script that asks ([`Bridge::in_json`]).
pub fn run(db: &Path, install: Arc<Install>, roots: Option<PathBuf>, in_json: bool) -> Result<()> {
    let mut bridge = Bridge::new(db, install, roots);
    bridge.in_json = in_json;
    // A session finds what the others wrote since this machine last looked.
    bridge.cores.catch_up(Duration::ZERO);
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        if stdin.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        // A line that is not valid JSON-RPC has no id to reply to; the protocol
        // has no envelope for that, so it is dropped rather than guessed at.
        let Ok(req) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if let Some(resp) = bridge.handle(&req) {
            writeln!(stdout, "{}", serde_json::to_string(&resp)?)?;
            stdout.flush()?;
        }
        bridge.afterwards();
    }
    bridge.sign_the_rest();
    bridge.cores.finish(Duration::from_secs(5));
    Ok(())
}

/// One session's connection to the ledger.
struct Bridge {
    db: PathBuf,
    install: Arc<Install>,
    roots: Option<PathBuf>,
    /// For a script (`crag mcp --json`; the benchmarks): a call takes all that
    /// [`Recall`] and [`Save`] do and answers in their JSON, and [`OBSERVE`] is
    /// served too, for what a hook would have seen.
    in_json: bool,
    /// The folder a script says it asks from (`folder` in a call).
    folder: Option<String>,
    /// The name the client gave at `initialize`, held for the life of the
    /// connection: every note it saves says which client that was.
    harness: Option<String>,
    /// Opened by the first call that needs it, so a session that never asks
    /// anything costs the ledger nothing.
    ledger: Option<Opened>,
    cores: InStep,
    after: After,
    /// A note this session saved may still wait for the hook that says which
    /// session that was, and be signed without it once it waited long enough.
    may_wait: bool,
}

/// The call only a script may make: one [`Observation`], recorded as a hook does.
const OBSERVE: &str = "observe";

/// What the call just answered leaves to be done.
#[derive(Default)]
struct After {
    /// The notes it put in front of the agent.
    shown: Vec<i64>,
    /// It searched for something.
    searched: bool,
    /// The note it wrote or said something new of.
    wrote: Option<i64>,
}

impl Bridge {
    fn new(db: &Path, install: Arc<Install>, roots: Option<PathBuf>) -> Self {
        Bridge {
            db: db.to_path_buf(),
            install: install.clone(),
            roots,
            in_json: false,
            folder: None,
            harness: None,
            ledger: None,
            cores: InStep::new(db, install),
            after: After::default(),
            may_wait: false,
        }
    }

    /// Answer one JSON-RPC message.
    fn handle(&mut self, req: &Value) -> Option<Value> {
        let id = req.get("id").cloned();
        let method = req.get("method")?.as_str()?;

        if method == "initialize" {
            self.harness = client_harness(req);
        }

        // A NOTIFICATION carries no id and gets no reply, by the JSON-RPC spec —
        // answering one is itself a protocol violation.
        let id = id?;

        let result = match method {
            "initialize" => initialize(),
            "tools/list" => json!({ "tools": tool_defs() }),
            "tools/call" => self.guarded_call(req),
            "ping" => json!({}),
            // Anything else is not served here, and says so: a client probing
            // for a newer protocol (Codex asks `server/discover` first) falls
            // back to `initialize` only on "method not found". An empty success
            // reads to it as a broken handshake, and the tools never load.
            _ => {
                return Some(json!({
                    "jsonrpc": "2.0", "id": id,
                    "error": { "code": -32601, "message": format!("method not found: {method}") }
                }))
            }
        };
        Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    /// [`Bridge::call_tool`], where a panic is one failed call and not the end of
    /// the session's memory.
    fn guarded_call(&mut self, req: &Value) -> Value {
        let call = std::panic::AssertUnwindSafe(|| self.call_tool(req));
        std::panic::catch_unwind(call).unwrap_or_else(|_| {
            self.ledger = None;
            tool_error("crag failed on this call: it panicked. Nothing was half written.".into())
        })
    }

    fn call_tool(&mut self, req: &Value) -> Value {
        let params = req.get("params").cloned().unwrap_or(json!({}));
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let args = params.get("arguments").cloned().unwrap_or(json!({}));
        if !AGENT_TOOLS.contains(&name) && !(self.in_json && name == OBSERVE) {
            return tool_error(format!("unknown tool {name:?}"));
        }
        let refused = || unknown_arguments(name, &args).or_else(|| missing_arguments(name, &args));
        if let Some(refused) = (!self.in_json).then(refused).flatten() {
            return tool_error(refused);
        }
        let body = match self.call(name, &args) {
            Ok(body) => body,
            // What is refused is the agent's to put right; anything else is
            // crag's own trouble. Either is said in the words it has.
            Err(e) => {
                if e.chain().any(|c| c.is::<rusqlite::Error>()) {
                    // The file may have been put in another place, or made
                    // again: the next call opens what is there then.
                    self.ledger = None;
                }
                json!({ "ok": false, "error": format!("{e:#}") })
            }
        };
        let ok = body.get("ok").and_then(Value::as_bool).unwrap_or(true);
        let said = match self.in_json {
            true => body.to_string(),
            false => render(name, &args, &body, ok),
        };
        json!({
            "content": [{ "type": "text", "text": said }],
            "isError": !ok,
        })
    }

    /// Do one of the calls, and leave what comes after the reply in
    /// [`Bridge::after`].
    fn call(&mut self, name: &str, args: &Value) -> Result<Value> {
        let until = Deadline::within(CALL);
        let folder = args["folder"].as_str().filter(|_| self.in_json);
        self.folder = folder.map(str::to_string);
        let by = self.caller();
        // A ledger that could only be read may be writable by now.
        if self.ledger.as_ref().is_some_and(|l| !l.keeps) {
            self.ledger = None;
        }
        let ledger = match self.ledger.take() {
            Some(l) => l,
            None => open::open(&self.db, Who::Bridge)?,
        };
        let ledger = self.ledger.insert(ledger);
        anyhow::ensure!(
            ledger.ready,
            "{} was written by an older crag, and cannot be brought up to date where it can only \
             be read",
            self.db.display()
        );
        let roots = self.roots.clone();
        let roots = roots.or_else(|| crate::standing::roots_file(&self.db));
        let roots = DeviceRoots::load(roots.as_deref());
        let on = Ledger {
            conn: &ledger.conn,
            roots: &roots,
        };
        if name != "recall" {
            anyhow::ensure!(
                ledger.keeps,
                "nothing can be saved: {} cannot be written to (a full disk, or a folder that is \
                 only to be read)",
                self.db.display()
            );
        }
        if name == OBSERVE {
            let seen: Observation = serde_json::from_value(args.clone())?;
            moments::observe(&ledger.conn, &seen)?;
            return Ok(json!({ "ok": true }));
        }
        if name == "save" {
            let note: Save = serde_json::from_value(args.clone())?;
            let saved = save(on, &self.install, &by, &note, until)?;
            self.after.wrote = saved["source_id"].as_i64();
            return Ok(saved);
        }
        let ask: Recall = serde_json::from_value(args.clone())?;
        let found = recall(on, &by, &ask, until)?;
        self.after.shown = found.shown;
        self.after.searched = ask.query.is_some();
        Ok(found.reply)
    }

    /// Who calls: the client, and the folder its harness started this bridge in,
    /// which is where the agent works. A call that names no project is about the
    /// repository there.
    fn caller(&self) -> Caller {
        let here = std::env::current_dir().ok();
        let here = here.map(|d| d.to_string_lossy().into_owned());
        let folder = self.folder.clone().or(here);
        Caller::new(self.harness.as_deref(), None, folder.as_deref())
    }

    /// The session is over. A note that no hook spoke for is signed all the same, by
    /// a process that can wait for it.
    fn sign_the_rest(&mut self) {
        let Some(ledger) = self.ledger.as_ref().filter(|l| l.keeps && self.may_wait) else {
            return;
        };
        if sign_held(&ledger.conn, &self.install) {
            let _ = crate::tidy::start(&self.db);
        }
    }

    /// What the agent need not wait for, once it has its reply. The next call
    /// waits for this to end, so it is bounded: a few notes are read, and what is
    /// left is for `crag tidy`.
    fn afterwards(&mut self) {
        let after = std::mem::take(&mut self.after);
        let by = self.caller();
        let Some(ledger) = self.ledger.as_ref() else {
            return;
        };
        let conn = &ledger.conn;
        if ledger.keeps && (after.searched || !after.shown.is_empty()) {
            let kept = crag_core::store::together(conn, |conn| {
                moments::shown(conn, &by, &after.shown)?;
                if after.searched {
                    usage::add(conn, &usage::today(), "recall\tagent", 1)?;
                }
                Ok(())
            });
            if let Err(e) = kept {
                eprintln!("crag: what was shown was not kept: {e:#}");
            }
        }
        if after.searched && self.cores.is_behind(conn) {
            self.cores.catch_up(Duration::ZERO);
        }
        if ledger.keeps && self.may_wait {
            self.may_wait = sign_held(conn, &self.install);
        }
        if let Some(note) = after.wrote {
            self.may_wait = true;
            // Until the encoder has read it, a note is found by its own words.
            if let Err(e) = index::read_some(conn, &index::encoder(), READ_AFTER_SAVE, 1) {
                eprintln!("crag: reading the note: {e:#}");
            }
            if crate::sync::is_shared(conn, note) {
                // Saves come in bursts: one sync after the burst carries them all.
                self.cores.catch_up(Duration::from_secs(2));
            }
        }
        if ledger.keeps && (after.wrote.is_some() || after.searched) {
            open::empty_log(conn, &self.db, Who::Bridge);
            if crate::tidy::due(conn).unwrap_or(false) {
                let _ = crate::tidy::start(&self.db);
            }
        }
    }
}

/// Sign the notes that waited long enough for the hook that knows their session.
/// Whether one still waits.
fn sign_held(conn: &rusqlite::Connection, install: &Install) -> bool {
    match record::enter(conn, install, Scope::Held, SIGNED_AT_ONCE) {
        Ok(_) => crate::core_cmd::say_started_again(conn),
        Err(e) => eprintln!("crag: signing notes: {e:#}"),
    }
    record::waits_for_a_session(conn).unwrap_or(false)
}

/// How many notes are signed after one reply.
const SIGNED_AT_ONCE: usize = 20;

/// How many notes the encoder reads after a save, newest first: the one just
/// saved, and a few that came from elsewhere. A twentieth of a second each.
const READ_AFTER_SAVE: usize = 4;

/// The harness an `initialize` request names, from the protocol's own
/// `params.clientInfo.name`.
///
/// A name in crag's harness table is recorded as that harness's canonical
/// name. Any other name is recorded as the client gave it, sanitised by
/// [`crate::calls::sanitise_provenance`] — an unrecognised client is
/// reported, never mapped onto a harness it might be.
fn client_harness(req: &Value) -> Option<String> {
    let raw = req
        .pointer("/params/clientInfo/name")
        .and_then(Value::as_str)?;
    let name = crate::calls::sanitise_provenance(raw)?;
    Some(
        crate::harness::Harness::ALL
            .into_iter()
            .find(|h| h.name().eq_ignore_ascii_case(&name))
            .map_or(name, |h| h.name().to_string()),
    )
}

fn initialize() -> Value {
    json!({
        "protocolVersion": "2024-11-05",
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "crag", "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    })
}

/// What one tool call's reply reads as to the agent: plain text
/// ([`crag_core::text`]).
fn render(tool: &str, args: &Value, body: &Value, ok: bool) -> String {
    use crag_core::text;
    let given = |k: &str| args.get(k).is_some_and(|v| !v.is_null());
    match (tool, ok) {
        (_, false) => text::refused(body),
        ("recall", true) if given("source_id") => text::whole_note(body),
        ("recall", true) if given("session") => text::session(body),
        ("recall", true) => text::recall_hits(body),
        ("save", true) => text::saved(body),
        _ => body.to_string(),
    }
}

/// Why a call is refused for an argument its tool does not take, or `None`.
/// The calls take more than an agent may ask (`source_id` on save): the bridge
/// passes on only what the agent's schema names.
fn unknown_arguments(tool: &str, args: &Value) -> Option<String> {
    let defs = tool_defs();
    let def = defs.iter().find(|d| d["name"] == tool)?;
    let known = def["inputSchema"]["properties"].as_object()?;
    let extra: Vec<&str> = args
        .as_object()?
        .iter()
        .filter(|(k, v)| !v.is_null() && !known.contains_key(k.as_str()))
        .map(|(k, _)| k.as_str())
        .collect();
    if extra.is_empty() {
        return None;
    }
    let mut names: Vec<&str> = known.keys().map(String::as_str).collect();
    names.sort_unstable();
    Some(format!(
        "{tool} takes {}; not {}. A note is its story, its refs and its files.",
        names.join(", "),
        extra.join(", ")
    ))
}

/// The required arguments a call left out, said back with the form: the
/// schema is enforced by refusal, always.
fn missing_arguments(tool: &str, args: &Value) -> Option<String> {
    let defs = tool_defs();
    let def = defs.iter().find(|d| d["name"] == tool)?;
    let missing: Vec<&str> = def["inputSchema"]["required"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .filter(|k| args.get(*k).is_none_or(Value::is_null))
        .collect();
    if missing.is_empty() {
        return None;
    }
    Some(format!("{tool} needs {}.", missing.join(", ")))
}

fn tool_error(message: String) -> Value {
    json!({ "content": [{ "type": "text", "text": message }], "isError": true })
}

#[cfg(test)]
mod tests;
