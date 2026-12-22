//! What each agent's own program was seen, or is documented, to do, and what
//! crag makes of it. The payloads are captured ones, cut to what is read:
//! which program and version sent each is said beside it.

use crate::edit;
use crate::gates;
use crate::harness::{self, *};
use crate::instructions;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn home(tag: &str) -> PathBuf {
    // Without crag's name in it: a path in a settings file is not crag's.
    let d = std::env::temp_dir().join(format!("agent-home-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn read(path: impl AsRef<Path>) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn write(path: impl AsRef<Path>, text: &str) {
    let path = path.as_ref();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Every file under `dir`, crag's own folder aside, with what it holds.
fn files(dir: &Path) -> Vec<(String, String)> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, String)>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let path = e.path();
            if path.ends_with(".crag") {
                continue;
            }
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                let rel = crag_core::paths::slash(path.strip_prefix(root).unwrap());
                out.push((rel, read(&path)));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// All of `crag init` for one agent, and all of `crag uninstall`.
fn connect(h: Harness, home: &Path) {
    harness::install(h, home, "/x/bin/crag").unwrap();
    harness::register_mcp(h, home, "/x/bin/crag", "http://127.0.0.1:1").unwrap();
    instructions::install(h, home).unwrap();
    if h == Harness::Codex {
        gates::codex_trust(home).unwrap();
    }
    gates::auto_approve(home, &|n| n == h.name());
    edit::set_connected(home, h.name(), true).unwrap();
}

fn disconnect(h: Harness, home: &Path) {
    harness::uninstall(h, home).unwrap();
    instructions::uninstall(h, home).unwrap();
    harness::unregister_mcp(h, home).unwrap();
    gates::revoke(home, &|n| n == h.name());
    edit::set_connected(home, h.name(), false).unwrap();
}

fn tool(h: Harness, payload: Value) -> Incoming {
    normalize(h, &payload)
}

// ── files ──────────────────────────────────────────────────────

#[test]
fn uninstall_leaves_no_file_that_was_not_there_and_every_other_byte_as_it_was() {
    for h in Harness::ALL {
        let home = home(&format!("clean-{}", h.name()));
        connect(h, &home);
        let first = files(&home);
        assert!(first.len() > 1, "{}", h.name());
        connect(h, &home);
        assert_eq!(files(&home), first, "{}: a second install", h.name());
        disconnect(h, &home);
        assert_eq!(files(&home), vec![], "{}", h.name());
        let left: Vec<_> = std::fs::read_dir(&home).unwrap().flatten().collect();
        assert_eq!(left.len(), 1, "{}: folders left: {left:?}", h.name());
        let _ = std::fs::remove_dir_all(&home);
    }
}

#[test]
fn a_persons_own_files_come_through_it_byte_for_byte() {
    let settings = "{\n    // mine\n    \"model\": \"opus\",\n    \"hooks\": {\n        \"PostToolUse\": [\n            { \"matcher\": \"Edit\", \"hooks\": [{ \"type\": \"command\", \"command\": \"fmt\" }] }\n        ]\n    },\n    \"permissions\": { \"allow\": [\"Bash(ls)\"] },\n    \"mcpServers\": {}\n}";
    let toml = "# mine\nmodel = \"x\"   # the default\n\n[mcp_servers.docs]\ncommand = \"npx\"";
    let rules = "# Rules\n\nNever push to main.";
    for h in Harness::ALL {
        let home = home(&format!("own-{}", h.name()));
        let d = h.dialect();
        if matches!(d.shape, Shape::Matcher | Shape::Flat) {
            write(h.config_path(&home), settings);
        }
        if let Some(path) = h.mcp_config_path(&home).filter(|p| !p.exists()) {
            let text = if d.mcp_format == McpFormat::Toml {
                toml
            } else {
                settings
            };
            write(path, text);
        }
        let told = instructions::path_for(h, &home).unwrap_or(home.join("rules.md"));
        if !told.ends_with("crag.md") {
            write(told, rules);
        }
        write(
            home.join(".kiro/settings/permissions.yaml"),
            "rules:\n  - capability: shell\n    effect: ask\n",
        );
        write(home.join(".cursor/cli-config.json"), settings);
        write(
            home.join(".cursor/permissions.json"),
            "{ \"mcpAllowlist\": [\"a:*\"] }",
        );
        let before = files(&home);
        connect(h, &home);
        assert_ne!(files(&home), before, "{}", h.name());
        disconnect(h, &home);
        assert_eq!(files(&home), before, "{}", h.name());
        let _ = std::fs::remove_dir_all(&home);
    }
}

#[test]
fn a_group_that_holds_somebody_elses_hook_too_keeps_it() {
    let home = home("shared-group");
    let h = Harness::ClaudeCode;
    let mixed = json!({ "hooks": { "Stop": [{ "matcher": "*", "hooks": [
        { "type": "command", "command": "/x/bin/crag hook reply" },
        { "type": "command", "command": "notify" },
    ] }] } });
    write(h.config_path(&home), &mixed.to_string());
    harness::install(h, &home, "/x/bin/crag").unwrap();
    let text = read(h.config_path(&home));
    assert_eq!(text.matches("notify").count(), 1, "{text}");
    assert_eq!(text.matches("hook reply").count(), 1, "{text}");
    harness::uninstall(h, &home).unwrap();
    assert!(read(h.config_path(&home)).contains("notify"));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn an_agent_told_to_keep_its_configuration_elsewhere_gets_crag_there() {
    for (h, var, hooks, mcp, told) in [
        (
            Harness::ClaudeCode,
            "CLAUDE_CONFIG_DIR",
            "settings.json",
            ".claude.json",
            "CLAUDE.md",
        ),
        (
            Harness::Codex,
            "CODEX_HOME",
            "hooks.json",
            "config.toml",
            "AGENTS.md",
        ),
        (
            Harness::Copilot,
            "COPILOT_HOME",
            "hooks/crag.json",
            "mcp-config.json",
            "copilot-instructions.md",
        ),
        (
            Harness::QwenCode,
            "QWEN_HOME",
            "settings.json",
            "settings.json",
            "QWEN.md",
        ),
        (
            Harness::Kiro,
            "KIRO_HOME",
            "hooks/crag.json",
            "settings/mcp.json",
            "steering/crag.md",
        ),
        (
            Harness::GrokBuild,
            "GROK_HOME",
            "hooks/crag.json",
            "config.toml",
            "AGENTS.md",
        ),
        (
            Harness::OpenCode,
            "XDG_CONFIG_HOME",
            "opencode/plugins/crag.js",
            "opencode/opencode.json",
            "opencode/crag.md",
        ),
    ] {
        let home = home(&format!("moved-{}", h.name()));
        let there = home.join("elsewhere");
        std::fs::create_dir_all(there.join("opencode")).unwrap();
        harness::with_folders(vec![(var.into(), there.clone())], || {
            assert!(h.is_present(&home), "{}", h.name());
            connect(h, &home);
        });
        for file in [hooks, mcp, told] {
            assert!(
                read(there.join(file)).contains("crag"),
                "{}: {file}",
                h.name()
            );
        }
        assert!(
            files(&home)
                .iter()
                .all(|(p, _)| p.starts_with("elsewhere/")),
            "{}",
            h.name()
        );
        assert!(!h.is_present(&home), "{}: the usual place", h.name());
        if h == Harness::OpenCode {
            let v: Value = serde_json::from_str(&read(there.join(mcp))).unwrap();
            assert_eq!(v["instructions"], json!(["~/elsewhere/opencode/crag.md"]));
        }
        harness::with_folders(vec![(var.into(), there.clone())], || disconnect(h, &home));
        assert_eq!(files(&home), vec![], "{}", h.name());
        let _ = std::fs::remove_dir_all(&home);
    }
}

#[test]
fn what_crag_wrote_for_devin_is_not_claude_code_being_there() {
    let home = home("devin-alone");
    std::fs::create_dir_all(Harness::Devin.placed(&home, "{config}/devin")).unwrap();
    connect(Harness::Devin, &home);
    assert!(home.join(".claude/settings.json").exists());
    assert!(!Harness::ClaudeCode.is_present(&home));
    assert!(!read(home.join(".claude/settings.json")).contains("PostToolUseFailure"));
    // Claude Code comes, and leaves more there than crag did.
    write(home.join(".claude/projects/x.jsonl"), "");
    assert!(Harness::ClaudeCode.is_present(&home));
    connect(Harness::ClaudeCode, &home);
    connect(Harness::Devin, &home);
    assert!(
        read(home.join(".claude/settings.json")).contains("PostToolUseFailure"),
        "Devin's install keeps what Claude Code's put there"
    );
    // One of the two goes: the hooks both run stay for the other.
    assert_eq!(
        Harness::Devin.shares_hooks(&home, &[Harness::Devin]),
        Some(Harness::ClaudeCode)
    );
    assert_eq!(Harness::Devin.shares_hooks(&home, &Harness::ALL), None);
    let _ = std::fs::remove_dir_all(&home);
}

// ── Grok Build: the desktop app, once Cursor, and the CLI ──────

/// A program `name` at `at` under `home`, and a folder for the PATH that has
/// a link to it, or it itself where links need rights.
fn program_at(home: &Path, name: &str, at: &str) -> PathBuf {
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let real = home.join(at).join(format!("{name}{ext}"));
    write(&real, "");
    #[cfg(unix)]
    {
        let bin = home.join(format!("bin-{}", at.replace('/', "-")));
        std::fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(&real, bin.join(name)).unwrap();
        bin
    }
    #[cfg(not(unix))]
    {
        real.parent().unwrap().to_path_buf()
    }
}

#[test]
fn what_groks_command_line_leaves_is_not_cursor_being_there() {
    let home = home("grok-alone");
    let cursor = |dirs: &[&PathBuf]| {
        let dirs = dirs.iter().map(|d| d.to_path_buf()).collect();
        harness::with_path(dirs, || Harness::Cursor.is_present(&home))
    };
    // What its installer and its first session leave (2.0.25).
    write(home.join(".grok/config.toml"), "");
    std::fs::create_dir_all(home.join(".cursor/sandbox-policies")).unwrap();
    let groks = program_at(&home, "cursor-agent", ".grok/downloads/agent-host-2.0.25");
    assert!(!cursor(&[&groks]));
    assert!(Harness::GrokBuild.is_present(&home));

    // An older crag took that for Cursor, and kept no journal of what it
    // wrote.
    write(
        home.join(".cursor/hooks.json"),
        r#"{"version":1,"hooks":{"beforeSubmitPrompt":[{"command":"/x/crag hook prompt","timeout":8}]}}"#,
    );
    write(
        home.join(".cursor/mcp.json"),
        r#"{"mcpServers":{"crag":{"command":"/x/crag","args":["mcp"]}}}"#,
    );
    assert!(!cursor(&[&groks]));
    // With one that kept it, too.
    connect(Harness::Cursor, &home);
    assert!(!cursor(&[&groks]));

    // Any other thing there is the app's or the person's.
    for theirs in ["argv.json", "cli-config.json", "rules/mine.mdc"] {
        let path = home.join(".cursor").join(theirs);
        write(&path, "{}");
        assert!(cursor(&[&groks]), "{theirs}");
        std::fs::remove_file(&path).unwrap();
        let _ = std::fs::remove_dir(home.join(".cursor/rules"));
    }
    let own = r#"{"mcpServers":{"mine":{"command":"x"}}}"#;
    write(home.join(".cursor/mcp.json"), own);
    assert!(cursor(&[&groks]), "a server of their own");
    std::fs::remove_dir_all(home.join(".cursor")).unwrap();

    // The app that was never started, and the old command line, wherever on
    // the PATH the name comes first.
    let app = program_at(&home, "cursor", "app/bin");
    assert!(cursor(&[&app]));
    let old = program_at(&home, "cursor-agent", "cursor-agent/versions/2026.12.15");
    assert!(cursor(&[&groks, &old]));
    assert!(!cursor(&[&groks]));
    // An empty folder is one that somebody made for it.
    std::fs::create_dir_all(home.join(".cursor")).unwrap();
    assert!(cursor(&[]));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_program_its_maker_calls_legacy_is_told_from_the_one_that_replaced_it() {
    let home = home("legacy");
    let legacy = |h: Harness, dir: &PathBuf| {
        harness::with_path(vec![dir.clone()], || h.legacy()).map(|old| old.name)
    };
    let old = program_at(&home, "cursor-agent", "cursor-agent/versions/2026.12.15");
    let new = program_at(&home, "cursor-agent", ".grok/downloads/agent-host-2.0.25");
    assert_eq!(legacy(Harness::Cursor, &old), Some("Cursor CLI"));
    assert_eq!(legacy(Harness::Cursor, &new), None);
    let old = program_at(&home, "grok", ".grok/downloads/linux");
    let new = program_at(&home, "grok", ".grok/downloads/agent-host-2.0.25");
    let another = program_at(&home, "grok", "node_modules/somebody/grok");
    assert_eq!(legacy(Harness::GrokBuild, &old), Some("Grok CLI 1.x"));
    assert_eq!(legacy(Harness::GrokBuild, &new), None);
    assert_eq!(legacy(Harness::GrokBuild, &another), None);
    // Copies of it, as its installer makes on Windows.
    let copies = home.join(".grok/bin");
    for name in ["grok", "grok.exe", "agent-host.exe"] {
        write(copies.join(name), "");
    }
    assert_eq!(legacy(Harness::GrokBuild, &copies), None);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_command_that_names_no_folder_ran_where_the_app_is_open() {
    // Captured from Grok Build 2.0.25, which sends what Cursor sends.
    let got = tool(
        Harness::Cursor,
        json!({ "hook_event_name": "postToolUse", "workspace_roots": ["/w"], "cwd": "",
            "tool_name": "Shell", "tool_input": { "command": "exit 3", "cwd": "" } }),
    );
    assert_eq!(got.cwd, Some(PathBuf::from("/w")));
}

#[test]
fn crags_hooks_for_the_app_are_ones_the_command_line_passes_over() {
    let home = home("passes-over");
    let mine = r#"{"version":1,"hooks":{"stop":[{"command":"./mine.sh"}]}}"#;
    write(home.join(".cursor/hooks.json"), mine);
    let entries = |home: &Path| -> Vec<Value> {
        let v = edit::parse(&read(home.join(".cursor/hooks.json"))).unwrap();
        let lists = v["hooks"].as_object().unwrap().values();
        lists.flat_map(|l| l.as_array().unwrap().clone()).collect()
    };
    let crags = |e: &&Value| e["command"].as_str().unwrap().contains("crag");
    connect(Harness::Cursor, &home);
    connect(Harness::Cursor, &home);
    let all = entries(&home);
    assert_eq!(all.iter().filter(crags).count(), 5, "{all:?}");
    assert!(all.iter().filter(crags).all(|e| e["hooks"] == json!([])));
    assert!(all.contains(&json!({ "command": "./mine.sh" })));
    // Told to run this file's entries, it refuses that form and runs a plain
    // one once beside crag's own.
    write(
        home.join(".grok/config.toml"),
        "[features]\ncursor_hook_entries = true\n",
    );
    connect(Harness::Cursor, &home);
    let all = entries(&home);
    assert_eq!(all.iter().filter(crags).count(), 5, "{all:?}");
    assert!(all.iter().all(|e| e.get("hooks").is_none()));
    disconnect(Harness::Cursor, &home);
    assert_eq!(read(home.join(".cursor/hooks.json")), mine);
    let _ = std::fs::remove_dir_all(&home);
}

// ── Claude Code ────────────────────────────────────────────────

#[test]
fn a_failed_calls_answer_carries_the_failure_events_own_name() {
    // Claude Code 2.1.355: "Hook returned incorrect event name: expected
    // 'PostToolUseFailure' but got 'PostToolUse'".
    let named = |event| {
        let out = render_answer(Harness::ClaudeCode, Event::PostTool, event, "a note");
        let v: Value = serde_json::from_str(&out).unwrap();
        v["hookSpecificOutput"]["hookEventName"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(named(Some("PostToolUseFailure")), "PostToolUseFailure");
    assert_eq!(named(Some("PostToolUse")), "PostToolUse");
    assert_eq!(named(None), "PostToolUse");
    assert_eq!(named(Some("SomethingElse")), "PostToolUse");
}

#[test]
fn a_notebook_is_the_file_its_edit_names() {
    let edit = |h, name| {
        tool(
            h,
            json!({ "cwd": "/w", "session_id": "s", "tool_name": name,
                        "tool_input": { "notebook_path": "/w/a.ipynb", "new_source": "x" } }),
        )
    };
    for got in [
        edit(Harness::ClaudeCode, "NotebookEdit"),
        edit(Harness::QwenCode, "notebook_edit"),
    ] {
        assert_eq!(got.touched, [PathBuf::from("/w/a.ipynb")]);
        let name = got.tool.unwrap();
        assert!(crag_core::files::EDIT_TOOLS.contains(&name.as_str()));
    }
}

// ── each agent's own names for its tools ───────────────────────

#[test]
fn every_agents_save_is_known_as_crags_with_the_number_it_was_given() {
    let note = json!({ "headline": "h", "subject": "s", "story": "x", "project": "shop" });
    let said = "Saved #7 in shop.";
    let blocks = json!([{ "type": "text", "text": said }]);
    for (h, payload) in [
        (
            Harness::ClaudeCode,
            json!({ "tool_name": "mcp__crag__save", "tool_input": note, "tool_response": blocks }),
        ),
        (
            Harness::Codex,
            json!({ "tool_name": "mcp__crag__save", "tool_input": note, "tool_response": { "content": blocks, "isError": false } }),
        ),
        // `MCP:<tool_name>`, the result as JSON in a string.
        (
            Harness::Cursor,
            json!({ "tool_name": "MCP:save", "tool_input": note, "tool_output": json!({ "content": blocks }).to_string() }),
        ),
        // 2.0.25 and 1.0.116.
        (
            Harness::GrokBuild,
            json!({ "toolName": "crag__save", "toolInput": { "tool_name": "crag__save", "tool_input": note }, "toolResult": { "success": { "content": [{ "text": { "text": said } }] } } }),
        ),
        (
            Harness::GrokBuild,
            json!({ "toolName": "crag__save", "toolInput": { "tool_name": "crag__save", "tool_input": note }, "toolResult": { "type": "MCP", "tool_name": "save", "server_name": "crag", "output": { "OkayOutput": said } } }),
        ),
        // 1.0.129.
        (
            Harness::Copilot,
            json!({ "toolName": "crag-save", "toolArgs": note, "toolResult": { "resultType": "success", "textResultForLlm": said } }),
        ),
        // 0.74.1.
        (
            Harness::GeminiCli,
            json!({ "tool_name": "mcp_crag_save", "tool_input": note, "tool_response": { "llmContent": [{ "text": format!("<untrusted_context>\n{said}\n</untrusted_context>") }] } }),
        ),
        // Documentation only.
        (
            Harness::Kiro,
            json!({ "tool_name": "mcp_crag_save", "tool_input": note, "tool_response": { "success": true, "result": [said] } }),
        ),
        (
            Harness::Devin,
            json!({ "tool_name": "mcp__crag__save", "tool_input": note, "tool_response": { "success": true, "output": said, "error": null } }),
        ),
        // 0.31.0.
        (
            Harness::QwenCode,
            json!({ "tool_name": "mcp__crag__save", "tool_input": note, "tool_response": { "llmContent": blocks } }),
        ),
        // 1.39.0, and 1.31.0 before the names changed.
        (
            Harness::FactoryDroid,
            json!({ "tool_name": "crag__save", "tool_input": note, "tool_response": said }),
        ),
        (
            Harness::FactoryDroid,
            json!({ "tool_name": "crag___save", "tool_input": note, "tool_response": said }),
        ),
        (
            Harness::OpenCode,
            json!({ "tool_name": "crag_save", "tool_input": note, "tool_response": said }),
        ),
    ] {
        let got = tool(h, payload);
        assert_eq!(got.tool.as_deref(), Some("mcp__crag__save"), "{}", h.name());
        assert!(got.response.unwrap().contains(said), "{}", h.name());
        assert_eq!(got.project.as_deref(), Some("shop"), "{}", h.name());
    }
    // Cursor does not say whose tool it was: another server's stays itself.
    let other = json!({ "tool_name": "MCP:save", "tool_input": { "path": "/a", "text": "x" } });
    assert_eq!(
        tool(Harness::Cursor, other).tool.as_deref(),
        Some("MCP:save")
    );
}

#[test]
fn every_agent_names_the_file_it_opened_and_the_one_it_edited() {
    let patch = "*** Begin Patch\n*** Update File: a.py\n@@\n-x\n+y\n*** End Patch\n";
    for (h, opened, edited) in [
        (
            Harness::ClaudeCode,
            json!({ "tool_name": "Read", "tool_input": { "file_path": "/w/a.py" } }),
            json!({ "tool_name": "Edit", "tool_input": { "file_path": "/w/a.py" } }),
        ),
        (
            Harness::Cursor,
            json!({ "tool_name": "Read", "tool_input": { "file_path": "/w/a.py" } }),
            json!({ "hook_event_name": "afterFileEdit", "file_path": "/w/a.py" }),
        ),
        (
            Harness::GrokBuild,
            json!({ "toolName": "read_file", "toolInput": { "target_file": "/w/a.py" } }),
            json!({ "toolName": "search_replace", "toolInput": { "file_path": "/w/a.py" } }),
        ),
        (
            Harness::Copilot,
            json!({ "toolName": "view", "toolArgs": { "path": "/w/a.py" } }),
            json!({ "toolName": "apply_patch", "toolArgs": patch }),
        ),
        (
            Harness::GeminiCli,
            json!({ "tool_name": "read_file", "tool_input": { "file_path": "a.py" } }),
            json!({ "tool_name": "replace", "tool_input": { "file_path": "/w/a.py" } }),
        ),
        (
            Harness::Kiro,
            json!({ "tool_name": "read_file", "tool_input": { "path": "/w/a.py" } }),
            json!({ "tool_name": "str_replace", "tool_input": { "path": "/w/a.py" } }),
        ),
        (
            Harness::Devin,
            json!({ "tool_name": "read", "tool_input": { "file_path": "/w/a.py" } }),
            json!({ "tool_name": "edit", "tool_input": { "file_path": "/w/a.py" } }),
        ),
        (
            Harness::QwenCode,
            json!({ "tool_name": "read_file", "tool_input": { "file_path": "/w/a.py" } }),
            json!({ "tool_name": "edit", "tool_input": { "file_path": "/w/a.py" } }),
        ),
        (
            Harness::FactoryDroid,
            json!({ "tool_name": "Read", "tool_input": { "file_path": "/w/a.py" } }),
            json!({ "tool_name": "ApplyPatch", "tool_input": { "input": patch } }),
        ),
        (
            Harness::OpenCode,
            json!({ "tool_name": "read", "tool_input": { "path": "a.py" } }),
            json!({ "tool_name": "patch", "tool_input": { "patchText": patch } }),
        ),
    ] {
        for (what, mut payload) in [("opened", opened), ("edited", edited)] {
            payload["cwd"] = json!("/w");
            let got = tool(h, payload);
            let want = PathBuf::from("/w").join("a.py");
            assert_eq!(got.touched, [want], "{} {what}", h.name());
            let name = got.tool.unwrap();
            let edits = crag_core::files::EDIT_TOOLS.contains(&name.as_str());
            assert_eq!(edits, what == "edited", "{} {what}: {name}", h.name());
        }
    }
}

#[test]
fn a_file_codex_opens_through_the_shell_is_read_from_the_command() {
    // 0.179.0: tool_name "Bash", tool_input.command "cat src/refunds.py".
    let w = home("shell-reads");
    write(w.join("src/refunds.py"), "x");
    write(w.join("src/two words.py"), "x");
    let read = |command: &str| {
        let got = tool(
            Harness::Codex,
            json!({ "turn_id": "t", "cwd": w, "tool_name": "Bash", "tool_input": { "command": command } }),
        );
        got.touched
            .iter()
            .map(|p| crag_core::paths::slash(p.strip_prefix(&w).unwrap()))
            .collect::<Vec<_>>()
    };
    let absolute = format!(
        "head -20 '{}'",
        crag_core::paths::slash(w.join("src/refunds.py"))
    );
    for command in [
        "cat src/refunds.py",
        "sed -n '1,200p' src/refunds.py",
        "cd src && cat refunds.py | head -5",
        "/usr/bin/grep -n ROUND src/refunds.py; ls",
        "rg ROUND src/refunds.py > /dev/null",
        &absolute,
    ] {
        assert_eq!(read(command), ["src/refunds.py"], "{command}");
    }
    assert_eq!(
        read("cat 'src/two words.py' src/two\\ words.py"),
        ["src/two words.py"]
    );
    for command in [
        "ls src",
        "sed -i s/a/b/ src/refunds.py",
        "echo x > src/refunds.py",
        "cat src/missing.py",
        "python3 src/refunds.py",
    ] {
        assert!(read(command).is_empty(), "{command}");
    }
    // An agent with a tool of its own for it is not read this way.
    let bash =
        json!({ "cwd": w, "tool_name": "Bash", "tool_input": { "command": "cat src/refunds.py" } });
    assert!(tool(Harness::ClaudeCode, bash).touched.is_empty());
    let _ = std::fs::remove_dir_all(&w);
}

#[test]
fn a_command_that_failed_is_one_even_where_the_call_went_well() {
    for (h, payload, failed) in [
        // Copilot 1.0.129.
        (
            Harness::Copilot,
            json!({ "toolName": "bash", "toolArgs": { "command": "exit 3" }, "toolResult": { "resultType": "success", "textResultForLlm": "\n<shellId: 1 completed with exit code 3>" } }),
            true,
        ),
        (
            Harness::Copilot,
            json!({ "toolName": "bash", "toolArgs": { "command": "ls" }, "toolResult": { "textResultForLlm": "a\n<shellId: 0 completed with exit code 0>" } }),
            false,
        ),
        (
            Harness::Copilot,
            json!({ "toolName": "view", "toolArgs": { "path": "/x" }, "error": "no such file" }),
            true,
        ),
        // Devin 3000.18.2.
        (
            Harness::Devin,
            json!({ "tool_name": "exec", "tool_input": { "command": "ls /no" }, "tool_response": { "success": true, "output": "No such file\n\n\nExit code: 2", "error": null } }),
            true,
        ),
        (
            Harness::Devin,
            json!({ "tool_name": "exec", "tool_input": { "command": "ls" }, "tool_response": { "success": true, "output": "a\n\nExit code: 0", "error": null } }),
            false,
        ),
        // A file that ends that way is not a command that did.
        (
            Harness::Devin,
            json!({ "tool_name": "read", "tool_input": { "file_path": "/log" }, "tool_response": { "success": true, "output": "Exit code: 2", "error": null } }),
            false,
        ),
        // Grok Build 2.0.25.
        (
            Harness::GrokBuild,
            json!({ "toolName": "run_terminal_command", "toolInput": { "command": "false" }, "toolResult": { "type": "Bash", "exit_code": 1, "output": [102], "output_for_prompt": "exit: 1" } }),
            true,
        ),
        // Qwen Code 0.31.0: the failure event carries `error` and no result.
        (
            Harness::QwenCode,
            json!({ "tool_name": "run_shell_command", "tool_input": { "command": "x" }, "error": "boom" }),
            true,
        ),
    ] {
        let got = tool(h, payload);
        assert_eq!(got.call.unwrap().ok, Some(!failed), "{}", h.name());
        assert!(
            got.response.is_some() || h == Harness::Copilot,
            "{}",
            h.name()
        );
    }
}

#[test]
fn a_turns_last_answer_is_read_where_each_agent_puts_it_and_once() {
    let reply = |h, v: Value| tool(h, v).reply;
    assert_eq!(
        reply(Harness::Cursor, json!({ "text": "done" })).as_deref(),
        Some("done")
    );
    let gemini = json!({ "prompt": "p", "prompt_response": "done", "stop_hook_active": false });
    assert_eq!(reply(Harness::GeminiCli, gemini).as_deref(), Some("done"));
    let grok = |reason| json!({ "reason": reason, "last_assistant_message": "done" });
    assert_eq!(
        reply(Harness::GrokBuild, grok("end_turn")).as_deref(),
        Some("done")
    );
    assert_eq!(reply(Harness::GrokBuild, grok("shutdown")), None);
}

#[test]
fn a_grok_read_keeps_the_files_text_once() {
    let text = "from decimal import ROUND_HALF_UP";
    let got = tool(
        Harness::GrokBuild,
        json!({ "toolName": "read_file", "toolInput": { "target_file": "/w/a" },
        "toolResult": { "type": "ReadFile", "FileContent": { "content": format!("1\u{2192}{text}"),
            "content_concise": format!("1\u{2192}{text}"), "raw_output": text } } }),
    );
    assert_eq!(got.response.as_deref(), Some(text));
}

// ── what each is asked to allow ────────────────────────────────

#[test]
fn each_agents_own_way_of_allowing_crags_tools_is_used() {
    let home = home("allow");
    write(home.join(".cursor/cli-config.json"), "{}");
    write(
        home.join(".cursor/permissions.json"),
        "{\n  // mine\n  \"terminalAllowlist\": []\n}",
    );
    write(
        home.join(".qwen/settings.json"),
        r#"{"mcpServers":{"crag":{"command":"c","trust":true}}}"#,
    );
    for h in Harness::ALL {
        connect(h, &home);
    }
    let json = |rel: &str| edit::parse(&read(home.join(rel))).unwrap();
    assert_eq!(
        json(".claude/settings.json")["permissions"]["allow"],
        json!(["mcp__crag"])
    );
    assert_eq!(
        json(".cursor/cli-config.json")["permissions"]["allow"],
        json!(["Mcp(crag:*)"])
    );
    let app = json(".cursor/permissions.json");
    assert!(
        app.get("mcpAllowlist").is_none(),
        "a list started here would replace the app's own"
    );
    let qwen = json(".qwen/settings.json");
    assert_eq!(
        qwen["permissions"]["allow"],
        json!(["mcp__crag__save", "mcp__crag__recall"])
    );
    assert!(
        qwen["mcpServers"]["crag"].get("trust").is_none(),
        "with it the rules count for nothing"
    );
    assert_eq!(qwen["mcpServers"]["crag"]["alwaysLoadTools"], true);
    assert_eq!(
        json(".gemini/settings.json")["mcpServers"]["crag"]["trust"],
        true
    );
    assert_eq!(
        json(".factory/settings.json")["mcpAutonomyOverrides"]["crag"]["defaultLevel"],
        "low"
    );
    let devin = Harness::Devin.placed(&home, "{config}/devin/config.json");
    assert!(read(devin).contains("mcp__crag__*"));
    assert!(read(home.join(".grok/config.toml")).contains("allow = [\"MCPTool(crag__*)\"]"));
    assert_eq!(
        read(home.join(".kiro/settings/permissions.yaml")),
        "rules:\n  - capability: mcp\n    match: [\"crag/recall\", \"crag/save\"]\n    effect: allow\n"
    );
    assert_eq!(
        json(".copilot/mcp-config.json")["mcpServers"]["crag"]["tools"],
        json!(["*"])
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_kiro_rule_goes_among_the_persons_own_and_comes_out() {
    let home = home("kiro-rules");
    let file = home.join(".kiro/settings/permissions.yaml");
    for (text, gets) in [
        ("rules:\n  - capability: shell\n    effect: ask\n", true),
        ("# mine\nrules:\n- capability: shell\n  effect: ask\n", true),
        ("rules: []\n", true),
        (
            "rules:\r\n  - capability: shell\r\n    effect: ask\r\n",
            true,
        ),
        // Any other layout is not one to guess at.
        ("rules: [{capability: shell, effect: ask}]\n", false),
        (
            "rules:\n  - capability: mcp\n    match: [\"crag/*\"]\n    effect: ask\n",
            false,
        ),
    ] {
        write(&file, text);
        connect(Harness::Kiro, &home);
        let with = read(&file);
        assert_eq!(with.contains("crag/save"), gets, "{with}");
        assert_eq!(with.contains("\r\n"), text.contains("\r\n"), "{with:?}");
        disconnect(Harness::Kiro, &home);
        assert_eq!(read(&file), text);
    }
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn an_agent_that_calls_itself_something_else_is_named_in_its_own_entry() {
    let home = home("named");
    for (h, named) in [
        (Harness::GrokBuild, true),
        (Harness::Devin, true),
        (Harness::QwenCode, true),
        (Harness::FactoryDroid, true),
        (Harness::ClaudeCode, false),
        (Harness::Copilot, false),
    ] {
        harness::register_mcp(h, &home, "/x/crag", "http://127.0.0.1:1").unwrap();
        let text = read(h.mcp_config_path(&home).unwrap());
        assert_eq!(text.contains("--harness"), named, "{}: {text}", h.name());
        if named {
            assert!(text.contains(h.name()), "{text}");
        }
        assert!(Harness::says_which_session(h.name()));
    }
    let _ = std::fs::remove_dir_all(&home);
}

// ── Codex ──────────────────────────────────────────────────────

#[test]
fn what_a_person_decided_about_a_codex_hook_goes_with_the_hook() {
    let home = home("codex-follow");
    let hooks = Harness::Codex.config_path(&home);
    let config = Harness::Codex.mcp_config_path(&home).unwrap();
    let at = |place: &str| format!("{}:{place}", hooks.to_string_lossy());
    let mine = |c: &str| json!({ "hooks": [{ "type": "command", "command": c }] });
    connect(Harness::Codex, &home);
    // Two of the person's own after crag's: one trusted, one turned off.
    let mut v: Value = serde_json::from_str(&read(&hooks)).unwrap();
    let list = v["hooks"]["UserPromptSubmit"].as_array_mut().unwrap();
    list.extend([mine("log"), mine("spy")]);
    write(&hooks, &v.to_string());
    let mut toml: toml_edit::DocumentMut = read(&config).parse().unwrap();
    for (place, key, value) in [
        (
            "user_prompt_submit:1:0",
            "trusted_hash",
            toml_edit::value("sha256:log"),
        ),
        ("user_prompt_submit:2:0", "enabled", toml_edit::value(false)),
    ] {
        toml["hooks"]["state"][&at(place)] = toml_edit::table();
        toml["hooks"]["state"][&at(place)][key] = value;
    }
    write(&config, &toml.to_string());

    let decided = |place: &str| {
        let doc: toml_edit::DocumentMut = read(&config).parse().unwrap();
        let state = doc
            .get("hooks")
            .and_then(|h| h.get("state"))
            .and_then(|s| s.get(at(place)));
        state.map(|s| {
            (
                s.get("trusted_hash")
                    .and_then(|t| t.as_str())
                    .map(String::from),
                s.get("enabled").and_then(|e| e.as_bool()),
            )
        })
    };
    let log = Some((Some("sha256:log".to_string()), None));
    let spy = Some((None, Some(false)));
    // Installing again moves nobody.
    let before = (read(&hooks), read(&config));
    connect(Harness::Codex, &home);
    assert_eq!((read(&hooks), read(&config)), before);
    assert_eq!(decided("user_prompt_submit:1:0"), log);
    assert_eq!(decided("user_prompt_submit:2:0"), spy);
    // Uninstalling moves both up one, and their entries with them.
    disconnect(Harness::Codex, &home);
    assert_eq!(decided("user_prompt_submit:0:0"), log, "{}", read(&config));
    assert_eq!(decided("user_prompt_submit:1:0"), spy);
    assert_eq!(decided("user_prompt_submit:2:0"), None);
    assert!(!read(&config).contains("crag hook"));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn codex_is_told_in_the_file_it_reads_and_status_sees_what_is_switched_off() {
    let home = home("codex-override");
    let over = home.join(".codex/AGENTS.override.md");
    connect(Harness::Codex, &home);
    let clear = |home: &Path| gates::check("codex", home, &[]).iter().all(|f| f.ok);
    assert!(clear(&home));
    write(&over, "Only this.\n");
    connect(Harness::Codex, &home);
    assert!(read(&over).contains("crag:begin"));
    assert!(!read(home.join(".codex/AGENTS.md")).contains("crag:begin"));
    disconnect(Harness::Codex, &home);
    assert_eq!(read(&over), "Only this.\n");

    connect(Harness::Codex, &home);
    let config = home.join(".codex/config.toml");
    let on = read(&config);
    for off in [
        format!("features.hooks = false\n{on}"),
        on.replace(
            "[mcp_servers.crag]\n",
            "[mcp_servers.crag]\nenabled = false\n",
        ),
    ] {
        write(&config, &off);
        assert!(!clear(&home), "{off}");
    }
    let _ = std::fs::remove_dir_all(&home);
}

// ── instructions ───────────────────────────────────────────────

#[test]
fn devin_keeps_the_rules_a_person_has_for_windsurf_and_is_told_once() {
    let home = home("devin-rules");
    let old = home.join(".devin/global_rules.md");
    // What crag 1.0.8 wrote there: Devin then reads neither the person's
    // ~/.windsurf/global_rules.md, nor an emptied file's.
    write(&old, &instructions::with_block(""));
    connect(Harness::Devin, &home);
    assert!(!old.exists());
    let told = instructions::path_for(Harness::Devin, &home).unwrap();
    assert!(told.ends_with("devin/AGENTS.md"));
    assert!(read(&told).contains("crag:begin"));

    // Claude Code's file has the block too, and Devin reads that one.
    let all = |_: Harness| true;
    connect(Harness::ClaudeCode, &home);
    instructions::settle(&home, &all);
    assert!(!told.exists());
    // Unless the person turned that off.
    let config = Harness::Devin.placed(&home, "{config}/devin/config.json");
    write(&config, r#"{"read_config_from":{"claude":false}}"#);
    instructions::settle(&home, &all);
    assert!(read(&told).contains("crag:begin"));
    assert!(gates::check("devin", &home, &[]).iter().any(|f| !f.ok));
    write(&config, "{}");
    // Claude Code's gone, Devin gets its own again.
    disconnect(Harness::ClaudeCode, &home);
    instructions::settle(&home, &all);
    assert!(read(&told).contains("crag:begin"));
    let _ = std::fs::remove_dir_all(&home);
}

// ── Factory Droid ──────────────────────────────────────────────

#[test]
fn droids_own_hook_file_gets_crags_hooks_when_there_is_one() {
    let home = home("droid-hooks");
    let (settings, own) = (
        home.join(".factory/settings.json"),
        home.join(".factory/hooks.json"),
    );
    connect(Harness::FactoryDroid, &home);
    assert!(read(&settings).contains("crag hook prompt"));
    // The person adds a hook through Droid's /hooks, which writes this file.
    let mine = "{\n  \"PostToolUse\": [\n    { \"hooks\": [{ \"type\": \"command\", \"command\": \"fmt\" }] }\n  ]\n}\n";
    write(&own, mine);
    let shadowed = |home: &Path| {
        gates::check("factory-droid", home, &[])
            .iter()
            .any(|f| !f.ok)
    };
    assert!(shadowed(&home));
    connect(Harness::FactoryDroid, &home);
    assert!(!shadowed(&home));
    let v = edit::parse(&read(&own)).unwrap();
    assert!(
        v.get("hooks").is_none(),
        "the file is the map of events: {v}"
    );
    assert_eq!(v["PostToolUse"].as_array().unwrap().len(), 2);
    assert_eq!(v["UserPromptSubmit"].as_array().unwrap().len(), 1);
    assert!(!read(&settings).contains("crag hook"));
    disconnect(Harness::FactoryDroid, &home);
    assert_eq!(read(&own), mine);
    assert!(!settings.exists());

    // Where Factory documents the switch, and where it does nothing.
    connect(Harness::FactoryDroid, &home);
    write(&own, r#"{"hooksDisabled": true}"#);
    assert!(shadowed(&home));
    write(&own, "{}");
    write(&settings, r#"{"hooksDisabled": true}"#);
    assert!(!shadowed(&home));
    let _ = std::fs::remove_dir_all(&home);
}

// ── switched off by the person ─────────────────────────────────

#[test]
fn status_says_when_crag_is_switched_off_in_the_agent_itself() {
    let home = home("switched-off");
    let clear = |h: Harness| gates::check(h.name(), &home, &[]).iter().all(|f| f.ok);
    for h in [Harness::GeminiCli, Harness::QwenCode, Harness::Copilot] {
        connect(h, &home);
        assert!(
            clear(h),
            "{}: {:?}",
            h.name(),
            gates::check(h.name(), &home, &[])
        );
    }
    let set = |h: Harness, change: &dyn Fn(&mut Value)| {
        let path = h.config_path(&home);
        let was = read(&path);
        let mut v: Value = serde_json::from_str(&was).unwrap();
        change(&mut v);
        write(&path, &v.to_string());
        let clear = clear(h);
        write(&path, &was);
        clear
    };
    assert!(!set(Harness::GeminiCli, &|v| {
        v["hooksConfig"]["disabled"] = json!(["/x/bin/crag hook prompt --harness gemini-cli"]);
    }));
    assert!(!set(Harness::GeminiCli, &|v| v["mcp"]["excluded"] =
        json!(["crag"])));
    assert!(!set(Harness::GeminiCli, &|v| v["mcp"]["allowed"] =
        json!(["maps"])));
    assert!(!set(Harness::QwenCode, &|v| {
        v["hooks"]["disabled"] = json!(["v1:UserPromptSubmit:*:575e984f68afc9a6"]);
    }));
    assert!(!set(Harness::Copilot, &|v| v["disableAllHooks"] = json!(true)));
    let _ = std::fs::remove_dir_all(&home);
}
