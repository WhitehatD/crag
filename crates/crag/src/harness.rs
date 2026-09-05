//! The harnesses crag attaches to.
//!
//! Three products, three config shapes, three payload dialects, one loop. This
//! module is the whole of what differs between them; everything past
//! [`Event::normalize`] is harness-agnostic by construction.
//!
//! Two rules earned the hard way and encoded here:
//!
//! * **A hook command is an absolute path, never a bare name.** Writing `crag
//!   session-start` into a config assumes the binary is on the PATH of whatever
//!   process the harness spawns — which is not this shell, and on a dogfood
//!   checkout is not anything. That shipped once and left hooks that failed
//!   with "command not found" on every single session.
//! * **Detection is by config SHAPE, never by asking and never by a name
//!   list.** A fork of a harness keeps its parent's config layout, so the shape
//!   is what identifies it.

use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Which product, and where its user-level config lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Harness {
    ClaudeCode,
    Codex,
    Cursor,
}

impl Harness {
    pub const ALL: [Harness; 3] = [Harness::ClaudeCode, Harness::Codex, Harness::Cursor];

    pub fn name(self) -> &'static str {
        match self {
            Harness::ClaudeCode => "claude-code",
            Harness::Codex => "codex",
            Harness::Cursor => "cursor",
        }
    }

    /// The user-level file crag writes its hooks into.
    ///
    /// USER level, not project: a hook installed once per machine serves every
    /// repository on it, because every payload carries a working directory and
    /// crag resolves the project from that. Per-project installs were the last
    /// thing forcing a setup step per repo.
    pub fn config_path(self, home: &Path) -> PathBuf {
        match self {
            Harness::ClaudeCode => home.join(".claude").join("settings.json"),
            Harness::Codex => home.join(".codex").join("hooks.json"),
            Harness::Cursor => home.join(".cursor").join("hooks.json"),
        }
    }

    /// The user-level file this harness reads its MCP server registrations
    /// from, if it has one distinct from its hook config.
    ///
    /// `None` means "not established here" rather than "none exists" — better
    /// to register nothing than to guess a shape and write a file the harness
    /// ignores or, worse, rejects at startup.
    pub fn mcp_config_path(self, home: &Path) -> Option<PathBuf> {
        match self {
            // Claude Code keeps MCP registrations in a top-level file
            // alongside its own settings, not inside .claude/.
            Harness::ClaudeCode => Some(home.join(".claude.json")),
            Harness::Codex | Harness::Cursor => None,
        }
    }

    /// Whether this harness is present, judged by the shape of what it leaves
    /// on disk rather than by asking.
    pub fn is_present(self, home: &Path) -> bool {
        let dir = match self {
            Harness::ClaudeCode => home.join(".claude"),
            Harness::Codex => home.join(".codex"),
            Harness::Cursor => home.join(".cursor"),
        };
        dir.is_dir()
    }
}

/// The four moments crag needs, named once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Reconcile what moved since this checkout was last looked at.
    SessionStart,
    /// Put what is relevant in front of the agent, before it answers.
    Prompt,
    /// Record what the agent just touched.
    PostTool,
    SessionEnd,
}

impl Event {
    pub fn as_str(self) -> &'static str {
        match self {
            Event::SessionStart => "session-start",
            Event::Prompt => "prompt",
            Event::PostTool => "post-tool",
            Event::SessionEnd => "session-end",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "session-start" => Event::SessionStart,
            "prompt" => Event::Prompt,
            "post-tool" => Event::PostTool,
            "session-end" => Event::SessionEnd,
            _ => return None,
        })
    }

    /// What each harness calls this moment. `None` where a harness has no
    /// equivalent — an absence crag records rather than papers over.
    fn key_for(self, harness: Harness) -> Option<&'static str> {
        match (harness, self) {
            // Claude Code and Codex share event names.
            (Harness::ClaudeCode | Harness::Codex, Event::SessionStart) => Some("SessionStart"),
            (Harness::ClaudeCode | Harness::Codex, Event::Prompt) => Some("UserPromptSubmit"),
            (Harness::ClaudeCode | Harness::Codex, Event::PostTool) => Some("PostToolUse"),
            (Harness::ClaudeCode | Harness::Codex, Event::SessionEnd) => Some("SessionEnd"),
            // Cursor uses camelCase and a flat schema.
            (Harness::Cursor, Event::SessionStart) => Some("sessionStart"),
            (Harness::Cursor, Event::Prompt) => Some("beforeSubmitPrompt"),
            // Cursor's afterFileEdit reports the edited path directly, which is
            // exactly and only what the working set needs.
            (Harness::Cursor, Event::PostTool) => Some("afterFileEdit"),
            (Harness::Cursor, Event::SessionEnd) => Some("sessionEnd"),
        }
    }
}

/// One hook payload, after the dialect is stripped off.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Incoming {
    pub session_id: Option<String>,
    /// Where the agent is standing. Every harness supplies this in some form,
    /// and it is what the project is resolved from.
    pub cwd: Option<PathBuf>,
    pub prompt: Option<String>,
    /// Absolute paths the agent just touched.
    pub touched: Vec<PathBuf>,
    pub tool: Option<String>,
}

fn s(v: &Value, key: &str) -> Option<String> {
    v.get(key)?.as_str().map(str::to_string)
}

/// Read one harness's payload into the shape the loop actually uses.
///
/// Fail-soft everywhere: a field that is missing or shaped unexpectedly yields
/// `None`, never an error. A hook that refuses to parse is a hook that breaks
/// the session it was supposed to help.
pub fn normalize(harness: Harness, v: &Value) -> Incoming {
    let mut out = Incoming {
        session_id: s(v, "session_id").or_else(|| s(v, "conversation_id")),
        prompt: s(v, "prompt"),
        tool: s(v, "tool_name").or_else(|| s(v, "hook_event_name")),
        ..Default::default()
    };

    out.cwd = s(v, "cwd").map(PathBuf::from).or_else(|| {
        // Cursor has no cwd: it reports the workspace roots instead, and the
        // first is the one the session is anchored to.
        v.get("workspace_roots")?
            .as_array()?
            .first()?
            .as_str()
            .map(PathBuf::from)
    });

    // Claude Code and Codex: the path rides inside tool_input.
    if let Some(p) = v.get("tool_input").and_then(|t| t.get("file_path")).and_then(Value::as_str) {
        out.touched.push(PathBuf::from(p));
    }
    // Cursor's afterFileEdit puts it at the top level.
    if let Some(p) = v.get("file_path").and_then(Value::as_str) {
        out.touched.push(PathBuf::from(p));
    }
    let _ = harness;
    out
}

/// What crag prints back, and how each harness wants to hear it.
///
/// Only two moments can inject: the start of a session and the submission of a
/// prompt. Everywhere else crag prints nothing at all, because stdout from a
/// tool hook is noise in a transcript.
pub fn render_context(harness: Harness, event: Event, context: &str) -> String {
    if context.is_empty() {
        return String::new();
    }
    match (harness, event) {
        (Harness::ClaudeCode, Event::SessionStart) => json!({
            "hookSpecificOutput": {
                "hookEventName": "SessionStart",
                "additionalContext": context,
            }
        })
        .to_string(),
        (Harness::ClaudeCode, Event::Prompt) | (Harness::Codex, _) => {
            // Both accept plain text on stdout at these moments and append it
            // as context. The JSON envelope is only required where the harness
            // documents one; sending it where it is not expected prints the
            // envelope to the user.
            context.to_string()
        }
        (Harness::Cursor, _) => {
            // Cursor PARSES stdout as JSON and errors on anything else, so a
            // plain-text reply here surfaces as a parse failure rather than as
            // context.
            json!({ "continue": true, "additional_context": context }).to_string()
        }
        _ => String::new(),
    }
}

/// The hook entry crag installs, in each harness's own schema.
/// How the binary is spelled inside a hook command.
///
/// FORWARD SLASHES, on every OS, quoted when the path contains a space.
/// Harnesses spawn a hook command through a shell, and on Windows that shell
/// may be either cmd.exe or a POSIX one — measured here: `sh -c` cannot run a
/// backslash path at all, because backslash is its escape character, and fails
/// with "No such file or directory" while the binary sits right there. Windows
/// itself accepts forward slashes in an executable path, and so does every
/// POSIX shell, so one spelling is correct in both.
fn command_path(exe: &str) -> String {
    let exe = exe.replace('\\', "/");
    if exe.contains(' ') {
        format!("\"{exe}\"")
    } else {
        exe
    }
}

fn entry_for(harness: Harness, exe: &str, event: Event) -> Option<(String, Value)> {
    let key = event.key_for(harness)?;
    let command = format!("{} hook {}", command_path(exe), event.as_str());
    Some(match harness {
        // Nested: matcher groups, each with a hooks array.
        Harness::ClaudeCode | Harness::Codex => (
            key.to_string(),
            json!({ "matcher": "*", "hooks": [{ "type": "command", "command": command }] }),
        ),
        // Flat: the event maps straight to a list of entries.
        Harness::Cursor => (key.to_string(), json!({ "command": command })),
    })
}

/// Whether a config entry is one of crag's.
///
/// Matched on the SHAPE of the command — any path ending in the crag binary,
/// followed by `hook` — so an entry an older or differently-installed crag
/// wrote is still recognised as crag's and replaced rather than duplicated.
fn is_crag_entry(v: &Value) -> bool {
    fn cmd_is_crag(c: &str) -> bool {
        let c = c.replace('\\', "/");
        let c = c.trim();
        // A quoted binary (a path with a space in it) is one token, not two.
        let (binary, rest) = if let Some(after) = c.strip_prefix('"') {
            match after.split_once('"') {
                Some((b, r)) => (b, r.trim_start()),
                None => return false,
            }
        } else {
            match c.split_once(' ') {
                Some((b, r)) => (b, r),
                None => return false,
            }
        };
        // The FILE NAME of whatever is being spawned, without its extension.
        // Matching a literal "crag hook " assumes the binary is named exactly
        // `crag` — true on Unix, false on Windows where it is crag.exe. That
        // mismatch made an install fail to recognise its OWN previous entry: it
        // appended a second hook instead of replacing the first, and uninstall
        // then removed neither.
        let file = binary.rsplit('/').next().unwrap_or(binary);
        let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
        if stem != "crag" {
            return false;
        }
        // A crag binary doing one of crag's hook jobs. The historical verbs
        // count too: they shipped before commands became absolute, and leaving
        // one behind would double-fire alongside the new one.
        let verb = rest.split_whitespace().next().unwrap_or("");
        matches!(verb, "hook" | "session-start" | "session-end" | "recall-inject")
    }
    if let Some(c) = v.get("command").and_then(Value::as_str) {
        return cmd_is_crag(c);
    }
    v.get("hooks")
        .and_then(Value::as_array)
        .map(|hooks| {
            hooks
                .iter()
                .filter_map(|h| h.get("command").and_then(Value::as_str))
                .any(cmd_is_crag)
        })
        .unwrap_or(false)
}

#[derive(Debug)]
pub struct Installed {
    pub path: PathBuf,
    pub events: Vec<Event>,
    pub replaced: usize,
}

/// Merge crag's hooks into one harness's user config.
///
/// Every other key is preserved byte for byte, and a file that exists but does
/// not parse is BACKED UP AND LEFT ALONE rather than overwritten — settings
/// files hold permissions, model choices and other tools' hooks, and a
/// half-understood file is not a file to rewrite.
pub fn install(harness: Harness, home: &Path, exe: &str) -> Result<Installed> {
    let path = harness.config_path(home);
    let mut root: Value = if path.exists() {
        let raw = std::fs::read_to_string(&path)?;
        match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => {
                let backup = path.with_extension(format!(
                    "invalid-{}.bak",
                    crag_core::record::utcnow_iso().replace([':', '.', '+'], "-")
                ));
                std::fs::copy(&path, &backup)?;
                bail!(
                    "{} exists but is not valid JSON ({e}) — left untouched, backed up to {}",
                    path.display(),
                    backup.display()
                );
            }
        }
    } else {
        // Cursor requires a version; the others ignore an unknown key.
        json!({ "version": 1 })
    };

    if !root.is_object() {
        bail!("{} is valid JSON but not an object", path.display());
    }

    // Claude Code and Codex nest their hooks under a "hooks" key; Cursor's
    // schema puts them there too, so one container serves all three.
    let container = root
        .as_object_mut()
        .unwrap()
        .entry("hooks")
        .or_insert_with(|| json!({}));
    if !container.is_object() {
        bail!("{}: \"hooks\" is present but is not an object", path.display());
    }
    let hooks = container.as_object_mut().unwrap();

    let mut events = Vec::new();
    let mut replaced = 0usize;
    for event in [Event::SessionStart, Event::Prompt, Event::PostTool, Event::SessionEnd] {
        let Some((key, entry)) = entry_for(harness, exe, event) else { continue };
        let list = hooks.entry(key).or_insert_with(|| json!([]));
        let Some(arr) = list.as_array_mut() else { continue };
        // Drop every crag entry first — including ones an older install wrote
        // under a different command shape — then add exactly one. Installing
        // twice must leave one hook, not two.
        let before = arr.len();
        arr.retain(|e| !is_crag_entry(e));
        replaced += before - arr.len();
        arr.push(entry);
        events.push(event);
    }

    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Write beside the target and rename, so a crash never leaves a settings
    // file truncated.
    let tmp = path.with_extension("crag-tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&root)? + "\n")?;
    std::fs::rename(&tmp, &path)?;

    Ok(Installed { path, events, replaced })
}

/// Register crag as an MCP server, if this harness has an established shape
/// for it.
///
/// Ground truth read back from the file after writing, never trusted from the
/// write succeeding: a registration that silently pointed at the wrong binary
/// is worse than no registration, because it looks attached and is not.
pub fn register_mcp(harness: Harness, home: &Path, exe: &str, daemon_url: &str) -> Result<Option<PathBuf>> {
    let Some(path) = harness.mcp_config_path(home) else { return Ok(None) };

    let mut root: Value = if path.exists() {
        let raw = std::fs::read_to_string(&path)?;
        serde_json::from_str(&raw)?
    } else {
        json!({})
    };
    if !root.is_object() {
        bail!("{} is valid JSON but not an object", path.display());
    }

    let servers = root
        .as_object_mut()
        .unwrap()
        .entry("mcpServers")
        .or_insert_with(|| json!({}));
    if !servers.is_object() {
        bail!("{}: \"mcpServers\" is present but is not an object", path.display());
    }
    // A subprocess, not an HTTP endpoint: `crag mcp` speaks stdio MCP and is
    // itself a thin client of the daemon's five HTTP calls — the harness
    // launches the bridge, the bridge talks to the daemon, never the harness
    // to the daemon directly.
    servers.as_object_mut().unwrap().insert(
        "crag".to_string(),
        json!({
            "command": exe,
            "args": ["mcp", "--url", daemon_url],
        }),
    );

    let tmp = path.with_extension("crag-tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&root)? + "
")?;
    std::fs::rename(&tmp, &path)?;

    // Read it back and check it names THIS binary. The write succeeding says
    // nothing about whether it points at what was intended — a registration
    // that silently keeps a stale binary path is worse than none, because it
    // looks attached and answers with someone else's version.
    let check: Value = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
    if check["mcpServers"]["crag"]["command"].as_str() != Some(exe) {
        bail!("wrote {} but the registration did not read back", path.display());
    }
    Ok(Some(path))
}

/// Remove crag's MCP registration, leaving every other server untouched.
pub fn unregister_mcp(harness: Harness, home: &Path) -> Result<bool> {
    let Some(path) = harness.mcp_config_path(home) else { return Ok(false) };
    if !path.exists() {
        return Ok(false);
    }
    let mut root: Value = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
    let Some(servers) = root.get_mut("mcpServers").and_then(Value::as_object_mut) else {
        return Ok(false);
    };
    let removed = servers.remove("crag").is_some();
    if removed {
        let tmp = path.with_extension("crag-tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&root)? + "
")?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(removed)
}

/// Strip crag's hooks back out — the exact inverse, leaving every other key
/// untouched.
pub fn uninstall(harness: Harness, home: &Path) -> Result<usize> {
    let path = harness.config_path(home);
    if !path.exists() {
        return Ok(0);
    }
    let raw = std::fs::read_to_string(&path)?;
    let mut root: Value = serde_json::from_str(&raw)?;
    let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) else {
        return Ok(0);
    };

    let mut removed = 0usize;
    for list in hooks.values_mut() {
        if let Some(arr) = list.as_array_mut() {
            let before = arr.len();
            arr.retain(|e| !is_crag_entry(e));
            removed += before - arr.len();
        }
    }
    hooks.retain(|_, v| !v.as_array().map(|a| a.is_empty()).unwrap_or(false));

    if removed > 0 {
        let tmp = path.with_extension("crag-tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&root)? + "\n")?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmphome(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("crag-h-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn claude_code_reports_the_touched_path_inside_tool_input() {
        let v = json!({
            "session_id": "s1", "cwd": "/repo", "hook_event_name": "PostToolUse",
            "tool_name": "Edit",
            "tool_input": { "file_path": "/repo/src/a.rs", "old_string": "x", "new_string": "y" }
        });
        let got = normalize(Harness::ClaudeCode, &v);
        assert_eq!(got.session_id.as_deref(), Some("s1"));
        assert_eq!(got.cwd, Some(PathBuf::from("/repo")));
        assert_eq!(got.touched, vec![PathBuf::from("/repo/src/a.rs")]);
        assert_eq!(got.tool.as_deref(), Some("Edit"));
    }

    #[test]
    fn cursor_reports_a_workspace_root_and_a_top_level_path() {
        // No cwd and no session_id: the dialect differs, the loop does not.
        let v = json!({
            "conversation_id": "c1",
            "workspace_roots": ["/repo", "/other"],
            "hook_event_name": "afterFileEdit",
            "file_path": "/repo/src/b.ts",
            "edits": [{ "old_string": "a", "new_string": "b" }]
        });
        let got = normalize(Harness::Cursor, &v);
        assert_eq!(got.session_id.as_deref(), Some("c1"));
        assert_eq!(got.cwd, Some(PathBuf::from("/repo")));
        assert_eq!(got.touched, vec![PathBuf::from("/repo/src/b.ts")]);
    }

    #[test]
    fn a_payload_missing_everything_yields_nothing_and_never_an_error() {
        // A hook that refuses to parse is a hook that breaks the session it
        // was supposed to help.
        let got = normalize(Harness::Codex, &json!({}));
        assert_eq!(got, Incoming::default());
        let got = normalize(Harness::Cursor, &json!({ "workspace_roots": [] }));
        assert_eq!(got.cwd, None);
        let got = normalize(Harness::ClaudeCode, &json!({ "tool_input": "not-an-object" }));
        assert!(got.touched.is_empty());
    }

    #[test]
    fn cursor_needs_json_on_stdout_and_the_others_do_not() {
        // Cursor PARSES stdout; plain text there surfaces as a parse error
        // instead of as context.
        let out = render_context(Harness::Cursor, Event::Prompt, "remembered");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["additional_context"], "remembered");

        // Claude Code's SessionStart wants the envelope; its prompt hook takes
        // bare text.
        let start = render_context(Harness::ClaudeCode, Event::SessionStart, "remembered");
        let v: Value = serde_json::from_str(&start).unwrap();
        assert_eq!(v["hookSpecificOutput"]["additionalContext"], "remembered");
        assert_eq!(render_context(Harness::ClaudeCode, Event::Prompt, "remembered"), "remembered");

        // Nothing to say means nothing printed, in every dialect.
        for h in Harness::ALL {
            assert_eq!(render_context(h, Event::Prompt, ""), "");
        }
    }

    #[test]
    fn a_command_is_spelled_the_one_way_both_shells_accept() {
        // `sh -c` cannot run a backslash path — backslash is its escape
        // character — and fails with "No such file or directory" while the
        // binary sits right there. Windows accepts forward slashes in an
        // executable path; so does every POSIX shell.
        assert_eq!(command_path(r"D:\crag\crag.exe"), "D:/crag/crag.exe");
        assert_eq!(command_path("/usr/local/bin/crag"), "/usr/local/bin/crag");
        // A space needs quoting, and the quoted form still parses back as ours.
        let quoted = command_path(r"C:\Program Files\crag\crag.exe");
        assert_eq!(quoted, "\"C:/Program Files/crag/crag.exe\"");
        assert!(is_crag_entry(&json!({ "command": format!("{quoted} hook prompt") })));
    }

    #[test]
    fn a_hook_command_is_an_absolute_path() {
        // A bare name assumes crag is on the PATH of whatever process the
        // harness spawns. That shipped once and left every session failing
        // with "command not found".
        let (_, e) = entry_for(Harness::ClaudeCode, "/usr/local/bin/crag", Event::Prompt).unwrap();
        let cmd = e["hooks"][0]["command"].as_str().unwrap();
        assert_eq!(cmd, "/usr/local/bin/crag hook prompt");
        assert!(cmd.starts_with('/'));
    }

    #[test]
    fn installing_twice_leaves_one_hook_and_replaces_the_old_shape() {
        let home = tmphome("twice");
        let cfg = Harness::ClaudeCode.config_path(&home);
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        // A settings file carrying an older crag install AND another tool's
        // hook AND unrelated keys.
        std::fs::write(
            &cfg,
            json!({
                "model": "opus",
                "permissions": { "defaultMode": "auto" },
                "hooks": {
                    "UserPromptSubmit": [
                        { "matcher": "*", "hooks": [{ "type": "command", "command": "crag recall-inject --hook" }] },
                        { "matcher": "*", "hooks": [{ "type": "command", "command": "other-tool --go" }] }
                    ]
                }
            })
            .to_string(),
        )
        .unwrap();

        let a = install(Harness::ClaudeCode, &home, "/bin/crag").unwrap();
        assert!(a.replaced >= 1, "the old bare-command entry must be recognised as crag's");
        let b = install(Harness::ClaudeCode, &home, "/bin/crag").unwrap();
        assert!(b.replaced >= 1);

        let v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        let ups = v["hooks"]["UserPromptSubmit"].as_array().unwrap();
        let crag_entries = ups.iter().filter(|e| is_crag_entry(e)).count();
        assert_eq!(crag_entries, 1, "installing twice must leave ONE hook, not two");
        // Everything else survives untouched.
        assert_eq!(v["model"], "opus");
        assert_eq!(v["permissions"]["defaultMode"], "auto");
        assert_eq!(ups.iter().filter(|e| !is_crag_entry(e)).count(), 1);

        let removed = uninstall(Harness::ClaudeCode, &home).unwrap();
        assert!(removed >= 1);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(v["model"], "opus", "uninstall is the exact inverse");
        let ups = v["hooks"]["UserPromptSubmit"].as_array().unwrap();
        assert_eq!(ups.len(), 1, "the other tool's hook stays");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn mcp_registration_launches_the_bridge_as_a_subprocess_not_an_http_call() {
        let home = tmphome("mcpreg");
        let path = register_mcp(Harness::ClaudeCode, &home, "/bin/crag", "http://127.0.0.1:8786")
            .unwrap()
            .expect("Claude Code has an established MCP shape");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["crag"]["command"], "/bin/crag");
        assert_eq!(v["mcpServers"]["crag"]["args"], json!(["mcp", "--url", "http://127.0.0.1:8786"]));
        // A harness with no established shape registers nothing, cleanly.
        assert!(register_mcp(Harness::Cursor, &home, "/bin/crag", "http://127.0.0.1:8786")
            .unwrap()
            .is_none());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn mcp_registration_preserves_other_servers_and_top_level_keys() {
        let home = tmphome("mcpother");
        let path = Harness::ClaudeCode.mcp_config_path(&home).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            json!({
                "someOtherKey": "kept",
                "mcpServers": { "github": { "type": "http", "url": "https://api.githubcopilot.com/mcp/" } }
            })
            .to_string(),
        )
        .unwrap();

        register_mcp(Harness::ClaudeCode, &home, "/bin/crag", "http://127.0.0.1:8786").unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["someOtherKey"], "kept");
        assert_eq!(v["mcpServers"]["github"]["url"], "https://api.githubcopilot.com/mcp/");
        assert_eq!(v["mcpServers"]["crag"]["command"], "/bin/crag");

        assert!(unregister_mcp(Harness::ClaudeCode, &home).unwrap());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(v["mcpServers"].get("crag").is_none());
        assert_eq!(v["mcpServers"]["github"]["url"], "https://api.githubcopilot.com/mcp/");
        assert_eq!(v["someOtherKey"], "kept");
        // Uninstalling twice is honest about having nothing left to remove.
        assert!(!unregister_mcp(Harness::ClaudeCode, &home).unwrap());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_settings_file_that_does_not_parse_is_backed_up_and_left_alone() {
        // These files hold permissions, model choices and other tools' hooks.
        // A half-understood file is not a file to rewrite.
        let home = tmphome("invalid");
        let cfg = Harness::ClaudeCode.config_path(&home);
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        std::fs::write(&cfg, "{ this is not json").unwrap();

        let err = install(Harness::ClaudeCode, &home, "/bin/crag").unwrap_err();
        assert!(err.to_string().contains("not valid JSON"), "{err}");
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), "{ this is not json");
        let backups: Vec<_> = std::fs::read_dir(cfg.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("invalid-"))
            .collect();
        assert_eq!(backups.len(), 1, "the raw bytes are kept");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn cursor_gets_a_flat_schema_and_a_version() {
        let home = tmphome("cursor");
        install(Harness::Cursor, &home, "/bin/crag").unwrap();
        let v: Value =
            serde_json::from_str(&std::fs::read_to_string(Harness::Cursor.config_path(&home)).unwrap())
                .unwrap();
        assert_eq!(v["version"], 1);
        // Flat: command directly on the entry, no matcher group.
        let entry = &v["hooks"]["beforeSubmitPrompt"][0];
        assert_eq!(entry["command"], "/bin/crag hook prompt");
        assert!(entry.get("hooks").is_none());
        // And its own name for the post-tool moment.
        assert!(v["hooks"]["afterFileEdit"].is_array());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn presence_is_judged_by_shape_not_by_asking() {
        let home = tmphome("detect");
        for h in Harness::ALL {
            assert!(!h.is_present(&home));
        }
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        assert!(Harness::ClaudeCode.is_present(&home));
        assert!(!Harness::Cursor.is_present(&home));
        let _ = std::fs::remove_dir_all(&home);
    }
}
