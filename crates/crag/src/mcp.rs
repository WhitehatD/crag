//! The MCP bridge — stdio in, the five calls out.
//!
//! MCP over stdio is newline-delimited JSON-RPC 2.0: one message per line, both
//! directions, no `Content-Length` framing. This is a thin adapter and nothing
//! more — every tool call becomes exactly one HTTP request to `crag daemon`,
//! and the daemon is where §8's actual behaviour lives. If the daemon is down
//! the tool returns a loud structured error; there is no direct-SQLite
//! fallback, because a second write path is a second ledger.

use anyhow::Result;
use serde_json::{json, Value};
use std::io::{BufRead, Write};

/// The five calls, described the way a model reads a tool: what it does, what
/// each field means, when to reach for it. The daemon URL, never the ledger
/// path — a bridge speaks HTTP to the engine, it does not open the database.
pub fn run(daemon_url: &str) -> Result<()> {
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
        if let Some(resp) = handle(&req, daemon_url, &mut harness) {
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
        // ping and anything else this bridge does not special-case: an empty
        // success rather than a protocol error, since a client checking
        // liveness should not have to know this bridge's tool list.
        _ => Ok(json!({})),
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

fn initialize() -> Value {
    json!({
        "protocolVersion": "2024-11-05",
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "crag", "version": env!("CARGO_PKG_VERSION") },
    })
}

/// One tool per call, described for the model reading the schema rather than
/// for a person reading source. Five tools, matching the five calls — nothing
/// absorbed from the 21-tool surface this replaces, because nothing else in
/// that surface survived THE-LOOP's redesign.
fn tool_defs() -> Vec<Value> {
    vec![
        json!({
            "name": "save",
            "description": "Write a note: a story (never treated as fact) and, optionally, checks authored alongside it. A rejected check costs only itself — the note still saves. Use when something worth remembering just happened: a root cause found, a decision made, a pattern confirmed.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "story": { "type": "string", "description": "The prose. What happened and why it matters." },
                    "project": { "type": "string", "description": "Scope. Defaults to the repo crag detects from where you are standing." },
                    "type": { "type": "string", "description": "decision | pattern | architecture | bug-fix | gotcha | tool | feedback | reference (default: decision)" },
                    "tags": { "type": "string", "description": "Comma-separated." },
                    "supersedes": { "type": "integer", "description": "Note id this one replaces. The old note stops being delivered on its own; its live checks move to this one, history intact." },
                    "checks": {
                        "type": "array",
                        "description": "Checks authored at the same moment as the story.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "claim": { "type": "string", "description": "The question, self-contained — names its evidence and its criterion." },
                                "kind": { "type": "string", "description": "path | file_contains | config_key | port | http | git_history | session | command_output | judged" },
                                "spec": { "type": "object", "description": "Typed fields for the kind, e.g. {path, pattern} for file_contains. For session — a rule about what the agent did, answered from the previous session's tool log — {rule: precedes|before_any, first: CALL, then: CALL} or {rule: never, call: CALL}, where CALL is {tool: regex over the tool name, matches?: regex over its command or path}." },
                                "label": { "type": "string", "description": "Short display name (optional)." },
                                "reads": { "type": "array", "items": { "type": "string" }, "description": "REQUIRED for command_output and judged: what the answer depends on." }
                            },
                            "required": ["claim", "kind", "spec"]
                        }
                    }
                },
                "required": ["story"]
            }
        }),
        json!({
            "name": "attach",
            "description": "Add one check to a note that already exists. Use the moment you are standing in front of the thing a past note talked about and can now write a real question about it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "note_id": { "type": "integer" },
                    "claim": { "type": "string" },
                    "kind": { "type": "string" },
                    "spec": { "type": "object" },
                    "label": { "type": "string" },
                    "reads": { "type": "array", "items": { "type": "string" } },
                    "replaces": { "type": "integer", "description": "Check id this one retires — the question changed shape. Both stay linked; the replacement starts at baseline." }
                },
                "required": ["note_id", "claim", "kind", "spec"]
            }
        }),
        json!({
            "name": "recall",
            "description": "Ask what is known about something. Full-text search over saved notes, scoped to the current project by default. Call this before non-trivial work, on any error, or when the user references something from a past session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "project": { "type": "string" },
                    "limit": { "type": "integer", "description": "Default 8." }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "report",
            "description": "Hand back a reply you obtained for a check — the only thing you supply. crag stamps the lane, the world and the grade itself; you never state where the reply came from. Use after running a command or making a judgment a check asked for.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "check_id": { "type": "integer" },
                    "reply": { "type": "string", "description": "What came back, verbatim." },
                    "witnessed": { "type": "boolean", "description": "True only if the harness itself observed you obtain this — never set this yourself to claim more trust than the call deserves." }
                },
                "required": ["check_id", "reply"]
            }
        }),
        json!({
            "name": "retire",
            "description": "Declare a check is no longer a question worth repeating. No reason, no verdict — it means only that this question should stop being asked. History stays, in full, forever.",
            "inputSchema": {
                "type": "object",
                "properties": { "check_id": { "type": "integer" } },
                "required": ["check_id"]
            }
        }),
        json!({
            "name": "scan",
            "description": "Find the instruction files (AGENTS.md, CLAUDE.md, .cursorrules, .github/copilot-instructions.md) in a project's repository. For each file, returns its sections: heading, the exact `lines` a verdict is owed for (crag's own status block excluded), a content `hash`, and `needs_extraction` — true when that section's current text has not been proposed yet. Never returns file text; read the lines yourself. Call before `propose`, and propose every section with needs_extraction.",
            "inputSchema": {
                "type": "object",
                "properties": { "project": { "type": "string" } },
                "required": ["project"]
            }
        }),
        json!({
            "name": "propose",
            "description": "Answer one section `scan` returned: one verdict per line in its `lines`, or the call is refused and names what is missing. A verdict is {line, checks?, ambiguous?}. Give `checks` for every line that says something checkable; omit it for headings and blanks; set `ambiguous` to a proposed rewrite when a line says more than one thing. Each check is {claim, kind, spec}: `claim` restates the check in plain words; `spec.expect` is \"absent\" for a prohibition (\"never create pages/api/\"), otherwise omitted. Kinds and specs: path {path} — a file or directory exists (paths repo-relative); file_contains {path, pattern, mode?: \"regex\", ignore_case?}; config_key {path, key, equals?}; git_history {path?, rev?}; session {rule: precedes|before_any, first: CALL, then: CALL} or {rule: never, call: CALL} with CALL {tool: regex, matches?: regex} — for a rule about what the agent does (\"run tests before committing\", \"never force-push\"); judged {every_days?} with reads: [what it depends on] for anything needing judgment. crag reconciles by content, admits new checks and reads each once, corroborates each against the commit its line was written in, retires checks the file no longer states, and rewrites the status block. `section` is the hash from scan; if the file changed, scan again.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "path": { "type": "string" },
                    "section": { "type": "string", "description": "the section's hash, from scan" },
                    "verdicts": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "line": { "type": "integer" },
                                "checks": { "type": "array", "items": { "type": "object" } },
                                "ambiguous": { "type": "string" }
                            },
                            "required": ["line"]
                        }
                    }
                },
                "required": ["project", "path", "section", "verdicts"]
            }
        }),
        json!({
            "name": "explain",
            "description": "One check's full story: its group (holds/stale/violated/unproven/judged/not_answered_here) and verdict, claim, spec, site (file and current line), what its latest read found, the likely cause when it is stale, and the corroboration result — whether it held at the commit its line was written in, and that commit.",
            "inputSchema": {
                "type": "object",
                "properties": { "check_id": { "type": "integer" } },
                "required": ["check_id"]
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

    let route = match name {
        "save" => "/save",
        "attach" => "/attach",
        "recall" => "/recall",
        "report" => "/report",
        "retire" => "/retire",
        "scan" => "/scan",
        "propose" => "/propose",
        "explain" => "/explain",
        other => {
            return Ok(tool_error(format!("unknown tool {other:?}")));
        }
    };

    match post(daemon_url, route, &args, harness) {
        Ok(body) => Ok(json!({
            "content": [{ "type": "text", "text": serde_json::to_string_pretty(&body)? }],
            "isError": !body.get("ok").and_then(Value::as_bool).unwrap_or(true),
        })),
        Err(e) => Ok(tool_error(format!(
            "crag daemon unreachable at {daemon_url}: {e}. Is `crag daemon` running?"
        ))),
    }
}

fn tool_error(message: String) -> Value {
    json!({ "content": [{ "type": "text", "text": message }], "isError": true })
}

/// The request one tool call is forwarded as: the route, and the client's
/// harness name when it gave one.
fn forward(daemon_url: &str, path: &str, harness: Option<&str>) -> ureq::Request {
    let req =
        ureq::post(&format!("{daemon_url}{path}")).timeout(std::time::Duration::from_secs(30));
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

    #[test]
    fn a_notification_gets_no_reply() {
        // No "id" field at all means the caller does not want one — replying
        // would itself be a protocol violation.
        let req = json!({ "jsonrpc": "2.0", "method": "tools/list" });
        assert!(handle(&req, "http://x", &mut None).is_none());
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
        // §9 grows. This test's own job is narrower: both calls answer
        // without ever reaching the daemon at an address nothing listens on.
        assert!(names.contains(&"save"), "tools/list returned nothing real");
    }

    #[test]
    fn the_agent_surface_contains_the_daemons_five_calls_and_nothing_harness_internal() {
        // §8 is the AGENT's vocabulary, not the daemon's whole route table.
        // The daemon also serves /health and /reconcile — one asks which
        // ledger is open, the other is how a session-start hook asks what
        // git woke — and neither is a thing an agent may call. §9 adds a
        // newer, agent-facing interface (`scan` and what follows it) that is
        // real tool surface without being one of §8's five, so the guard is
        // no longer exact equality: every one of the five calls must still
        // be a tool, and no harness-internal route may ever become one.
        let names: Vec<String> = tool_defs()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        for (_, call) in crate::daemon::CALLS {
            assert!(
                names.iter().any(|n| n == call),
                "{call} is one of the daemon's five calls and must stay a tool"
            );
        }
        for internal in ["health", "reconcile"] {
            assert!(
                !names.iter().any(|n| n == internal),
                "{internal} leaked into the tools"
            );
        }
    }

    #[test]
    fn calling_an_unknown_tool_is_a_tool_error_not_a_protocol_error() {
        let req = json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "promote_insight", "arguments": {} }
        });
        let resp = handle(&req, "http://127.0.0.1:1", &mut None).unwrap();
        // A protocol-level error would have no "result" at all. This tool
        // existed in the 21-tool surface THE-LOOP retired; the model should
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
    fn every_tool_declares_a_schema_with_its_required_fields() {
        for t in tool_defs() {
            assert!(t["inputSchema"]["type"] == "object");
            assert!(t["inputSchema"]["required"]
                .as_array()
                .is_some_and(|r| !r.is_empty()));
            assert!(t["description"].as_str().is_some_and(|d| d.len() > 20));
        }
    }
}
