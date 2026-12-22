"""The eleven agents crag connects: what `crag init` should write for each, and
how each one runs it.

This is written from the agents' own documentation and source, not from crag's,
so a mistake crag makes about an agent shows up as a failed check instead of
being copied here. Every payload says where its shape comes from. `unconfirmed`
names what no public page or source says: those parts are a best guess until
somebody captures the real thing (README.md says how).

Paths are relative to the home folder. `@HOME@` in a file's text is the home.
"""

import hashlib
import json
import uuid

PROMPT, POST, PRE, REPLY = "prompt", "post-tool", "pre-tool", "reply"


def pretty(value):
    return json.dumps(value, indent=2, ensure_ascii=False) + "\n"


class Hook:
    """One hook entry crag should have installed."""

    def __init__(self, moment, event, matcher=None):
        self.moment = moment
        self.event = event
        self.matcher = matcher


class Session:
    """One session of an agent: what its payloads are filled from."""

    def __init__(self, tool, home, project, path, n):
        self.id = tool.session_id(n)
        self.turn = str(uuid.uuid4())
        self.home = home
        self.cwd = str(project)
        self.file = str(project / path)
        self.rel = path
        self.text = (project / path).read_text(encoding="utf-8")
        self.old = self.text.splitlines()[-1]
        self.new = self.old
        self.transcript = None


class Tool:
    """What every agent has in common. Each agent below says what differs."""

    key = name = ""
    # What the agent leaves in a home folder it was just installed in, and what
    # crag knows it by: `None` is a folder.
    fresh = {}
    # Every file crag writes or edits, and its format.
    files = {}
    # Where the hooks are, how they are laid out (groups, flat, kiro, plugin)
    # and what they are.
    hooks_file = ""
    layout = "groups"
    hooks = ()
    # Milliseconds or seconds: what one unit of `timeout` is worth in seconds.
    unit = 1.0
    # The MCP entry: file, the keys that lead to it, and what it must hold
    # besides the command.
    mcp_file = ""
    mcp_at = ("mcpServers", "crag")
    mcp_argv = False
    mcp_holds = {}
    # The file with crag's instructions, None where the site says there is none.
    block = None
    # What the site and agents.json say: notes come with the prompt; notes come
    # after a tool call, when a file is opened or edited.
    with_prompt = True
    after_tool = True
    # How the agent reads what a hook prints: text, envelope, context, dropped.
    reads_prompt = "text"
    reads_tool = "envelope"
    # How it runs a hook's command line.
    shell = ("/bin/sh", "-c")
    # The name it gives itself over MCP.
    client = ""
    unconfirmed = ()
    # Files crag adds itself to only where the agent already made them.
    if_there = ()
    # Events crag installs a hook for that the agent's own pages do not name.
    unknown_events = ()
    # Plugin interfaces to play in turn, for an agent whose hook is a plugin.
    apis = (None,)

    def own(self, home):
        """A person's own configuration, in the agent's format."""
        return {}

    # The same with comments in it, where the agent documents that it reads them.
    commented = {}

    def session_id(self, n):
        return str(uuid.uuid4())

    def env(self, s):
        return {}

    def hook_cwd(self, s):
        return s.cwd

    def extra(self, home, docs):
        """What else crag should have written: (id, what, whether it is there)."""
        return []

    # What the agent sends for each thing that happens. None where it sends
    # nothing, or where crag installs no hook for it.
    def prompt(self, s, text):
        return None

    def before(self, s):
        return None

    def opened(self, s):
        return None

    def edited(self, s):
        return None

    def saved(self, s, args, reply):
        return None

    def failed(self, s):
        return None

    def ended(self, s, text):
        return None


class Real:
    """How the harness runs an agent's own program, for the scene that needs
    it. The model is a script on this machine (fake_model.py), so there is no
    account: `env` gives its address, and a key that is not one."""

    # Prints its version.
    version = ("--version",)
    # Commands that show what it made of crag's entries: (arguments, pattern).
    accepts = ()

    def set_up(self, m):
        """What a person's answers leave behind the first time they start it:
        how they sign in, and that they trust the project's folder."""

    def env(self, url):
        return {}

    def ask(self, prompt, url):
        """The arguments that run one prompt to its end with no terminal."""
        raise NotImplementedError

    # Its own tool calls, as its model makes them: (name, arguments).
    def read(self, s):
        raise NotImplementedError

    def edit(self, s):
        raise NotImplementedError

    def save(self, note):
        raise NotImplementedError

    # What the third session does to the file, which should bring the note.
    touches = "opened"

    def touch(self, s):
        return self.read(s)


def has(docs, path, *keys):
    at = docs.get(path)
    for k in keys:
        at = at.get(k) if isinstance(at, dict) else None
    return at


# The four hooks of Claude Code's layout, which several agents copied.
def claude_hooks(prompt="UserPromptSubmit", matcher="*"):
    return (
        Hook(PROMPT, prompt),
        Hook(POST, "PostToolUse", matcher),
        Hook(POST, "PostToolUseFailure", matcher),
        Hook(PRE, "PreToolUse", matcher),
        Hook(REPLY, "Stop", matcher),
    )


OWN_RULES = "# My rules\n\n- Never push to main.\n- Réponds en français.\n\n## Style\n\nShort commits"


# ── Claude Code ────────────────────────────────────────────────────────────
class ClaudeCode(Tool):
    """code.claude.com/docs/en/hooks (read 2026-12-22): common fields, Read and
    Write examples, PostToolUseFailure, `sh -c`, CLAUDE_PROJECT_DIR."""

    key, name = "claude-code", "Claude Code"
    fresh = {".claude": None}
    files = {
        ".claude/settings.json": "json",
        ".claude.json": "json",
        ".claude/CLAUDE.md": "text",
    }
    hooks_file = ".claude/settings.json"
    hooks = claude_hooks()
    mcp_file = ".claude.json"
    block = ".claude/CLAUDE.md"
    client = "claude-code"

    def own(self, home):
        return {
            ".claude/settings.json": """{
    "model": "opus",
    "permissions": {
        "allow": ["Bash(npm run test:*)", "Read(~/notes/**)"],
        "deny": ["Read(./.env)"]
    },
    "hooks": {
        "UserPromptSubmit": [
            { "hooks": [{ "type": "command", "command": "~/bin/log-prompt.sh", "timeout": 10 }] }
        ],
        "PostToolUse": [
            { "matcher": "Edit|Write", "hooks": [{ "type": "command", "command": "npx prettier --check ." }] }
        ],
        "Notification": [
            { "hooks": [{ "type": "command", "command": "notify-send Claude" }] }
        ]
    },
    "statusLine": { "type": "command", "command": "~/.claude/statusline.sh" }
}""",
            # As Claude Code writes it: two spaces, nothing after the last brace.
            ".claude.json": pretty(
                {
                    "numStartups": 42,
                    "theme": "dark",
                    "mcpServers": {
                        "github": {"type": "http", "url": "https://api.githubcopilot.com/mcp/"},
                        "files": {"command": "npx", "args": ["-y", "server-files", "/srv"]},
                    },
                    "projects": {"/srv/site": {"allowedTools": [], "hasTrustDialogAccepted": True}},
                }
            ).rstrip("\n"),
            ".claude/CLAUDE.md": OWN_RULES,
        }

    def extra(self, home, docs):
        allow = has(docs, ".claude/settings.json", "permissions", "allow") or []
        yield "allowed", "crag's tools are allowed once (mcp__crag)", allow.count("mcp__crag") == 1

    def env(self, s):
        return {"CLAUDE_PROJECT_DIR": s.cwd}

    def common(self, s, event):
        if s.transcript is None:
            folder = s.home / ".claude/projects" / s.cwd.replace("/", "-")
            folder.mkdir(parents=True, exist_ok=True)
            s.transcript = folder / f"{s.id}.jsonl"
        return {
            "session_id": s.id,
            "prompt_id": s.turn,
            "transcript_path": str(s.transcript),
            "cwd": s.cwd,
            "permission_mode": "default",
            "hook_event_name": event,
        }

    def prompt(self, s, text):
        s.turn = str(uuid.uuid4())
        v = {**self.common(s, "UserPromptSubmit"), "prompt": text}
        # Claude Code has written the turn's line by the time its hook runs.
        line = {
            "type": "user",
            "sessionId": s.id,
            "promptId": s.turn,
            "timestamp": "2026-12-22T09:00:00.000Z",
            "origin": {"kind": "human"},
            "message": {"role": "user", "content": text},
        }
        with open(s.transcript, "a", encoding="utf-8") as f:
            f.write(json.dumps(line) + "\n")
        return v

    def tool(self, s, event, tool, given, **more):
        return {
            **self.common(s, event),
            "tool_name": tool,
            "tool_input": given,
            "tool_use_id": "toolu_01" + uuid.uuid4().hex[:22],
            **more,
        }

    def before(self, s):
        return self.tool(s, "PreToolUse", "Read", {"file_path": s.file})

    def opened(self, s):
        lines = s.text.count("\n") + 1
        kept = {
            "filePath": s.file,
            "content": s.text,
            "numLines": lines,
            "startLine": 1,
            "totalLines": lines,
        }
        return self.tool(
            s,
            "PostToolUse",
            "Read",
            {"file_path": s.file},
            tool_response={"type": "text", "file": kept},
            duration_ms=9,
        )

    def edited(self, s):
        change = {"file_path": s.file, "old_string": s.old, "new_string": s.new, "replace_all": False}
        done = {
            "filePath": s.file,
            "oldString": s.old,
            "newString": s.new,
            "originalFile": s.text,
            "structuredPatch": [],
            "userModified": False,
            "replaceAll": False,
        }
        return self.tool(s, "PostToolUse", "Edit", change, tool_response=done, duration_ms=12)

    def saved(self, s, args, reply):
        said = [{"type": "text", "text": reply}]
        return self.tool(s, "PostToolUse", "mcp__crag__save", args, tool_response=said, duration_ms=30)

    def failed(self, s):
        return self.tool(
            s,
            "PostToolUseFailure",
            "Bash",
            {"command": "npm test", "description": "Run the tests"},
            error="Exit code 1\nError: Cannot find module 'express'",
            is_interrupt=False,
            duration_ms=4187,
        )

    def ended(self, s, text):
        return {**self.common(s, "Stop"), "stop_hook_active": False, "last_assistant_message": text}


class RealClaudeCode(Real):
    """npm: @anthropic-ai/claude-code, bin/claude."""

    accepts = ((("mcp", "list"), r"crag:.*Connected"),)

    def set_up(self, m):
        path = m.home / ".claude.json"
        state = json.loads(path.read_text(encoding="utf-8")) if path.exists() else {}
        state.setdefault("projects", {}).setdefault(str(m.project), {})["hasTrustDialogAccepted"] = True
        path.write_text(json.dumps(state, indent=2), encoding="utf-8")

    def env(self, url):
        return {
            "ANTHROPIC_BASE_URL": url,
            "ANTHROPIC_API_KEY": "no-key-scripted-model",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
            "DISABLE_AUTOUPDATER": "1",
        }

    def ask(self, prompt, url):
        return ["-p", prompt, "--permission-mode", "acceptEdits"]

    def read(self, s):
        return "Read", {"file_path": s.file}

    def edit(self, s):
        return "Edit", {"file_path": s.file, "old_string": s.old, "new_string": s.new}

    def save(self, note):
        return "mcp__crag__save", note


# ── Codex ──────────────────────────────────────────────────────────────────
def codex_hash(event, matcher, hook):
    """The hash Codex records when a person trusts a hook: openai/codex at
    e966c45, hooks/src/engine/discovery.rs `hook_hash` and
    config/src/fingerprint.rs `version_for_toml`."""
    handler = {
        "type": "command",
        "command": hook["command"],
        "timeout": hook.get("timeout", 600),
        "async": hook.get("async", False),
    }
    what = {"event_name": event, "hooks": [handler]}
    if matcher is not None and event not in ("user_prompt_submit", "stop"):
        what["matcher"] = matcher
    text = json.dumps(what, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return "sha256:" + hashlib.sha256(text.encode()).hexdigest()


def snake(event):
    return "".join("_" + c.lower() if c.isupper() else c for c in event).lstrip("_")


class Codex(Tool):
    """learn.chatgpt.com/docs/hooks (read 2026-12-22) and openai/codex at
    e966c45: `$SHELL -lc`, `mcp__<server>__<tool>`, `apply_patch`. Codex has no
    tool that opens a file: it reads one through the shell, which names none."""

    key, name = "codex", "Codex"
    fresh = {".codex": None}
    files = {
        ".codex/hooks.json": "json",
        ".codex/config.toml": "toml",
        ".codex/AGENTS.md": "text",
    }
    hooks_file = ".codex/hooks.json"
    hooks = tuple(h for h in claude_hooks() if h.event != "PostToolUseFailure")
    mcp_file = ".codex/config.toml"
    mcp_at = ("mcp_servers", "crag")
    block = ".codex/AGENTS.md"
    shell = ("/bin/bash", "-lc")
    client = "codex-mcp-client"

    def own(self, home):
        mine = {"type": "command", "command": "~/bin/log-prompt.sh", "timeout": 10}
        trusted = codex_hash("user_prompt_submit", None, mine)
        return {
            ".codex/hooks.json": """{
    "hooks": {
        "UserPromptSubmit": [
            { "hooks": [{ "type": "command", "command": "~/bin/log-prompt.sh", "timeout": 10 }] }
        ]
    }
}""",
            ".codex/config.toml": f"""# written by hand: keep the comments
model = "gpt-5-codex"      # the default
approval_policy = "on-request"

[mcp_servers.docs]         # company docs
command = "npx"
args = [ "-y", "server-docs" ]

[mcp_servers.docs.env]
DOCS_ROOT = "/srv/docs"

[hooks.state."{home}/.codex/hooks.json:user_prompt_submit:0:0"]
trusted_hash = "{trusted}"

[projects."/srv/site"]
trust_level = "trusted\"""",
            ".codex/AGENTS.md": OWN_RULES,
        }

    def extra(self, home, docs):
        state = has(docs, ".codex/config.toml", "hooks", "state") or {}
        for event, groups in (has(docs, ".codex/hooks.json", "hooks") or {}).items():
            for g, group in enumerate(groups):
                for h, hook in enumerate(group.get("hooks", [])):
                    key = f"{home}/.codex/hooks.json:{snake(event)}:{g}:{h}"
                    want = codex_hash(snake(event), group.get("matcher"), hook)
                    whose = "crag's" if "crag" in hook["command"] else "the person's own"
                    yield (
                        "trusted",
                        f"{whose} {event} hook is trusted under Codex's own hash",
                        state.get(key, {}).get("trusted_hash") == want,
                    )
        entry = has(docs, ".codex/config.toml", "mcp_servers", "crag") or {}
        yield "allowed", "crag's tools are approved", entry.get("default_tools_approval_mode") == "approve"

    def common(self, s, event):
        if s.transcript is None:
            folder = s.home / ".codex/sessions/2026/12/22"
            folder.mkdir(parents=True, exist_ok=True)
            s.transcript = folder / f"rollout-2026-12-22T09-00-00-{s.id}.jsonl"
            meta = {"timestamp": "2026-12-22T09:00:00.000Z", "type": "session_meta", "payload": {"id": s.id}}
            s.transcript.write_text(json.dumps(meta) + "\n", encoding="utf-8")
        return {
            "session_id": s.id,
            "transcript_path": str(s.transcript),
            "cwd": s.cwd,
            "hook_event_name": event,
            "model": "gpt-5-codex",
            "turn_id": s.turn,
            "permission_mode": "default",
        }

    def prompt(self, s, text):
        s.turn = str(uuid.uuid4())
        return {**self.common(s, "UserPromptSubmit"), "prompt": text}

    def tool(self, s, event, tool, given, **more):
        call = {"tool_name": tool, "tool_use_id": "call_" + uuid.uuid4().hex[:24], "tool_input": given}
        return {**self.common(s, event), **call, **more}

    def before(self, s):
        return self.tool(s, "PreToolUse", "Bash", {"command": f"sed -n 1,200p {s.rel}"})

    def edited(self, s):
        patch = f"*** Begin Patch\n*** Update File: {s.rel}\n@@\n-{s.old}\n+{s.new}\n*** End Patch\n"
        return self.tool(
            s, "PostToolUse", "apply_patch", {"command": patch}, tool_response="Success. Updated 1 file"
        )

    def saved(self, s, args, reply):
        said = {"content": [{"type": "text", "text": reply}], "isError": False}
        return self.tool(s, "PostToolUse", "mcp__crag__save", args, tool_response=said)

    def ended(self, s, text):
        return {**self.common(s, "Stop"), "stop_hook_active": False, "last_assistant_message": text}


# ── Cursor ─────────────────────────────────────────────────────────────────
class Cursor(Tool):
    """cursor.com/docs/agent/hooks (read 2026-12-22, served from
    docs.grok.com/build/agents-window/hooks): fields, answers, user hooks run in
    ~/.cursor. A prompt hook answers `continue` and `user_message` only."""

    key, name = "cursor", "Cursor"
    fresh = {".cursor": None}
    files = {".cursor/hooks.json": "json", ".cursor/mcp.json": "json"}
    hooks_file = ".cursor/hooks.json"
    layout = "flat"
    hooks = (Hook(PROMPT, "beforeSubmitPrompt"), Hook(POST, "afterFileEdit"))
    mcp_file = ".cursor/mcp.json"
    with_prompt = after_tool = False
    reads_prompt = reads_tool = "dropped-json"
    client = "cursor-vscode"
    if_there = (".cursor/cli-config.json",)
    unconfirmed = ("the name Cursor gives itself over MCP", "the folder Cursor starts an MCP server in")

    def own(self, home):
        return {
            ".cursor/hooks.json": """{
    "version": 1,
    "hooks": {
        "beforeShellExecution": [{ "command": "./hooks/audit.sh" }],
        "afterFileEdit": [{ "command": "./hooks/format.sh" }]
    }
}""",
            ".cursor/mcp.json": """{
  "mcpServers": {
    "figma": { "url": "http://127.0.0.1:3845/mcp" }
  }
}""",
            ".cursor/cli-config.json": """{
  "version": 1,
  "editor": { "vimMode": true },
  "permissions": { "allow": ["Shell(ls)"], "deny": [] }
}""",
        }

    def extra(self, home, docs):
        path = home / ".cursor/cli-config.json"
        if path.exists():
            allow = json.loads(path.read_text(encoding="utf-8"))["permissions"]["allow"]
            yield (
                "allowed",
                "Cursor's CLI allows crag's tools once (Mcp(crag:*))",
                allow.count("Mcp(crag:*)") == 1,
            )

    def env(self, s):
        return {"CURSOR_PROJECT_DIR": s.cwd, "CURSOR_VERSION": "3.2.0", "CLAUDE_PROJECT_DIR": s.cwd}

    def hook_cwd(self, s):
        return str(s.home / ".cursor")

    def common(self, s, event):
        return {
            "conversation_id": s.id,
            "generation_id": s.turn,
            "model": "composer-2",
            "model_id": "composer-2",
            "model_params": [],
            "hook_event_name": event,
            "cursor_version": "3.2.0",
            "workspace_roots": [s.cwd],
            "user_email": None,
            "transcript_path": None,
        }

    def prompt(self, s, text):
        s.turn = str(uuid.uuid4())
        return {**self.common(s, "beforeSubmitPrompt"), "prompt": text, "attachments": []}

    def edited(self, s):
        edits = [{"old_string": s.old, "new_string": s.new}]
        return {**self.common(s, "afterFileEdit"), "file_path": s.file, "edits": edits}


# ── Grok Build ─────────────────────────────────────────────────────────────
class GrokBuild(Tool):
    """xai-org/grok-build at 2bdd1d6: xai-grok-hooks (event.rs, runner/command.rs,
    matcher.rs), read_file's `target_file`, search_replace's `file_path`, MCP
    tools as `<server>__<tool>`. A prompt hook's context is discarded."""

    key, name = "grok-build", "Grok Build"
    fresh = {".grok": None}
    files = {".grok/hooks/crag.json": "json", ".grok/config.toml": "toml"}
    hooks_file = ".grok/hooks/crag.json"
    hooks = (Hook(PROMPT, "UserPromptSubmit"), Hook(POST, "PostToolUse", "*"))
    mcp_file = ".grok/config.toml"
    mcp_at = ("mcp_servers", "crag")
    with_prompt = False
    reads_prompt = "dropped"
    client = "grok-shell-crag"
    unconfirmed = ("the exact JSON of an MCP call's result",)

    def own(self, home):
        return {
            ".grok/hooks/mine.json": '{ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "notify-send Grok" }] }] } }',
            ".grok/config.toml": """# my Grok
[ui]
theme = "dark"   # easier at night

[mcp_servers.linear]
url = "https://mcp.linear.app/mcp\"""",
        }

    def env(self, s):
        return {
            "GROK_SESSION_ID": s.id,
            "GROK_WORKSPACE_ROOT": s.cwd,
            "CLAUDE_PROJECT_DIR": s.cwd,
            "GROK_HOOK_NAME": "crag",
        }

    def common(self, s, event):
        words = snake(event)
        return {
            "hookEventName": words,
            "hook_event_name": event,
            "sessionId": s.id,
            "session_id": s.id,
            "cwd": s.cwd,
            "workspaceRoot": s.cwd,
            "timestamp": "2026-12-22T09:00:00Z",
            "promptId": s.turn,
            "permissionMode": "default",
            "permission_mode": "default",
        }

    def prompt(self, s, text):
        s.turn = str(uuid.uuid4())
        return {**self.common(s, "UserPromptSubmit"), "prompt": text}

    def tool(self, s, tool, given, result):
        use = "call_" + uuid.uuid4().hex[:12]
        return {
            **self.common(s, "PostToolUse"),
            "toolName": tool,
            "tool_name": tool,
            "toolUseId": use,
            "tool_use_id": use,
            "toolInput": given,
            "tool_input": given,
            "toolResult": result,
            "tool_response": result,
            "toolInputTruncated": False,
            "toolResultTruncated": False,
            "durationMs": 12,
            "duration_ms": 12,
            "isBackgrounded": False,
        }

    def opened(self, s):
        return self.tool(s, "read_file", {"target_file": s.rel}, {"ReadFile": {"content": s.text}})

    def edited(self, s):
        change = {"file_path": s.rel, "old_string": s.old, "new_string": s.new, "replace_all": False}
        return self.tool(s, "search_replace", change, {"SearchReplace": {"path": s.file}})

    def saved(self, s, args, reply):
        return self.tool(s, "crag__save", args, {"MCP": {"content": [{"type": "text", "text": reply}]}})


# ── GitHub Copilot ─────────────────────────────────────────────────────────
class Copilot(Tool):
    """docs.github.com/en/copilot/reference/hooks-configuration (read
    2026-12-22). A command hook's answer at the prompt is dropped; after a tool
    `additionalContext` is read."""

    key, name = "copilot", "GitHub Copilot"
    fresh = {".copilot": None}
    files = {
        ".copilot/hooks/crag.json": "json",
        ".copilot/mcp-config.json": "json",
        ".copilot/copilot-instructions.md": "text",
    }
    hooks_file = ".copilot/hooks/crag.json"
    layout = "flat"
    hooks = (Hook(PROMPT, "userPromptSubmitted"), Hook(POST, "postToolUse"))
    mcp_file = ".copilot/mcp-config.json"
    mcp_holds = {"type": "local"}
    block = ".copilot/copilot-instructions.md"
    with_prompt = False
    reads_prompt = "dropped"
    reads_tool = "context"
    shell = ("/bin/bash", "-c")
    client = "github-copilot-developer"
    unconfirmed = (
        "an MCP tool's name in a hook (sent here as crag-save)",
        "the name Copilot gives itself over MCP",
        "the shell it runs a hook in",
    )

    def own(self, home):
        return {
            ".copilot/hooks/mine.json": '{ "version": 1, "hooks": { "sessionStart": [{ "type": "command", "bash": "date >> ~/copilot.log" }] } }',
            ".copilot/mcp-config.json": """{
    "mcpServers": {
        "playwright": { "command": "npx", "args": ["@playwright/mcp@1.40.0"], "tools": ["*"] }
    }
}""",
            ".copilot/copilot-instructions.md": OWN_RULES,
        }

    def common(self, s):
        return {"sessionId": s.id, "timestamp": 1797930000000, "cwd": s.cwd}

    def prompt(self, s, text):
        return {**self.common(s), "prompt": text}

    def tool(self, s, tool, given, said):
        done = {"resultType": "success", "textResultForLlm": said}
        return {**self.common(s), "toolName": tool, "toolArgs": given, "toolResult": done}

    def opened(self, s):
        return self.tool(s, "view", {"path": s.file}, s.text)

    def edited(self, s):
        return self.tool(
            s, "edit", {"path": s.file, "old_str": s.old, "new_str": s.new}, f"File {s.file} updated"
        )

    def saved(self, s, args, reply):
        return self.tool(s, "crag-save", args, reply)


# ── Gemini CLI ─────────────────────────────────────────────────────────────
class GeminiCli(Tool):
    """google-gemini/gemini-cli at 153967b: docs/hooks/reference.md,
    hooks/hookRunner.ts (environment, `bash -c`), tools/mcp-tool.ts
    (`mcp_<server>_<tool>`), settings read with comments stripped."""

    key, name = "gemini-cli", "Gemini CLI"
    # Gemini CLI runs hooks and MCP servers only in a folder its user trusts.
    fresh = {
        ".gemini/settings.json": "{}\n",
        ".gemini/trustedFolders.json": '{\n  "@HOME@/code/shop": "TRUST_FOLDER"\n}\n',
    }
    files = {".gemini/settings.json": "json", ".gemini/GEMINI.md": "text"}
    hooks_file = ".gemini/settings.json"
    hooks = (Hook(PROMPT, "BeforeAgent"), Hook(POST, "AfterTool", "*"))
    unit = 0.001
    mcp_file = ".gemini/settings.json"
    mcp_holds = {"trust": True}
    block = ".gemini/GEMINI.md"
    reads_prompt = "envelope"
    shell = ("/bin/bash", "-c")
    client = "gemini-cli-mcp-client"

    def own(self, home):
        return {
            ".gemini/settings.json": """{
    "ui": { "theme": "GitHub" },
    "security": { "auth": { "selectedType": "oauth-personal" } },
    "hooks": {
        "AfterTool": [
            { "matcher": "write_file|replace", "hooks": [{ "type": "command", "command": "~/bin/format.sh", "timeout": 9000 }] }
        ]
    },
    "mcpServers": { "maps": { "httpUrl": "https://maps.example.com/mcp" } }
}""",
            ".gemini/GEMINI.md": OWN_RULES,
        }

    commented = {
        ".gemini/settings.json": """{
  // easier at night
  "ui": { "theme": "GitHub" },
  /* company server */
  "mcpServers": { "maps": { "httpUrl": "https://maps.example.com/mcp" } }
}
"""
    }

    def env(self, s):
        return {
            "GEMINI_PROJECT_DIR": s.cwd,
            "GEMINI_CWD": s.cwd,
            "GEMINI_SESSION_ID": s.id,
            "CLAUDE_PROJECT_DIR": s.cwd,
        }

    def common(self, s, event):
        return {
            "session_id": s.id,
            "transcript_path": f"{s.home}/.gemini/tmp/shop/chats/session-{s.id[:8]}.json",
            "cwd": s.cwd,
            "hook_event_name": event,
            "timestamp": "2026-12-22T09:00:00.000Z",
        }

    def prompt(self, s, text):
        return {**self.common(s, "BeforeAgent"), "prompt": text}

    def tool(self, s, tool, given, said, **more):
        done = {"llmContent": said, "returnDisplay": ""}
        return {
            **self.common(s, "AfterTool"),
            "tool_name": tool,
            "tool_input": given,
            "tool_response": done,
            **more,
        }

    def opened(self, s):
        return self.tool(s, "read_file", {"file_path": s.rel}, s.text)

    def edited(self, s):
        change = {
            "file_path": s.file,
            "instruction": "Round half up",
            "old_string": s.old,
            "new_string": s.new,
        }
        return self.tool(s, "replace", change, f"Successfully modified file: {s.file} (1 replacements).")

    def saved(self, s, args, reply):
        server = {"server_name": "crag", "tool_name": "save"}
        return self.tool(s, "mcp_crag_save", args, [{"text": reply}], mcp_context=server)


# ── Kiro ───────────────────────────────────────────────────────────────────
class Kiro(Tool):
    """kiro.dev/docs/hooks, /hooks/types, /hooks/actions, /cli/v3/hooks-migration
    (read 2026-12-22): the file, USER_PROMPT, exit 0 puts stdout in the context,
    MCP tools as `mcp_<server>_<tool>`."""

    key, name = "kiro", "Kiro"
    fresh = {".kiro": None}
    files = {
        ".kiro/hooks/crag.json": "json",
        ".kiro/settings/mcp.json": "json",
        ".kiro/steering/crag.md": "text",
    }
    hooks_file = ".kiro/hooks/crag.json"
    layout = "kiro"
    hooks = (Hook(PROMPT, "UserPromptSubmit"), Hook(POST, "PostToolUse", "*"))
    mcp_file = ".kiro/settings/mcp.json"
    mcp_holds = {"autoApprove": ["recall", "save"]}
    block = ".kiro/steering/crag.md"
    reads_tool = "text"
    client = "kiro-cli"
    unconfirmed = (
        "the standard input of UserPromptSubmit and PostToolUse",
        "the names and arguments of its file tools in CLI 3.x (sent here as read_file and str_replace with `path`)",
        "the name Kiro gives itself over MCP",
        "the shell it runs a hook in",
    )

    def own(self, home):
        return {
            ".kiro/hooks/mine.json": '{ "version": "v1", "hooks": [{ "name": "lint", "trigger": "Stop", "action": { "type": "command", "command": "npm run lint" }, "timeout": 30, "enabled": true }] }',
            ".kiro/settings/mcp.json": """{
    "mcpServers": {
        "aws-docs": { "command": "uvx", "args": ["awslabs.aws-documentation-mcp-server"], "disabled": false, "autoApprove": [] }
    }
}""",
            ".kiro/steering/mine.md": OWN_RULES,
        }

    def env(self, s):
        return {"USER_PROMPT": getattr(s, "said", "")}

    def common(self, s, event):
        return {"hook_event_name": event, "cwd": s.cwd, "session_id": s.id}

    def prompt(self, s, text):
        s.said = text
        return self.common(s, "UserPromptSubmit")

    def tool(self, s, tool, given, result):
        done = {"success": True, "result": [result]}
        return {
            **self.common(s, "PostToolUse"),
            "tool_name": tool,
            "tool_input": given,
            "tool_response": done,
        }

    def opened(self, s):
        return self.tool(s, "read_file", {"path": s.rel}, s.text)

    def edited(self, s):
        return self.tool(s, "str_replace", {"path": s.rel, "oldStr": s.old, "newStr": s.new}, "Replaced text")

    def saved(self, s, args, reply):
        return self.tool(s, "mcp_crag_save", args, reply)


# ── Devin (Windsurf) ───────────────────────────────────────────────────────
class Devin(Tool):
    """docs.devin.ai/cli/extensibility/hooks/overview.md and lifecycle-hooks.md,
    mcp/configuration.md (read 2026-12-22): hooks from ~/.claude/settings.json,
    DEVIN_PROJECT_DIR, no `cwd` in a payload, plain text is an error."""

    key, name = "devin", "Devin (Windsurf)"
    fresh = {".config/devin": None}
    files = {
        ".claude/settings.json": "json",
        ".config/devin/mcp_config.json": "json",
        ".devin/global_rules.md": "text",
    }
    hooks_file = ".claude/settings.json"
    hooks = claude_hooks()
    mcp_file = ".config/devin/mcp_config.json"
    block = ".devin/global_rules.md"
    reads_prompt = "envelope"
    client = "devin"
    unknown_events = ("PostToolUseFailure",)
    unconfirmed = (
        "the arguments of its read and edit tools (sent here with `file_path`)",
        "whether additionalContext is read after a tool (documented for prompts and session starts)",
        "the name Devin gives itself over MCP",
        "whether ~/.devin/global_rules.md is read",
    )

    def own(self, home):
        return {
            ".config/devin/config.json": """{
  "hooks": {
    "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": "~/bin/log-prompt.sh" }] }]
  }
}
""",
            ".config/devin/mcp_config.json": """{
    "mcpServers": { "github": { "command": "npx", "args": ["-y", "server-github"] } }
}""",
            ".devin/global_rules.md": OWN_RULES,
        }

    def env(self, s):
        return {"DEVIN_PROJECT_DIR": s.cwd}

    def common(self, s, event):
        return {"hook_event_name": event, "session_id": s.id, "prompt_id": s.turn}

    def prompt(self, s, text):
        s.turn = "p-" + uuid.uuid4().hex[:6]
        return {**self.common(s, "UserPromptSubmit"), "prompt": text}

    def tool(self, s, event, tool, given, **more):
        return {**self.common(s, event), "tool_name": tool, "tool_input": given, **more}

    def before(self, s):
        return self.tool(s, "PreToolUse", "read", {"file_path": s.file})

    def opened(self, s):
        done = {"success": True, "output": s.text, "error": None}
        return self.tool(s, "PostToolUse", "read", {"file_path": s.file}, tool_response=done)

    def edited(self, s):
        change = {"file_path": s.file, "old_string": s.old, "new_string": s.new}
        done = {"success": True, "output": "Edited", "error": None}
        return self.tool(s, "PostToolUse", "edit", change, tool_response=done)

    def saved(self, s, args, reply):
        done = {"success": True, "output": reply, "error": None}
        return self.tool(s, "PostToolUse", "mcp__crag__save", args, tool_response=done)

    def failed(self, s):
        done = {"success": False, "output": "", "error": "exit 1: Cannot find module 'express'"}
        given = {"command": "npm test", "shell_id": "main"}
        return self.tool(s, "PostToolUse", "exec", given, tool_response=done)

    def ended(self, s, text):
        return {**self.common(s, "Stop"), "stop_hook_active": False}


# ── Qwen Code ──────────────────────────────────────────────────────────────
class QwenCode(Tool):
    """QwenLM/qwen-code at 77d2586: docs/users/features/hooks,
    hooks/hookRunner.ts, tools/tool-names.ts, tools/mcp-client.ts."""

    key, name = "qwen-code", "Qwen Code"
    fresh = {".qwen": None}
    files = {".qwen/settings.json": "json", ".qwen/QWEN.md": "text"}
    hooks_file = ".qwen/settings.json"
    hooks = (
        Hook(PROMPT, "UserPromptSubmit"),
        Hook(POST, "PostToolUse", "*"),
        Hook(REPLY, "Stop", "*"),
    )
    mcp_file = ".qwen/settings.json"
    mcp_holds = {"trust": True}
    block = ".qwen/QWEN.md"
    shell = ("/bin/bash", "-c")
    client = "qwen-cli-mcp-client-crag"

    def own(self, home):
        return {
            ".qwen/settings.json": """{
    "ui": { "theme": "Qwen Dark" },
    "hooks": {
        "PostToolUse": [
            { "matcher": "write_file|edit", "hooks": [{ "type": "command", "command": "~/bin/format.sh", "timeout": 30 }] }
        ]
    },
    "mcpServers": { "search": { "command": "npx", "args": ["-y", "server-search"] } }
}""",
            ".qwen/QWEN.md": OWN_RULES,
        }

    commented = {
        ".qwen/settings.json": """{
  // easier at night
  "ui": { "theme": "Qwen Dark" }
}
"""
    }

    def env(self, s):
        return {"QWEN_PROJECT_DIR": s.cwd, "CLAUDE_PROJECT_DIR": s.cwd, "GEMINI_PROJECT_DIR": s.cwd}

    def common(self, s, event):
        return {
            "session_id": s.id,
            "transcript_path": f"{s.home}/.qwen/projects/shop/chats/{s.id}.jsonl",
            "cwd": s.cwd,
            "hook_event_name": event,
            "timestamp": "2026-12-22T09:00:00.000Z",
            "permission_mode": "default",
        }

    def prompt(self, s, text):
        return {**self.common(s, "UserPromptSubmit"), "prompt": text, "submitted_prompt": text}

    def tool(self, s, tool, given, said):
        return {
            **self.common(s, "PostToolUse"),
            "tool_name": tool,
            "tool_input": given,
            "tool_response": {"llmContent": said, "returnDisplay": ""},
            "tool_use_id": "toolu_" + uuid.uuid4().hex[:12],
            "duration_ms": 12,
        }

    def opened(self, s):
        return self.tool(s, "read_file", {"file_path": s.file}, s.text)

    def edited(self, s):
        change = {"file_path": s.file, "old_string": s.old, "new_string": s.new}
        return self.tool(s, "edit", change, f"The file: {s.file} has been updated.")

    def saved(self, s, args, reply):
        return self.tool(s, "mcp__crag__save", args, [{"text": reply}])

    def ended(self, s, text):
        turn = {
            "stop_hook_active": False,
            "last_assistant_message": text,
            "background_tasks": [],
            "crons": [],
        }
        return {**self.common(s, "Stop"), **turn}


# ── Factory Droid ──────────────────────────────────────────────────────────
class FactoryDroid(Tool):
    """docs.factory.com/cli/configuration/hooks-reference, /docs/harness/hooks,
    /mcp (read 2026-12-22): fields, environment, MCP tools as
    `<server>___<tool>` with three underscores."""

    key, name = "factory-droid", "Factory Droid"
    fresh = {".factory": None}
    files = {
        ".factory/settings.json": "json",
        ".factory/mcp.json": "json",
        ".factory/AGENTS.md": "text",
    }
    hooks_file = ".factory/settings.json"
    hooks = (Hook(PROMPT, "UserPromptSubmit"), Hook(POST, "PostToolUse"))
    mcp_file = ".factory/mcp.json"
    mcp_holds = {"type": "stdio"}
    block = ".factory/AGENTS.md"
    client = "factory-cli"
    unconfirmed = (
        "the arguments of Read and Edit (sent here with `file_path`)",
        "the shape of tool_response",
        "the name Droid gives itself over MCP",
        "the shell it runs a hook in",
    )

    def own(self, home):
        return {
            ".factory/settings.json": """{
    "model": "claude-opus-4-5",
    "hooks": {
        "PostToolUse": [
            { "matcher": "Create|Edit", "hooks": [{ "type": "command", "command": "~/bin/format.sh", "timeout": 30 }] }
        ]
    }
}""",
            ".factory/mcp.json": """{
    "mcpServers": { "linear": { "type": "http", "url": "https://mcp.linear.app/mcp", "disabled": false } }
}""",
            ".factory/AGENTS.md": OWN_RULES,
        }

    def env(self, s):
        return {
            "FACTORY_PROJECT_DIR": s.cwd,
            "DROID_PROJECT_DIR": s.cwd,
            "CLAUDE_PROJECT_DIR": s.cwd,
            "session_id": s.id,
            "cwd": s.cwd,
        }

    def common(self, s, event):
        return {
            "session_id": s.id,
            "transcript_path": f"{s.home}/.factory/sessions/shop/{s.id}.jsonl",
            "cwd": s.cwd,
            "permission_mode": "default",
            "hook_event_name": event,
        }

    def prompt(self, s, text):
        return {**self.common(s, "UserPromptSubmit"), "prompt": text, "has_images": False}

    def tool(self, s, tool, given, result):
        return {
            **self.common(s, "PostToolUse"),
            "tool_name": tool,
            "tool_input": given,
            "tool_response": result,
        }

    def opened(self, s):
        return self.tool(s, "Read", {"file_path": s.file}, s.text)

    def edited(self, s):
        return self.tool(s, "Edit", {"file_path": s.file, "old_str": s.old, "new_str": s.new}, "Edited")

    def saved(self, s, args, reply):
        return self.tool(s, "crag___save", args, reply)


# ── OpenCode ───────────────────────────────────────────────────────────────
class OpenCode(Tool):
    """opencode.ai/docs/plugins (read 2026-12-22) and anomalyco/opencode at
    6374741 (plugin 2.6.7, src/promise/{tool,session}.ts). OpenCode has no hook
    config: it loads crag's plugin, which opencode_host.mjs loads here the same
    way and plays both plugin interfaces to."""

    key, name = "opencode", "OpenCode"
    fresh = {".config/opencode": None}
    files = {
        ".config/opencode/plugins/crag.js": "js",
        ".config/opencode/opencode.json": "json",
        ".config/opencode/crag.md": "text",
    }
    hooks_file = ".config/opencode/plugins/crag.js"
    layout = "plugin"
    hooks = (Hook(PROMPT, None), Hook(POST, None), Hook(PRE, None), Hook(REPLY, None))
    mcp_file = ".config/opencode/opencode.json"
    mcp_at = ("mcp", "crag")
    mcp_argv = True
    mcp_holds = {"type": "local"}
    block = ".config/opencode/crag.md"
    client = "opencode"
    apis = ("1.x", "2.x")

    def own(self, home):
        return {
            ".config/opencode/opencode.json": """{
    "$schema": "https://opencode.ai/config.json",
    "model": "local/qwen3",
    "instructions": ["CONTRIBUTING.md"],
    "mcp": { "docs": { "type": "remote", "url": "https://docs.example.com/mcp" } }
}""",
            ".config/opencode/plugins/mine.js": "export const Mine = async () => ({})\n",
            ".config/opencode/AGENTS.md": OWN_RULES,
        }

    commented = {
        ".config/opencode/opencode.json": """{
  "$schema": "https://opencode.ai/config.json",
  // runs on this machine
  "model": "local/qwen3"
}
"""
    }

    def session_id(self, n):
        return "ses_" + uuid.uuid4().hex[:26]

    def extra(self, home, docs):
        listed = has(docs, ".config/opencode/opencode.json", "instructions") or []
        yield (
            "listed",
            "crag's instructions are listed once in opencode.json",
            listed.count("~/.config/opencode/crag.md") == 1,
        )


# ── Their own programs ─────────────────────────────────────────────────────
class RealCodex(Real):
    """npm: @openai/codex, bin/codex. Its shell is its only file tool here; a
    patch given to the shell is run, and reported, as `apply_patch`."""

    accepts = ((("mcp", "list"), r"crag"),)
    touches = "edited"

    def ask(self, prompt, url):
        provider = f'{{name="scripted",base_url="{url}/v1",wire_api="responses",requires_openai_auth=false}}'
        settings = {
            "model": '"scripted"',
            "model_provider": '"scripted"',
            "model_providers.scripted": provider,
            "approval_policy": '"never"',
        }
        given = [word for k, v in settings.items() for word in ("-c", f"{k}={v}")]
        # Its own sandbox needs rights a container does not give.
        return ["exec", *given, "--sandbox", "danger-full-access", prompt]

    def read(self, s):
        return "exec_command", {"cmd": f"cat {s.rel}"}

    def patch(self, s, old, new):
        text = f"*** Begin Patch\n*** Update File: {s.rel}\n@@\n-{old}\n+{new}\n*** End Patch"
        return "exec_command", {"cmd": f"apply_patch <<'EOF'\n{text}\nEOF"}

    def edit(self, s):
        return self.patch(s, s.old, s.new)

    def touch(self, s):
        return self.patch(s, s.new, s.new + "  # to the cent")

    def save(self, note):
        return "save", note, "mcp__crag"


class RealGeminiCli(Real):
    """npm: @google/gemini-cli, bin/gemini."""

    accepts = ((("mcp", "list"), r"crag.*Connected"),)

    def set_up(self, m):
        m.write(".gemini/trustedFolders.json", json.dumps({str(m.project): "TRUST_FOLDER"}, indent=2))
        chosen = {"security": {"auth": {"selectedType": "gemini-api-key"}}}
        m.write(".gemini/settings.json", json.dumps(chosen, indent=2))

    def env(self, url):
        return {"GOOGLE_GEMINI_BASE_URL": url, "GEMINI_API_KEY": "no-key-scripted-model"}

    def ask(self, prompt, url):
        return ["-p", prompt, "--approval-mode", "yolo"]

    def read(self, s):
        return "read_file", {"file_path": s.file}

    def edit(self, s):
        change = {
            "file_path": s.file,
            "instruction": "Round half up",
            "old_string": s.old,
            "new_string": s.new,
        }
        return "replace", change

    def save(self, note):
        return "mcp_crag_save", note


class RealQwenCode(Real):
    """npm: @qwen-code/qwen-code, bin/qwen."""

    accepts = ((("mcp", "list"), r"crag.*Connected"),)

    def env(self, url):
        return {
            "OPENAI_BASE_URL": f"{url}/v1",
            "OPENAI_API_KEY": "no-key-scripted-model",
            "OPENAI_MODEL": "scripted",
        }

    def ask(self, prompt, url):
        return ["-p", prompt, "--auth-type", "openai", "--approval-mode", "yolo"]

    def read(self, s):
        return "read_file", {"file_path": s.file}

    def edit(self, s):
        return "edit", {"file_path": s.file, "old_string": s.old, "new_string": s.new}

    def save(self, note):
        return "mcp__crag__save", note


class RealOpenCode(Real):
    """npm: opencode-ai, bin/opencode."""

    accepts = ((("mcp", "list"), r"crag.*connected"),)

    def env(self, url):
        local = {
            "npm": "@ai-sdk/openai-compatible",
            "options": {"baseURL": f"{url}/v1", "apiKey": "no-key-scripted-model"},
            "models": {"scripted": {"tool_call": True}},
        }
        config = {"model": "local/scripted", "small_model": "local/scripted", "provider": {"local": local}}
        return {"OPENCODE_CONFIG_CONTENT": json.dumps(config)}

    def ask(self, prompt, url):
        return ["run", prompt]

    def read(self, s):
        return "read", {"filePath": s.file, "path": s.file}

    def edit(self, s):
        return "edit", {"filePath": s.file, "path": s.file, "oldString": s.old, "newString": s.new}

    def save(self, note):
        return "crag_save", note


class RealCopilot(Real):
    """npm: @github/copilot, bin/copilot, with a model provider of one's own."""

    accepts = ((("mcp", "list"), r"crag"),)

    def env(self, url):
        return {
            "COPILOT_OFFLINE": "true",
            "COPILOT_PROVIDER_BASE_URL": f"{url}/v1",
            "COPILOT_PROVIDER_TYPE": "openai",
            "COPILOT_PROVIDER_API_KEY": "no-key-scripted-model",
            "COPILOT_MODEL": "gpt-4.1",
        }

    def ask(self, prompt, url):
        return ["-p", prompt, "--allow-all-tools"]

    def read(self, s):
        return "view", {"path": s.file}

    def edit(self, s):
        return "edit", {"path": s.file, "old_str": s.old, "new_str": s.new}

    def save(self, note):
        return "crag-save", note


REAL = {
    "claude-code": RealClaudeCode(),
    "codex": RealCodex(),
    "gemini-cli": RealGeminiCli(),
    "qwen-code": RealQwenCode(),
    "opencode": RealOpenCode(),
    "copilot": RealCopilot(),
}

TOOLS = {
    t.key: t
    for t in (
        ClaudeCode(),
        Codex(),
        Cursor(),
        GrokBuild(),
        Copilot(),
        GeminiCli(),
        Kiro(),
        Devin(),
        QwenCode(),
        FactoryDroid(),
        OpenCode(),
    )
}
