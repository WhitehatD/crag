//! Whether each agent will actually run crag: read from the agent's own
//! files, never guessed.
//!
//! Agents gate hooks and MCP servers in ways that fail silently. Codex runs
//! a hook only once the user trusted it, keyed by the hook's position and a
//! hash of its definition; Gemini CLI and Qwen Code skip hooks or MCP in
//! folders not trusted; several agents have a switch that turns every hook
//! off. Each check here reads the file where the agent keeps that decision,
//! in the format the agent's own source writes it, and reports what it
//! found. Where an agent keeps the decision somewhere not documented, the
//! check says so instead of guessing, and the hooks' observed runs (from the
//! ledger) are the evidence.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// One finding about one agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Whether crag runs as configured, as far as this check reads.
    pub ok: bool,
    /// What a report sends: one of [`CODES`], never a path or free text.
    pub code: &'static str,
    /// What `crag status` prints, paths included; stays on the machine.
    pub line: String,
}

/// Every code a report may carry, so the server can hold a strict schema.
pub const CODES: [&str; 11] = [
    "hook_untrusted",
    "hook_changed",
    "hook_off",
    "hooks_disabled",
    "managed_hooks_only",
    "hook_missing",
    "hook_shadowed",
    "mcp_missing",
    "mcp_disabled",
    "folder_untrusted",
    "folder_distrusted",
];

fn ok(line: impl Into<String>) -> Finding {
    Finding {
        ok: true,
        code: "ok",
        line: line.into(),
    }
}

fn blocked(code: &'static str, line: impl Into<String>) -> Finding {
    debug_assert!(CODES.contains(&code));
    Finding {
        ok: false,
        code,
        line: line.into(),
    }
}

/// What a report says about each connected agent: the code of everything
/// that stops crag there, counted. An agent with nothing in the way is sent
/// with no codes, which says it was checked and is clear.
pub fn report(home: &Path, harnesses: &[(&str, Vec<String>)]) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    for (name, folders) in harnesses {
        let mut codes = serde_json::Map::new();
        for f in check(name, home, folders).into_iter().filter(|f| !f.ok) {
            let n = codes.get(f.code).and_then(|v| v.as_u64()).unwrap_or(0);
            codes.insert(f.code.into(), (n + 1).into());
        }
        out.insert((*name).into(), serde_json::json!({ "blocked": codes }));
    }
    serde_json::Value::Object(out)
}

fn read_json(p: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
}

/// Whether a hook command is one of crag's.
fn is_crag(command: &str) -> bool {
    command.contains("crag") && command.contains(" hook ")
}

/// The checks for one agent, by crag's name for it. `folders` are the
/// working folders crag saw that agent in lately, for per-folder trust.
pub fn check(harness: &str, home: &Path, folders: &[String]) -> Vec<Finding> {
    match harness {
        "codex" => codex(home),
        "claude-code" => claude_code(home),
        "gemini-cli" => gemini_like(home, ".gemini", folders, true, "Gemini CLI"),
        "qwen-code" => gemini_like(home, ".qwen", folders, false, "Qwen Code"),
        "factory-droid" => droid(home),
        "grok-build" => grok(home),
        "copilot" => copilot(home),
        "kiro" => kiro(home),
        "cursor" => cursor(home),
        "devin" => vec![ok(
            "hooks come from ~/.claude/settings.json; Devin runs them in trusted workspaces",
        )],
        _ => Vec::new(),
    }
}

// ── Codex ──────────────────────────────────────────────────────

/// Codex's trust hash for one hook (codex-rs hooks/src/engine/discovery.rs
/// `hook_hash`, config/src/fingerprint.rs `version_for_toml`): SHA-256 of
/// the JSON, keys sorted, of {event_name, matcher?, hooks: [the handler,
/// normalized]}. A command handler normalizes to {type, command, timeout
/// (600 when unset), async}; an absent option is left out, as TOML has no
/// null.
pub fn codex_hook_hash(event_key: &str, matcher: Option<&str>, hook: &Value) -> String {
    let mut handler = serde_json::Map::new();
    handler.insert("type".into(), "command".into());
    handler.insert("command".into(), hook["command"].clone());
    handler.insert(
        "timeout".into(),
        hook["timeout"].as_u64().unwrap_or(600).max(1).into(),
    );
    handler.insert(
        "async".into(),
        hook["async"].as_bool().unwrap_or(false).into(),
    );
    for (k, v) in [
        ("statusMessage", "statusMessage"),
        ("onFailure", "onFailure"),
        ("additionalContextLimit", "additionalContextLimit"),
    ] {
        if !hook[k].is_null() {
            handler.insert(v.into(), hook[k].clone());
        }
    }
    let mut ident = serde_json::Map::new();
    ident.insert("event_name".into(), event_key.into());
    if let Some(m) = matcher {
        ident.insert("matcher".into(), m.into());
    }
    ident.insert("hooks".into(), Value::Array(vec![Value::Object(handler)]));
    // serde_json's Map is a BTreeMap here (no preserve_order), so keys are sorted.
    let bytes = serde_json::to_vec(&Value::Object(ident)).unwrap_or_default();
    let digest = Sha256::digest(bytes);
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256:{hex}")
}

/// "UserPromptSubmit" -> "user_prompt_submit".
fn snake(event: &str) -> String {
    let mut out = String::new();
    for (i, c) in event.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// A path as a comparable key: forward slashes, lowercase on Windows.
fn norm(p: &str) -> String {
    let s = p.replace('\\', "/");
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

fn codex(home: &Path) -> Vec<Finding> {
    let hooks_path = home.join(".codex").join("hooks.json");
    let Some(doc) = read_json(&hooks_path) else {
        return vec![blocked(
            "hook_missing",
            "no ~/.codex/hooks.json: run `crag init`",
        )];
    };
    let config: toml::Table = std::fs::read_to_string(home.join(".codex").join("config.toml"))
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or_default();
    // [hooks.state."<hooks.json path>:<event>:<group>:<handler>"]
    let states: Vec<(String, &toml::Table)> = config
        .get("hooks")
        .and_then(|h| h.get("state"))
        .and_then(|s| s.as_table())
        .map(|t| {
            t.iter()
                .filter_map(|(k, v)| v.as_table().map(|v| (norm(k), v)))
                .collect()
        })
        .unwrap_or_default();
    let prefix = norm(&hooks_path.to_string_lossy());
    let mut out = Vec::new();
    let Some(events) = doc["hooks"].as_object() else {
        return vec![blocked(
            "hook_missing",
            "~/.codex/hooks.json has no hooks: run `crag init`",
        )];
    };
    for (event, groups) in events {
        for (g, group) in groups.as_array().into_iter().flatten().enumerate() {
            let matcher = group["matcher"].as_str();
            for (h, hook) in group["hooks"].as_array().into_iter().flatten().enumerate() {
                let Some(cmd) = hook["command"].as_str() else {
                    continue;
                };
                if !is_crag(cmd) {
                    continue;
                }
                let moment = cmd.rsplit(' ').next().unwrap_or("?");
                let key = format!("{prefix}:{}:{g}:{h}", snake(event));
                let state = states.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
                let want = codex_hook_hash(&snake(event), matcher, hook);
                let trusted = state
                    .and_then(|s| s.get("trusted_hash"))
                    .and_then(|v| v.as_str());
                let disabled = state
                    .and_then(|s| s.get("enabled"))
                    .and_then(|v| v.as_bool())
                    == Some(false);
                out.push(if disabled {
                    blocked("hook_off", format!("{moment} hook is turned off in Codex (/hooks to turn it on)"))
                } else if trusted == Some(want.as_str()) {
                    ok(format!("{moment} hook trusted"))
                } else if trusted.is_some() {
                    blocked("hook_changed", format!(
                        "{moment} hook changed since you trusted it: Codex skips it until you review it (restart Codex, choose Trust all)"
                    ))
                } else {
                    blocked("hook_untrusted", format!(
                        "{moment} hook not trusted yet: Codex skips it until you do (restart Codex, choose Trust all)"
                    ))
                });
            }
        }
    }
    if out.is_empty() {
        out.push(blocked(
            "hook_missing",
            "no crag hook in ~/.codex/hooks.json: run `crag init`",
        ));
    }
    out
}

// ── Claude Code ────────────────────────────────────────────────

/// Managed settings, which outrank the user's (code.claude.com/docs/en/settings).
fn claude_managed() -> Option<Value> {
    let p = if cfg!(windows) {
        PathBuf::from(r"C:\Program Files\ClaudeCode\managed-settings.json")
    } else if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/ClaudeCode/managed-settings.json")
    } else {
        PathBuf::from("/etc/claude-code/managed-settings.json")
    };
    read_json(&p)
}

fn claude_code(home: &Path) -> Vec<Finding> {
    let mut out = Vec::new();
    let settings = read_json(&home.join(".claude").join("settings.json")).unwrap_or(Value::Null);
    if settings["disableAllHooks"].as_bool() == Some(true) {
        out.push(blocked(
            "hooks_disabled",
            "disableAllHooks is on in ~/.claude/settings.json: no hook runs",
        ));
    }
    if let Some(m) = claude_managed() {
        if m["disableAllHooks"].as_bool() == Some(true) {
            out.push(blocked(
                "hooks_disabled",
                "managed settings turn every hook off",
            ));
        }
        if m["allowManagedHooksOnly"].as_bool() == Some(true) {
            out.push(blocked(
                "managed_hooks_only",
                "managed settings allow only managed hooks: crag's are skipped",
            ));
        }
    }
    let state = read_json(&home.join(".claude.json")).unwrap_or(Value::Null);
    if state["mcpServers"]["crag"].is_null() {
        out.push(blocked(
            "mcp_missing",
            "crag is not in ~/.claude.json mcpServers: run `crag init`",
        ));
    }
    if out.is_empty() {
        out.push(ok(
            "hooks on, MCP registered; a folder's trust dialog must be accepted (declining exits)",
        ));
    }
    out
}

// ── Gemini CLI and Qwen Code ───────────────────────────────────

/// How a folder stands in a trustedFolders.json: the most specific rule
/// that covers it. TRUST_PARENT on a path trusts that path's parent.
pub fn folder_trusted(rules: &serde_json::Map<String, Value>, folder: &str) -> Option<bool> {
    let f = norm(folder);
    let mut best: Option<(usize, bool)> = None;
    for (path, rule) in rules {
        let p = norm(path);
        let (root, trust) = match rule.as_str() {
            Some("TRUST_FOLDER") => (p, true),
            Some("TRUST_PARENT") => (
                p.rsplit_once('/')
                    .map(|(parent, _)| parent.to_string())
                    .unwrap_or(p),
                true,
            ),
            Some("DO_NOT_TRUST") => (p, false),
            _ => continue,
        };
        if (f == root || f.starts_with(&format!("{root}/")))
            && best.is_none_or(|(len, _)| root.len() >= len)
        {
            best = Some((root.len(), trust));
        }
    }
    best.map(|(_, t)| t)
}

fn gemini_like(
    home: &Path,
    dir: &str,
    folders: &[String],
    trust_default: bool,
    name: &str,
) -> Vec<Finding> {
    let mut out = Vec::new();
    let settings = read_json(&home.join(dir).join("settings.json")).unwrap_or(Value::Null);
    if settings["hooksConfig"]["enabled"].as_bool() == Some(false) {
        out.push(blocked(
            "hooks_disabled",
            format!("hooks are turned off (hooksConfig.enabled) in ~/{dir}/settings.json"),
        ));
    }
    if settings["disableAllHooks"].as_bool() == Some(true) {
        out.push(blocked(
            "hooks_disabled",
            format!("disableAllHooks is on in ~/{dir}/settings.json"),
        ));
    }
    if settings["mcpServers"]["crag"].is_null() {
        out.push(blocked(
            "mcp_missing",
            format!("crag is not in ~/{dir}/settings.json mcpServers: run `crag init`"),
        ));
    }
    let trust_on = settings["security"]["folderTrust"]["enabled"]
        .as_bool()
        .unwrap_or(trust_default);
    if trust_on {
        let rules = read_json(&home.join(dir).join("trustedFolders.json"))
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        // Gemini skips hooks and MCP in untrusted folders; Qwen skips MCP.
        let what = if dir == ".gemini" {
            "hooks and MCP"
        } else {
            "MCP"
        };
        for (path, rule) in &rules {
            if rule.as_str() == Some("DO_NOT_TRUST") {
                out.push(blocked(
                    "folder_distrusted",
                    format!("{path}: marked Don't trust, so {name} runs no crag {what} there"),
                ));
            }
        }
        for f in folders {
            if folder_trusted(&rules, f).is_none() {
                out.push(blocked("folder_untrusted", format!(
                    "{f}: no trust decision yet; {name} runs no crag {what} there until you trust it"
                )));
            }
        }
    }
    if out.is_empty() {
        out.push(ok(if trust_on {
            "hooks on, MCP registered, recent folders trusted"
        } else {
            "hooks on, MCP registered, folder trust off"
        }));
    }
    out
}

// ── Factory Droid ──────────────────────────────────────────────

fn droid(home: &Path) -> Vec<Finding> {
    let mut out = Vec::new();
    let dir = home.join(".factory");
    let settings = read_json(&dir.join("settings.json")).unwrap_or(Value::Null);
    if settings["hooksDisabled"].as_bool() == Some(true) {
        out.push(blocked(
            "hooks_disabled",
            "hooksDisabled is on in ~/.factory/settings.json",
        ));
    }
    // An event defined in ~/.factory/hooks.json replaces the same event in
    // settings.json, where crag writes its hooks.
    if let Some(over) = read_json(&dir.join("hooks.json")) {
        let events = over["hooks"].as_object().or(over.as_object());
        for (event, groups) in events.into_iter().flatten() {
            let has_crag = groups
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|g| g["hooks"].as_array().into_iter().flatten())
                .any(|h| h["command"].as_str().is_some_and(is_crag));
            if !has_crag && !settings["hooks"][event].is_null() {
                out.push(blocked("hook_shadowed", format!(
                    "~/.factory/hooks.json defines {event}, which replaces crag's {event} hook in settings.json"
                )));
            }
        }
    }
    let mcp = read_json(&dir.join("mcp.json")).unwrap_or(Value::Null);
    if mcp["mcpServers"]["crag"]["disabled"].as_bool() == Some(true) {
        out.push(blocked(
            "mcp_disabled",
            "crag's MCP server is disabled in ~/.factory/mcp.json",
        ));
    }
    if out.is_empty() {
        out.push(ok("hooks on, MCP enabled"));
    }
    out
}

// ── Grok Build ─────────────────────────────────────────────────

fn grok(home: &Path) -> Vec<Finding> {
    let mut out = Vec::new();
    let dir = home.join(".grok");
    if let Ok(list) = std::fs::read_to_string(dir.join("disabled-hooks")) {
        if list.lines().any(|l| l.trim().contains("crag")) {
            out.push(blocked(
                "hook_off",
                "crag's hooks are listed in ~/.grok/disabled-hooks",
            ));
        }
    }
    let config: toml::Table = std::fs::read_to_string(dir.join("config.toml"))
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or_default();
    let off = config
        .get("disabled_mcp_servers")
        .and_then(|v| v.as_array())
        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some("crag")));
    if off
        || config
            .get("mcp_servers")
            .and_then(|m| m.get("crag"))
            .and_then(|c| c.get("enabled"))
            .and_then(|e| e.as_bool())
            == Some(false)
    {
        out.push(blocked(
            "mcp_disabled",
            "crag's MCP server is disabled in ~/.grok/config.toml",
        ));
    }
    if out.is_empty() {
        out.push(ok("hooks on, MCP enabled"));
    }
    out
}

// ── Copilot CLI ────────────────────────────────────────────────

fn copilot(home: &Path) -> Vec<Finding> {
    let mut out = Vec::new();
    let config = read_json(&home.join(".copilot").join("config.json")).unwrap_or(Value::Null);
    if config["disableAllHooks"].as_bool() == Some(true) {
        out.push(blocked(
            "hooks_disabled",
            "disableAllHooks is on in ~/.copilot/config.json",
        ));
    }
    out.push(ok(
        "hooks load without approval; each crag tool call asks unless allowed (`--allow-tool 'crag'`)",
    ));
    out
}

// ── Kiro ───────────────────────────────────────────────────────

fn kiro(home: &Path) -> Vec<Finding> {
    let doc = read_json(&home.join(".kiro").join("hooks").join("crag.json")).unwrap_or(Value::Null);
    let off: Vec<&str> = doc["hooks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|h| h["enabled"].as_bool() == Some(false))
        .filter_map(|h| h["name"].as_str())
        .collect();
    if off.is_empty() {
        vec![ok(
            "hooks enabled; Kiro runs them only in a trusted workspace",
        )]
    } else {
        vec![blocked(
            "hook_off",
            format!("turned off in ~/.kiro/hooks/crag.json: {}", off.join(", ")),
        )]
    }
}

// ── Cursor ─────────────────────────────────────────────────────

fn cursor(home: &Path) -> Vec<Finding> {
    let mut out = Vec::new();
    let mcp = read_json(&home.join(".cursor").join("mcp.json")).unwrap_or(Value::Null);
    let server = &mcp["mcpServers"]["crag"];
    if server.is_null() {
        out.push(blocked(
            "mcp_missing",
            "crag is not in ~/.cursor/mcp.json: run `crag init`",
        ));
    } else if server["disabled"].as_bool() == Some(true) {
        out.push(blocked(
            "mcp_disabled",
            "crag's MCP server is disabled in ~/.cursor/mcp.json",
        ));
    } else {
        // Cursor keeps whether a server is switched on in its own app
        // database, not in a file crag can read: the saves below are the proof.
        out.push(ok(
            "MCP registered; Cursor asks once before using it (allow crag)",
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_codex_hash_matches_what_codex_wrote_for_a_trusted_hook() {
        // Taken from a real ~/.codex/config.toml after "Trust all" in Codex 0.167.
        let hook = json!({"type": "command", "command": "C:/Users/alexc/.crag/bin/crag.exe hook prompt", "timeout": 8});
        assert_eq!(
            codex_hook_hash("user_prompt_submit", None, &hook),
            "sha256:d7124eb2021dc6f1986957c697e035b33ece595e45ad0467a74b5a4fb1fe56fe"
        );
    }

    #[test]
    fn events_become_codex_keys() {
        assert_eq!(snake("UserPromptSubmit"), "user_prompt_submit");
        assert_eq!(snake("PostToolUse"), "post_tool_use");
        assert_eq!(snake("Stop"), "stop");
    }

    #[test]
    fn the_most_specific_trust_rule_wins() {
        let rules = json!({
            "/home/a": "TRUST_FOLDER",
            "/home/a/secret": "DO_NOT_TRUST",
            "/work/repo/sub": "TRUST_PARENT",
        });
        let r = rules.as_object().unwrap();
        assert_eq!(folder_trusted(r, "/home/a/project"), Some(true));
        assert_eq!(folder_trusted(r, "/home/a/secret/x"), Some(false));
        assert_eq!(folder_trusted(r, "/work/repo/other"), Some(true));
        assert_eq!(folder_trusted(r, "/elsewhere"), None);
    }
}
