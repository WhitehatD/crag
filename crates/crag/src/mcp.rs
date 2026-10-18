//! The MCP bridge — stdio in, the five calls out.
//!
//! MCP over stdio is newline-delimited JSON-RPC 2.0: one message per line, both
//! directions, no `Content-Length` framing. This is a thin adapter and nothing
//! more — every tool call becomes exactly one HTTP request to `crag daemon`,
//! and the daemon is where THE-LOOP §5's actual behaviour lives. If the daemon is down
//! the tool returns a loud structured error; there is no direct-SQLite
//! fallback, because a second write path is a second ledger.

use anyhow::Result;
use serde_json::{json, Value};
use std::io::{BufRead, Write};

/// The five calls, described the way a model reads a tool: what it does, what
/// each field means, what its optional argument switches, when to reach for
/// it. The daemon URL, never the ledger path — a bridge speaks HTTP to the
/// engine, it does not open the database.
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

/// Every spec field each kind's reader takes, as the agent reads it in `save`
/// and `propose`. A test holds it to [`crag_core::spec::fields`]: a field a
/// reader takes and this text does not name fails it.
const SPEC_TEXT: &str = "Typed fields for the kind: path {path}; file_contains {path, pattern, mode?: \"substring\"|\"regex\", ignore_case?, glob?} (with `glob`, e.g. \"**/*.rs\", `path` is a directory and every file under it matching the glob is searched; .gitignore'd files are skipped); config_key {path, key} (a dotted key in a JSON, TOML, YAML, INI or .env file); git_history {rev?, path?, matches?, mode?: \"log\"|\"file_at_rev\", repo?}: `rev` or `path` at least; `matches` is a regex searched in the log lines or in the file at `rev`; `repo` a directory other than the project root; port {host, port, timeout_s?}; http {url, expect_status?, body_matches?, timeout_s?}: a GET; with neither expectation the reply is the status and body; session {rule: precedes|before_any, first: CALL, then: CALL} or {rule: never, call: CALL} with CALL {tool: regex, matches?: regex}; judged {every_days?, command?}: crag never reads a judged check; you answer it with `report`, after running `command` when the spec names one. On any kind: `expect: \"absent\"` makes the check a prohibition, otherwise omitted; `equals` makes it hold only when the reply equals that value. Patterns match ONE line of a file: a pattern with a newline never holds; a negative claim needs `expect: \"absent\"`; regex syntax needs `mode: \"regex\"`.";

/// One tool per call, described for the model reading the schema rather than
/// for a person reading source. Five tools, matching the daemon's five
/// calls exactly — a test holds the two lists equal.
fn tool_defs() -> Vec<Value> {
    let check_item = json!({
        "type": "object",
        "properties": {
            "claim": { "type": "string", "description": "The question, self-contained: names its evidence and its criterion." },
            "kind": { "type": "string", "description": "path | file_contains | config_key | port | http | git_history | session | judged" },
            "spec": { "type": "object", "description": SPEC_TEXT },
            "label": { "type": "string", "description": "Short display name (optional)." },
            "reads": { "type": "array", "items": { "type": "string" }, "description": "REQUIRED for judged, and only for judged: what the answer depends on. Every other kind's is derived from its spec." },
            "replaces": { "type": "integer", "description": "Check id this one retires: the question changed shape. Both stay linked; the replacement starts with no reading. Only with source_id." }
        },
        "required": ["claim", "kind", "spec"]
    });
    vec![
        json!({
            "name": "save",
            "description": "Write a note, or add checks to one that exists. With `story`: a new note (prose, never treated as fact) and optionally `checks` authored alongside it: use when something worth remembering just happened, a root cause found, a decision made, a pattern confirmed. With `source_id` instead of `story`: add `checks` to that existing note: use the moment you are standing in front of the thing a past note talked about and can now write a real question about it. A check's claim must name, word for word, what the check reads (the path, the pattern, the key, the port, the URL): a check reading something its claim never mentions is rejected as unanchored, because a change to it is not a change to anything the note says. A rejected check costs only itself; the note still saves. Every new check crag can read is read once, now, and each one born failing must be resolved before you move on: fix the check (save with `replaces`), supersede the note if the claim is stale, or retire it. A source_id that names an instruction file is refused: a file's checks come from its lines, through `propose`. `propose(source_id)` is how a note's statements are answered, with checks or with the reason none can be made. Replies in plain text: the note saved, how many checks hold now, each check born failing with what was seen and the call that fixes or retires it, each check rejected and why, and how many statements of the story are owed a verdict.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "story": { "type": "string", "description": "The prose of a new note. What happened and why it matters. Required unless source_id is given." },
                    "source_id": { "type": "integer", "description": "An existing note to add `checks` to. Given instead of story, never with it." },
                    "checks": { "type": "array", "description": "Checks authored with the story, or added to the note source_id names.", "items": check_item },
                    "project": { "type": "string", "description": "Scope of a new note. Defaults to the repo crag detects from where you are standing." },
                    "type": { "type": "string", "description": "decision | pattern | architecture | bug-fix | gotcha | tool | feedback | reference (default: decision)" },
                    "tags": { "type": "string", "description": "Comma-separated." },
                    "supersedes": { "type": "integer", "description": "Note id this new note replaces. The old note stops being delivered on its own; its live checks move to this one, history intact." }
                },
                "required": []
            }
        }),
        json!({
            "name": "recall",
            "description": "Ask what is known. With `query`: notes ranked by words (and meaning, when a model is loaded), scoped to the current project by default; call before non-trivial work, on any error, or when the user references a past session. It replies in plain text, one block per note: how many of its statements have each fact (`2 changed · 6 hold`), marked history when a newer note replaced it, and each statement with its fact (VIOLATED, CHANGED, ANSWER, HOLDS or UNKNOWN) and what crag saw of it just now. crag states what it saw, never that a statement is false: a CHANGED statement is yours to judge and, only where you are expected to act, its check id and the call to make, and how the note opens. With `source_id` instead of `query`: one note whole, its story verbatim and every statement the same way; an instruction file's source gives its statements and their verdicts, never the file. With `check_id` instead: one check, read again now, one fact a line: its statement, where it is stated, what it reads and covers, what was seen now, since when it is trusted, its last five readings, the commit that broke it, where its target went, and the way out when one is expected.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "What to search for. Required unless check_id is given." },
                    "check_id": { "type": "integer", "description": "One check, read again now and explained in full. Given instead of query, never with it." },
                    "source_id": { "type": "integer", "description": "One note whole. Given instead of query, never with it." },
                    "project": { "type": "string" },
                    "limit": { "type": "integer", "description": "Default 5. Search only." }
                },
                "required": []
            }
        }),
        json!({
            "name": "propose",
            "description": "The instruction files of a project (AGENTS.md, CLAUDE.md, .cursorrules, .github/copilot-instructions.md) and the checks their statements state. Three shapes by what is given. No `path`: every instruction file as JSON, each with its sections: heading, lines, a content `hash`, `needs_extraction` (true when that section's current text has not been proposed yet) and `statements`, each {index, lines, text, kind}, the unit a verdict is owed for. Headings, blank lines, fence markers, HTML comments, table separators, rules and crag's own status block are never statements. A statement is a `list_item` (one item, however many lines it wraps over), a `sentence` (one sentence of a paragraph), a `command` (one line of a fenced block) or a `table_row` (a header or body row). Read the file yourself for the context around them. `path` only: that one file's sections. `path` + `section` + `verdicts`: answer one section, one verdict per statement in its `statements`, or the call is refused and names what is missing. A verdict is {statement, checks?, covers?, gap?, ambiguous?, reason?, why?}. One verdict per statement; a statement that says two things gets two checks. A check reads an observation, it never proves the sentence: say with `covers` whether the statement could become false while every check still holds, and name the gap when it could. A file existing proves nothing about its contents: a statement about contents gets file_contains or config_key, a statement about a command gets judged with that command, a statement about a URL gets http. `covers` is required with checks: \"full\" (while every check holds, the statement is true), \"partial\" (it could become false while they hold; `gap` is then required, one sentence naming what the checks do not read, e.g. \"that the app actually loads settings.toml\") or \"existence\" (the statement asserts nothing beyond the thing existing). Checks that are all existence probes (path, port, git_history with no `matches`) are refused with covers \"full\", and covers \"existence\" is refused beside a check that reads more. Set `ambiguous` to a proposed rewrite only when a statement cannot be split into checks. A statement with no checks and no rewrite gives `reason`, one of four. `structural`: a statement that states nothing (\"Rules:\"). `example`: an illustration (\"e.g. src/foo.ts\"), not a rule about the repository. `conditional`: a rule that applies only when something holds (\"if a .env exists\"). `uncheckable`: a real claim nothing crag reads can answer, with `why` saying what is missing in a few words; the status block lists it as stated but unchecked. A statement with no checks, no rewrite and no reason refuses the whole section and names it. Each check is {claim, kind, spec, reads?} with the kinds and specs `save` takes: a `judged` check, answered by you through `report`, may name a `command` and needs `reads`; `spec.expect` is \"absent\" for a prohibition (\"never create pages/api/\"), otherwise omitted."
                .to_string()
                + SPEC_TEXT
                + " crag reconciles by content (identity is claim, kind, spec and polarity; `covers` and `gap` are not part of it, so changing them updates the check), admits new checks and reads each once, corroborates each against the commit its statement's first line was written in, retires checks the file no longer states, ignores proposals matching a check someone retired, and rewrites the status block: a partial check is listed with its gap, and a check whose statement changed is listed with the section to propose again. Any change to a section, its heading included, makes it need extraction again; its checks are kept by identity and re-sited. Each new check born failing must be resolved before you move on: propose the section again with the check corrected, edit the statement if the claim is stale, or retire it. The reply to a section is plain text: how many checks were kept, admitted, retired and ignored, each check born failing with what was seen and its fix, whether the status block was written, and how many sections still need verdicts; a refusal names the statements it is about. If the file changed since it was listed, list it again. Propose every section with needs_extraction. A NOTE is a source too: give `source_id` in place of `path` (and no `project`: the note knows it) and the same three shapes apply to the note's story: `source_id` alone lists its sections and statements; `source_id` + `section` + `verdicts` answers one. A note's checks are not corroborated (no commit wrote its statements; trust comes from the birth read) and no status block is written; the reply says how many of the story's statements are answered instead, its coverage, and `recall(source_id)` says it for any note that has been proposed. A statement you read and found nothing checkable in is answered with a reason, so it is recorded as read rather than never read.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string", "description": "Required to propose an instruction file; optional with source_id." },
                    "path": { "type": "string", "description": "One instruction file, repo-relative. Omit to list every instruction file's sections. Never with source_id." },
                    "source_id": { "type": "integer", "description": "A note, in place of path: its story is split into sections and statements and answered like a file. Exactly one of path and source_id for a section; neither lists the project's files." },
                    "section": { "type": "string", "description": "The section's hash from the listing. With verdicts, submits them; omit to list." },
                    "verdicts": {
                        "type": "array",
                        "description": "One per statement of the section, by its index. Only with section.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "statement": { "type": "integer", "description": "The statement's index in the section's `statements`." },
                                "checks": { "type": "array", "items": { "type": "object" }, "description": "Any number: a statement that says two things gets two checks." },
                                "covers": { "type": "string", "enum": ["full", "partial", "existence"], "description": "Required with checks: whether the statement could become false while every check still holds." },
                                "gap": { "type": "string", "description": "With covers partial: one sentence naming what the checks do not read." },
                                "ambiguous": { "type": "string" },
                                "reason": { "type": "string", "enum": ["structural", "example", "conditional", "uncheckable"], "description": "Why a statement with no checks and no rewrite yields none." },
                                "why": { "type": "string", "description": "With reason uncheckable: what no reader can see, in a few words." }
                            },
                            "required": ["statement"]
                        }
                    }
                },
                "required": []
            }
        }),
        json!({
            "name": "report",
            "description": "Hand back a reply you obtained for a check: the only thing you supply. crag stamps the lane, the world and the grade itself; you never state where the reply came from. Use for a `judged` check: after running the `command` its spec names, or making the judgment it asks for; pass `holds` with it. Replies in one plain sentence: what your answer makes the check, and when it was recorded.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "check_id": { "type": "integer" },
                    "reply": { "type": "string", "description": "What came back, verbatim." },
                    "holds": { "type": "boolean", "description": "True when what you found satisfies the claim, false when it does not; omit if you only observed and did not judge." }
                },
                "required": ["check_id", "reply"]
            }
        }),
        json!({
            "name": "retire",
            "description": "Declare a check is no longer a question worth repeating. No reason, no verdict: it means only that this question should stop being asked. History stays, in full, forever. The same for a note's check and an instruction file's: a retired file check is not admitted again when its line is next proposed, and leaves the status block. Replies in one plain sentence: retired, or already retired.",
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

    let Some((route, _)) = crate::daemon::CALLS.iter().find(|(_, call)| *call == name) else {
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
/// from the daemon's JSON ([`crag_core::text`]), except `propose`'s listing,
/// which stays JSON because the agent answers it field by field.
fn render(tool: &str, args: &Value, body: &Value, ok: bool) -> String {
    use crag_core::text;
    let given = |k: &str| args.get(k).is_some_and(|v| !v.is_null());
    let listing = !given("section") && args["verdicts"].as_array().is_none_or(|v| v.is_empty());
    match (tool, ok) {
        (_, false) => text::refused(body),
        ("propose", true) if listing => text::listing(body).to_string(),
        ("propose", true) => text::proposed(body),
        ("recall", true) if given("check_id") => text::check(body),
        ("recall", true) if given("source_id") => text::whole_note(body),
        ("recall", true) => text::recall_hits(body),
        ("save", true) => text::saved(body),
        ("report", true) => text::reported(body),
        ("retire", true) => text::retired(body),
        _ => body.to_string(),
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
        // §5 grows. This test's own job is narrower: both calls answer
        // without ever reaching the daemon at an address nothing listens on.
        assert!(names.contains(&"save"), "tools/list returned nothing real");
    }

    #[test]
    fn the_agent_surface_is_exactly_the_daemons_five_calls() {
        // The tools ARE the daemon's calls, in the daemon's order. The daemon
        // also serves /health, /first-prompt and /touch: one asks which
        // ledger is open, the others are the hooks' write paths, and none is
        // a thing an agent may call.
        let names: Vec<String> = tool_defs()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        let calls: Vec<String> = crate::daemon::CALLS
            .iter()
            .map(|(_, c)| c.to_string())
            .collect();
        assert_eq!(names, calls);
        assert_eq!(names, ["save", "recall", "propose", "report", "retire"]);
    }

    #[test]
    fn a_reply_is_plain_text_and_only_the_propose_listing_is_json() {
        let hits = json!({ "ok": true, "query": "port", "project": "crag", "hits": [] });
        assert_eq!(
            render("recall", &json!({ "query": "port" }), &hits, true),
            "Nothing matches \"port\" in crag."
        );
        let retired = json!({ "ok": true, "check_id": 4, "retired": true });
        assert_eq!(
            render("retire", &json!({ "check_id": 4 }), &retired, true),
            "Check 4 retired."
        );
        let listing = json!({ "ok": true, "files": [{ "path": "AGENTS.md", "sections": [] }] });
        let text = render("propose", &json!({ "project": "crag" }), &listing, true);
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            parsed,
            json!({ "files": [{ "path": "AGENTS.md", "sections": [] }] })
        );
        let refused = json!({ "ok": false, "error": "source 9 does not exist" });
        assert_eq!(
            render("save", &json!({ "source_id": 9 }), &refused, false),
            "source 9 does not exist."
        );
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
    fn every_tool_declares_an_object_schema_and_says_what_its_switch_does() {
        for t in tool_defs() {
            assert!(t["inputSchema"]["type"] == "object");
            assert!(t["inputSchema"]["required"].is_array());
            assert!(t["description"].as_str().is_some_and(|d| d.len() > 20));
        }
        // `save`, `recall` and `propose` each take an optional argument that
        // changes what the call does; the description must say so where the
        // model reads it.
        let by_name = |name: &str| tool_defs().into_iter().find(|t| t["name"] == name).unwrap();
        let save = by_name("save");
        assert!(save["description"].as_str().unwrap().contains("source_id"));
        assert!(
            save["inputSchema"]["properties"]["checks"]["items"]["properties"]["replaces"]
                .is_object()
        );
        let recall = by_name("recall");
        assert!(recall["description"].as_str().unwrap().contains("check_id"));
        let propose = by_name("propose");
        let d = propose["description"].as_str().unwrap();
        assert!(d.contains("No `path`") && d.contains("`path` only") && d.contains("verdicts"));
        for reason in ["structural", "example", "conditional", "uncheckable"] {
            assert!(d.contains(&format!("`{reason}`: ")), "{reason}");
        }
        let verdict = &propose["inputSchema"]["properties"]["verdicts"]["items"]["properties"];
        assert_eq!(verdict["reason"]["enum"].as_array().unwrap().len(), 4);
        assert!(verdict["why"].is_object());
        // `project` is needed for a file and not for a note, so the schema
        // requires neither; the daemon says which is missing.
        assert_eq!(propose["inputSchema"]["required"], json!([]));
        assert!(propose["inputSchema"]["properties"]["source_id"].is_object());
        assert!(d.contains("coverage"));
        assert!(d.contains("plain text"));
        // What comes back is said where the model reads it.
        for tool in ["save", "recall", "report", "retire"] {
            let said = by_name(tool)["description"].as_str().unwrap().to_string();
            assert!(said.contains("plain"), "{tool}: {said}");
        }
        // The adequacy sentences the agent answers `covers` by, verbatim.
        for sentence in [
            "One verdict per statement; a statement that says two things gets two checks.",
            "A check reads an observation, it never proves the sentence: say with `covers` \
             whether the statement could become false while every check still holds, and name \
             the gap when it could.",
            "A file existing proves nothing about its contents: a statement about contents \
             gets file_contains or config_key, a statement about a command gets judged with \
             that command, a statement about a URL gets http.",
        ] {
            assert!(d.contains(sentence), "{sentence}");
        }
        for kind in ["`list_item`", "`sentence`", "`command`", "`table_row`"] {
            assert!(d.contains(kind), "{kind}");
        }
        assert_eq!(
            verdict["covers"]["enum"],
            json!(["full", "partial", "existence"])
        );
        assert!(verdict["gap"].is_object());
    }

    #[test]
    fn one_kind_is_answered_by_the_agent_and_its_text_says_how() {
        let text = serde_json::to_string(&tool_defs()).unwrap();
        // `judged` is the one agent-answered kind; the name it replaced and
        // the derived index key are never the agent's to see.
        assert!(!text.contains("command_output"), "{text}");
        assert!(!text.contains("substrate"), "{text}");
        assert!(text.contains("judged {every_days?, command?}"));
        assert!(text.contains("REQUIRED for judged, and only for judged"));
    }

    #[test]
    fn save_and_propose_name_every_spec_field_a_reader_takes() {
        let by_name = |name: &str| tool_defs().into_iter().find(|t| t["name"] == name).unwrap();
        let save = by_name("save");
        let save_spec = save["inputSchema"]["properties"]["checks"]["items"]["properties"]["spec"]
            ["description"]
            .as_str()
            .unwrap()
            .to_string();
        let propose = by_name("propose")["description"]
            .as_str()
            .unwrap()
            .to_string();
        // Each kind's clause runs from `<kind> {` to the next `;`; every field
        // its reader takes must appear in it as a word.
        let kinds = "path file_contains config_key git_history port http session judged";
        for name in kinds.split(' ') {
            let kind = crag_core::spec::Kind::parse(name).unwrap();
            for (tool, text) in [("save", &save_spec), ("propose", &propose)] {
                let at = text
                    .find(&format!("{name} {{"))
                    .unwrap_or_else(|| panic!("{tool} never describes {name}"));
                let clause = &text[at..];
                let clause = &clause[..clause.find(';').unwrap_or(clause.len())];
                let words: Vec<&str> = clause
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .collect();
                for field in crag_core::spec::fields(kind) {
                    assert!(
                        words.contains(field),
                        "{tool}: {name} does not name `{field}` in {clause:?}"
                    );
                }
            }
        }
        for field in crag_core::spec::COMMON_FIELDS {
            for (tool, text) in [("save", &save_spec), ("propose", &propose)] {
                assert!(text.contains(&format!("`{field}")), "{tool}: `{field}`");
            }
        }
        assert!(propose.contains("born failing"));
        assert!(save["description"]
            .as_str()
            .unwrap()
            .contains("born failing"));
    }
}
