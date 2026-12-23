"""After a real install, use crag the way an agent does.

Run on a fresh machine (a CI runner) right after install.sh, install.ps1 or the
npm package set crag up. It checks the binary, then reads the configs `crag init`
wrote for the agents and runs exactly the commands found there: the MCP server
Claude Code would start (save a note, recall it) and the prompt hook Claude Code
would run. Last it uninstalls and checks the agents are detached and the memory
is kept.

    python check.py <version>

Standard library only: it runs on Windows, macOS and bare Linux containers.
"""

import json
import os
import shlex
import subprocess
import sys
import time
from pathlib import Path

WINDOWS = os.name == "nt"
HOME = Path.home()
BIN = HOME / ".crag" / "bin" / ("crag.exe" if WINDOWS else "crag")
STAMP = int(time.time())
# Two projects, as users have them: a plain folder, and a git repository.
FOLDERS = {"plain folder": HOME / "e2e-notes", "git repository": HOME / "e2e-repo"}


def step(msg):
    print(f"\n== {msg}", flush=True)


def fail(msg):
    print(f"\nFAIL: {msg}", flush=True)
    log = HOME / ".crag" / "logs" / "daemon.log"
    if log.exists():
        print("\n-- daemon.log (last 40 lines)")
        print("\n".join(log.read_text(errors="replace").splitlines()[-40:]))
    sys.exit(1)


def argv_of(command):
    """A hook command string as the agent runs it, split into arguments."""
    return command if WINDOWS else shlex.split(command)


def run(args, **kw):
    r = subprocess.run(args, capture_output=True, text=True, timeout=120, **kw)
    print(f"$ {args if isinstance(args, str) else ' '.join(map(str, args))}  -> exit {r.returncode}")
    if r.stdout.strip():
        print(r.stdout.rstrip()[-3000:])
    if r.stderr.strip():
        print(r.stderr.rstrip()[-3000:])
    return r


def load_json(path):
    if not path.exists():
        fail(f"{path} was not written")
    return json.loads(path.read_text(encoding="utf-8"))


def binary(version):
    step("binary")
    if not BIN.exists():
        fail(f"{BIN} is missing")
    r = run([str(BIN), "--version"])
    if r.returncode != 0 or r.stdout.strip() != f"crag {version}":
        fail(f"expected 'crag {version}', got {r.stdout.strip()!r}")


def ready(argv, cwd):
    """The memory answers. At once, or as soon as a service `crag init` started is up."""
    step("the memory answers")
    since = time.time()
    while True:
        m = Mcp(argv, cwd)
        m.hello()
        result = m.send("tools/call", {"name": "recall", "arguments": {"query": "anything at all"}})
        m.close()
        if not result.get("isError"):
            print(f"after {time.time() - since:.1f} s")
            return
        if time.time() - since > 300:
            fail(f"recall never answered: {result}")
        time.sleep(3)


def agents():
    """Every agent made present before install is connected to this binary."""
    step("agents connected")
    exe = str(BIN).replace("\\", "/").lower()
    configs = {
        "claude-code hooks": HOME / ".claude" / "settings.json",
        "claude-code mcp": HOME / ".claude.json",
        "codex hooks": HOME / ".codex" / "hooks.json",
        "codex mcp": HOME / ".codex" / "config.toml",
        "cursor hooks": HOME / ".cursor" / "hooks.json",
        "cursor mcp": HOME / ".cursor" / "mcp.json",
        "gemini-cli": HOME / ".gemini" / "settings.json",
        "opencode plugin": HOME / ".config" / "opencode" / "plugins" / "crag.js",
        "opencode mcp": HOME / ".config" / "opencode" / "opencode.json",
    }
    for name, path in configs.items():
        if not path.exists():
            fail(f"{name}: {path} was not written")
        text = path.read_text(encoding="utf-8").replace("\\\\", "/").replace("\\", "/").lower()
        if exe not in text:
            fail(f"{name}: {path} does not run {BIN}")
        print(f"{name}: {path}")


def claude_commands():
    settings = load_json(HOME / ".claude" / "settings.json")
    prompt = [
        h["command"]
        for group in settings.get("hooks", {}).get("UserPromptSubmit", [])
        for h in group.get("hooks", [])
        if "crag" in h.get("command", "")
    ]
    if not prompt:
        fail("no crag UserPromptSubmit hook in ~/.claude/settings.json")
    server = load_json(HOME / ".claude.json").get("mcpServers", {}).get("crag")
    if not server:
        fail("no crag MCP server in ~/.claude.json")
    return prompt[0], [server["command"], *server.get("args", [])]


class Mcp:
    """The MCP server, started and spoken to the way an agent does."""

    def __init__(self, argv, cwd):
        self.p = subprocess.Popen(
            argv, cwd=cwd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8"
        )
        self.n = 0

    def send(self, method, params=None, notify=False):
        msg = {"jsonrpc": "2.0", "method": method, "params": params or {}}
        if not notify:
            self.n += 1
            msg["id"] = self.n
        self.p.stdin.write(json.dumps(msg) + "\n")
        self.p.stdin.flush()
        if notify:
            return None
        line = self.p.stdout.readline()
        if not line:
            fail(f"the MCP server closed during {method}")
        reply = json.loads(line)
        if "error" in reply:
            fail(f"{method} returned an error: {reply['error']}")
        return reply["result"]

    def hello(self):
        info = self.send("initialize", {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": {"name": "claude-code", "version": "e2e"},
        })
        self.send("notifications/initialized", notify=True)
        return info

    def tool(self, name, args):
        result = self.send("tools/call", {"name": name, "arguments": args})
        text = "\n".join(c.get("text", "") for c in result.get("content", []))
        print(f"{name} -> {text[:600]}")
        if result.get("isError"):
            fail(f"{name} failed: {text}")
        return text

    def close(self):
        self.p.stdin.close()
        self.p.wait(timeout=30)


def mcp(argv, where, cwd, token):
    step(f"MCP in a {where}: save and recall, as Claude Code would")
    print("server:", argv, "in", cwd)
    m = Mcp(argv, cwd)
    print("initialize ->", m.hello().get("serverInfo"))
    tools = [t["name"] for t in m.send("tools/list")["tools"]]
    if not {"save", "recall"} <= set(tools):
        fail(f"tools/list is {tools}")
    saved = m.tool("save", {
        "headline": f"Deploys go out on Tuesdays ({token})",
        "subject": "deploy.day",
        "story": f"The team deploys on Tuesdays so support is in for the week. Token {token}.",
    })
    if f"in {cwd.name}." not in saved:
        fail(f"the note was not saved in the project {cwd.name}")
    found = m.tool("recall", {"query": f"deploy day {token}"})
    if token not in found:
        fail("recall did not return the note just saved")
    m.close()


def hook(command, where, cwd, token):
    step(f"prompt hook in a {where}, as Claude Code would run it")
    payload = {
        "session_id": f"session-{token}",
        "transcript_path": str(cwd / "transcript.jsonl"),
        "cwd": str(cwd),
        "hook_event_name": "UserPromptSubmit",
        "prompt": "which day do deploys go out?",
    }
    r = subprocess.run(argv_of(command), input=json.dumps(payload), capture_output=True,
                       text=True, encoding="utf-8", cwd=cwd, timeout=60)
    print(f"$ {command}  -> exit {r.returncode}")
    print(r.stdout[-3000:])
    if r.stderr.strip():
        print(r.stderr[-2000:])
    if r.returncode != 0:
        fail("the prompt hook failed")
    if token not in r.stdout:
        fail("the prompt hook did not deliver the saved note")


def status():
    step("crag status")
    if run([str(BIN), "status"]).returncode != 0:
        fail("crag status failed")


def uninstall():
    step("crag uninstall")
    if run([str(BIN), "uninstall"]).returncode != 0:
        fail("crag uninstall failed")
    left = (HOME / ".claude" / "settings.json").read_text(encoding="utf-8")
    if "crag" in left:
        fail("~/.claude/settings.json still runs crag after uninstall")
    if (HOME / ".config" / "opencode" / "plugins" / "crag.js").exists():
        fail("OpenCode's crag plugin is still there after uninstall")
    if "crag" in load_json(HOME / ".config" / "opencode" / "opencode.json").get("mcp", {}):
        fail("~/.config/opencode/opencode.json still registers crag after uninstall")
    ledgers = list((HOME / ".crag").glob("*.db"))
    if not ledgers:
        fail("uninstall removed the memory file")
    print("agents detached; memory kept:", [str(p) for p in ledgers])


def main():
    version = sys.argv[1].lstrip("v")
    for folder in FOLDERS.values():
        folder.mkdir(exist_ok=True)
    if subprocess.run(["git", "init", "-q", str(FOLDERS["git repository"])]).returncode != 0:
        fail("git init failed")
    binary(version)
    agents()
    prompt, server = claude_commands()
    ready(server, FOLDERS["plain folder"])
    for n, (where, cwd) in enumerate(FOLDERS.items()):
        token = f"e2e{STAMP}x{n}"
        mcp(server, where, cwd, token)
        hook(prompt, where, cwd, token)
    status()
    uninstall()
    print("\nPASS", flush=True)


if __name__ == "__main__":
    main()
