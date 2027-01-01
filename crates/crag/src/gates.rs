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

use crate::edit::{self, Doc, Toml};
use crate::harness::Harness;
use serde_json::{json, Value};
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

/// A settings file as the agent reads it, comments and all.
fn read_json(p: &Path) -> Option<Value> {
    edit::parse(&std::fs::read_to_string(p).ok()?).ok()
}

/// A TOML settings file; empty when it is not there or cannot be read.
fn read_toml(p: &Path) -> toml::Table {
    let text = std::fs::read_to_string(p).unwrap_or_default();
    text.parse().unwrap_or_default()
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
        "gemini-cli" => gemini_like(home, Harness::GeminiCli, folders, true),
        "qwen-code" => gemini_like(home, Harness::QwenCode, folders, false),
        "factory-droid" => droid(home),
        "grok-build" => grok(home),
        "copilot" => copilot(home),
        "kiro" => kiro(home),
        "cursor" => cursor(home),
        "opencode" => opencode(home),
        "devin" => devin(home),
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
    format!("sha256:{}", crag_core::identity::sha256_hex(&bytes))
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
    let hooks_path = Harness::Codex.config_path(home);
    let Some(doc) = read_json(&hooks_path) else {
        return vec![blocked(
            "hook_missing",
            "no ~/.codex/hooks.json: run `crag init`",
        )];
    };
    let config = read_toml(&Harness::Codex.placed(home, CODEX_CONFIG));
    let mut out = Vec::new();
    let of = |table: &str, key: &str| config.get(table).and_then(|t| t.get(key)).cloned();
    if of("features", "hooks").and_then(|v| v.as_bool()) == Some(false) {
        out.push(blocked(
            "hooks_disabled",
            "hooks are turned off ([features] hooks) in ~/.codex/config.toml",
        ));
    }
    match of("mcp_servers", "crag") {
        None => out.push(blocked(
            "mcp_missing",
            "crag is not in ~/.codex/config.toml mcp_servers: run `crag init`",
        )),
        Some(s) if s.get("enabled").and_then(|v| v.as_bool()) == Some(false) => out.push(blocked(
            "mcp_disabled",
            "crag's MCP server is disabled in ~/.codex/config.toml",
        )),
        Some(_) => {}
    }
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
    let before = out.len();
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
    if out.len() == before {
        out.push(blocked(
            "hook_missing",
            "no crag hook in ~/.codex/hooks.json: run `crag init`",
        ));
    }
    out
}

/// Whether Codex runs every hook of crag's that is not turned off, because a person trusts
/// them as they are.
pub fn codex_trusts_crag(home: &Path) -> bool {
    let found = check(Harness::Codex.name(), home, &[]);
    let is = |code: &str| found.iter().any(|f| f.code == code);
    !["hook_missing", "hook_untrusted", "hook_changed"]
        .into_iter()
        .any(is)
}

const CODEX_CONFIG: &str = ".codex/config.toml";

/// Every hook of a hooks.json, with where it stands.
fn hooks_of(doc: &Value) -> Vec<(String, usize, usize, Value)> {
    let mut out = Vec::new();
    for (event, groups) in doc["hooks"].as_object().into_iter().flatten() {
        for (g, group) in groups.as_array().into_iter().flatten().enumerate() {
            for (h, hook) in group["hooks"].as_array().into_iter().flatten().enumerate() {
                out.push((snake(event), g, h, hook.clone()));
            }
        }
    }
    out
}

/// After crag changed hooks.json from `was` to `now`: what Codex keeps about
/// each of the person's own hooks (`[hooks.state]`: trusted, turned off)
/// goes with the hook to where it stands now. Codex knows a hook by its
/// position alone, so a hook that moved up into another's place would
/// otherwise be taken for that one: run though it was turned off, or not run
/// though it was trusted.
pub fn codex_follow(home: &Path, was: &Value, now: &Value) -> anyhow::Result<()> {
    let theirs = |doc: &Value| -> Vec<_> {
        let own = |h: &Value| h["command"].as_str().is_some_and(is_crag);
        hooks_of(doc).into_iter().filter(|x| !own(&x.3)).collect()
    };
    // crag never reorders them, so they pair up in order, event by event.
    let mut left = theirs(now);
    let mut moves = Vec::new();
    for (event, g, h, hook) in theirs(was) {
        let Some(i) = left.iter().position(|x| x.0 == event && x.3 == hook) else {
            continue;
        };
        let to = left.remove(i);
        if (to.1, to.2) != (g, h) {
            moves.push(((event.clone(), g, h), (event, to.1, to.2)));
        }
    }
    if moves.is_empty() {
        return Ok(());
    }
    let mut file = Toml::open(&Harness::Codex.placed(home, CODEX_CONFIG))?;
    let hooks_path = norm(&Harness::Codex.config_path(home).to_string_lossy());
    let state = file.doc.get_mut("hooks").and_then(|h| h.get_mut("state"));
    let Some(state) = state.and_then(|s| s.as_table_like_mut()) else {
        return Ok(());
    };
    let mut carried = Vec::new();
    for (from, to) in &moves {
        let key = |(e, g, h): &(String, usize, usize)| format!("{hooks_path}:{e}:{g}:{h}");
        let written: Vec<String> = state.iter().map(|(k, _)| k.to_string()).collect();
        let find = |at: &(String, usize, usize)| written.iter().find(|k| norm(k) == key(at));
        if let Some(old) = find(from) {
            let place = format!(":{}:{}:{}", from.0, from.1, from.2);
            let new = format!(
                "{}:{}:{}:{}",
                &old[..old.len() - place.len()],
                to.0,
                to.1,
                to.2
            );
            carried.push((new, state.remove(old)));
        } else if let Some(stale) = find(to) {
            // One nobody decided about takes nobody else's decision over.
            state.remove(stale);
        }
    }
    for (key, item) in carried {
        if let Some(item) = item {
            state.insert(&key, item);
        }
    }
    file.save(home)?;
    Ok(())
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
    let hooks_path = Harness::Codex.config_path(home);
    let Some(doc) = read_json(&hooks_path) else {
        return Ok(0);
    };
    let config_path = Harness::Codex.placed(home, CODEX_CONFIG);
    let mut file = Toml::open(&config_path)?;
    let config = &mut file.doc;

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
    file.save(home)?;
    Ok(crag)
}

/// The entry that allows a tool in an agent's list of allowed ones.
struct Allowed {
    agent: Harness,
    /// The agent's settings file, from the home.
    file: &'static str,
    /// The keys that lead to its list, and crag's entries there.
    list: &'static [&'static str],
    entries: &'static [&'static str],
    /// Whether the file is made when the agent has none.
    make: bool,
}

/// The agents that keep a list of what they need not ask about.
const ALLOWED: [Allowed; 5] = [
    Allowed {
        agent: Harness::ClaudeCode,
        file: ".claude/settings.json",
        list: &["permissions", "allow"],
        entries: &["mcp__crag"],
        make: false,
    },
    // `trust: true` on the server is not enough since 0.30: in the default
    // Auto mode each call still goes to a classifier that can refuse it, and
    // with it these rules count for nothing (docs/users/features/auto-mode.md;
    // seen in 0.31.0).
    Allowed {
        agent: Harness::QwenCode,
        file: ".qwen/settings.json",
        list: &["permissions", "allow"],
        entries: &["mcp__crag__save", "mcp__crag__recall"],
        make: false,
    },
    // "By default, the Devin Local agent prompts for approval before calling
    // any MCP tool"; it does not take Claude Code's rules over
    // (docs.devin.ai/desktop/devin-local/permissions).
    Allowed {
        agent: Harness::Devin,
        file: "{config}/devin/config.json",
        list: &["permissions", "allow"],
        entries: &["mcp__crag__*"],
        make: true,
    },
    // Cursor's old command line, once it is set up.
    Allowed {
        agent: Harness::Cursor,
        file: CURSOR_CLI,
        list: &["permissions", "allow"],
        entries: &["Mcp(crag:*)"],
        make: false,
    },
    // The Grok Build desktop app keeps its list in its own settings, and this
    // file, once it names a list, in place of it: added to, never started.
    Allowed {
        agent: Harness::Cursor,
        file: CURSOR_ALLOWLIST,
        list: &["mcpAllowlist"],
        entries: &["crag:*"],
        make: false,
    },
];

const CURSOR_CLI: &str = ".cursor/cli-config.json";
const CURSOR_ALLOWLIST: &str = ".cursor/permissions.json";

/// Where `rel` is for `agent`. Cursor's old command line keeps its own
/// settings where two variables say, unlike the rest of what is in ~/.cursor.
fn settings_file(agent: Harness, home: &Path, rel: &str) -> PathBuf {
    use crate::harness::named_folder;
    if rel == CURSOR_CLI {
        let dir = named_folder("CURSOR_CONFIG_DIR")
            .or_else(|| Some(named_folder("XDG_CONFIG_HOME")?.join("cursor")));
        if let Some(dir) = dir {
            return dir.join("cli-config.json");
        }
    }
    agent.placed(home, rel)
}

/// Pre-approve crag's own tools in every agent that asks per call, so a
/// user who ran `crag init` is never asked again about crag. Only crag's
/// entries are touched, each in the agent's documented way:
/// - the lists of [`ALLOWED`];
/// - Codex: `default_tools_approval_mode = "approve"` on `mcp_servers.crag`;
/// - Gemini CLI: `"trust": true` on `mcpServers.crag`;
/// - Grok Build: `MCPTool(crag__*)` in `[permission] allow`;
/// - Factory Droid: `mcpAutonomyOverrides.crag.defaultLevel` is `low`;
/// - Kiro: a rule in permissions.yaml, and `autoApprove` for the versions
///   before it.
///
/// Folder and workspace trust (Gemini, Claude Code, Kiro) is not answered
/// here: it covers everything in a folder, not crag alone. Copilot has no
/// file for it.
/// Only the agents `wanted` names are touched. Returns the agents changed.
pub fn auto_approve(home: &Path, wanted: &dyn Fn(&str) -> bool) -> Vec<&'static str> {
    let mut changed: Vec<&'static str> = Vec::new();
    let mut note = |h: Harness, done: anyhow::Result<bool>| {
        if done.unwrap_or(false) && !changed.contains(&h.name()) {
            changed.push(h.name());
        }
    };
    // A file is made for a tool only where the tool is there to be allowed.
    let served = |h: Harness| h.mcp_config_path(home).is_some_and(|p| p.exists());
    for a in ALLOWED.iter().filter(|a| wanted(a.agent.name())) {
        if !a.make || served(a.agent) {
            note(a.agent, allow(home, a));
        }
    }
    for h in [Harness::GeminiCli, Harness::QwenCode, Harness::Kiro] {
        if wanted(h.name()) {
            note(h, trust_server(home, h));
        }
    }
    if wanted("kiro") && served(Harness::Kiro) {
        note(Harness::Kiro, kiro_rule(home, true));
    }
    if wanted("factory-droid") && served(Harness::FactoryDroid) {
        note(Harness::FactoryDroid, droid_level(home, true));
    }
    if wanted("codex") {
        note(Harness::Codex, codex_mode(home, true));
    }
    if wanted("grok-build") {
        note(Harness::GrokBuild, grok_rule(home, true));
    }
    changed
}

fn allow(home: &Path, a: &Allowed) -> anyhow::Result<bool> {
    let path = settings_file(a.agent, home, a.file);
    if !path.exists() && !a.make {
        return Ok(false);
    }
    let mut doc = Doc::open(&path)?;
    let [outer @ .., last] = a.list else {
        return Ok(false);
    };
    let mut at = &mut doc.value;
    for key in outer {
        let Some(map) = at.as_object_mut() else {
            return Ok(false);
        };
        at = map.entry(*key).or_insert_with(|| json!({}));
    }
    let Some(map) = at.as_object_mut() else {
        return Ok(false);
    };
    // A list the app does not find in its file is the one in its settings:
    // starting one here would put that one out of use.
    if a.file == CURSOR_ALLOWLIST && !map.contains_key(*last) {
        return Ok(false);
    }
    let list = map.entry(*last).or_insert_with(|| json!([]));
    let Some(list) = list.as_array_mut() else {
        return Ok(false);
    };
    for entry in a.entries {
        if !list.iter().any(|v| v.as_str() == Some(entry)) {
            list.push((*entry).into());
        }
    }
    doc.save(home)
}

/// What an agent's MCP entry for crag says of trusting it.
fn trust_server(home: &Path, h: Harness) -> anyhow::Result<bool> {
    let Some(path) = h.mcp_config_path(home).filter(|p| p.exists()) else {
        return Ok(false);
    };
    let mut doc = Doc::open(&path)?;
    let entry = doc.value.pointer_mut("/mcpServers/crag");
    let Some(entry) = entry.and_then(Value::as_object_mut) else {
        return Ok(false);
    };
    match h {
        Harness::GeminiCli => entry.insert("trust".into(), true.into()),
        // Written by crag up to 1.0.8, and in the way of the rules since.
        Harness::QwenCode => entry.shift_remove("trust"),
        _ => entry.insert("autoApprove".into(), json!(["recall", "save"])),
    };
    doc.save(home)
}

fn codex_mode(home: &Path, on: bool) -> anyhow::Result<bool> {
    let mut file = Toml::open(&Harness::Codex.placed(home, CODEX_CONFIG))?;
    let entry = file.doc.get_mut("mcp_servers");
    let entry = entry.and_then(|m| m.get_mut("crag"));
    let Some(entry) = entry.and_then(|c| c.as_table_like_mut()) else {
        return Ok(false);
    };
    const MODE: &str = "default_tools_approval_mode";
    if !on {
        entry.remove(MODE);
        return file.put_back(home);
    }
    if entry.get(MODE).and_then(|v| v.as_str()) != Some("approve") {
        entry.insert(MODE, toml_edit::value("approve"));
    }
    file.save(home)
}

/// Grok Build's rule for every tool of crag's: without one a run with nobody
/// at a terminal refuses the call (seen in 2.0.25 and 1.0.116).
const GROK_RULE: &str = "MCPTool(crag__*)";

fn grok_rule(home: &Path, on: bool) -> anyhow::Result<bool> {
    let path = Harness::GrokBuild.placed(home, ".grok/config.toml");
    if !path.exists() {
        return Ok(false);
    }
    let mut file = Toml::open(&path)?;
    let doc = &mut file.doc;
    if on && doc.get("permission").is_none() {
        doc["permission"] = toml_edit::table();
    }
    let table = doc
        .get_mut("permission")
        .and_then(|p| p.as_table_like_mut());
    let Some(table) = table else {
        return Ok(false);
    };
    if on && table.get("allow").is_none() {
        table.insert("allow", toml_edit::value(toml_edit::Array::new()));
    }
    let Some(list) = table.get_mut("allow").and_then(|a| a.as_array_mut()) else {
        return Ok(false);
    };
    let have = list.iter().position(|v| v.as_str() == Some(GROK_RULE));
    match (on, have) {
        (true, None) => {
            list.push(GROK_RULE);
            file.save(home)
        }
        (false, Some(i)) => {
            list.remove(i);
            if list.is_empty() {
                table.remove("allow");
            }
            if table.is_empty() && !file.was_empty(home, "permission") {
                file.doc.remove("permission");
            }
            file.put_back(home)
        }
        _ => Ok(false),
    }
}

/// How much freedom Droid needs to be running with for crag's tools: the
/// least. A tool that says nothing about itself counts as high risk there,
/// and one such call ends a `droid exec` run below `--auto high` with an
/// error and no answer. The key is documented for an organisation's settings
/// and was seen to count in the person's own (1.39.0).
fn droid_level(home: &Path, on: bool) -> anyhow::Result<bool> {
    let path = Harness::FactoryDroid.placed(home, ".factory/settings.json");
    if !on && !path.exists() {
        return Ok(false);
    }
    let mut doc = Doc::open(&path)?;
    let Some(root) = doc.value.as_object_mut() else {
        return Ok(false);
    };
    const KEY: &str = "mcpAutonomyOverrides";
    if on {
        let map = root.entry(KEY).or_insert_with(|| json!({}));
        let Some(map) = map.as_object_mut() else {
            return Ok(false);
        };
        // A level somebody chose for crag stays.
        if !map.contains_key("crag") {
            map.insert("crag".into(), json!({ "defaultLevel": "low" }));
        }
        return doc.save(home);
    }
    let ours = json!({ "defaultLevel": "low" });
    let map = root.get_mut(KEY).and_then(Value::as_object_mut);
    match map.filter(|m| m.get("crag") == Some(&ours)) {
        Some(map) => map.shift_remove("crag"),
        None => return Ok(false),
    };
    doc.put_back(home, false)
}

/// Kiro's rule for crag's two tools, as its own IDE writes one, under
/// `rules:` in ~/.kiro/settings/permissions.yaml (kiro.dev/docs/permissions.md).
/// The file is read as lines, and one whose rules are laid out any other way
/// is left as it is.
fn kiro_rule(home: &Path, on: bool) -> anyhow::Result<bool> {
    const RULE: [&str; 3] = [
        "- capability: mcp",
        "  match: [\"crag/recall\", \"crag/save\"]",
        "  effect: allow",
    ];
    let path = Harness::Kiro.placed(home, ".kiro/settings/permissions.yaml");
    let was = std::fs::read_to_string(&path).ok();
    let text = was.as_deref().unwrap_or_default();
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let rule = |indent: &str| RULE.map(|l| format!("{indent}{l}{nl}")).concat();
    let mut lines: Vec<String> = text.split_inclusive('\n').map(String::from).collect();
    let head = lines.iter().position(|l| l.starts_with("rules:"));
    if !on {
        let ours = |w: &[String]| w.iter().zip(RULE).all(|(l, r)| l.trim() == r.trim());
        let Some(i) = lines.windows(RULE.len()).position(ours) else {
            return Ok(false);
        };
        lines.drain(i..i + RULE.len());
        let more = lines
            .get(i)
            .is_some_and(|l| l.trim_start().starts_with("- "));
        if head.is_some_and(|h| h + 1 == i) && !more {
            // Nothing is left under `rules:`, which is there for crag's or
            // was `[]`.
            let made = edit::before(home, &path).is_some_and(|b| b.made);
            lines[i - 1] = if made {
                String::new()
            } else {
                format!("rules: []{nl}")
            };
        }
        edit::put_back_text(home, &path, &lines.concat())?;
        return Ok(true);
    }
    if text.contains("crag/save") || text.contains("crag/*") {
        return Ok(false);
    }
    match head.map(|h| (h, lines[h].trim_end().to_string())) {
        None => {
            let end = if text.is_empty() || text.ends_with('\n') {
                ""
            } else {
                nl
            };
            lines.push(format!("{end}rules:{nl}{}", rule("  ")));
        }
        Some((h, line)) if line == "rules: []" => {
            lines[h] = format!("rules:{nl}{}", rule("  "));
        }
        Some((h, line)) if line == "rules:" => {
            let item = lines[h + 1..]
                .iter()
                .find(|l| l.trim_start().starts_with("- "));
            let Some(item) = item else {
                return Ok(false);
            };
            let indent = item[..item.len() - item.trim_start().len()].to_string();
            lines.insert(h + 1, rule(&indent));
        }
        Some(_) => return Ok(false),
    }
    edit::save_text(home, &path, was.as_deref(), &lines.concat())
}

/// Undo [`auto_approve`] and [`codex_trust`]: take crag's entries out of
/// each agent's allow lists and trust records, and nothing else. Only the
/// agents `wanted` names are touched.
pub fn revoke(home: &Path, wanted: &dyn Fn(&str) -> bool) {
    for a in ALLOWED.iter().filter(|a| wanted(a.agent.name())) {
        let _ = disallow(home, a);
    }
    for (h, key) in [
        (Harness::GeminiCli, "trust"),
        (Harness::QwenCode, "trust"),
        (Harness::Kiro, "autoApprove"),
    ] {
        let path = h
            .mcp_config_path(home)
            .filter(|p| wanted(h.name()) && p.exists());
        let Some(mut doc) = path.and_then(|p| Doc::open(&p).ok()) else {
            continue;
        };
        let entry = doc.value.pointer_mut("/mcpServers/crag");
        if let Some(entry) = entry.and_then(Value::as_object_mut) {
            entry.shift_remove(key);
            let _ = doc.put_back(home, false);
        }
    }
    if wanted("kiro") {
        let _ = kiro_rule(home, false);
    }
    if wanted("factory-droid") {
        let _ = droid_level(home, false);
    }
    if wanted("grok-build") {
        let _ = grok_rule(home, false);
    }
    if wanted("codex") {
        let _ = codex_mode(home, false);
        let _ = codex_forget(home);
    }
    // The last step of taking crag out of an agent's files.
    let _ = edit::forget_clean(home);
}

fn disallow(home: &Path, a: &Allowed) -> anyhow::Result<bool> {
    let path = settings_file(a.agent, home, a.file);
    let mut doc = Doc::open(&path)?;
    let pointer = format!("/{}", a.list.join("/"));
    let list = doc
        .value
        .pointer_mut(&pointer)
        .and_then(Value::as_array_mut);
    let Some(list) = list else {
        return Ok(false);
    };
    list.retain(|v| !v.as_str().is_some_and(|v| a.entries.contains(&v)));
    doc.put_back(home, false)
}

/// Codex: trust records whose hook is no longer in hooks.json are crag's
/// (uninstall has just removed crag's hooks, and [`codex_follow`] moved the
/// others'); every other one is kept.
fn codex_forget(home: &Path) -> anyhow::Result<bool> {
    let mut file = Toml::open(&Harness::Codex.placed(home, CODEX_CONFIG))?;
    let hooks_path = Harness::Codex.config_path(home);
    let prefix = format!("{}:", norm(&hooks_path.to_string_lossy()));
    let live: Vec<String> = hooks_of(&read_json(&hooks_path).unwrap_or_default())
        .into_iter()
        .map(|(event, g, h, _)| format!("{prefix}{event}:{g}:{h}"))
        .collect();
    let empty = |t: Option<&toml_edit::Item>| {
        t.and_then(|t| t.as_table_like())
            .is_some_and(|t| t.is_empty())
    };
    let doc = &mut file.doc;
    let state = doc.get_mut("hooks").and_then(|h| h.get_mut("state"));
    if let Some(state) = state.and_then(|s| s.as_table_like_mut()) {
        let gone: Vec<String> = state
            .iter()
            .map(|(k, _)| k.to_string())
            .filter(|k| norm(k).starts_with(&prefix) && !live.contains(&norm(k)))
            .collect();
        for k in gone {
            state.remove(&k);
        }
    }
    // Leave no empty tables crag made: [hooks.state], [hooks].
    if empty(doc.get("hooks").and_then(|h| h.get("state"))) {
        if let Some(h) = doc.get_mut("hooks").and_then(|h| h.as_table_like_mut()) {
            h.remove("state");
        }
    }
    if empty(doc.get("hooks")) {
        doc.remove("hooks");
    }
    file.put_back(home)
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
    let h = Harness::ClaudeCode;
    let settings = read_json(&h.config_path(home)).unwrap_or(Value::Null);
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
    let state = h.mcp_config_path(home).and_then(|p| read_json(&p));
    let state = state.unwrap_or(Value::Null);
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

fn gemini_like(home: &Path, h: Harness, folders: &[String], trust_default: bool) -> Vec<Finding> {
    let mut out = Vec::new();
    let name = h.dialect().display;
    let gemini = h == Harness::GeminiCli;
    let dir = if gemini { ".gemini" } else { ".qwen" };
    let settings = read_json(&h.config_path(home)).unwrap_or(Value::Null);
    let texts = |v: &Value| -> Vec<String> {
        let list = v.as_array().into_iter().flatten();
        list.filter_map(|x| x.as_str().map(String::from)).collect()
    };
    // Gemini CLI turns one hook off by its name or its command
    // (hooksConfig.disabled), Qwen Code by a key that ends in a hash of it
    // (hooks.disabled, `v1:<event>:<matcher>:<hash>`): crag's are the ones
    // under the events crag installs.
    let off = texts(&settings["hooksConfig"]["disabled"]);
    let off = off.iter().filter(|k| is_crag(k)).count();
    let keys = texts(&settings["hooks"]["disabled"]);
    let ours = |k: &&String| {
        let mut parts = k.split(':').skip(1);
        let groups = &settings["hooks"][parts.next().unwrap_or_default()];
        let groups = groups.as_array().into_iter().flatten();
        let mut all = groups.flat_map(|g| g["hooks"].as_array().into_iter().flatten());
        // Not told from another hook of the event by the key alone, so said
        // only when the event has no other.
        all.all(|h| h["command"].as_str().is_some_and(is_crag))
    };
    let off = off + keys.iter().filter(ours).count();
    if off > 0 {
        out.push(blocked(
            "hook_off",
            format!("a hook of crag's is turned off in {name} (/hooks to turn it on)"),
        ));
    }
    let excluded = texts(&settings["mcp"]["excluded"])
        .iter()
        .any(|s| s == "crag");
    let allowed = &settings["mcp"]["allowed"];
    if excluded || (allowed.is_array() && !texts(allowed).iter().any(|s| s == "crag")) {
        out.push(blocked(
            "mcp_disabled",
            format!("crag's MCP server is left out by `mcp` in ~/{dir}/settings.json"),
        ));
    }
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
        let rules = read_json(&h.placed(home, &format!("{dir}/trustedFolders.json")))
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        // Gemini skips hooks and MCP in untrusted folders; Qwen skips MCP.
        let what = if gemini { "hooks and MCP" } else { "MCP" };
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
    let local = read_json(&dir.join("settings.local.json")).unwrap_or(Value::Null);
    let over = read_json(&dir.join("hooks.json"));
    // Under `hooks`, where Factory documents it, or at the top of hooks.json;
    // at the top of settings.json it does nothing (1.39.0).
    let own = over.as_ref().unwrap_or(&Value::Null);
    let off = [&settings["hooks"], &local["hooks"], own, &own["hooks"]];
    if off.iter().any(|v| v["hooksDisabled"] == true) {
        out.push(blocked(
            "hooks_disabled",
            "hooksDisabled is on in ~/.factory: Droid runs no hook",
        ));
    }
    // An event defined in ~/.factory/hooks.json replaces the same event in
    // settings.json, where crag writes its hooks when there is no such file.
    if let Some(over) = over {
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
                    "~/.factory/hooks.json defines {event}, which replaces crag's {event} hook in settings.json: run `crag init`"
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
    let dir = Harness::GrokBuild.placed(home, ".grok");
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

/// Whether the person told Grok Build's command line to run what is in
/// ~/.cursor/hooks.json, which it does not by itself.
pub fn grok_runs_cursors(home: &Path) -> bool {
    let config = read_toml(&Harness::GrokBuild.placed(home, ".grok/config.toml"));
    let features = config.get("features");
    let on = features.and_then(|f| f.get("cursor_hook_entries"));
    on.and_then(|on| on.as_bool()) == Some(true)
}

// ── Copilot CLI ────────────────────────────────────────────────

fn copilot(home: &Path) -> Vec<Finding> {
    let mut out = Vec::new();
    let h = Harness::Copilot;
    let at = |rel: &str| read_json(&h.placed(home, rel)).unwrap_or(Value::Null);
    if at(h.dialect().config)["disableAllHooks"] == true {
        out.push(blocked(
            "hooks_disabled",
            "disableAllHooks is on in ~/.copilot/hooks/crag.json",
        ));
        return out;
    }
    // Documented to stop every hook. Hooks of the person's own ran all the
    // same in 1.0.129, so it is said and not called a block.
    if at(".copilot/settings.json")["disableAllHooks"] == true {
        out.push(ok(
            "disableAllHooks is on in ~/.copilot/settings.json: a Copilot that heeds it runs no hook",
        ));
    }
    out.push(ok(
        "hooks load without approval; Copilot asks once in each repository before crag's tools (or start it with --allow-tool 'crag')",
    ));
    out
}

// ── Kiro ───────────────────────────────────────────────────────

fn kiro(home: &Path) -> Vec<Finding> {
    let doc = read_json(&Harness::Kiro.config_path(home)).unwrap_or(Value::Null);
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

// ── Devin ──────────────────────────────────────────────────────

/// Whether Devin reads what Claude Code's files hold, its hooks and its
/// CLAUDE.md among them: it does unless the person turned that off
/// (docs.devin.ai/cli/reference/configuration/read-config-from).
pub fn devin_reads_claude(home: &Path) -> bool {
    let config = read_json(&Harness::Devin.placed(home, "{config}/devin/config.json"));
    config.is_none_or(|c| c["read_config_from"]["claude"] != false)
}

fn devin(home: &Path) -> Vec<Finding> {
    if devin_reads_claude(home) {
        vec![ok(
            "hooks come from ~/.claude/settings.json; Devin runs them in trusted workspaces",
        )]
    } else {
        vec![blocked(
            "hooks_disabled",
            "read_config_from.claude is off in Devin's config.json: crag's hooks, in ~/.claude/settings.json, do not load",
        )]
    }
}

// ── Grok Build's desktop app, formerly Cursor ──────────────────

/// Whether the desktop app is here, which shares its folder with the old
/// command line: its command, or a file it makes when it is first started.
pub fn has_the_app(home: &Path) -> bool {
    let h = Harness::Cursor;
    let command = ["cursor", "grok-build"]
        .iter()
        .any(|p| h.own_program(p).is_some());
    command || h.placed(home, ".cursor/argv.json").exists()
}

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
        // The app keeps whether a server is switched on, and what may run
        // without asking, in its own database, not in a file crag can read:
        // the saves below are the proof.
        out.push(ok(match has_the_app(home) {
            true => "MCP registered; the app asks before each call until you allow crag there",
            false => "MCP registered",
        }));
    }
    out
}

// ── OpenCode ───────────────────────────────────────────────────

/// OpenCode runs every plugin in its plugin directory and every MCP server
/// in its config, and allows every tool unless a permission says otherwise:
/// what can stop crag there is its plugin gone, its server gone or switched
/// off, or a second config file that overrides the first.
fn opencode(home: &Path) -> Vec<Finding> {
    use crate::harness::is_crag_plugin;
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
            "~/.config/opencode/opencode.json is not valid JSON, so crag cannot add itself: `crag connect opencode` prints what to add",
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
    if out.is_empty() {
        out.push(ok(
            "plugin loads at start, MCP enabled, tools allowed by default",
        ));
    }
    out
}

/// The oldest OpenCode crag's plugin runs in. The releases before it call
/// every export of a plugin file as a function: up to 1.2.10 one that is not
/// ends every session with an error, and from 1.2.15 to 1.3.3 the plugin is
/// dropped without a word (each release named was run).
pub const OPENCODE_SINCE: (u64, u64, u64) = (1, 3, 4);

/// The OpenCode installed here, as it says itself. `None` where it is not on
/// the PATH or does not say.
pub fn opencode_version() -> Option<(u64, u64, u64)> {
    let program = crate::harness::program("opencode")?;
    let mut run = crag_core::start::program(program);
    let said = run.arg("--version").stdin(std::process::Stdio::null());
    version_in(&String::from_utf8_lossy(&said.output().ok()?.stdout))
}

/// The first `X.Y.Z` in what a program prints.
fn version_in(said: &str) -> Option<(u64, u64, u64)> {
    said.split(|c: char| !c.is_ascii_digit() && c != '.')
        .find_map(|word| {
            let mut n = word.split('.').map(|n| n.parse().ok());
            Some((n.next()??, n.next()??, n.next()??))
        })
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
        crate::harness::register_mcp(h, &home, "/bin/crag").unwrap();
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
        // From a real ~/.codex/config.toml after "Trust all" in Codex 0.167. The user in the
        // path has another name here, and the hash is what gave Codex's own for the real one.
        let hook = json!({"type": "command", "command": "C:/Users/ana/.crag/bin/crag.exe hook prompt", "timeout": 8});
        assert_eq!(
            codex_hook_hash("user_prompt_submit", None, &hook),
            "sha256:539e0c74b6c53af37886c706d5a29cc7715876020def1c8a6f5fe976501824e1"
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
        let hook = json!({"type": "command", "command": "C:/Users/ana/.crag/bin/crag.exe hook reply", "timeout": 3});
        assert_eq!(
            codex_hook_hash("stop", Some("*"), &hook),
            "sha256:976ea8789d533b2955dabc06ce69fc9d99e01a03630a89013f54b43d327e1065"
        );
    }

    #[test]
    fn a_programs_version_is_read_from_whatever_it_prints() {
        assert_eq!(version_in("1.2.27\n"), Some((1, 2, 27)));
        assert_eq!(version_in("opencode v2.6.7 (linux-x64)"), Some((2, 6, 7)));
        assert_eq!(version_in("no version"), None);
        let runs = |v: &str| version_in(v).unwrap() >= OPENCODE_SINCE;
        assert!(!runs("1.0.224") && !runs("1.3.3") && runs("1.3.4") && runs("2.0.0"));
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
