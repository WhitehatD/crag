"""crag as the scripts here use it: one crag program on one ledger.

crag has no server. A script that wants what a recall found as data, or wants to say what was seen
without living a session, talks to `crag mcp --json`: the bridge every agent starts, answering in
JSON and taking everything a call can be given. Hooks are run as a harness runs them.

    from crag import Ledger
    with Ledger("runs/q.db") as lg:
        lg.observe({"folder": "/w", "project": "p", "session_id": "s", "seen": "message", "text": "..."})
        lg.save({"story": "...", "headline": "...", "subject": "a.b", "project": "p"})
        lg.index()                                   # the encoder has read all of it
        hits = lg.recall({"query": "...", "projects": ["p"], "limit": 20, "said": 10})["hits"]

The program is `CRAG_EXE`, or this checkout's release build, or `crag` on the PATH. A ledger that is
nobody's gets a home folder of its own beside it, so that a benchmark reads no transcript of whoever
runs it and reports nothing. Python's own library only.
"""

import json
import os
import queue
import re
import shutil
import subprocess

HERE = os.path.dirname(os.path.abspath(__file__))
END = ".exe" if os.name == "nt" else ""
HELLO = {"jsonrpc": "2.0", "id": 0, "method": "initialize",
         "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "claude-code", "version": "0"}}}


def program():
    built = os.path.join(HERE, "..", "target", "release", "crag" + END)
    said = os.environ.get("CRAG_EXE") or (built if os.path.exists(built) else shutil.which("crag"))
    if not said:
        raise SystemExit("no crag: set CRAG_EXE, or build one with `cargo build --release -p crag`")
    return os.path.abspath(said)


class Bridge:
    """One `crag mcp --json`, which answers one call at a time."""

    def __init__(self, exe, db, env):
        self.p = subprocess.Popen([exe, "mcp", "--json", "--db", db], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  text=True, encoding="utf-8", env=env)
        self.ask(HELLO)

    def ask(self, message):
        self.p.stdin.write(json.dumps(message) + "\n")
        self.p.stdin.flush()
        line = self.p.stdout.readline()
        if not line:
            raise RuntimeError(f"crag mcp ended with {self.p.wait()}")
        return json.loads(line)["result"]

    def call(self, what, body):
        said = self.ask({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": what, "arguments": body}})
        said = said["content"][0]["text"]
        try:
            return json.loads(said)
        except ValueError:
            return {"ok": False, "error": said}

    def close(self):
        self.p.stdin.close()
        self.p.wait()


class Ledger:
    """The ledger at `db`, made on first use. Any number of threads may call: each call has a bridge
    to itself, and there come to be as many as ask at once. `own` is the ledger of whoever runs this,
    with the home folder that belongs to it."""

    def __init__(self, db, exe=None, own=False):
        self.exe, self.db = exe or program(), os.path.abspath(db)
        os.makedirs(os.path.dirname(self.db), exist_ok=True)
        self.env = {k: v for k, v in os.environ.items() if own or not k.startswith("CRAG_")}
        if not own:
            home = self.db + "-home"
            os.makedirs(home, exist_ok=True)
            self.env.update(HOME=home, USERPROFILE=home, DO_NOT_TRACK="1")
        self.idle = queue.LifoQueue()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def call(self, what, body, at=None):
        """`at` is the time it is said to be, for a call that is lived again."""
        if at:
            bridge = Bridge(self.exe, self.db, {**self.env, "CRAG_REPLAY_AT": at})
            try:
                return bridge.call(what, body)
            finally:
                bridge.close()
        try:
            bridge = self.idle.get_nowait()
        except queue.Empty:
            bridge = Bridge(self.exe, self.db, self.env)
        # One that failed is not used again.
        said = bridge.call(what, body)
        self.idle.put(bridge)
        return said

    def recall(self, body):
        return self.call("recall", body)

    def save(self, body, at=None):
        return self.call("save", body, at)

    def observe(self, body, at=None):
        return self.call("observe", body, at)

    def hook(self, moment, payload, at=None, roots=None):
        """What `crag hook <moment>` puts in front of a Claude Code agent."""
        env = {**self.env, "CRAG_REPLAY_AT": at} if at else self.env
        argv = [self.exe, "hook", moment, "--harness", "claude-code", "--db", self.db]
        r = subprocess.run(argv + (["--roots", roots] if roots else []), input=json.dumps(payload), capture_output=True,
                           text=True, encoding="utf-8", env=env, timeout=180)
        out = r.stdout.strip()
        try:
            said = json.loads(out)
            return (said.get("hookSpecificOutput") or {}).get("additionalContext") or said.get("additionalContext") or ""
        except ValueError:
            return out

    def index(self):
        """Wait until the encoder has read every note and all that was said."""
        r = subprocess.run([self.exe, "index", "--db", self.db], capture_output=True, text=True, encoding="utf-8", env=self.env)
        if r.returncode:
            raise RuntimeError(f"crag index: {(r.stdout + r.stderr)[-500:]}")

    def unpacked(self, to):
        """A copy at `to` in the format of crag 1.0, where all that was seen is in `observations`."""
        if not os.path.exists(to):
            subprocess.run([self.exe, "unpack", to, "--db", self.db], check=True, capture_output=True, env=self.env)
        return to

    def close(self):
        while not self.idle.empty():
            self.idle.get().close()

    def keep(self, to):
        """Copy the ledger to `to`, once nobody has it open."""
        self.close()
        os.makedirs(os.path.dirname(os.path.abspath(to)), exist_ok=True)
        for end in ("", "-wal"):
            if os.path.exists(self.db + end):
                shutil.copy(self.db + end, to + end)


def shown(block):
    """The numbers of the notes a hook's block puts in front of the agent, best first."""
    return [int(n) for n in re.findall(r"^#(\d+) ", block, re.M)]
