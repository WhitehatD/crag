//! The MCP bridge — stdio in, the memory's two calls out.
//!
//! MCP over stdio is newline-delimited JSON-RPC 2.0: one message per line, both
//! directions, no `Content-Length` framing. This is a thin adapter and nothing
//! more — every tool call becomes exactly one HTTP request to `crag daemon`,
//! and the daemon is where actual behaviour lives. If the daemon is down
//! the tool returns a loud structured error; there is no direct-SQLite
//! fallback, because a second write path is a second ledger.

use anyhow::Result;
use serde_json::{json, Value};
use std::io::{BufRead, Write};

/// The two calls, described the way a model reads a tool: what it does, what
/// each field means, what its optional argument switches, when to reach for
/// it. The daemon URL, never the ledger path — a bridge speaks HTTP to the
/// engine, it does not open the database. `named` is the harness whose
/// configuration starts this bridge, where that says so.
pub fn run(daemon_url: &str, named: Option<&str>) -> Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut harness: Option<String> = None;

    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(&line) else {
            // A line that is not valid JSON-RPC has no id to reply to; the
            // protocol has no envelope for that, so it is dropped rather than
            // guessed at.
            continue;
        };
        let resp = handle(&req, daemon_url, &mut harness);
        // What crag itself wrote outweighs the name a client gives.
        if let Some(named) = named.filter(|_| harness.is_some()) {
            harness = Some(named.to_string());
        }
        if let Some(resp) = resp {
            writeln!(stdout, "{}", serde_json::to_string(&resp)?)?;
            stdout.flush()?;
        }
    }
    Ok(())
}

/// Answer one JSON-RPC message.
///
/// `harness` is the name the client gave at `initialize`, held for the life
/// of the connection and declared to the daemon on every forwarded call, so
/// every result a tool call records says which client asked. `None` until the
/// client names itself, and forwarded as nothing while it is.
fn handle(req: &Value, daemon_url: &str, harness: &mut Option<String>) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method")?.as_str()?;

    if method == "initialize" {
        *harness = client_harness(req);
    }

    // A NOTIFICATION carries no id and gets no reply, by the JSON-RPC spec —
    // answering one is itself a protocol violation.
    let id = id?;

    let result = match method {
        "initialize" => Ok(initialize()),
        "tools/list" => Ok(json!({ "tools": tool_defs() })),
        "tools/call" => call_tool(req, daemon_url, harness.as_deref()),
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
/// A name in crag's harness table, alone or with more behind it (Cursor's
/// `cursor-vscode`, Copilot's `copilot-cli`), is recorded as that harness's
/// canonical name. Any other name is recorded as the client gave it,
/// sanitised by [`crate::daemon::sanitise_provenance`] — an unrecognised
/// client is reported, never mapped onto a harness it might be.
fn client_harness(req: &Value) -> Option<String> {
    let raw = req
        .pointer("/params/clientInfo/name")
        .and_then(Value::as_str)?;
    let name = crate::daemon::sanitise_provenance(raw)?;
    let known = crate::harness::Harness::of_client(&name);
    Some(known.map_or(name, |h| h.name().to_string()))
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
                    "story": { "type": "string", "description": "What to keep, and why it matters. Relations go in refs." },
                    "headline": { "type": "string", "description": "One line (<=200 chars): what it decides, approves or finds; shown first." },
                    "subject": { "type": "string", "description": "Short stable key for what it is about, e.g. deploy.restart-procedure; reuse the existing key." },
                    "note": { "type": "integer", "description": "An existing note to declare refs on instead of writing a new one: no story, no files." },
                    "refs": {
                        "type": "array",
                        "description": "How this note relates to others, e.g. [{\"note\": 5872, \"rel\": \"replaces\"}]; [] when none.",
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
            // Droid asks before, and headless ends at, a tool that does not
            // say it only reads.
            "annotations": { "readOnlyHint": true },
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

fn call_tool(req: &Value, daemon_url: &str, harness: Option<&str>) -> Result<Value> {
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

    match post(daemon_url, route, &args, harness) {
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

/// Whether `args` could be a call to crag's own `tool`: some arguments, and
/// none its schema does not name. For a harness that reports an MCP call
/// without saying whose tool it was.
pub fn takes(tool: &str, args: &Value) -> bool {
    AGENT_TOOLS.contains(&tool)
        && args.as_object().is_some_and(|a| !a.is_empty())
        && unknown_arguments(tool, args).is_none()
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
    let open = std::env::var("WORKSPACE_FOLDER_PATHS").ok();
    match working_folder(open.as_deref(), std::env::current_dir().ok())
        .filter(|d| d.is_ascii() && !d.chars().any(char::is_control))
    {
        Some(cwd) => req.set(crate::daemon::CWD_HEADER, &cwd),
        None => req,
    }
}

/// Where the agent is working: the folder this bridge was started in, or the
/// first of the folders the client says it has open. Cursor's desktop app
/// starts every server in the home folder and says so in
/// WORKSPACE_FOLDER_PATHS, separated by commas (3.35.11).
fn working_folder(open: Option<&str>, cwd: Option<std::path::PathBuf>) -> Option<String> {
    let first = open.and_then(|o| o.split(',').map(str::trim).find(|p| !p.is_empty()));
    first
        .map(str::to_string)
        .or_else(|| cwd?.to_str().map(str::to_string))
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

    #[test]
    fn a_notification_gets_no_reply() {
        // No "id" field at all means the caller does not want one — replying
        // would itself be a protocol violation.
        let req = json!({ "jsonrpc": "2.0", "method": "tools/list" });
        assert!(handle(&req, "http://x", &mut None).is_none());
    }

    #[test]
    fn a_method_not_served_is_method_not_found_and_ping_is_empty() {
        // Codex asks `server/discover` before `initialize` and falls back
        // only on -32601; an empty success failed its handshake.
        let req = json!({ "jsonrpc": "2.0", "id": 0, "method": "server/discover" });
        let resp = handle(&req, "http://127.0.0.1:1", &mut None).unwrap();
        assert_eq!(resp["error"]["code"], -32601);
        assert!(resp.get("result").is_none());
        let req = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
        let resp = handle(&req, "http://127.0.0.1:1", &mut None).unwrap();
        assert_eq!(resp["result"], json!({}));
    }

    #[test]
    fn initialize_and_list_need_no_daemon() {
        let req = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" });
        let resp = handle(&req, "http://127.0.0.1:1", &mut None).unwrap();
        assert_eq!(resp["result"]["protocolVersion"], "2024-11-05");

        let req = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
        let resp = handle(&req, "http://127.0.0.1:1", &mut None).unwrap();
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
        let resp = handle(&req, "http://127.0.0.1:1", &mut None).unwrap();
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
        let resp = handle(&req, "http://127.0.0.1:1", &mut None).unwrap();
        assert_eq!(resp["result"]["isError"], true);
        assert!(resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("crag daemon"));
    }

    /// Initialize as a client naming itself `client` (or not naming itself),
    /// then return the harness header the next forwarded call would carry.
    fn declared_after_initialize(client: Option<&str>) -> Option<String> {
        let mut harness = None;
        let mut init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} });
        if let Some(name) = client {
            init["params"]["clientInfo"] = json!({ "name": name, "version": "9.9.9" });
        }
        let resp = handle(&init, "http://127.0.0.1:1", &mut harness).unwrap();
        assert_eq!(resp["result"]["protocolVersion"], "2024-11-05");
        forward("http://127.0.0.1:1", "/report", harness.as_deref())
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
        // So does one with more behind it: what Cursor's desktop app, its
        // command line and Copilot's call themselves.
        for (client, harness) in [
            ("cursor-vscode", "cursor"),
            ("Cursor", "cursor"),
            ("copilot-cli", "copilot"),
            ("codex-mcp-client", "codex"),
        ] {
            assert_eq!(
                declared_after_initialize(Some(client)).as_deref(),
                Some(harness)
            );
        }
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
        let mut harness = None;
        let init = json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "clientInfo": { "name": "codex", "version": "1" } }
        });
        handle(&init, "http://127.0.0.1:1", &mut harness).unwrap();
        let list = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
        handle(&list, "http://127.0.0.1:1", &mut harness).unwrap();
        assert_eq!(harness.as_deref(), Some("codex"));
    }

    #[test]
    fn a_client_that_starts_the_bridge_in_the_home_folder_says_where_it_works() {
        let home = || Some(std::path::PathBuf::from("/home/ana"));
        let at = |open| working_folder(open, home());
        assert_eq!(at(None).as_deref(), Some("/home/ana"));
        assert_eq!(at(Some("")).as_deref(), Some("/home/ana"));
        assert_eq!(at(Some("/w/shop,/w/blog")).as_deref(), Some("/w/shop"));
    }

    #[test]
    fn arguments_tell_crags_tools_from_anothers_of_the_same_name() {
        assert!(takes("save", &json!({ "story": "x", "headline": "h" })));
        assert!(takes("recall", &json!({ "query": "x" })));
        assert!(!takes("save", &json!({ "path": "/a", "content": "x" })));
        assert!(!takes("save", &json!({})));
        assert!(!takes("open", &json!({ "query": "x" })));
    }

    #[test]
    fn recall_says_it_only_reads_and_save_does_not() {
        for t in tool_defs() {
            let reads = t["annotations"]["readOnlyHint"] == true;
            assert_eq!(reads, t["name"] == "recall");
        }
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
        let resp = handle(&req, "http://127.0.0.1:1", &mut None).unwrap();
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
