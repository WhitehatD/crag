"""What crag leaves alone, and what it erases, with the real program.

A computer of its own: an empty home, a ledger, a daemon. Every agent crag supports
runs its hooks through it, with payloads as the agent sends them, and an agent that
is open all along talks to it through MCP. Then:

  - a folder is kept out: by the command, by its name in other letters on Windows, by
    a link, by a file a repository carries, and in a copy of that repository
  - crag is paused for some seconds, and the pause ends by itself
  - a session is forgotten while others go on writing, and its words are searched for
    in every byte crag keeps
  - a folder is forgotten
  - crag is removed, with an agent still open and the daemon still running

A made-up word is said in everything that must leave no trace, and another one in
everything that must stay.

    python privacy.py <crag>

Standard library only. Takes about a minute.
"""

import json
import os
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

SECRET = "zanzibarquokka"
KEPT = "marzipanotter"
NOT_OURS = ("CRAG_", "DO_NOT_TRACK", "DEVIN_", "CLAUDE", "CODEX", "AI_AGENT", "AGENT", "CI",
            "GITHUB_ACTIONS")
failed = []


def check(what, ok, more=""):
    print(f"{'ok  ' if ok else 'FAIL'} {what}{'' if ok or not more else ': ' + str(more)[:600]}", flush=True)
    if not ok:
        failed.append(what)


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


# What each agent sends, by its own names: the session, the folder, the prompt, the
# tool, its arguments, its output and the answer. `None` where it has no such moment.
CLAUDE = dict(session="session_id", folder="cwd", prompt="prompt", tool="tool_name",
              input="tool_input", file="file_path", output="tool_response",
              answer="last_assistant_message")
AGENTS = {
    "claude-code": (CLAUDE, ["prompt", "pre-tool", "post-tool", "reply"]),
    "codex": ({**CLAUDE, "also": {"turn_id": "t"}}, ["prompt", "pre-tool", "post-tool", "reply"]),
    "cursor": (dict(session="conversation_id", folder="workspace_roots", prompt="prompt",
                    tool="hook_event_name", input=None, file="file_path", output=None, answer=None),
               ["prompt", "post-tool"]),
    "grok-build": (dict(session="sessionId", folder="cwd", prompt="prompt", tool="toolName",
                        input="toolInput", file="file_path", output=None, answer=None,
                        also={"hookEventName": "x"}), ["prompt", "post-tool"]),
    "copilot": (dict(session="sessionId", folder="cwd", prompt="prompt", tool="toolName",
                     input="toolArgs", file="path", output=None, answer=None), ["prompt", "post-tool"]),
    "gemini-cli": (CLAUDE, ["prompt", "post-tool"]),
    "kiro": (CLAUDE, ["prompt", "post-tool"]),
    "devin": (CLAUDE, ["prompt", "pre-tool", "post-tool", "reply"]),
    "qwen-code": (CLAUDE, ["prompt", "post-tool", "reply"]),
    "factory-droid": (CLAUDE, ["prompt", "post-tool"]),
    "opencode": (CLAUDE, ["prompt", "pre-tool", "post-tool", "reply"]),
}


def payload(agent, moment, session, folder, word):
    names, _ = AGENTS[agent]
    body = {names["session"]: session, **names.get("also", {})}
    if agent != "devin":
        body[names["folder"]] = ["/nowhere", folder] if names["folder"] == "workspace_roots" else folder
    if moment == "prompt":
        body[names["prompt"]] = f"what is the {word}"
    elif moment == "reply":
        body[names["answer"]] = f"It is the {word}."
    else:
        body[names["tool"]] = "Read"
        file = f"{folder}/{word}.txt"
        if names["input"]:
            body[names["input"]] = {names["file"]: file}
        else:
            body[names["file"]] = file
        if names["output"] and moment == "post-tool":
            body[names["output"]] = {"content": f"the {word} is 12"}
    return body


class Computer:
    def __init__(self, crag, root):
        self.crag = crag
        self.home = root / "home"
        self.own = self.home / ".crag"
        self.own.mkdir(parents=True)
        self.db = self.own / "engine.db"
        no_models = self.home / "no-models"
        no_models.write_text("")
        env = {k: v for k, v in os.environ.items() if not k.startswith(NOT_OURS)}
        # Nothing is downloaded and nothing is sent.
        self.env = {**env, "HOME": str(self.home), "USERPROFILE": str(self.home),
                    "CRAG_MODELS": str(no_models / "models"), "DO_NOT_TRACK": "1",
                    "CRAG_API_URL": "http://127.0.0.1:9", "CRAG_TELEMETRY_URL": "http://127.0.0.1:9"}
        self.port = free_port()
        self.url = f"http://127.0.0.1:{self.port}"
        self.log = open(root / "daemon.log", "w")

    def start(self):
        self.daemon = subprocess.Popen(
            [self.crag, "daemon", "--db", str(self.db), "--port", str(self.port)],
            env=self.env, stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log)
        deadline = time.time() + 60
        while time.time() < deadline:
            try:
                socket.create_connection(("127.0.0.1", self.port), timeout=1).close()
                return
            except OSError:
                time.sleep(0.2)
        sys.exit("the daemon does not answer")

    def stop(self):
        self.daemon.terminate()
        self.daemon.wait(20)
        self.log.close()

    def run(self, *args, at=None):
        done = subprocess.run([self.crag, *args], env=self.env, cwd=at or self.home, text=True,
                              capture_output=True, stdin=subprocess.DEVNULL, timeout=120)
        return done.returncode, done.stdout + done.stderr

    def hook(self, agent, moment, body, folder):
        env = {**self.env, "DEVIN_PROJECT_DIR": folder} if agent == "devin" else self.env
        done = subprocess.run(
            [self.crag, "hook", moment, "--harness", agent, "--db", str(self.db), "--url", self.url],
            env=env, input=json.dumps(body), text=True, capture_output=True, timeout=60)
        if done.returncode or done.stderr:
            check(f"the hook of {agent} ends well", False, done.stderr)
        return done.stdout

    def use(self, agent, session, folder, word):
        """One turn of an agent. Returns what its hooks printed."""
        said = ""
        for moment in AGENTS[agent][1]:
            said += self.hook(agent, moment, payload(agent, moment, session, folder, word), folder)
        return said

    def count(self, sql, *given):
        with sqlite3.connect(self.db, timeout=30) as db:
            return db.execute(sql, given).fetchone()[0]

    def seen(self, session):
        return self.count("SELECT COUNT(*) FROM observations WHERE session_id = ?", session)

    def files_with(self, word):
        """The files of crag's folder with this word in them, however it is written."""
        spelled = [word.encode(), word.upper().encode(), word.encode("utf-16-le")]
        found = []
        for file in self.own.rglob("*"):
            if file.is_file():
                data = file.read_bytes()
                if any(s in data for s in spelled) or word in file.name:
                    found.append(file.name)
        return found


class Agent:
    """An agent that is open all along: one bridge, one MCP conversation."""

    def __init__(self, c, folder):
        self.process = subprocess.Popen(
            [c.crag, "mcp", "--url", c.url], env=c.env, cwd=folder, text=True, bufsize=1,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.n = 0
        self.ask("initialize", {"clientInfo": {"name": "codex-mcp-client"}, "capabilities": {}})

    def ask(self, method, params):
        self.n += 1
        self.process.stdin.write(json.dumps(
            {"jsonrpc": "2.0", "id": self.n, "method": method, "params": params}) + "\n")
        return json.loads(self.process.stdout.readline())

    def call(self, tool, **arguments):
        said = self.ask("tools/call", {"name": tool, "arguments": arguments})["result"]
        return said["isError"], said["content"][0]["text"]

    def save(self, word):
        return self.call("save", story=f"The {word} is 12.", headline=f"the {word}", subject=f"{word}.key")

    def close(self):
        self.process.stdin.close()
        self.process.wait(20)


def link(to, name):
    if os.name == "nt":
        subprocess.run(["cmd", "/C", "mklink", "/J", str(name), str(to)], check=True, capture_output=True)
    else:
        name.symlink_to(to, target_is_directory=True)


def git(*args, at):
    subprocess.run(["git", "-c", "user.name=emily", "-c", "user.email=emily@example.com", *args],
                   cwd=at, check=True, capture_output=True)


def is_quiet(c, what, folder, agents=AGENTS, session="quiet"):
    """No agent leaves a trace in this folder, and none gets a note there."""
    before = c.db.stat().st_size, c.count("SELECT COUNT(*) FROM observations")
    said = {}
    for agent in agents:
        said[agent] = c.use(agent, f"{session}-{agent}", folder, SECRET)
    after = c.db.stat().st_size, c.count("SELECT COUNT(*) FROM observations")
    check(f"{what}: nothing is written down of {len(said)} agents", before == after, (before, after))
    check(f"{what}: no agent gets a note", not any(KEPT in text for text in said.values()), said)
    check(f"{what}: crag has the word nowhere", not c.files_with(SECRET), c.files_with(SECRET))
    return said


def main(crag):
    root = Path(tempfile.mkdtemp(prefix="crag-privacy-")).resolve()
    c = Computer(crag, root)
    work, acme = root / "work", root / "Clients" / "acme"
    for folder in (work, acme / "src"):
        folder.mkdir(parents=True)
    slash = lambda p: str(p).replace("\\", "/")
    c.start()
    agent = Agent(c, acme)

    # The control: everything is recorded, and the agents get notes.
    check("a note is saved", not agent.save(KEPT)[0])
    for name in AGENTS:
        c.use(name, f"open-{name}", slash(work), KEPT)
        check(f"{name} is recorded elsewhere", c.seen(f"open-{name}") >= 2, c.seen(f"open-{name}"))
    check("a prompt gets the note", KEPT in c.use("claude-code", "asks", slash(work), KEPT))

    # --- A folder is kept out
    code, said = c.run("keep-out", "add", slash(acme))
    check("the folder is kept out", code == 0 and "alone" in said, said)
    said = is_quiet(c, "a folder on the list", slash(acme / "src"))
    told = [name for name, text in said.items() if "Do not call crag's save and recall" in text]
    check("every agent that can hear it is told once", len(told) == len(AGENTS) - 1 and all(
        text.count("crag was told to leave") <= 1 for text in said.values()), said)
    refused, text = agent.save(SECRET)
    check("an open agent cannot save there", refused and "crag was told to leave" in text, text)
    refused, text = agent.call("recall", query=KEPT)
    check("nor search", refused and f"{KEPT} is 12" not in text, text)
    link(acme, root / "shortcut")
    is_quiet(c, "a link to it", slash(root / "shortcut" / "src"), session="link")
    if os.name == "nt":
        is_quiet(c, "its name in other letters", str(acme / "src").upper(), session="case")
        is_quiet(c, "its name with other slashes", str(acme / "src"), session="slash")
    check("a folder beside it is recorded", c.use("codex", "beside", slash(acme) + "-2", KEPT) is not None
          and c.seen("beside") > 0)

    # From elsewhere, by a command and in what it prints, with the answer after it.
    def turn(command, prints):
        base = {"session_id": "by", "cwd": slash(work)}
        c.hook("claude-code", "prompt", {**base, "prompt": f"next, the {KEPT}"}, "")
        c.hook("claude-code", "post-tool", {**base, "tool_name": "Bash", "tool_input": {"command": command},
                                            "tool_response": {"stdout": prints}}, "")
        c.hook("claude-code", "reply", {**base, "last_assistant_message": f"It is {SECRET}."}, "")
    turn("cat ../Clients/acme/key.txt", SECRET)
    turn("cd ../Clients && cat acme/key.txt", SECRET)
    turn("grep -r key ..", f"../Clients/acme/key.txt:1:{SECRET}")
    check("what went in from elsewhere left no trace", not c.files_with(SECRET), c.files_with(SECRET))
    check("and what was typed around it stayed", c.seen("by") == 3, c.seen("by"))
    check("the folder is let in again", c.run("keep-out", "remove", slash(acme))[0] == 0)
    c.use("codex", "back", slash(acme), KEPT)
    check("and recorded again", c.seen("back") > 0)

    # --- A repository says so itself
    site = root / "site"
    (site / "src").mkdir(parents=True)
    (site / "src" / "a.txt").write_text("x")
    git("init", "-q", at=site)
    code, said = c.run("keep-out", "add", "--repo", at=site / "src")
    check("the repository gets its file", code == 0 and (site / ".crag" / "keep-out").exists(), said)
    git("add", ".", at=site)
    git("commit", "-q", "-m", "keep crag out", at=site)
    git("clone", "-q", str(site), str(root / "copy"), at=root)
    is_quiet(c, "a copy of a repository with the file", slash(root / "copy" / "src"), session="copy")

    # --- A pause that ends by itself
    code, said = c.run("pause", "8s")
    until = time.time() + 8
    check("crag is paused", code == 0 and "goes on by itself" in said, said)
    said = is_quiet(c, "a pause", slash(work), agents=["claude-code", "cursor", "opencode"], session="pause")
    refused, text = agent.save(SECRET)
    check("an open agent is paused too", refused and "crag is paused" in text, text)
    check("status says so", "recording paused until" in c.run("status")[1])
    c.hook("claude-code", "prompt", {"session_id": "over", "cwd": slash(work), "prompt": SECRET}, "")
    time.sleep(max(0, until - time.time()) + 1)
    c.hook("claude-code", "reply", {"session_id": "over", "cwd": slash(work),
                                    "last_assistant_message": SECRET}, "")
    check("the answer to something asked in it is not kept", not c.files_with(SECRET), c.files_with(SECRET))
    c.use("claude-code", "over", slash(work), KEPT)
    check("it ended by itself", c.seen("over") == 3, c.seen("over"))
    check("for the open agent too", not agent.save(KEPT + "-again")[0])
    check("status says so", "recording on" in c.run("status")[1])

    # --- A session is forgotten while others write
    for _ in range(4):
        c.use("claude-code", "0123456789-gone", slash(work), SECRET)
    check("a session has the word", c.seen("0123456789-gone") == 12 and c.files_with(SECRET))
    code, said = c.run("forget", "session", "01234567")
    check("nobody there to say yes: nothing is erased", code == 1 and "--yes" in said
          and c.seen("0123456789-gone") == 12, said)
    stop, wrote = threading.Event(), []

    def write(name, session, word):
        n = 0
        while not stop.is_set() or n < 3:
            c.use(name, session, slash(work), word)
            n += 1
        wrote.append((session, n))
    writers = [threading.Thread(target=write, args=given) for given in (
        ("claude-code", "0123456789-gone", SECRET), ("codex", "goes-on", KEPT))]
    for w in writers:
        w.start()
    time.sleep(1)
    code, said = c.run("forget", "session", "01234567", "--yes")
    check("the session is forgotten", code == 0 and "in its files any more" in said, said)
    stop.set()
    for w in writers:
        w.join()
    n = dict(wrote)["goes-on"]
    check("another session lost nothing meanwhile", c.seen("goes-on") == 3 * n, (c.seen("goes-on"), n))
    check("nothing of it is on record, though its agent went on", c.seen("0123456789-gone") == 0)
    check("the word is in no byte crag keeps", not c.files_with(SECRET), c.files_with(SECRET))
    check("the rest is still found", KEPT in agent.call("recall", query=f"the {KEPT}")[1])
    whole = c.count("PRAGMA integrity_check")
    check("the ledger is whole", whole == "ok", whole)
    check("forget shows the last sessions", "goes-on" in c.run("forget")[1], c.run("forget")[1])

    # --- A folder is forgotten
    beta = root / "beta"
    beta.mkdir()
    c.use("gemini-cli", "in-beta", slash(beta), SECRET)
    c.hook("claude-code", "prompt", {"session_id": "to-beta", "cwd": slash(work), "prompt": "x"}, "")
    c.hook("claude-code", "post-tool", {
        "session_id": "to-beta", "cwd": slash(work), "tool_name": "Bash",
        "tool_input": {"command": "cat ../beta/key.txt"}, "tool_response": {"stdout": SECRET}}, "")
    code, said = c.run("forget", "folder", slash(beta), "--yes")
    check("a folder is forgotten", code == 0 and "in its files any more" in said, said)
    check("with what went into it from elsewhere", not c.files_with(SECRET), c.files_with(SECRET))
    check("and nothing more", c.seen("to-beta") == 1 and c.seen("in-beta") == 0)

    # --- crag is removed, an agent is open and the daemon runs
    code, said = c.run("uninstall")
    check("crag is removed", code == 0, said)
    is_quiet(c, "after uninstall", slash(work), session="removed")
    refused, text = agent.save(SECRET)
    check("an open agent cannot save any more", refused and "removed" in text, text)
    agent.close()
    c.stop()
    log = (root / "daemon.log").read_text(errors="replace")
    check("the daemon's log has neither word", SECRET not in log and KEPT not in log,
          [line for line in log.splitlines() if KEPT in line or SECRET in line][:3])
    if failed:
        sys.exit(f"\n{len(failed)} failed. The files are in {root}")
    print("\nOK")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    program = Path(sys.argv[1]).resolve()
    main(str(program if program.exists() else program.with_suffix(".exe")))
