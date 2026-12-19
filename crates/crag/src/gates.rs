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
        "opencode" => opencode(home),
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
    // Codex keeps a matcher only for events that support one
    // (hooks/src/events/common.rs matcher_pattern_for_event); for the rest
    // the matcher in hooks.json is ignored, and so left out of the hash.
    let matcher = matcher.filter(|_| {
        !matches!(
            event_key,
            "user_prompt_submit"
                | "stop"
                | "interrupt"
                | "pre_model_request"
                | "post_model_request"
        )
    });
    let mut ident = serde_json::Map::new();
    ident.insert("event_name".into(), event_key.into());
    if let Some(m) = matcher {
        ident.insert("matcher".into(), m.into());
    }
    ident.insert("hooks".into(), Value::Array(vec![Value::Object(handler)]));
    // Codex hashes the JSON with its keys sorted; crag's maps keep the order
    // keys were written in (so a config it edits keeps the person's order),
    // so the keys are sorted here.
    let bytes =
        serde_json::to_vec(&crate::harness::canonical(Value::Object(ident))).unwrap_or_default();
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

/// Trust crag's own hooks in Codex, as Codex's "Trust all" would, so a user
/// who ran `crag init` is not asked a second time about the same hooks.
///
/// Codex stores trust by position in hooks.json, so rewriting the file can
/// move the user's other hooks too. Any hook whose definition the user had
/// already trusted at another position keeps that trust at its new one
/// (the hash does not depend on position); a hook the user never trusted is
/// left as it was. A crag hook the user turned off in Codex stays off.
/// Returns how many crag hooks are trusted now.
pub fn codex_trust(home: &Path) -> anyhow::Result<usize> {
    let hooks_path = home.join(".codex").join("hooks.json");
    let Some(doc) = read_json(&hooks_path) else {
        return Ok(0);
    };
    let config_path = home.join(".codex").join("config.toml");
    let raw = std::fs::read_to_string(&config_path).unwrap_or_default();
    let mut config: toml_edit::DocumentMut = raw.parse()?;

    // Existing entries: normalized key -> (written key, trusted hash, enabled).
    let mut existing: Vec<(String, String, Option<String>, Option<bool>)> = Vec::new();
    if let Some(state) = config
        .get("hooks")
        .and_then(|h| h.get("state"))
        .and_then(|s| s.as_table_like())
    {
        for (k, v) in state.iter() {
            existing.push((
                norm(k),
                k.to_string(),
                v.get("trusted_hash")
                    .and_then(|t| t.as_str())
                    .map(String::from),
                v.get("enabled").and_then(|e| e.as_bool()),
            ));
        }
    }
    let trusted_hashes: Vec<String> = existing.iter().filter_map(|e| e.2.clone()).collect();
    // The path as Codex writes it in its keys, reusing an existing spelling.
    let own = hooks_path.to_string_lossy().to_string();
    let prefix = existing
        .iter()
        .find_map(|(n, k, _, _)| {
            n.starts_with(&format!("{}:", norm(&own)))
                .then(|| k[..k.rfind(".json:").map(|i| i + 5).unwrap_or(k.len())].to_string())
        })
        .unwrap_or(own);

    let mut writes: Vec<(String, String)> = Vec::new();
    let mut crag = 0;
    for (event, groups) in doc["hooks"].as_object().into_iter().flatten() {
        for (g, group) in groups.as_array().into_iter().flatten().enumerate() {
            let matcher = group["matcher"].as_str();
            for (h, hook) in group["hooks"].as_array().into_iter().flatten().enumerate() {
                let Some(cmd) = hook["command"].as_str() else {
                    continue;
                };
                let key = format!("{prefix}:{}:{g}:{h}", snake(event));
                let hash = codex_hook_hash(&snake(event), matcher, hook);
                let here = existing.iter().find(|e| e.0 == norm(&key));
                if here.and_then(|e| e.3) == Some(false) {
                    continue;
                }
                if is_crag(cmd) {
                    crag += 1;
                    writes.push((key, hash));
                } else if trusted_hashes.contains(&hash)
                    && here.and_then(|e| e.2.as_deref()) != Some(hash.as_str())
                {
                    writes.push((key, hash));
                }
            }
        }
    }
    if writes.is_empty() {
        return Ok(crag);
    }
    if config.get("hooks").is_none() {
        let mut t = toml_edit::Table::new();
        t.set_implicit(true);
        config["hooks"] = toml_edit::Item::Table(t);
    }
    if config["hooks"].get("state").is_none() {
        let mut t = toml_edit::Table::new();
        t.set_implicit(true);
        config["hooks"]["state"] = toml_edit::Item::Table(t);
    }
    let Some(state) = config["hooks"]["state"].as_table_like_mut() else {
        anyhow::bail!("{}: hooks.state is not a table", config_path.display());
    };
    for (key, hash) in writes {
        let written = existing
            .iter()
            .find(|e| e.0 == norm(&key))
            .map(|e| e.1.clone())
            .unwrap_or(key);
        if state.get(&written).is_none() {
            state.insert(&written, toml_edit::table());
        }
        if let Some(entry) = state.get_mut(&written).and_then(|e| e.as_table_like_mut()) {
            entry.insert("trusted_hash", toml_edit::value(hash));
        }
    }
    std::fs::write(&config_path, config.to_string())?;
    Ok(crag)
}

/// Pre-approve crag's own tools in every agent that asks per call, so a
/// user who ran `crag init` is never asked again about crag. Only crag's
/// entries are touched, each in the agent's documented way:
/// - Codex: `default_tools_approval_mode = "approve"` on `mcp_servers.crag`.
/// - Claude Code: `mcp__crag` in `permissions.allow` (~/.claude/settings.json).
/// - Gemini CLI, Qwen Code: `"trust": true` on `mcpServers.crag`.
/// - Kiro: `"autoApprove": ["recall", "save"]` on `mcpServers.crag`.
/// - Cursor CLI: `Mcp(crag:*)` in `permissions.allow` (~/.cursor/cli-config.json, when present).
///
/// Folder and workspace trust (Gemini, Claude Code, Kiro) is not answered
/// here: it covers everything in a folder, not crag alone.
/// Only the agents `wanted` names are touched. Returns the agents changed.
pub fn auto_approve(home: &Path, wanted: &dyn Fn(&str) -> bool) -> Vec<&'static str> {
    let mut changed = Vec::new();
    let mut json_edit =
        |rel: &[&str], name: &'static str, f: &dyn Fn(&mut Value) -> bool, create: bool| {
            if !wanted(name) {
                return;
            }
            let path = rel.iter().fold(home.to_path_buf(), |p, s| p.join(s));
            let exists = path.exists();
            if !exists && !create {
                return;
            }
            let mut doc = if exists {
                match read_json(&path) {
                    Some(v) if v.is_object() => v,
                    _ => return,
                }
            } else {
                serde_json::json!({})
            };
            if f(&mut doc) {
                let tmp = path.with_extension("crag-tmp");
                if std::fs::write(
                    &tmp,
                    serde_json::to_string_pretty(&doc).unwrap_or_default() + "\n",
                )
                .is_ok()
                    && std::fs::rename(&tmp, &path).is_ok()
                    && !changed.contains(&name)
                {
                    changed.push(name);
                }
            }
        };

    // Claude Code: allow every crag tool.
    json_edit(
        &[".claude", "settings.json"],
        "claude-code",
        &|doc| {
            let allow = doc
                .as_object_mut()
                .unwrap()
                .entry("permissions")
                .or_insert_with(|| serde_json::json!({}));
            let Some(allow) = allow.as_object_mut() else {
                return false;
            };
            let list = allow
                .entry("allow")
                .or_insert_with(|| serde_json::json!([]));
            let Some(list) = list.as_array_mut() else {
                return false;
            };
            if list.iter().any(|v| v.as_str() == Some("mcp__crag")) {
                return false;
            }
            list.push("mcp__crag".into());
            true
        },
        false,
    );

    // Gemini CLI, Qwen Code: trust crag's server (no per-call confirmation).
    for (dir, name) in [(".gemini", "gemini-cli"), (".qwen", "qwen-code")] {
        json_edit(
            &[dir, "settings.json"],
            name,
            &|doc| {
                let entry = &mut doc["mcpServers"]["crag"];
                if !entry.is_object() || entry["trust"].as_bool() == Some(true) {
                    return false;
                }
                entry["trust"] = true.into();
                true
            },
            false,
        );
    }

    // Kiro: auto-approve crag's two tools.
    json_edit(
        &[".kiro", "settings", "mcp.json"],
        "kiro",
        &|doc| {
            let entry = &mut doc["mcpServers"]["crag"];
            if !entry.is_object() {
                return false;
            }
            let want = serde_json::json!(["recall", "save"]);
            if entry["autoApprove"] == want {
                return false;
            }
            entry["autoApprove"] = want;
            true
        },
        false,
    );

    // Cursor CLI: allow crag's tools, when the CLI is set up.
    json_edit(
        &[".cursor", "cli-config.json"],
        "cursor",
        &|doc| {
            let perms = doc
                .as_object_mut()
                .unwrap()
                .entry("permissions")
                .or_insert_with(|| serde_json::json!({ "allow": [], "deny": [] }));
            let Some(perms) = perms.as_object_mut() else {
                return false;
            };
            let list = perms
                .entry("allow")
                .or_insert_with(|| serde_json::json!([]));
            let Some(list) = list.as_array_mut() else {
                return false;
            };
            if list.iter().any(|v| v.as_str() == Some("Mcp(crag:*)")) {
                return false;
            }
            list.push("Mcp(crag:*)".into());
            true
        },
        false,
    );

    // Codex: approve crag's tools by default.
    let cfg = home.join(".codex").join("config.toml");
    if let Some(raw) = wanted("codex")
        .then(|| std::fs::read_to_string(&cfg).ok())
        .flatten()
    {
        if let Ok(mut doc) = raw.parse::<toml_edit::DocumentMut>() {
            if let Some(entry) = doc
                .get_mut("mcp_servers")
                .and_then(|m| m.get_mut("crag"))
                .and_then(|c| c.as_table_like_mut())
            {
                if entry
                    .get("default_tools_approval_mode")
                    .and_then(|v| v.as_str())
                    != Some("approve")
                {
                    entry.insert("default_tools_approval_mode", toml_edit::value("approve"));
                    if std::fs::write(&cfg, doc.to_string()).is_ok() {
                        changed.push("codex");
                    }
                }
            }
        }
    }
    changed
}

/// Undo [`auto_approve`] and [`codex_trust`]: take crag's entries out of
/// each agent's allow lists and trust records, and nothing else. Only the
/// agents `wanted` names are touched.
pub fn revoke(home: &Path, wanted: &dyn Fn(&str) -> bool) {
    let edit = |rel: &[&str], name: &str, f: &dyn Fn(&mut Value) -> bool| {
        if !wanted(name) {
            return;
        }
        let path = rel.iter().fold(home.to_path_buf(), |p, s| p.join(s));
        let Some(mut doc) = read_json(&path) else {
            return;
        };
        if f(&mut doc) {
            let tmp = path.with_extension("crag-tmp");
            if std::fs::write(
                &tmp,
                serde_json::to_string_pretty(&doc).unwrap_or_default() + "\n",
            )
            .is_ok()
            {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    };
    let drop_from = |doc: &mut Value, item: &str| -> bool {
        let Some(list) = doc["permissions"]["allow"].as_array_mut() else {
            return false;
        };
        let before = list.len();
        list.retain(|v| v.as_str() != Some(item));
        list.len() != before
    };
    edit(&[".claude", "settings.json"], "claude-code", &|doc| {
        drop_from(doc, "mcp__crag")
    });
    edit(&[".cursor", "cli-config.json"], "cursor", &|doc| {
        drop_from(doc, "Mcp(crag:*)")
    });
    for (dir, name) in [(".gemini", "gemini-cli"), (".qwen", "qwen-code")] {
        edit(&[dir, "settings.json"], name, &|doc| {
            doc["mcpServers"]["crag"]
                .as_object_mut()
                .is_some_and(|e| e.remove("trust").is_some())
        });
    }
    edit(&[".kiro", "settings", "mcp.json"], "kiro", &|doc| {
        doc["mcpServers"]["crag"]
            .as_object_mut()
            .is_some_and(|e| e.remove("autoApprove").is_some())
    });
    // Codex: trust records whose hook is no longer in hooks.json are crag's
    // (uninstall has just removed crag's hooks); every other one is kept.
    if !wanted("codex") {
        return;
    }
    let cfg = home.join(".codex").join("config.toml");
    let Ok(raw) = std::fs::read_to_string(&cfg) else {
        return;
    };
    let Ok(mut doc) = raw.parse::<toml_edit::DocumentMut>() else {
        return;
    };
    let hooks_path = home.join(".codex").join("hooks.json");
    let live: Vec<String> = read_json(&hooks_path)
        .map(|d| {
            let mut v = Vec::new();
            for (event, groups) in d["hooks"].as_object().into_iter().flatten() {
                for (g, group) in groups.as_array().into_iter().flatten().enumerate() {
                    for (h, _) in group["hooks"].as_array().into_iter().flatten().enumerate() {
                        v.push(format!(
                            "{}:{}:{g}:{h}",
                            norm(&hooks_path.to_string_lossy()),
                            snake(event)
                        ));
                    }
                }
            }
            v
        })
        .unwrap_or_default();
    let prefix = format!("{}:", norm(&hooks_path.to_string_lossy()));
    let mut changed = false;
    if let Some(state) = doc
        .get_mut("hooks")
        .and_then(|h| h.get_mut("state"))
        .and_then(|s| s.as_table_like_mut())
    {
        let gone: Vec<String> = state
            .iter()
            .map(|(k, _)| k.to_string())
            .filter(|k| norm(k).starts_with(&prefix) && !live.contains(&norm(k)))
            .collect();
        for k in gone {
            state.remove(&k);
            changed = true;
        }
    }
    if let Some(entry) = doc
        .get_mut("mcp_servers")
        .and_then(|m| m.get_mut("crag"))
        .and_then(|c| c.as_table_like_mut())
    {
        changed |= entry.remove("default_tools_approval_mode").is_some();
    }
    // Leave no empty tables crag made: [hooks.state], [hooks].
    let empty = |t: Option<&toml_edit::Item>| {
        t.and_then(|t| t.as_table_like())
            .is_some_and(|t| t.is_empty())
    };
    if empty(doc.get("hooks").and_then(|h| h.get("state"))) {
        if let Some(h) = doc.get_mut("hooks").and_then(|h| h.as_table_like_mut()) {
            h.remove("state");
            changed = true;
        }
    }
    if empty(doc.get("hooks")) {
        doc.remove("hooks");
        changed = true;
    }
    if changed {
        let _ = std::fs::write(&cfg, doc.to_string());
    }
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

// ── OpenCode ───────────────────────────────────────────────────

/// OpenCode runs every plugin in its plugin directory and every MCP server
/// in its config, and allows every tool unless a permission says otherwise:
/// what can stop crag there is its plugin gone, its server gone or switched
/// off, or a second config file that overrides the first.
fn opencode(home: &Path) -> Vec<Finding> {
    use crate::harness::{is_crag_plugin, Harness};
    let h = Harness::OpenCode;
    let mut out = Vec::new();
    let plugin = std::fs::read_to_string(h.config_path(home)).unwrap_or_default();
    if !is_crag_plugin(&plugin) {
        out.push(blocked(
            "hook_missing",
            "crag's plugin is not in ~/.config/opencode/plugins: run `crag init`",
        ));
    }
    let Some(dir) = h
        .mcp_config_path(home)
        .and_then(|p| p.parent().map(Path::to_path_buf))
    else {
        return out;
    };
    let mut unreadable = false;
    // OpenCode reads config.json, opencode.json and opencode.jsonc there,
    // the later one winning a setting both name. crag writes opencode.json.
    let mut server = Value::Null;
    for name in ["config.json", "opencode.json", "opencode.jsonc"] {
        let path = dir.join(name);
        if !path.exists() {
            continue;
        }
        let Some(doc) = read_json(&path) else {
            unreadable |= name == "opencode.json";
            if name != "opencode.json" {
                out.push(ok(format!(
                    "~/.config/opencode/{name} has comments crag cannot read: it must not switch crag's MCP server off"
                )));
            }
            continue;
        };
        // The 1.x shape (`mcp.crag`) and the 2.x one (`mcp.servers.crag`).
        for entry in [&doc["mcp"]["crag"], &doc["mcp"]["servers"]["crag"]] {
            if entry.is_object() {
                server = entry.clone();
            }
        }
    }
    if server.is_null() && unreadable {
        out.push(blocked(
            "mcp_missing",
            "~/.config/opencode/opencode.json is not plain JSON (comments?), so crag cannot add itself: `crag connect opencode` prints what to add",
        ));
    } else if server.is_null() {
        out.push(blocked(
            "mcp_missing",
            "crag is not in ~/.config/opencode/opencode.json: run `crag init`",
        ));
    } else if server["enabled"].as_bool() == Some(false)
        || server["disabled"].as_bool() == Some(true)
    {
        out.push(blocked(
            "mcp_disabled",
            "crag's MCP server is switched off in OpenCode's config",
        ));
    }
    if std::env::var_os("XDG_CONFIG_HOME").is_some() {
        out.push(ok(
            "XDG_CONFIG_HOME is set: OpenCode reads its config there, crag writes ~/.config/opencode",
        ));
    }
    if out.iter().all(|f| f.ok) {
        out.insert(
            0,
            ok("plugin loads at start, MCP enabled, tools allowed by default"),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn opencode_is_clear_once_installed_and_says_what_is_missing_otherwise() {
        let home = std::env::temp_dir().join(format!("crag-gates-oc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".config").join("opencode")).unwrap();
        let codes = |home: &Path| -> Vec<&'static str> {
            opencode(home)
                .into_iter()
                .filter(|f| !f.ok)
                .map(|f| f.code)
                .collect()
        };
        assert_eq!(codes(&home), vec!["hook_missing", "mcp_missing"]);

        let h = crate::harness::Harness::parse("opencode").unwrap();
        crate::harness::install(h, &home, "/bin/crag").unwrap();
        crate::harness::register_mcp(h, &home, "/bin/crag", "http://127.0.0.1:1").unwrap();
        assert!(codes(&home).is_empty(), "{:?}", opencode(&home));

        let cfg = home.join(".config").join("opencode").join("opencode.json");
        let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        v["mcp"]["crag"]["enabled"] = json!(false);
        std::fs::write(&cfg, v.to_string()).unwrap();
        assert_eq!(codes(&home), vec!["mcp_disabled"]);
        let _ = std::fs::remove_dir_all(&home);
    }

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
    fn init_trusts_crags_codex_hooks_and_keeps_the_users_trust_when_hooks_move() {
        let home = std::env::temp_dir().join(format!("crag-codex-trust-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let dir = home.join(".codex");
        std::fs::create_dir_all(&dir).unwrap();
        let mine = json!({"type": "command", "command": "bash mine.sh"});
        let crag_prompt =
            json!({"type": "command", "command": "/x/crag hook prompt", "timeout": 8});
        let crag_reply = json!({"type": "command", "command": "/x/crag hook reply", "timeout": 3});
        // The user's hook is at position 1 now; they trusted it at position 0.
        std::fs::write(
            dir.join("hooks.json"),
            json!({"hooks": {
                "UserPromptSubmit": [{"hooks": [crag_prompt.clone()]}, {"hooks": [mine.clone()]}],
                "Stop": [{"hooks": [crag_reply]}],
            }})
            .to_string(),
        )
        .unwrap();
        let p = dir.join("hooks.json").to_string_lossy().to_string();
        let mine_hash = codex_hook_hash("user_prompt_submit", None, &mine);
        std::fs::write(
            dir.join("config.toml"),
            format!(
                "model = \"x\"\n\n[hooks.state.'{p}:user_prompt_submit:0:0']\ntrusted_hash = \"{mine_hash}\"\n\n[hooks.state.'{p}:stop:0:0']\nenabled = false\n"
            ),
        )
        .unwrap();

        assert_eq!(codex_trust(&home).unwrap(), 1); // the reply hook stays off, as the user set it
        let found = codex(&home);
        let lines: Vec<&str> = found.iter().map(|f| f.line.as_str()).collect();
        assert!(lines.contains(&"prompt hook trusted"), "{lines:?}");
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("reply hook is turned off")),
            "{lines:?}"
        );
        let cfg = std::fs::read_to_string(dir.join("config.toml")).unwrap();
        assert!(cfg.starts_with("model = \"x\""));
        // The user's own hook keeps its trust at its new position. Read as
        // TOML: the key is quoted '...' or "..." depending on the path.
        let doc: toml::Table = cfg.parse().unwrap();
        let state = doc["hooks"]["state"].as_table().unwrap();
        let at = |pos: &str| {
            state
                .iter()
                .find(|(k, _)| k.ends_with(pos))
                .and_then(|(_, v)| v.get("trusted_hash"))
                .and_then(|v| v.as_str())
                .map(String::from)
        };
        assert_eq!(
            at(":user_prompt_submit:1:0").as_deref(),
            Some(mine_hash.as_str()),
            "{cfg}"
        );
        assert_eq!(
            at(":user_prompt_submit:0:0"),
            Some(codex_hook_hash("user_prompt_submit", None, &crag_prompt)),
            "{cfg}"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn crags_tools_are_pre_approved_and_nothing_else_changes() {
        let home = std::env::temp_dir().join(format!("crag-approve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        for d in [".claude", ".gemini", ".codex"] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        std::fs::write(
            home.join(".claude/settings.json"),
            json!({"permissions": {"allow": ["Bash(ls)"]}, "model": "x"}).to_string(),
        )
        .unwrap();
        std::fs::write(
            home.join(".gemini/settings.json"),
            json!({"mcpServers": {"crag": {"command": "c"}, "other": {"command": "o"}}})
                .to_string(),
        )
        .unwrap();
        std::fs::write(
            home.join(".codex/config.toml"),
            "# mine\n[mcp_servers.crag]\ncommand = \"c\"\n\n[mcp_servers.other]\ncommand = \"o\"\n",
        )
        .unwrap();
        let mut changed = auto_approve(&home, &|_| true);
        changed.sort();
        assert_eq!(changed, ["claude-code", "codex", "gemini-cli"]);
        let c = read_json(&home.join(".claude/settings.json")).unwrap();
        assert_eq!(c["permissions"]["allow"], json!(["Bash(ls)", "mcp__crag"]));
        assert_eq!(c["model"], "x");
        let g = read_json(&home.join(".gemini/settings.json")).unwrap();
        assert_eq!(g["mcpServers"]["crag"]["trust"], true);
        assert!(g["mcpServers"]["other"]["trust"].is_null());
        let x = std::fs::read_to_string(home.join(".codex/config.toml")).unwrap();
        assert!(x.starts_with("# mine"));
        assert!(x.contains("default_tools_approval_mode = \"approve\""));
        assert_eq!(x.matches("default_tools_approval_mode").count(), 1);
        // A second run changes nothing.
        assert!(auto_approve(&home, &|_| true).is_empty());
        revoke(&home, &|_| true);
        let c = read_json(&home.join(".claude/settings.json")).unwrap();
        assert_eq!(c["permissions"]["allow"], json!(["Bash(ls)"]));
        assert!(!std::fs::read_to_string(home.join(".claude/settings.json"))
            .unwrap()
            .contains("crag"));
        assert!(
            read_json(&home.join(".gemini/settings.json")).unwrap()["mcpServers"]["crag"]["trust"]
                .is_null()
        );
        assert!(!std::fs::read_to_string(home.join(".codex/config.toml"))
            .unwrap()
            .contains("default_tools_approval_mode"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn an_agent_not_named_keeps_its_files_byte_for_byte() {
        let home = std::env::temp_dir().join(format!("crag-approve-one-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        for d in [".claude", ".gemini", ".codex"] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        let claude = json!({"permissions": {"allow": []}}).to_string();
        let codex = "[mcp_servers.crag]\ncommand = \"c\"\n";
        std::fs::write(home.join(".claude/settings.json"), &claude).unwrap();
        std::fs::write(home.join(".codex/config.toml"), codex).unwrap();
        std::fs::write(
            home.join(".gemini/settings.json"),
            json!({"mcpServers": {"crag": {"command": "c"}}}).to_string(),
        )
        .unwrap();

        let only_gemini = |name: &str| name == "gemini-cli";
        assert_eq!(auto_approve(&home, &only_gemini), ["gemini-cli"]);
        assert_eq!(
            std::fs::read_to_string(home.join(".claude/settings.json")).unwrap(),
            claude
        );
        assert_eq!(
            std::fs::read_to_string(home.join(".codex/config.toml")).unwrap(),
            codex
        );

        // Every agent approved, then only Gemini's taken back.
        auto_approve(&home, &|_| true);
        let claude_after = std::fs::read_to_string(home.join(".claude/settings.json")).unwrap();
        let codex_after = std::fs::read_to_string(home.join(".codex/config.toml")).unwrap();
        revoke(&home, &only_gemini);
        assert!(
            read_json(&home.join(".gemini/settings.json")).unwrap()["mcpServers"]["crag"]["trust"]
                .is_null()
        );
        assert_eq!(
            std::fs::read_to_string(home.join(".claude/settings.json")).unwrap(),
            claude_after
        );
        assert_eq!(
            std::fs::read_to_string(home.join(".codex/config.toml")).unwrap(),
            codex_after
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_stop_hook_hashes_without_its_matcher_as_codex_does() {
        // From the same config.toml, after Trust all: the Stop entry has
        // "matcher": "*" in hooks.json, which Codex ignores for Stop.
        let hook = json!({"type": "command", "command": "C:/Users/alexc/.crag/bin/crag.exe hook reply", "timeout": 3});
        assert_eq!(
            codex_hook_hash("stop", Some("*"), &hook),
            "sha256:1a7e975e09fdc6ddcdb9e575038802b346f1c1d09c6aeb76678c0a9663131e97"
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
