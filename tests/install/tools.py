"""The agents crag connects: what `crag init` should write for each, and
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
import os
import re
import uuid
from pathlib import Path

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
    # The key of the agent whose files it reads, which it then is to crag.
    same_as = None
    # What the agent leaves in a home folder it was just installed in, and what
    # crag knows it by: `None` is a folder.
    fresh = {}
    # Its programs, as its installer puts them there: a link and where it
    # leads, or None for the program itself.
    programs = {}
    # Whether its maker calls it legacy, which crag then says.
    legacy = False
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
    # How the agent reads what a hook prints: text, envelope, context, snake,
    # dropped, or dropped-json where it is parsed and then dropped.
    reads_prompt = "text"
    reads_tool = "envelope"
    # How it runs a hook's command line.
    shell = ("/bin/sh", "-c")
    # The name it gives itself over MCP.
    client = ""
    # The event a failed call has of its own, where payloads do not name it.
    failed_event = None
    unconfirmed = ()
    # Files crag adds itself to only where the agent already made them.
    if_there = ()
    # Events crag installs a hook for that the agent's own pages do not name.
    unknown_events = ()
    # Plugin interfaces to play in turn, for an agent whose hook is a plugin.
    apis = (None,)

    @property
    def id(self):
        """crag's name for it."""
        return self.same_as or self.key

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

    def mcp_from(self, machine):
        """The folder it starts an MCP server in, and what it says there."""
        return machine.project, {}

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

    def not_opened(self, s):
        """A file it tried to open and could not: a failed call that names one."""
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
    # Whether it runs a prompt with nobody signed in. Where it does not, only
    # `accepts` is asked.
    sessions = True
    # What makes its first settings, where no prompt can.
    first = ()
    # Commands whose answer must not hold a pattern: (arguments, pattern).
    refuses = ()
    # What a session must not say, on the screen or to a log.
    never = None
    # Whether it says that a prompt given like this is a script's. That is how an agent
    # starts another one, so "ask me first" in it is nobody's word.
    says_script = False
    # What another program of its maker leaves in a home, for a second round
    # with both there.
    beside = None

    def set_up(self, m):
        """What a person's answers leave behind the first time they start it:
        how they sign in, and that they trust the project's folder."""

    def show(self, m, program, argv):
        """What it says when it is asked with `argv`."""
        return m.run([program, *argv], cwd=m.project, timeout=120)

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

    def load(self):
        """What its model does before it can call crag's tools."""
        return []

    def asked(self, requests):
        """Whether it asked anybody or anything if crag's calls may run."""
        return False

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


FIRST_WORDS = "How are refunds rounded?"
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

    def not_opened(self, s):
        # 2.1.355: a file that was moved or deleted.
        why = "File does not exist."
        given = {"file_path": s.file}
        return self.tool(s, "PostToolUseFailure", "Read", given, error=why, is_interrupt=False, duration_ms=3)

    def ended(self, s, text):
        return {**self.common(s, "Stop"), "stop_hook_active": False, "last_assistant_message": text}


class RealClaudeCode(Real):
    """npm: @anthropic-ai/claude-code, bin/claude."""

    accepts = ((("mcp", "list"), r"crag:.*Connected"),)
    says_script = True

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
    tool that opens a file: it reads one through the shell. Payloads captured
    from 0.179.0."""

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

    def opened(self, s):
        return self.tool(s, "PostToolUse", "Bash", {"command": f"cat {s.rel}"}, tool_response=s.text)

    def edited(self, s):
        patch = f"*** Begin Patch\n*** Update File: {s.rel}\n@@\n-{s.old}\n+{s.new}\n*** End Patch\n"
        done = f"Exit code: 0\nWall time: 0 seconds\nOutput:\nSuccess. Updated the following files:\nM {s.rel}\n"
        return self.tool(s, "PostToolUse", "apply_patch", {"command": patch}, tool_response=done)

    def saved(self, s, args, reply):
        said = {"content": [{"type": "text", "text": reply}], "isError": False}
        return self.tool(s, "PostToolUse", "mcp__crag__save", args, tool_response=said)

    def ended(self, s, text):
        return {**self.common(s, "Stop"), "stop_hook_active": False, "last_assistant_message": text}


# ── Grok Build: the desktop app, once Cursor, and the old Cursor CLI ───────
class GrokBuildApp(Tool):
    """docs.grok.com/build/agents-window/hooks (read 2026-12-22): fields,
    answers, user hooks run in ~/.cursor. A prompt hook answers `continue` and
    `user_message` only; after a tool `additional_context` is given to the
    model. The names of the tools and of what they are given are captured from
    Grok Build CLI 2.0.25, which sends entries of ~/.cursor/hooks.json "the
    input Cursor sends" when it is told to run them, and are the same in the
    code of the app 3.35.11. The names and folders over MCP are captured from
    the app, which starts a server in the home folder and names the open ones
    in a variable."""

    key, name = "cursor", "Grok Build desktop app"
    # Made when it is first started.
    fresh = {".cursor/argv.json": '// Restart after a change.\n{\n\t"enable-crash-reporter": true\n}\n'}
    version = "3.35.11"
    files = {".cursor/hooks.json": "json", ".cursor/mcp.json": "json"}
    hooks_file = ".cursor/hooks.json"
    layout = "flat"
    hooks = (
        Hook(PROMPT, "beforeSubmitPrompt"),
        Hook(POST, "postToolUse"),
        Hook(POST, "postToolUseFailure"),
        Hook(POST, "afterFileEdit"),
        Hook(REPLY, "afterAgentResponse"),
    )
    mcp_file = ".cursor/mcp.json"
    with_prompt = False
    reads_prompt = "dropped-json"
    reads_tool = "snake"
    client = "cursor-vscode"
    if_there = (".cursor/cli-config.json",)
    unconfirmed = (
        "that it runs a hook at all: it runs none before a login",
        "that `additional_context` reaches the model (its page says so)",
    )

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
                "the old Cursor CLI allows crag's tools once (Mcp(crag:*))",
                allow.count("Mcp(crag:*)") == 1,
            )
        hooks = [h for hs in (has(docs, ".cursor/hooks.json", "hooks") or {}).values() for h in hs]
        crags = [h for h in hooks if " hook " in h.get("command", "")]
        yield (
            "hooks",
            "Grok Build CLI, which reads that file too, passes over each of them",
            crags and all(h.get("hooks") == [] for h in crags),
        )

    def env(self, s):
        return {"CURSOR_PROJECT_DIR": s.cwd, "CURSOR_VERSION": self.version, "CLAUDE_PROJECT_DIR": s.cwd}

    def mcp_from(self, machine):
        return machine.home, {"WORKSPACE_FOLDER_PATHS": str(machine.project)}

    def hook_cwd(self, s):
        return str(s.home / ".cursor")

    def common(self, s, event):
        return {
            "conversation_id": s.id,
            "session_id": s.id,
            "generation_id": s.turn,
            "model": "composer-2",
            "model_id": "composer-2",
            "model_params": [],
            "hook_event_name": event,
            "cursor_version": self.version,
            "workspace_roots": [s.cwd],
            "user_email": None,
            "transcript_path": None,
        }

    def prompt(self, s, text):
        s.turn = str(uuid.uuid4())
        return {**self.common(s, "beforeSubmitPrompt"), "prompt": text, "attachments": []}

    def tool(self, s, tool, given, event="postToolUse", **more):
        call = {"tool_name": tool, "tool_input": given, "tool_use_id": uuid.uuid4().hex[:8]}
        return {**self.common(s, event), **call, "duration": 12, **more}

    def opened(self, s):
        done = {"file_path": s.file, "content_length": len(s.text)}
        return self.tool(s, "Read", {"file_path": s.file}, tool_output=json.dumps(done))

    def not_opened(self, s):
        why = {"error_message": "File not found", "failure_type": "error", "is_interrupt": False}
        return self.tool(s, "Read", {"file_path": s.file}, "postToolUseFailure", **why)

    def edited(self, s):
        # Both events fire for one edit; the first one's answer is read.
        done = json.dumps({"success": True})
        edits = [{"old_string": s.old, "new_string": s.new}]
        return [
            self.tool(s, "Write", {"file_path": s.file, "content": s.text}, tool_output=done),
            {**self.common(s, "afterFileEdit"), "file_path": s.file, "edits": edits},
        ]

    def saved(self, s, args, reply):
        done = json.dumps({"content": [{"type": "text", "text": reply}]})
        return self.tool(s, "MCP:save", args, tool_output=done, mcp_server_name="crag")

    def failed(self, s):
        # `cwd` is the folder the call names, and it names none.
        why = {"error_message": "exit 1", "failure_type": "error", "is_interrupt": False, "cwd": ""}
        return self.tool(s, "Shell", {"command": "npm test", "cwd": ""}, "postToolUseFailure", **why)

    def ended(self, s, text):
        return {**self.common(s, "afterAgentResponse"), "text": text}


class CursorCli(GrokBuildApp):
    """What cursor.com/install still installs, and docs.grok.com/build/
    agents-window/customize-cursor calls "the legacy CLI (`cursor-agent`)"
    (read 2026-12-22): it reads the desktop app's files. Its payloads are read
    from its code, 2026.12.15; the name it gives itself is captured."""

    key, name, same_as, legacy = "cursor-cli", "Cursor CLI", "cursor", True
    version = "2026.12.15-99da7c2"
    fresh = {".cursor/cli-config.json": pretty({"version": 1, "permissions": {"allow": ["Shell(ls)"], "deny": []}})}
    programs = {
        f".local/share/cursor-agent/versions/{version}/cursor-agent": None,
        ".local/bin/cursor-agent": f"@HOME@/.local/share/cursor-agent/versions/{version}/cursor-agent",
        ".local/bin/agent": f"@HOME@/.local/share/cursor-agent/versions/{version}/cursor-agent",
    }
    client = "Cursor"

    def mcp_from(self, machine):
        return machine.project, {}


# ── Grok Build CLI, and the one before it ──────────────────────────────────
class GrokBuildCli(Tool):
    """xai-org/grok-build at 2bdd1d6: xai-grok-hooks (event.rs, runner/command.rs,
    matcher.rs). A prompt hook's context is discarded. Payloads captured from
    2.0.25, which calls itself Cursor over MCP. Its installer
    (x.ai/cli/unified/install.sh) names it `cursor-agent` as well, and its first
    session makes a folder in ~/.cursor: neither is Cursor."""

    key, name = "grok-build", "Grok Build CLI"
    fresh = {
        ".grok/config.toml": '[cli]\nchannel = "unified"\ninstaller = "internal"\n',
        ".cursor/sandbox-policies": None,
    }
    programs = {
        ".grok/downloads/agent-host-2.0.25-linux-x86_64": None,
        ".grok/bin/agent-host": "../downloads/agent-host-2.0.25-linux-x86_64",
        ".grok/bin/grok": "agent-host",
        ".grok/bin/agent": "agent-host",
        ".local/bin/agent-host": "@HOME@/.grok/bin/agent-host",
        ".local/bin/grok": "@HOME@/.grok/bin/grok",
        ".local/bin/cursor-agent": "agent-host",
    }
    files = {".grok/hooks/crag.json": "json", ".grok/config.toml": "toml", ".grok/AGENTS.md": "text"}
    hooks_file = ".grok/hooks/crag.json"
    hooks = tuple(h for h in claude_hooks() if h.moment != PRE)
    block = ".grok/AGENTS.md"
    mcp_file = ".grok/config.toml"
    mcp_at = ("mcp_servers", "crag")
    with_prompt = False
    reads_prompt = "dropped"
    client = "Cursor"
    unconfirmed = ("the payload of PostToolUseFailure (sent here with `error`)",)

    def own(self, home):
        return {
            ".grok/hooks/mine.json": '{ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "notify-send Grok" }] }] } }',
            ".grok/config.toml": """# my Grok
[ui]
theme = "dark"   # easier at night

[mcp_servers.linear]
url = "https://mcp.linear.app/mcp\"""",
            ".grok/AGENTS.md": OWN_RULES,
        }

    def extra(self, home, docs):
        allow = has(docs, ".grok/config.toml", "permission", "allow") or []
        yield "allowed", "crag's tools are allowed once (MCPTool(crag__*))", allow.count("MCPTool(crag__*)") == 1
        named = (has(docs, ".grok/config.toml", "mcp_servers", "crag") or {}).get("args", [])
        yield "mcp.entry", "it says whose it is, as Grok calls itself Cursor", named[-2:] == ["--harness", self.id]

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

    def tool(self, s, tool, given, result=None, event="PostToolUse", **more):
        use = "call_" + uuid.uuid4().hex[:12]
        return {
            **self.common(s, event),
            "toolName": tool,
            "tool_name": tool,
            "toolUseId": use,
            "tool_use_id": use,
            "toolInput": given,
            "toolResult": result,
            **more,
            "toolInputTruncated": False,
            "toolResultTruncated": False,
            "durationMs": 12,
            "duration_ms": 12,
            "isBackgrounded": False,
        }

    def opened(self, s):
        numbered = "1\u2192" + s.text
        kept = {"content": numbered, "content_concise": numbered, "absolute_path": s.file, "raw_output": s.text}
        return self.tool(
            s, "read_file", {"target_file": s.file}, {"type": "ReadFile", "FileContent": kept}
        )

    def edited(self, s):
        change = {"file_path": s.file, "old_string": s.old, "new_string": s.new}
        done = {"old_string": s.old, "new_string": s.new, "tool_output_for_prompt": f"The file {s.file} was updated."}
        return self.tool(s, "search_replace", change, {"type": "SearchReplace", "EditsApplied": done})

    def saved(self, s, args, reply):
        given = {"tool_name": "crag__save", "tool_input": args}
        return self.tool(s, "crag__save", given, self.mcp_result(reply))

    def mcp_result(self, reply):
        return {"success": {"content": [{"text": {"text": reply}}]}}

    # A file that is not there is no failed call.
    missing = "File not found"

    def not_opened(self, s):
        return self.tool(s, "read_file", {"target_file": s.file}, self.missing)

    def failed(self, s):
        given = {"command": "npm test", "description": "Run the tests"}
        return self.tool(s, "run_terminal_command", given, event="PostToolUseFailure", error="exit 1")

    def ended(self, s, text):
        return {**self.common(s, "Stop"), "reason": "end_turn", "last_assistant_message": text}


class GrokCli(GrokBuildCli):
    """What x.ai/cli/install.sh and npm still install, and docs.grok.com/build/
    whats-new calls "the legacy Grok CLI" (read 2026-12-22). Payloads captured
    from 1.0.116."""

    key, name, same_as, legacy = "grok-cli", "Grok CLI 1.x", "grok-build", True
    fresh = {".grok/config.toml": '[cli]\ninstaller = "internal"\n'}
    programs = {
        ".grok/downloads/grok-linux-x86_64": None,
        ".grok/bin/grok": "../downloads/grok-linux-x86_64",
        ".grok/bin/agent": "../downloads/grok-linux-x86_64",
    }
    client = "grok-shell-crag"
    missing = {"type": "ReadFile", "FileNotFound": "Error: it does not exist."}

    def mcp_result(self, reply):
        return {"type": "MCP", "tool_name": "save", "server_name": "crag", "output": {"OkayOutput": reply}}


# ── GitHub Copilot ─────────────────────────────────────────────────────────
class Copilot(Tool):
    """docs.github.com/en/copilot/reference/hooks-configuration (read
    2026-12-22), and payloads captured from the CLI 1.0.129. That page says a
    command hook's answer at the prompt is dropped; the changelog says it is
    read since 1.0.65, and 1.0.129 gave it to the model."""

    key, name = "copilot", "GitHub Copilot"
    fresh = {".copilot": None}
    files = {
        ".copilot/hooks/crag.json": "json",
        ".copilot/mcp-config.json": "json",
        ".copilot/copilot-instructions.md": "text",
    }
    hooks_file = ".copilot/hooks/crag.json"
    layout = "flat"
    hooks = (
        Hook(PROMPT, "userPromptSubmitted"),
        Hook(POST, "postToolUse"),
        Hook(POST, "postToolUseFailure"),
    )
    failed_event = "postToolUseFailure"
    mcp_file = ".copilot/mcp-config.json"
    mcp_holds = {"type": "local", "tools": ["*"]}
    block = ".copilot/copilot-instructions.md"
    reads_prompt = reads_tool = "context"
    shell = ("/bin/bash", "-c")
    client = "copilot-cli"
    unconfirmed = ("the shell it runs a hook in",)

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
        return {**self.call(s, tool, given), "toolResult": done}

    def call(self, s, tool, given):
        use = "call_" + uuid.uuid4().hex[:12]
        return {**self.common(s), "toolCallId": use, "toolName": tool, "toolArgs": given}

    def failed(self, s):
        return {**self.call(s, "bash", {"command": "npm test"}), "error": "exit 1"}

    def not_opened(self, s):
        return {**self.call(s, "view", {"path": s.file}), "error": "Path does not exist"}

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
    hooks = (Hook(PROMPT, "BeforeAgent"), Hook(POST, "AfterTool", "*"), Hook(REPLY, "AfterAgent", "*"))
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
            "transcript_path": f"{s.home}/.gemini/tmp/shop/chats/session-{s.id[:8]}.jsonl",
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
        server = {"server_name": "crag", "tool_name": "save", "command": "crag", "args": ["mcp"]}
        said = f"<untrusted_context>\n{reply}\n</untrusted_context>"
        return self.tool(s, "mcp_crag_save", args, [{"text": said}], mcp_context=server)

    def ended(self, s, text):
        turn = {"prompt": FIRST_WORDS, "prompt_response": text, "stop_hook_active": False}
        return {**self.common(s, "AfterAgent"), **turn}


# ── Kiro ───────────────────────────────────────────────────────────────────
class Kiro(Tool):
    """kiro.dev/docs/hooks.md, hooks/types.md, hooks/actions.md, tools.md,
    permissions.md (read 2026-12-22): the payloads of the CLI, USER_PROMPT in
    the IDE, plain stdout at the prompt and only `hookSpecificOutput` after a
    tool, MCP tools as `mcp_<server>_<tool>`."""

    key, name = "kiro", "Kiro"
    fresh = {".kiro": None}
    files = {
        ".kiro/hooks/crag.json": "json",
        ".kiro/settings/mcp.json": "json",
        ".kiro/settings/permissions.yaml": "text",
        ".kiro/steering/crag.md": "text",
    }
    hooks_file = ".kiro/hooks/crag.json"
    layout = "kiro"
    hooks = (Hook(PROMPT, "UserPromptSubmit"), Hook(POST, "PostToolUse", "*"))
    mcp_file = ".kiro/settings/mcp.json"
    mcp_holds = {"autoApprove": ["recall", "save"]}
    block = ".kiro/steering/crag.md"
    client = "kiro-cli"
    unconfirmed = (
        "every hook payload: Kiro runs no hook before a login",
        "the name Kiro gives itself over MCP",
        "the shell it runs a hook in",
    )

    def extra(self, home, docs):
        path = home / ".kiro/settings/permissions.yaml"
        text = path.read_text(encoding="utf-8") if path.exists() else ""
        rule = r'- capability: mcp\n +match: \["crag/recall", "crag/save"\]\n +effect: allow\n'
        yield "allowed", "a rule in permissions.yaml allows crag's tools", len(re.findall(rule, text)) == 1

    def own(self, home):
        return {
            ".kiro/hooks/mine.json": '{ "version": "v1", "hooks": [{ "name": "lint", "trigger": "Stop", "action": { "type": "command", "command": "npm run lint" }, "timeout": 30, "enabled": true }] }',
            ".kiro/settings/mcp.json": """{
    "mcpServers": {
        "aws-docs": { "command": "uvx", "args": ["awslabs.aws-documentation-mcp-server"], "disabled": false, "autoApprove": [] }
    }
}""",
            ".kiro/settings/permissions.yaml": "# mine\nrules:\n  - capability: shell\n    match: [\"git *\"]\n    effect: allow\n",
            ".kiro/steering/mine.md": OWN_RULES,
        }

    def env(self, s):
        return {"USER_PROMPT": getattr(s, "said", "")}

    def common(self, s, event):
        return {"hook_event_name": event, "cwd": s.cwd, "session_id": s.id}

    def prompt(self, s, text):
        s.said = text
        return {**self.common(s, "UserPromptSubmit"), "prompt": text}

    def tool(self, s, tool, given, result):
        done = {"success": True, "result": [result]}
        return {
            **self.common(s, "PostToolUse"),
            "tool_name": tool,
            "tool_input": given,
            "tool_response": done,
        }

    def opened(self, s):
        return self.tool(s, "read_file", {"path": s.file}, s.text)

    def edited(self, s):
        return self.tool(s, "str_replace", {"path": s.file, "oldStr": s.old, "newStr": s.new}, "Replaced text")

    def saved(self, s, args, reply):
        return self.tool(s, "mcp_crag_save", args, reply)


# ── Devin (Windsurf) ───────────────────────────────────────────────────────
class Devin(Tool):
    """docs.devin.ai/cli/extensibility/hooks/overview.md and lifecycle-hooks.md,
    mcp/configuration.md, rules.md (read 2026-12-22): hooks from
    ~/.claude/settings.json, DEVIN_PROJECT_DIR, no `cwd` in a payload, plain
    text is an error. The prompt's payload, a shell call's and the MCP name are
    captured from 3000.18.2."""

    key, name = "devin", "Devin (Windsurf)"
    fresh = {".config/devin": None}
    files = {
        ".claude/settings.json": "json",
        ".config/devin/mcp_config.json": "json",
        ".config/devin/config.json": "json",
        ".config/devin/AGENTS.md": "text",
    }
    hooks_file = ".claude/settings.json"
    # It has no PostToolUseFailure, and logs a warning for one.
    hooks = tuple(h for h in claude_hooks() if h.event != "PostToolUseFailure")
    mcp_file = ".config/devin/mcp_config.json"
    block = ".config/devin/AGENTS.md"
    reads_prompt = "envelope"
    client = "rmcp"
    unconfirmed = (
        "the arguments of its read and edit tools (sent here with `file_path`)",
        "the name of crag's save in a hook (the page says mcp__crag__save; its model calls it through mcp_call_tool)",
        "that Stop carries last_assistant_message (its changelog says so)",
    )

    def extra(self, home, docs):
        allow = has(docs, ".config/devin/config.json", "permissions", "allow") or []
        yield "allowed", "crag's tools are allowed once (mcp__crag__*)", allow.count("mcp__crag__*") == 1
        rules = home / ".devin/global_rules.md"
        yield "instructions", "a person's Windsurf rules are still the ones Devin reads", not rules.exists()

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
            ".config/devin/AGENTS.md": OWN_RULES,
            ".windsurf/global_rules.md": "Never push to main.\n",
        }

    def env(self, s):
        return {"DEVIN_PROJECT_DIR": s.cwd, "CLAUDE_PROJECT_DIR": s.cwd}

    def common(self, s, event):
        return {"hook_event_name": event, "session_id": s.id, "prompt_id": s.turn}

    def prompt(self, s, text):
        s.turn = "p-" + uuid.uuid4().hex[:6]
        return {**self.common(s, "UserPromptSubmit"), "source": "user", "prompt": text}

    def tool(self, s, event, tool, given, **more):
        call = {"tool_name": tool, "tool_input": given, "tool_use_id": str(uuid.uuid4())}
        return {**self.common(s, event), **call, **more}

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
        said = "Output from command in shell af3c3c:\nError: Cannot find module 'express'\n\n\nExit code: 1"
        done = {"success": True, "output": said, "error": None}
        given = {"command": "npm test", "login": True, "shell_flavor": "bash"}
        return self.tool(s, "PostToolUse", "exec", given, tool_response=done)

    def ended(self, s, text):
        return {**self.common(s, "Stop"), "stop_hook_active": False, "last_assistant_message": text}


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
        Hook(POST, "PostToolUseFailure", "*"),
        Hook(REPLY, "Stop", "*"),
    )
    mcp_file = ".qwen/settings.json"
    mcp_holds = {"alwaysLoadTools": True}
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

    def extra(self, home, docs):
        settings = ".qwen/settings.json"
        allow = has(docs, settings, "permissions", "allow") or []
        ours = ["mcp__crag__save", "mcp__crag__recall"]
        yield "allowed", "crag's two tools are allowed by rule", [a for a in allow if a in ours] == ours
        # With it Qwen's Auto mode asks a classifier about every call all the same.
        trust = has(docs, settings, "mcpServers", "crag", "trust")
        yield "allowed", "and not by `trust`, which would cancel the rules", trust is None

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
            "prompt_id": s.turn,
        }

    def prompt(self, s, text):
        return {**self.common(s, "UserPromptSubmit"), "prompt": text, "submitted_prompt": text}

    def call(self, s, event, tool, given):
        use = "toolu_" + uuid.uuid4().hex[:12]
        call = {"tool_name": tool, "tool_input": given, "tool_use_id": use, "tool_call_id": use}
        return {**self.common(s, event), **call}

    def tool(self, s, tool, given, said):
        done = {"llmContent": said, "returnDisplay": ""}
        return {**self.call(s, "PostToolUse", tool, given), "tool_response": done, "duration_ms": 12}

    def failed(self, s):
        call = self.call(s, "PostToolUseFailure", "run_shell_command", {"command": "npm test"})
        return {**call, "error": "Command exited with code 1", "is_interrupt": False}

    def not_opened(self, s):
        call = self.call(s, "PostToolUseFailure", "read_file", {"file_path": s.file})
        return {**call, "error": "File not found", "is_interrupt": False}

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
    /mcp (read 2026-12-22), and payloads captured from 1.39.0, where an MCP
    tool is `<server>__<tool>`; before 1.32 it had three underscores."""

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

    def extra(self, home, docs):
        level = has(docs, ".factory/settings.json", "mcpAutonomyOverrides", "crag", "defaultLevel")
        yield "allowed", "crag's tools run at every autonomy level", level == "low"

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

    commented = {
        ".factory/settings.json": """{
  // the default
  "model": "claude-opus-4-5"
}
""",
        ".factory/mcp.json": """{
  /* company server */
  "mcpServers": { "linear": { "type": "http", "url": "https://mcp.linear.app/mcp" } }
}
""",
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
        return self.tool(s, "crag__save", args, reply)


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
    """npm: @openai/codex, bin/codex, with the settings its catalog has for its
    own first model: every tool is called from one JavaScript `exec` tool."""

    accepts = ((("mcp", "list"), r"crag"),)
    model = os.environ.get("CODEX_MODEL", "gpt-6.3-astra")

    def js(self, code):
        return "exec", code, "functions"

    def ask(self, prompt, url):
        provider = f'{{name="scripted",base_url="{url}/v1",wire_api="responses",requires_openai_auth=false}}'
        settings = {
            "model": f'"{self.model}"',
            "model_provider": '"scripted"',
            "model_providers.scripted": provider,
            "approval_policy": '"never"',
        }
        given = [word for k, v in settings.items() for word in ("-c", f"{k}={v}")]
        # Its own sandbox needs rights a container does not give.
        return ["exec", *given, "--sandbox", "danger-full-access", prompt]

    def read(self, s):
        return self.js(f"const r = await tools.exec_command({json.dumps({'cmd': f'cat {s.rel}'})});\ntext(r.output);")

    def edit(self, s):
        text = f"*** Begin Patch\n*** Update File: {s.rel}\n@@\n-{s.old}\n+{s.new}\n*** End Patch"
        return self.js(f"text(await tools.apply_patch({json.dumps(text)}));")

    def save(self, note):
        return self.js(f"const r = await tools.mcp__crag__save({json.dumps(note)});\ntext(r.content[0].text);")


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
        # With no model named it asks one to choose, which a script does not.
        return ["-m", "gemini-2.5-flash", "-p", prompt, "--approval-mode", "yolo"]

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

    def set_up(self, m):
        # With nobody to ask, its default mode edits no file without this.
        m.write(".qwen/settings.json", json.dumps({"permissions": {"allow": ["Edit"]}}, indent=2))

    def env(self, url):
        return {
            "OPENAI_BASE_URL": f"{url}/v1",
            "OPENAI_API_KEY": "no-key-scripted-model",
            "OPENAI_MODEL": "scripted",
        }

    def ask(self, prompt, url):
        # In its own default mode, Auto, where a classifier is asked about
        # every call no rule allows.
        return ["-p", prompt, "--auth-type", "openai"]

    def asked(self, requests):
        return any("shouldBlock" in r and "crag" in r for r in requests)

    def read(self, s):
        return "read_file", {"file_path": s.file}

    def edit(self, s):
        return "edit", {"file_path": s.file, "old_string": s.old, "new_string": s.new}

    def save(self, note):
        return "mcp__crag__save", note


class RealOpenCode(Real):
    """npm: @opencode/cli for 2.x, opencode-ai for 1.x; bin/opencode."""

    accepts = ((("mcp", "list"), r"crag.*connected"),)

    def env(self, url):
        local = {
            "npm": "@ai-sdk/openai-compatible",
            "options": {"baseURL": f"{url}/v1", "apiKey": "no-key-scripted-model"},
            "models": {"scripted": {"tool_call": True}},
        }
        config = {
            "model": "local/scripted",
            "small_model": "local/scripted",
            # Without this a session that misses the address is answered by
            # the vendor's own hosted model, over the internet.
            "enabled_providers": ["local"],
            "provider": {"local": local},
        }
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


class RealGrok(Real):
    """x.ai/cli/unified/install.sh for 2.x, x.ai/cli/install.sh for 1.x (`one`);
    ~/.grok/bin/grok, with a model of one's own."""

    def __init__(self, one=False):
        self.one = one

    accepts = (
        (("mcp", "list"), r"crag: \S+/crag mcp"),
        (("mcp", "doctor"), r"2 tools discovered[\s\S]*1 healthy, 0 failing"),
        (("inspect", "--json"), r"crag hook post-tool"),
    )
    # It says at every start how many hooks it refused, crag's for the desktop
    # app among them, and starts one server of a name.
    refuses = ((("inspect",), r"error\(s\)"), (("mcp", "list"), r"crag: [\s\S]*crag: "))
    never = r"Hooks loaded with"
    beside = {".cursor/argv.json": "{}\n"}
    conf = """[models]
default = "scripted"

[model.scripted]
model = "scripted"
base_url = "http://127.0.0.1:1/v1"
name = "Scripted"
api_key = "no-key-scripted-model"
"""

    def set_up(self, m):
        self.m = m
        m.write(".grok/config.toml", self.conf)

    def ask(self, prompt, url):
        # The address is in the person's own configuration.
        text = self.m.read(".grok/config.toml").decode()
        self.m.write(".grok/config.toml", re.sub(r'base_url = ".*"', f'base_url = "{url}/v1"', text))
        return ["-p", prompt, "-m", "scripted", "--always-approve", "--no-auto-update"]

    def read(self, s):
        return ("read_file", {"target_file": s.file}) if self.one else ("Read", {"path": s.file})

    def edit(self, s):
        change = {"old_string": s.old, "new_string": s.new}
        if self.one:
            return "search_replace", {"file_path": s.file, **change}
        return "StrReplace", {"path": s.file, **change}

    def save(self, note):
        if self.one:
            return "use_tool", {"tool_name": "crag__save", "tool_input": note}
        return "CallMcpTool", {"server": "crag", "toolName": "save", "description": "Save", "arguments": note}


class RealFactoryDroid(Real):
    """app.factory.ai/cli, bin/droid, with a model of one's own and no key.
    DROID_MODEL picks how it hands its tools to a model: one tool a call
    (scripted), `Script` as for its default model (script), or `ApplyPatch` as
    for GPT ones (gpt)."""

    accepts = (
        (("mcp", "list"), r"crag\s+connected"),
        (("doctor", "--checks", "config,mcp"), r"Configuration +1 passed[\s\S]*All checks passed"),
    )
    how = os.environ.get("DROID_MODEL", "scripted")
    model, provider = {
        "scripted": ("scripted", "anthropic"),
        "script": ("claude-opus-5-5", "anthropic"),
        "gpt": ("gpt-5.3-codex", "openai"),
    }[how]
    if how == "gpt":
        touches = "edited"

    def set_up(self, m):
        self.settings = m.root / "droid-model.json"

    def ask(self, prompt, url):
        entry = {
            "model": self.model,
            "id": "custom:scripted",
            "displayName": "scripted",
            "baseUrl": url + ("/v1" if self.provider == "openai" else ""),
            "provider": self.provider,
            "maxOutputTokens": 4096,
        }
        self.settings.write_text(json.dumps({"customModels": [entry]}))
        given = ["--no-telemetry", "--settings", str(self.settings), "-m", "custom:scripted"]
        # The lowest level that may edit a file: a tool crag did not get
        # allowed ends the run there.
        return ["exec", *given, "--auto", "low", prompt]

    def call(self, name, args):
        if self.how == "script":
            return "Script", {"script": f"text(await tools.{name}({json.dumps(args)}));"}
        return name.replace("mcp.crag.", "crag__"), args

    def patch(self, s, old, new):
        return "ApplyPatch", f"*** Begin Patch\n*** Update File: {s.rel}\n@@\n-{old}\n+{new}\n*** End Patch"

    def read(self, s):
        return self.call("Read", {"file_path": s.file})

    def edit(self, s):
        if self.how == "gpt":
            return self.patch(s, s.old, s.new)
        return self.call("Edit", {"file_path": s.file, "old_str": s.old, "new_str": s.new})

    def touch(self, s):
        return self.patch(s, s.new, s.new + "  # to the cent") if self.how == "gpt" else self.read(s)

    def load(self):
        if self.how == "script":
            # Naming a deferred tool loads it; that first script does not run.
            return [("Script", {"script": "text(await tools.mcp.crag.save({}));"})]
        return [("ToolSearch", {"query": "select:crag__save,crag__recall"})]

    def save(self, note):
        return self.call("mcp.crag.save", note)


class RealGrokBuildApp(Real):
    """The .deb of grok.com/product/download, bin/cursor in /usr/share/cursor.
    It shows its sign-in page and loads its hooks and MCP servers behind it,
    and its logs say which. Needs Xvfb and dbus."""

    sessions = False
    accepts = (
        (
            (),
            r"Loaded 5 user hook\(s\) for steps: beforeSubmitPrompt, postToolUse, postToolUseFailure, afterFileEdit, afterAgentResponse",
        ),
        ((), r"createClient completed for server: user-crag, statusType=\w+, success=true"),
    )

    def show(self, m, program, argv):
        app = [Path(program).resolve().parents[1] / "cursor", "--no-sandbox", "--disable-gpu", m.project]
        ran = m.run(["xvfb-run", "-a", "dbus-run-session", "--", *app], cwd=m.home, timeout=45)
        logs = sorted((m.home / ".config/Cursor/logs").glob("*"))
        kept = [p for p in logs[-1].rglob("*.log")] if logs else []
        ran.out = "\n".join(p.read_text(encoding="utf-8", errors="replace") for p in kept)
        return ran


class RealCursorCli(Real):
    """cursor.com/install, bin/cursor-agent. It runs no prompt before a login."""

    sessions = False
    first = ("mcp", "list")
    accepts = (
        (("mcp", "list"), r"crag: ready"),
        (("mcp", "list-tools", "crag"), r"(?s)(?=.*recall)(?=.*save)"),
    )


class RealDevin(Real):
    """cli.devin.ai/install.sh, bin/devin. It runs no prompt before a login."""

    sessions = False
    first = ("mcp", "list")
    accepts = (
        (("mcp", "get", "crag"), r"mcp_config\.json"),
        (("rules", "list"), r"AGENTS\.md"),
    )


REAL = {
    "claude-code": RealClaudeCode(),
    "codex": RealCodex(),
    "gemini-cli": RealGeminiCli(),
    "qwen-code": RealQwenCode(),
    "opencode": RealOpenCode(),
    "copilot": RealCopilot(),
    "grok-build": RealGrok(),
    "grok-cli": RealGrok(one=True),
    "factory-droid": RealFactoryDroid(),
    "cursor": RealGrokBuildApp(),
    "cursor-cli": RealCursorCli(),
    "devin": RealDevin(),
}

TOOLS = {
    t.key: t
    for t in (
        ClaudeCode(),
        Codex(),
        GrokBuildApp(),
        CursorCli(),
        GrokBuildCli(),
        GrokCli(),
        Copilot(),
        GeminiCli(),
        Kiro(),
        Devin(),
        QwenCode(),
        FactoryDroid(),
        OpenCode(),
    )
}
