//! The MCP bridge — stdio in, the memory's two calls out.
//!
//! MCP over stdio is newline-delimited JSON-RPC 2.0: one message per line, both
//! directions, no `Content-Length` framing. This is a thin adapter and nothing
//! more — every tool call becomes exactly one HTTP request to `crag daemon`,
//! and the daemon is where actual behaviour lives. If the daemon is down
//! the tool returns a loud structured error; there is no direct-SQLite
//! fallback, because a second write path is a second ledger.
//!
//! Before a call goes anywhere the bridge asks whether crag was told to leave this
//! folder alone ([`crag_core::keep`]), each time, so that a pause holds for a
//! session that is open. An agent can start the bridge in another folder than the
//! one it works in, so one that has a list of its folders is asked for it.

use anyhow::Result;
use crag_core::keep::{self, Moment, Said};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

/// The two calls, described the way a model reads a tool: what it does, what
/// each field means, what its optional argument switches, when to reach for
/// it. The daemon URL, never the ledger path — a bridge speaks HTTP to the
/// engine, it does not open the database.
pub fn run(daemon_url: &str) -> Result<()> {
    let (send, lines) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let mut client = Client {
        crag_home: crate::crag_home(),
        ..Client::default()
    };
    talk(&lines, &mut std::io::stdout(), daemon_url, &mut client)
}

/// Answers messages until there are no more.
fn talk(
    lines: &Receiver<String>,
    out: &mut impl Write,
    daemon_url: &str,
    client: &mut Client,
) -> Result<()> {
    let mut say = |message: &Value| -> Result<()> {
        writeln!(out, "{}", serde_json::to_string(message)?)?;
        Ok(out.flush()?)
    };
    // What came while the bridge waited for the client's folders.
    let mut waiting: VecDeque<Value> = VecDeque::new();
    loop {
        let next = waiting.pop_front();
        // A line that is not valid JSON-RPC has no id to reply to; the protocol has
        // no envelope for that, so it is dropped rather than guessed at.
        let Some(req) = next.or_else(|| lines.iter().find_map(|line| message(&line))) else {
            return Ok(());
        };
        if client.takes_folders(&req) {
            continue;
        }
        let until = Instant::now() + FOLDERS_WAIT;
        while req["method"] == "tools/call" && client.asked_for_folders {
            let left = until.saturating_duration_since(Instant::now());
            match lines.recv_timeout(left) {
                Ok(line) => match message(&line) {
                    Some(m) if client.takes_folders(&m) => {}
                    Some(m) => waiting.push_back(m),
                    None => {}
                },
                // It has a list and does not give it. The folder the bridge runs in
                // has to do.
                Err(_) => client.asked_for_folders = false,
            }
        }
        if let Some(resp) = handle(&req, daemon_url, client) {
            say(&resp)?;
        }
        if client.owes_folders(&req) {
            client.asked_for_folders = true;
            say(&json!({ "jsonrpc": "2.0", "id": FOLDERS, "method": "roots/list" }))?;
        }
    }
}

fn message(line: &str) -> Option<Value> {
    serde_json::from_str(line).ok()
}

/// The id of the bridge's own question for the client's folders.
const FOLDERS: &str = "crag-folders";

/// How long a call waits for the answer to it. An agent answers at once, and calls
/// a tool only after its model has read a prompt.
const FOLDERS_WAIT: Duration = Duration::from_secs(2);

/// The agent at the other end, for as long as the connection lasts.
#[derive(Default)]
struct Client {
    /// The name it gave at `initialize`, declared to the daemon on every forwarded
    /// call, so every result a tool call records says which client asked. `None`
    /// until the client names itself, and forwarded as nothing while it is.
    harness: Option<String>,
    /// Whether it said that it can tell its folders.
    has_folders: bool,
    /// Whether it was asked and has not answered.
    asked_for_folders: bool,
    /// The folders it works in, beside the one the bridge runs in.
    folders: Vec<PathBuf>,
    /// crag's own folder, with the rules in it.
    crag_home: PathBuf,
}

impl Client {
    /// Whether a message is the answer to the bridge's own question. Then the
    /// folders in it are kept.
    fn takes_folders(&mut self, m: &Value) -> bool {
        if m["id"] != FOLDERS || m.get("method").is_some() {
            return false;
        }
        self.asked_for_folders = false;
        let roots = m["result"]["roots"].as_array();
        let uris = roots
            .into_iter()
            .flatten()
            .filter_map(|r| r["uri"].as_str());
        self.folders = uris.filter_map(keep::folder_of_uri).collect();
        true
    }

    /// Whether the client has to be asked for its folders after this message: once
    /// it is ready, and when it says that they changed.
    fn owes_folders(&self, m: &Value) -> bool {
        let is_time = [
            "notifications/initialized",
            "notifications/roots/list_changed",
        ]
        .iter()
        .any(|method| m["method"] == *method);
        self.has_folders && is_time
    }

    /// Why crag does nothing with a call here, when it was told to leave this place
    /// alone.
    fn is_left_alone(&self, args: &Value) -> Option<String> {
        let mut places = self.folders.clone();
        places.extend(std::env::current_dir());
        places.extend(folders_of_the_editor(std::env::var_os(
            "WORKSPACE_FOLDER_PATHS",
        )));
        let name = self.harness.as_deref();
        let known = name.and_then(crate::harness::Harness::of_client);
        let m = Moment {
            agent: known.map(crate::harness::Harness::name).or(name),
            places: &places,
            said: Said {
                values: &crate::harness::strings(args),
                ..Said::default()
            },
            ..Moment::default()
        };
        let why = keep::may(&self.crag_home, &m).err()?;
        Some(format!(
            "{why} Nothing was saved or searched. Go on without crag here."
        ))
    }
}

/// The folders an editor says it has open, where it starts every bridge in the home
/// folder: Cursor puts them in this variable.
fn folders_of_the_editor(given: Option<std::ffi::OsString>) -> Vec<PathBuf> {
    let given = given.map(|text| text.to_string_lossy().into_owned());
    let given = given.unwrap_or_default();
    // A drive has a colon behind it.
    let between = |c: char| matches!(c, ',' | ';' | '\n') || (c == ':' && !cfg!(windows));
    let folders = given.split(between).map(str::trim);
    folders
        .filter(|f| !f.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// Answer one JSON-RPC message.
fn handle(req: &Value, daemon_url: &str, client: &mut Client) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method")?.as_str()?;

    if method == "initialize" {
        client.harness = client_harness(req);
        client.has_folders = req.pointer("/params/capabilities/roots").is_some();
    }

    // A NOTIFICATION carries no id and gets no reply, by the JSON-RPC spec —
    // answering one is itself a protocol violation.
    let id = id?;

    let result = match method {
        "initialize" => Ok(initialize()),
        "tools/list" => Ok(json!({ "tools": tool_defs() })),
        "tools/call" => call_tool(req, daemon_url, client),
        "ping" => Ok(json!({})),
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

    Some(match result {
        Ok(value) => json!({ "jsonrpc": "2.0", "id": id, "result": value }),
        Err(e) => json!({
            "jsonrpc": "2.0", "id": id,
            "error": { "code": -32000, "message": e.to_string() }
        }),
    })
}

/// The harness an `initialize` request names, from the protocol's own
/// `params.clientInfo.name`.
///
/// A name in crag's harness table is recorded as that harness's canonical
/// name. Any other name is recorded as the client gave it, sanitised by
/// [`crate::daemon::sanitise_provenance`] — an unrecognised client is
/// reported, never mapped onto a harness it might be.
fn client_harness(req: &Value) -> Option<String> {
    let raw = req
        .pointer("/params/clientInfo/name")
        .and_then(Value::as_str)?;
    let name = crate::daemon::sanitise_provenance(raw)?;
    Some(
        crate::harness::Harness::ALL
            .into_iter()
            .find(|h| h.name().eq_ignore_ascii_case(&name))
            .map_or(name, |h| h.name().to_string()),
    )
}

/// What the server tells a client about itself at `initialize`.
const INSTRUCTIONS: &str = "crag is the memory every agent on this machine shares: what each session saw, in every folder, and the notes agents saved from it. It is a tool you work with, not the subject of the operator's work: a question about an add-on, a plugin or a tool is about the one named, never crag unless crag is named. `recall` before non-trivial work, on any error, and whenever the operator refers to something you do not see: it searches every project's notes and everything seen, nearest folder first. `save` a decision, a conclusion or a preference with a `headline` (one line: what it decides) and a `subject` (a short stable key; reuse the one shown for the same thing). The newest note on a subject is its current value, and older ones are delivered under it as `earlier on this subject`. What crag delivers is dated, never a verdict: `replaces #N` and `replaced by #N` are what an agent declared, `git since saved:` is what git did to a file.";

fn initialize() -> Value {
    json!({
        "protocolVersion": "2024-11-05",
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "crag", "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    })
}

/// Asks a client that defers tools behind a search step to load this one
/// with the session instead. Claude Code defers every MCP tool by default and
/// reads this key (`_meta` of a `tools/list` entry, v2.1.285 or later;
/// code.claude.com/docs/en/mcp, "Mark a tool to load upfront"); other
/// clients ignore `_meta` keys they do not know. Without it an agent spends
/// a turn loading crag's schemas before its first call: about half a tool
/// search per question in an outside adoption test (Dec 2026). Two short
/// tools are the case the key exists for.
const LOAD_UPFRONT: &str = "anthropic/alwaysLoad";

/// What an agent may call: the two calls of the memory, described for the
/// model reading the schema. The daemon serves more (the operator CLI's and
/// the hooks' routes); none of them is an agent's to call.
pub const AGENT_TOOLS: [&str; 2] = ["save", "recall"];

fn tool_defs() -> Vec<Value> {
    vec![
        json!({
            "name": "save",
            "_meta": { LOAD_UPFRONT: true },
            "description": "Keep a decision, conclusion or preference in plain prose, about this note only. Required: `headline`, `subject`. The newest note on a subject is its current value; earlier ones are delivered under it. Optional: `files` (repo-root paths), `refs` (replaces, builds_on, see). `note` + `refs` alone declares how two notes relate.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "story": { "type": "string", "description": "What to keep, and why it matters. No refs line: relations go in refs." },
                    "headline": { "type": "string", "description": "One line (<=200 chars): what it decides, approves or finds; shown first." },
                    "subject": { "type": "string", "description": "Short stable key for what it is about, e.g. deploy.restart-procedure; reuse the existing key." },
                    "note": { "type": "integer", "description": "An existing note to declare refs on instead of writing a new one: no story, no files." },
                    "refs": {
                        "type": "array",
                        "description": "How this note relates to each note it is about, e.g. [{\"note\": 5872, \"rel\": \"replaces\"}]; [] when none.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "note": { "type": "integer" },
                                "rel": { "type": "string", "enum": ["replaces", "builds_on", "see", "unrelated"] }
                            },
                            "required": ["note", "rel"]
                        }
                    },
                    "files": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Files the note is about, from the repository root as `git status` shows them (or absolute); [] when none."
                    },
                    "project": { "type": "string", "description": "Defaults to the repository you are standing in." }
                },
                "required": []
            }
        }),
        json!({
            "name": "recall",
            "_meta": { LOAD_UPFRONT: true },
            "description": "Search memory: every project's notes, nearest first, and everything sessions saw (prompts, files, commands, outputs) in every folder. Name what is in play: people, files, projects, numbers. Each note comes dated, with what replaced it, what it replaced and what changed since it was saved. `source_id` opens one note whole. Replies in plain text.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "What to search for, with its names." },
                    "source_id": { "type": "integer", "description": "One note whole." },
                    "session": { "type": "string", "description": "One session's record whole." },
                    "project": { "type": "string", "description": "Ranked first (default: where you stand); all are searched." },
                    "limit": { "type": "integer", "description": "Default 5." }
                },
                "required": []
            }
        }),
    ]
}

fn call_tool(req: &Value, daemon_url: &str, client: &Client) -> Result<Value> {
    let params = req.get("params").cloned().unwrap_or(json!({}));
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    if let Some(refused) = unknown_arguments(name, &args) {
        return Ok(tool_error(refused));
    }
    if let Some(refused) = missing_arguments(name, &args) {
        return Ok(tool_error(refused));
    }

    let Some((route, _)) = crate::daemon::CALLS
        .iter()
        .find(|(_, call)| *call == name && AGENT_TOOLS.contains(call))
    else {
        return Ok(tool_error(format!("unknown tool {name:?}")));
    };

    if let Some(why) = client.is_left_alone(&args) {
        return Ok(tool_error(why));
    }

    match post(daemon_url, route, &args, client.harness.as_deref()) {
        Ok(body) => {
            let ok = body.get("ok").and_then(Value::as_bool).unwrap_or(true);
            Ok(json!({
                "content": [{ "type": "text", "text": render(name, &args, &body, ok) }],
                "isError": !ok,
            }))
        }
        Err(e) => Ok(tool_error(format!(
            "crag daemon unreachable at {daemon_url}: {e}. Is `crag daemon` running?"
        ))),
    }
}

/// What one tool call's reply reads as to the agent: plain text, rendered
/// from the daemon's JSON ([`crag_core::text`]),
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
/// The daemon serves the operator and the hooks more than an agent may do
/// (`checks`, `source_id` on save, `check_id` on recall): the bridge passes
/// on only what the agent's schema names.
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

/// The request one tool call is forwarded as: the route, and the client's
/// harness name when it gave one.
fn forward(daemon_url: &str, path: &str, harness: Option<&str>) -> ureq::Request {
    let req = crate::auth::signed(
        ureq::post(&format!("{daemon_url}{path}")).timeout(std::time::Duration::from_secs(30)),
        daemon_url,
    );
    let req = match harness {
        Some(h) => req.set(crate::daemon::HARNESS_HEADER, h),
        None => req,
    };
    // A harness starts this bridge where the agent is working. Sending that
    // directory lets the daemon default a call's project to the repository
    // the agent is standing in — which is what `save` and `recall` promise.
    // A path a header cannot carry is not sent; the call is then unscoped.
    match std::env::current_dir()
        .ok()
        .and_then(|d| d.to_str().map(str::to_string))
        .filter(|d| d.is_ascii() && !d.chars().any(char::is_control))
    {
        Some(cwd) => req.set(crate::daemon::CWD_HEADER, &cwd),
        None => req,
    }
}

fn post(daemon_url: &str, path: &str, body: &Value, harness: Option<&str>) -> Result<Value> {
    let resp = forward(daemon_url, path, harness).send_json(body.clone());
    match resp {
        Ok(r) => Ok(r.into_json()?),
        Err(ureq::Error::Status(_, r)) => Ok(r.into_json()?),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A client of a computer without rules, and never this one's.
    fn client() -> Client {
        client_with("none", |_| ())
    }

    /// A client of a computer with these rules, in a folder of the test's own.
    fn client_with(name: &str, rules: impl FnOnce(&mut keep::Kept)) -> Client {
        let dir = std::env::temp_dir().join(format!("crag-mcp-{name}-{}", std::process::id()));
        let crag_home = dir.join(".crag");
        std::fs::create_dir_all(&crag_home).unwrap();
        keep::change(&crag_home, rules).unwrap();
        Client {
            crag_home,
            ..Client::default()
        }
    }

    fn call(tool: &str, args: Value) -> Value {
        json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": { "name": tool, "arguments": args }
        })
    }

    /// A daemon that nobody may talk to.
    fn untouched() -> (String, std::net::TcpListener) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        (url, listener)
    }

    fn folder(path: &str) -> keep::Folder {
        keep::Folder::named(path)
    }

    #[test]
    fn a_call_where_crag_leaves_things_alone_does_not_reach_the_daemon() {
        let here = std::env::current_dir().unwrap();
        let paused = client_with("paused", |kept| kept.begin_pause(0, None));
        let mut kept_out = client_with("kept-out", |kept| {
            kept.add_folder(keep::Folder::at(&here).unwrap());
        });
        kept_out.harness = Some("cursor".into());
        let mut removed = client_with("removed", |kept| kept.remove_agents(["codex"]));
        removed.harness = Some("codex-mcp-client".into());
        for (mut client, says) in [
            (paused, "crag is paused"),
            (kept_out, "crag was told to leave"),
            (removed, "crag was removed from this agent"),
        ] {
            let (url, daemon) = untouched();
            for (tool, args) in [
                (
                    "save",
                    json!({ "story": "x", "headline": "x", "subject": "x" }),
                ),
                ("save", json!({ "note": 3, "refs": [] })),
                ("recall", json!({ "query": "zanzibarquokka" })),
                ("recall", json!({ "source_id": 3 })),
                ("recall", json!({ "session": "9f1c" })),
            ] {
                let resp = handle(&call(tool, args), &url, &mut client).unwrap();
                assert_eq!(resp["result"]["isError"], true);
                let text = resp["result"]["content"][0]["text"].as_str().unwrap();
                assert!(text.starts_with(says), "{text}");
                assert!(text.ends_with("Go on without crag here."), "{text}");
            }
            assert!(daemon.accept().is_err(), "{says}: the daemon was called");
            // What the bridge says of itself does not change.
            let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
            let tools = handle(&list, &url, &mut client).unwrap();
            assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 2);
        }
    }

    #[test]
    fn a_pause_holds_for_a_session_that_is_open_and_ends_for_it_too() {
        let mut client = client_with("open", |_| ());
        let home = client.crag_home.clone();
        let mut asks = || {
            let args = json!({ "query": "x" });
            let resp = handle(&call("recall", args), "http://127.0.0.1:1", &mut client).unwrap();
            let text = resp["result"]["content"][0]["text"].as_str().unwrap();
            text.starts_with("crag is paused")
        };
        assert!(!asks());
        keep::change(&home, |kept| kept.begin_pause(0, None)).unwrap();
        assert!(asks());
        keep::change(&home, |kept| kept.end_pause(1)).unwrap();
        assert!(!asks());
    }

    #[test]
    fn what_a_note_is_about_counts_as_well_as_where_it_is_saved() {
        let mut client = client_with("about", |kept| {
            kept.add_folder(folder("/clients/acme"));
        });
        let mut refused = |tool: &str, args: Value| {
            let (url, daemon) = untouched();
            let resp = handle(&call(tool, args), &url, &mut client).unwrap();
            let text = resp["result"]["content"][0]["text"].as_str().unwrap();
            let left_alone = text.starts_with("crag was told to leave /clients/acme alone.");
            assert_eq!(daemon.accept().is_err(), left_alone, "{text}");
            left_alone
        };
        let save = |story: &str, files: Value| json!({ "story": story, "headline": "h", "subject": "s", "files": files });
        assert!(refused(
            "save",
            save("The key is in /clients/acme/key.txt.", json!([]))
        ));
        assert!(refused(
            "save",
            save("The key is there.", json!(["/clients/acme/key.txt"]))
        ));
        assert!(refused(
            "recall",
            json!({ "query": "what is in /clients/acme" })
        ));
        let (_, daemon) = untouched();
        drop(daemon);
    }

    /// A conversation with a client, as it is on a pipe: its messages, all sent
    /// before any is answered, and what the bridge says.
    fn conversation(mut client: Client, url: &str, messages: &[Value]) -> Vec<Value> {
        let (send, lines) = channel();
        for m in messages {
            send.send(m.to_string()).unwrap();
        }
        drop(send);
        let mut out = Vec::new();
        talk(&lines, &mut out, url, &mut client).unwrap();
        let text = String::from_utf8(out).unwrap();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn hello(capabilities: Value) -> [Value; 2] {
        [
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "capabilities": capabilities, "clientInfo": { "name": "x" } }
            }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        ]
    }

    #[test]
    fn a_client_that_started_the_bridge_elsewhere_is_asked_where_it_works() {
        let client = || {
            client_with("roots", |kept| {
                kept.add_folder(folder("/clients/big acme"));
                kept.add_folder(folder("D:/clients/acme"));
                kept.add_folder(folder("//office/legal"));
            })
        };
        let recall = call("recall", json!({ "query": "x" }));
        for uri in [
            "file:///clients/big%20acme/src",
            "file:///D:/clients/acme",
            "file:///d%3A/clients/acme",
            "file://office/legal/cases",
        ] {
            let answer = json!({
                "jsonrpc": "2.0", "id": FOLDERS,
                "result": { "roots": [{ "uri": "file:///elsewhere" }, { "uri": uri }] }
            });
            let [first, ready] = hello(json!({ "roots": {} }));
            // The call is there before the answer, and waits for it. So does what
            // comes between them.
            let ping = json!({ "jsonrpc": "2.0", "id": 8, "method": "ping" });
            let (url, daemon) = untouched();
            let all = [first, ready, recall.clone(), ping, answer];
            let said = conversation(client(), &url, &all);
            assert_eq!(said.len(), 4, "{said:?}");
            assert_eq!(said[1]["method"], "roots/list");
            assert_eq!(said[2]["id"], 7);
            let text = said[2]["result"]["content"][0]["text"].as_str().unwrap();
            assert!(
                text.contains("Nothing was saved or searched"),
                "{uri}: {text}"
            );
            assert_eq!(said[3]["id"], 8);
            assert!(daemon.accept().is_err(), "{uri}");
        }
        // One that cannot be asked is not, and one that does not answer is not
        // waited for twice.
        let url = "http://127.0.0.1:1";
        let [first, ready] = hello(json!({}));
        let said = conversation(client(), url, &[first, ready, recall.clone()]);
        assert_eq!(said.len(), 2);
        let started = Instant::now();
        let [first, ready] = hello(json!({ "roots": {} }));
        let (send, lines) = channel();
        for m in [first, ready, recall.clone(), recall] {
            send.send(m.to_string()).unwrap();
        }
        let ends = std::thread::spawn(move || {
            std::thread::sleep(FOLDERS_WAIT + Duration::from_millis(500));
            drop(send);
        });
        let mut out = Vec::new();
        talk(&lines, &mut out, url, &mut client()).unwrap();
        ends.join().unwrap();
        assert_eq!(String::from_utf8(out).unwrap().lines().count(), 4);
        assert!(started.elapsed() < 2 * FOLDERS_WAIT);
    }

    #[test]
    fn an_editor_that_starts_the_bridge_at_home_says_where_it_is() {
        let folders = |text: &str| folders_of_the_editor(Some(text.into()));
        assert_eq!(folders("/work/acme"), [PathBuf::from("/work/acme")]);
        let two = [PathBuf::from("/work/a b"), PathBuf::from("/work/c")];
        assert_eq!(folders("/work/a b,/work/c"), two);
        assert_eq!(folders("/work/a b;/work/c;"), two);
        assert!(folders_of_the_editor(None).is_empty());
        #[cfg(windows)]
        assert_eq!(folders("D:/work"), [PathBuf::from("D:/work")]);
        #[cfg(not(windows))]
        assert_eq!(folders("/work/a b:/work/c"), two);
    }

    #[test]
    fn a_notification_gets_no_reply() {
        // No "id" field at all means the caller does not want one — replying
        // would itself be a protocol violation.
        let req = json!({ "jsonrpc": "2.0", "method": "tools/list" });
        assert!(handle(&req, "http://x", &mut client()).is_none());
    }

    #[test]
    fn a_method_not_served_is_method_not_found_and_ping_is_empty() {
        // Codex asks `server/discover` before `initialize` and falls back
        // only on -32601; an empty success failed its handshake.
        let req = json!({ "jsonrpc": "2.0", "id": 0, "method": "server/discover" });
        let resp = handle(&req, "http://127.0.0.1:1", &mut client()).unwrap();
        assert_eq!(resp["error"]["code"], -32601);
        assert!(resp.get("result").is_none());
        let req = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
        let resp = handle(&req, "http://127.0.0.1:1", &mut client()).unwrap();
        assert_eq!(resp["result"], json!({}));
    }

    #[test]
    fn initialize_and_list_need_no_daemon() {
        let req = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" });
        let resp = handle(&req, "http://127.0.0.1:1", &mut client()).unwrap();
        assert_eq!(resp["result"]["protocolVersion"], "2024-11-05");

        let req = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
        let resp = handle(&req, "http://127.0.0.1:1", &mut client()).unwrap();
        let tools = resp["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        // The exact list is guarded once, by
        // `the_agent_surface_contains_the_daemons_five_calls_and_nothing_harness_internal`
        // — pinning it again here would mean updating two tests every time
        // the tool list grows. This test's own job is narrower: both calls answer
        // without ever reaching the daemon at an address nothing listens on.
        assert!(names.contains(&"save"), "tools/list returned nothing real");
    }

    #[test]
    fn calling_an_unknown_tool_is_a_tool_error_not_a_protocol_error() {
        let req = json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "promote_insight", "arguments": {} }
        });
        let resp = handle(&req, "http://127.0.0.1:1", &mut client()).unwrap();
        // A protocol-level error would have no "result" at all. This tool
        // existed in the retired 21-tool surface; the model should
        // learn that from the tool's own response, not from a broken pipe.
        assert!(resp.get("result").is_some());
        assert_eq!(resp["result"]["isError"], true);
        assert!(resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("unknown tool"));
    }

    #[test]
    fn an_unreachable_daemon_is_a_tool_error_naming_the_daemon() {
        let req = json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": { "name": "recall", "arguments": { "query": "x" } }
        });
        // Port 1 is privileged and unbound in any normal environment.
        let resp = handle(&req, "http://127.0.0.1:1", &mut client()).unwrap();
        assert_eq!(resp["result"]["isError"], true);
        assert!(resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("crag daemon"));
    }

    /// Initialize as a client naming itself `named` (or not naming itself),
    /// then return the harness header the next forwarded call would carry.
    fn declared_after_initialize(named: Option<&str>) -> Option<String> {
        let mut client = self::client();
        let mut init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} });
        if let Some(name) = named {
            init["params"]["clientInfo"] = json!({ "name": name, "version": "9.9.9" });
        }
        let resp = handle(&init, "http://127.0.0.1:1", &mut client).unwrap();
        assert_eq!(resp["result"]["protocolVersion"], "2024-11-05");
        forward("http://127.0.0.1:1", "/report", client.harness.as_deref())
            .header(crate::daemon::HARNESS_HEADER)
            .map(str::to_string)
    }

    #[test]
    fn the_client_named_at_initialize_is_declared_on_every_forwarded_call() {
        // A name in crag's harness table arrives as that harness's own name.
        assert_eq!(
            declared_after_initialize(Some("claude-code")).as_deref(),
            Some("claude-code")
        );
        assert_eq!(
            declared_after_initialize(Some("Claude-Code")).as_deref(),
            Some("claude-code")
        );
        // Any other name is reported as given, trimmed and bounded — never
        // mapped onto a harness it might be.
        assert_eq!(
            declared_after_initialize(Some("  some-editor  ")).as_deref(),
            Some("some-editor")
        );
        let long = "x".repeat(200);
        assert_eq!(
            declared_after_initialize(Some(&long)).map(|h| h.len()),
            Some(crate::daemon::PROVENANCE_MAX_CHARS)
        );
        // A client that never named itself declares nothing.
        assert_eq!(declared_after_initialize(None), None);
    }

    #[test]
    fn a_later_tools_call_still_carries_the_name_given_at_initialize() {
        // The name is connection state: given once, held for every call.
        let mut client = client();
        let init = json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "clientInfo": { "name": "codex", "version": "1" } }
        });
        handle(&init, "http://127.0.0.1:1", &mut client).unwrap();
        let list = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
        handle(&list, "http://127.0.0.1:1", &mut client).unwrap();
        assert_eq!(client.harness.as_deref(), Some("codex"));
    }

    #[test]
    fn every_tool_declares_an_object_schema_and_says_what_its_switch_does() {
        for t in tool_defs() {
            assert!(t["inputSchema"]["type"] == "object");
            assert!(t["inputSchema"]["required"].is_array());
            assert!(t["description"].as_str().is_some_and(|d| d.len() > 20));
        }
        let by_name = |name: &str| tool_defs().into_iter().find(|t| t["name"] == name).unwrap();
        let save = by_name("save");
        assert!(save["description"].as_str().unwrap().contains("replaces"));
        assert!(
            save["inputSchema"]["properties"].get("checks").is_none(),
            "no checks to author"
        );
        let recall = by_name("recall");
        assert!(recall["description"]
            .as_str()
            .unwrap()
            .contains("source_id"));
        for tool in AGENT_TOOLS {
            let said = by_name(tool)["description"].as_str().unwrap().to_string();
            assert!(said.contains("plain"), "{tool}: {said}");
        }
    }

    #[test]
    fn the_agent_surface_is_save_and_recall_and_both_are_daemon_calls() {
        let names: Vec<String> = tool_defs()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, AGENT_TOOLS);
        for tool in AGENT_TOOLS {
            assert!(
                crate::daemon::CALLS.iter().any(|(_, c)| *c == tool),
                "{tool}"
            );
        }
        // A call the daemon still serves for the operator's CLI is not the
        // agent's: asked for, it is an unknown tool.
        let req = json!({
            "jsonrpc": "2.0", "id": 9, "method": "tools/call",
            "params": { "name": "propose", "arguments": {} }
        });
        let resp = handle(&req, "http://127.0.0.1:1", &mut client()).unwrap();
        assert_eq!(resp["result"]["isError"], true);
    }

    #[test]
    fn a_reply_is_plain_text() {
        let hits = json!({ "ok": true, "query": "port", "project": "crag", "hits": [] });
        assert_eq!(
            render("recall", &json!({ "query": "port" }), &hits, true),
            "Nothing matches \"port\" in crag."
        );
        let refused = json!({ "ok": false, "error": "a new note needs a story" });
        assert_eq!(
            render("save", &json!({}), &refused, false),
            "a new note needs a story."
        );
    }

    #[test]
    fn an_argument_the_schema_does_not_name_is_refused_before_the_daemon() {
        let refused = unknown_arguments(
            "save",
            &json!({ "story": "x
refs: none", "checks": [{}], "source_id": 3 }),
        )
        .unwrap();
        assert!(refused.contains("not checks, source_id"), "{refused}");
        assert_eq!(
            unknown_arguments("save", &json!({ "story": "x", "tags": null })),
            None
        );
        assert!(unknown_arguments("recall", &json!({ "check_id": 9 })).is_some());
    }

    #[test]
    fn every_tool_asks_to_load_with_the_session() {
        // Deferred behind a tool search, the first call to crag costs the
        // agent a turn; both tools ask the client to load them upfront.
        for t in tool_defs() {
            assert_eq!(t["_meta"][LOAD_UPFRONT], true, "{}", t["name"]);
        }
    }

    #[test]
    fn the_tools_every_session_pays_for_fit_their_budget() {
        // Every session carries the tool list. The rules for answering a
        // section are fetched with the listing, when they are needed.
        let all = serde_json::to_string(&tool_defs()).unwrap();
        assert!(all.len() < 2_400, "the tool list is {} chars", all.len());
        for t in tool_defs() {
            let d = t["description"].as_str().unwrap();
            assert!(d.len() <= 420, "{}: {} chars", t["name"], d.len());
        }
        assert!(initialize()["instructions"]
            .as_str()
            .unwrap()
            .contains("recall"));
    }
}
