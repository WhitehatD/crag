"""What crag leaves alone, and what it erases, with the real program.

A computer of its own: an empty home and a ledger. Every agent crag supports
runs its hooks through it, with payloads as the agent sends them, and an agent that
is open all along talks to it through MCP. Then:

  - a folder is kept out: by the command, by its name in other letters on Windows, by
    a link, by a file a repository carries, and in a copy of that repository
  - crag is paused for some seconds, and the pause ends by itself
  - a session is forgotten while others go on writing, and its words are searched for
    in every byte crag keeps
  - a folder is forgotten
  - crag is removed, with an agent still open

And on computers of their own, the ways around a rule that are easy to miss: what git
shows of a folder, patterns, links and names with a space, an agent that saves a note
itself, a subagent, a task in the background, a turn that is running when the rule is
made, notes that stay, rules that are lost, hooks that come while the ledger is held,
what was read of the pages of a project, and what a network made of a reply.

A made-up word is said in everything that must leave no trace, and another one in
everything that must stay.

    python privacy.py <crag> [name of a part]...

Standard library only. Takes about two minutes. OpenCode's plugin is run when there is a
`node`.
"""

import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from contextlib import closing
from datetime import datetime, timedelta, timezone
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
        env = {k: v for k, v in os.environ.items() if not k.startswith(NOT_OURS)}
        # Nothing is downloaded and nothing is sent.
        self.env = {**env, "HOME": str(self.home), "USERPROFILE": str(self.home),
                    "DO_NOT_TRACK": "1",
                    "CRAG_API_URL": "http://127.0.0.1:9", "CRAG_TELEMETRY_URL": "http://127.0.0.1:9"}
        # The first run makes the ledger.
        self.run("tidy", "--db", str(self.db))

    def run(self, *args, at=None):
        done = subprocess.run([self.crag, *args], env=self.env, cwd=at or self.home, text=True,
                              capture_output=True, stdin=subprocess.DEVNULL, timeout=120)
        return done.returncode, done.stdout + done.stderr

    def status(self):
        return self.run("status")[1]

    def hook(self, agent, moment, body, folder):
        env = {**self.env, "DEVIN_PROJECT_DIR": folder} if agent == "devin" else self.env
        done = subprocess.run(
            [self.crag, "hook", moment, "--harness", agent, "--db", str(self.db)],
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

    # Closed each time: this process reads the ledger's files whole as well
    # (`files_with`), and with that a system lets go of every lock it has on them.
    def count(self, sql, *given):
        with closing(sqlite3.connect(self.db, timeout=30)) as db, db:
            return db.execute(sql, given).fetchone()[0]

    def seen(self, session):
        return self.count("SELECT COUNT(*) FROM observations WHERE session_id = ?", session)

    @staticmethod
    def bytes_of(file):
        """Windows lets nobody read what another process holds a lock on: `crag tidy` its own file,
        for as long as it runs."""
        until = time.time() + 60
        while True:
            try:
                return file.read_bytes()
            except PermissionError:
                if time.time() > until:
                    raise
                time.sleep(0.1)

    def files_with(self, word):
        """The files of crag's folder with this word in them, however it is written."""
        spelled = [word.encode(), word.upper().encode(), word.encode("utf-16-le")]
        found = []
        for file in self.own.rglob("*"):
            if file.is_file():
                data = self.bytes_of(file)
                if any(s in data for s in spelled) or word in file.name:
                    found.append(file.name)
        return found


class Agent:
    """An agent that is open all along: one bridge, one MCP conversation."""

    def __init__(self, c, folder):
        self.process = subprocess.Popen(
            [c.crag, "mcp"], env=c.env, cwd=folder, text=True, bufsize=1,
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


class Folders(Computer):
    """A computer with some folders, and Claude Code in one of them."""

    def __init__(self, crag, name, *folders):
        self.root = Path(tempfile.mkdtemp(prefix=f"crag-{name}-")).resolve()
        super().__init__(crag, self.root)
        for folder in folders:
            (self.root / folder).mkdir(parents=True)

    def at(self, folder):
        return str(self.root / folder).replace("\\", "/")

    def claude(self, moment, session, folder, **more):
        return self.hook("claude-code", moment, {"session_id": session, "cwd": self.at(folder), **more}, "")

    def typed(self, session, folder, text="go on"):
        return self.claude("prompt", session, folder, prompt=text)

    def ran(self, session, folder, command, output=None, tool="Bash"):
        """Runs the command, unless its output is given, and tells crag of it."""
        if output is None:
            output = subprocess.run(command, shell=True, cwd=self.root / folder, capture_output=True, text=True).stdout
        self.claude("post-tool", session, folder, tool_name=tool, tool_input={"command": command},
                    tool_response={"stdout": output})
        return output

    def answers(self, session, folder, text=SECRET):
        return self.claude("reply", session, folder, last_assistant_message=f"It is {text}.")

    def leaves_nothing(self, what, word=SECRET):
        found = self.files_with(word)
        check(what, not found, found)

    def keeps_out(self, folder):
        code, said = self.run("keep-out", "add", self.at(folder))
        check(f"{folder} is kept out", code == 0, said)

    def status_of(self, note):
        with closing(sqlite3.connect(self.db, timeout=30)) as db, db:
            row = db.execute("SELECT status FROM insights WHERE id = ?", (note,)).fetchone()
            return row and row[0]


def what_git_shows(crag):
    c = Folders(crag, "git", "app/private", "app/src", "site/private/.crag", "site/src")
    (c.root / "site" / "private" / ".crag" / "keep-out").write_text("")
    for top in ("app", "site"):
        git("init", "-q", at=c.root / top)
        (c.root / top / "private" / "key.txt").write_text("nothing yet\n")
        git("add", ".", at=c.root / top)
        git("commit", "-q", "-m", "first", at=c.root / top)
    before = "diff --git a/private/key.txt b/private/key.txt"
    (c.root / "app" / "private" / "key.txt").write_text(f"the key is {SECRET}\n")
    c.typed("old", "app/src")
    check("git shows the folder by another name", before in c.ran("old", "app/src", "git diff"))
    c.answers("old", "app/src")
    check("which is on record", len(c.files_with(SECRET)) > 0)
    code, said = c.run("forget", "folder", c.at("app/private"), "--yes")
    check("forgetting the folder finds what git showed of it", code == 0 and "Erased." in said, said)
    c.leaves_nothing("and it is gone")
    c.keeps_out("app/private")
    for top in ("app", "site"):
        (c.root / top / "private" / "key.txt").write_text(f"the key is {SECRET}\n")
        for n, command in enumerate(("git diff", "git diff --no-prefix", "git -C .. diff", "git show HEAD~0:private/key.txt")):
            if command.endswith("key.txt"):
                git("commit", "-qam", "second", at=c.root / top)
            c.typed(f"{top}-{n}", f"{top}/src")
            check(f"{command} shows it", SECRET in c.ran(f"{top}-{n}", f"{top}/src", command))
            c.answers(f"{top}-{n}", f"{top}/src")
        c.leaves_nothing(f"{top}: what git shows of a folder that is left alone leaves no trace")


def other_names(crag):
    many = [f"code/a{n:03}" for n in range(230)]
    c = Folders(crag, "names", "work", "clients/acme", "clients/big acme", "code/zz-site/.crag",
                "code/My Site/.crag", *many)
    for site in ("zz-site", "My Site"):
        (c.root / "code" / site / ".crag" / "keep-out").write_text("")
    link(c.root / "clients" / "acme", c.root / "work" / "shortcut")
    c.keeps_out("clients/acme")
    c.keeps_out("clients/big acme")
    lines = "".join(f"a{n:03}/x.txt:1:token\n" for n in range(230))
    spaced = c.at("clients/big acme").replace(" ", "%20")
    for n, (folder, command, prints) in enumerate((
            ("work", "cat shortcut/*.txt", SECRET),
            ("work", "grep -Rn key .", f"./shortcut/key.txt:1:{SECRET}"),
            ("work", "cat ../clients/{beta,acme}/x.txt", SECRET),
            ("work", "cat ../clients/[a]cme/x.txt", SECRET),
            ("work", "cat ../clients/big\\ acme/x.txt", SECRET),
            ("work", f"fetch file://{'/' if os.name == 'nt' else ''}{spaced}/x.txt", SECRET),
            ("code", "cat zz*/x.txt", SECRET),
            ("code", "cat zz-site/*.txt", SECRET),
            ("code", "grep -rn token .", f"{lines}zz-site/x.txt:1:{SECRET}"),
            ("code", "cat 'My Site'/x.txt", SECRET),
            ("work", "grep -rn token ..", f"../code/My Site/x.txt:1:{SECRET}"))):
        c.typed(f"n{n}", folder)
        c.ran(f"n{n}", folder, command, prints)
        check(f"left alone: {command}", c.seen(f"n{n}") == 1, c.seen(f"n{n}"))
    c.leaves_nothing("and no word of it is anywhere")
    if os.name == "nt":
        body = {"conversation_id": "drive", "workspace_roots": ["/" + c.at("clients/acme")], "prompt": SECRET}
        c.hook("cursor", "prompt", body, "")
        c.leaves_nothing("left alone: a drive with a slash before it, as Cursor names it")
    # A folder that is moved stays the folder it was, where the disk can tell.
    if "id = " in (c.own / "privacy.toml").read_text():
        shutil.move(c.root / "clients" / "acme", c.root / "code" / "old-acme")
        c.typed("moved", "code/old-acme", SECRET)
        c.typed("to-moved", "work")
        c.ran("to-moved", "work", "cat ../code/old-acme/x.txt", SECRET)
        check("left alone: the folder where it was moved to", c.seen("moved") == 0 and c.seen("to-moved") == 1)
    else:
        print("skip a folder that is moved: this disk does not say when it was made")
    c.typed("control", "code")
    c.ran("control", "code", "grep -rn token .", f"{lines}{KEPT}")
    check("a long search elsewhere is recorded", len(c.files_with(KEPT)) > 0)


def an_agent_saves(crag):
    c = Folders(crag, "saves", "work", "acme")
    c.keeps_out("acme")
    agent = Agent(c, c.root / "work")

    def saves(session, word):
        """What an agent does that is not told to stop: save, with the hooks around it."""
        call = {"tool_name": "mcp__crag__save", "tool_input": {"headline": f"the {word}"}}
        before = c.claude("pre-tool", session, "work", **call)
        refused, text = agent.save(word)
        check("the bridge cannot tell whose call it is", not refused, text)
        after = c.claude("post-tool", session, "work", **call, tool_response=[{"type": "text", "text": text}])
        note = int(text.split("#")[1].split()[0])
        return "deny" in before, after, c.status_of(note)
    c.typed("fine", "work")
    check("a session like any other saves", saves("fine", KEPT) == (False, "", "active"))
    c.typed("read", "work")
    c.ran("read", "work", "cat ../acme/key.txt", SECRET)
    c.typed("used", "acme")
    c.typed("used", "work")
    c.use("claude-code", "gone", c.at("work"), SECRET)
    c.run("forget", "session", "gone", "--yes")
    for session, what in (("read", "the turn that read a kept-out file"),
                          ("used", "a session that was used in a kept-out folder"),
                          ("gone", "a session that was forgotten")):
        stopped, said, status = saves(session, SECRET)
        check(f"{what} is stopped before it saves", stopped)
        check(f"{what}: a note saved all the same is erased again", status == "deleted" and "erased note" in said,
              (status, said))
        c.leaves_nothing(f"{what}: and leaves no word")
    agent.close()


def helpers(crag):
    """A subagent with a session of its own, and one that answers late."""
    c = Folders(crag, "helpers", "work", "acme")
    plugin = Path(__file__).resolve().parents[2] / "crates" / "crag" / "src" / "opencode" / "crag.js"
    node = shutil.which("node")

    def drive(api, parent, child, folder, word, *note):
        done = subprocess.run([node, str(Path(__file__).with_name("opencode.mjs")), str(plugin), api, c.crag, str(c.db),
                               c.at("work"), parent, child, f"{c.at(folder)}/key.txt", f"the key is {word}",
                               *note], env=c.env, capture_output=True, text=True, timeout=120)
        check(f"OpenCode {api}.x runs", done.returncode == 0, done.stderr)
        return done.stdout
    for api in ("1", "2") if node else ():
        drive(api, f"ses_p{api}", f"ses_c{api}", "work", KEPT)
        check(f"OpenCode {api}.x: a subagent is recorded", c.seen(f"ses_c{api}") == 1 and c.seen(f"ses_p{api}") == 3,
              (c.seen(f"ses_c{api}"), c.seen(f"ses_p{api}")))
        listed = c.run("forget")[1]
        check("and is no session of its own to a person", f"ses_c{api}" not in listed and f"ses_p{api}" in listed, listed)
        code, said = c.run("forget", "last", "--yes")
        check(f"OpenCode {api}.x: it goes with the session it worked for", c.seen(f"ses_c{api}") == 0, said)
    c.leaves_nothing("and so does what it read", KEPT)
    c.keeps_out("acme")
    for api in ("1", "2") if node else ():
        said = drive(api, f"ses_q{api}", f"ses_d{api}", "acme", SECRET, SECRET)
        check(f"OpenCode {api}.x: a subagent that read there is stopped before it saves", "stopped" in said, said)
        check(f"OpenCode {api}.x: only what was typed is on record", c.seen(f"ses_q{api}") == 1, c.seen(f"ses_q{api}"))
    c.leaves_nothing("what a subagent read does not come back from the session it works for")

    late = f"<task-notification>\n<result>The key is {SECRET}.</result>\n</task-notification>"
    c.typed("late", "work", "have somebody look for the key")
    c.ran("late", "work", "cat ../acme/key.txt", SECRET)
    c.typed("late", "work", "meanwhile, the tests")
    c.run("pause")
    c.typed("asked", "work", "have somebody look for the key")
    c.run("resume")
    c.typed("asked", "work", "thanks, now the tests")
    for session in ("late", "asked"):
        c.typed(session, "work", late)
        c.answers(session, "work")
    c.leaves_nothing("nor does what was found out in the background, however late")


def running(crag):
    """A rule that is made while an agent is at work, and what it leaves."""
    c = Folders(crag, "running", "work", "one", "two", "three")
    for folder, rule in (("one", ("keep-out", "add")), ("two", ("forget", "folder"))):
        c.typed(folder, "work")
        c.ran(folder, "work", f"cat ../{folder}/key.txt", SECRET)
        c.typed(f"in-{folder}", folder)
        c.typed(f"in-{folder}", "work")
        if folder == "one":
            c.run(*rule, c.at(folder))
        c.run("forget", "folder", c.at(folder), "--yes")
        for session in (folder, f"in-{folder}"):
            c.answers(session, "work")
        c.leaves_nothing(f"{' '.join(rule)}: the turn that had read there says nothing more")

    # Notes stay until they are asked for, and that is said.
    agent = Agent(c, c.root / "three")
    agent.save(KEPT)
    c.typed("in-three", "three")
    said = c.run("keep-out", "add", c.at("three"))[1]
    check("keeping crag out says that a note is still handed on", "1 note" in said and "--notes" in said, said)
    c.run("keep-out", "remove", c.at("three"))
    said = c.run("forget", "folder", c.at("three"), "--yes")[1]
    check("so does forgetting", "Erased, except 1 note" in said and "Nothing of" not in said, said)
    said = c.run("forget", "folder", c.at("three"), "--notes", "--yes")[1]
    check("and the note still goes when it is asked for", "Nothing of" in said, said)
    c.leaves_nothing("with every word", KEPT)
    agent.close()


def lost_rules(crag):
    c = Folders(crag, "lost", "work", "acme")
    c.keeps_out("acme")
    file = c.own / "privacy.toml"
    whole = file.read_text()
    for n, (what, damage) in enumerate((
            ("empty", lambda: file.write_text("")),
            ("cut off", lambda: file.write_text(whole[:whole.index("[[folder]]")])),
            ("gone", file.unlink))):
        damage()
        c.typed(f"l{n}", "acme", SECRET)
        c.leaves_nothing(f"rules that are {what} let nothing in")
        said = c.status()
        check(f"and status says so: {what}", "recording nothing" in said and "keep-out reset" in said, said)
    check("nothing starts over by itself", c.run("keep-out", "reset")[0] != 0)
    code, said = c.run("keep-out", "reset", "--yes")
    c.typed("anew", "acme", KEPT)
    check("a person can start over", code == 0 and c.seen("anew") == 1, said)


def while_held(crag):
    """`crag forget` holds the ledger for longer than any hook waits."""
    c = Folders(crag, "held", "work")
    sessions = 24
    with closing(sqlite3.connect(c.db, timeout=30, isolation_level=None)) as db, db:
        db.execute("BEGIN IMMEDIATE")
        hooks = [threading.Thread(target=c.typed, args=(f"h{n}", "work", KEPT)) for n in range(sessions)]
        for hook in hooks:
            hook.start()
        for hook in hooks:
            hook.join()
        check("nothing is written meanwhile", db.execute("SELECT COUNT(*) FROM observations").fetchone()[0] == 0)
        db.execute("COMMIT")
    until = time.time() + 30
    while c.count("SELECT COUNT(*) FROM observations") < sessions and time.time() < until:
        time.sleep(0.2)
    kept = c.count("SELECT COUNT(*) FROM observations")
    check(f"all of {sessions} prompts are written once it is free", kept == sessions, kept)


def not_answered(crag):
    """A hook that has no answer in time ends. What it was told is written down all the same, and what
    nobody heard is said again."""
    if os.name == "nt":
        return
    c = Folders(crag, "unanswered", "work")
    agent = Agent(c, c.root / "work")
    agent.save(KEPT)
    # Reading its rules, the hook waits for somebody who writes to them.
    rules, pipe = c.own / "privacy.toml", c.own / "pipe"
    os.mkfifo(pipe)
    os.link(pipe, rules)
    began = time.time()
    said = c.typed("s", "work", KEPT)
    check("a hook without an answer ends by itself", "did not answer within" in said and time.time() - began < 60, said)
    check("and nothing is written yet", c.count("SELECT COUNT(*) FROM observations") == 0)
    rules.unlink()
    # The one that writes it down can wait there already: it reads rules without any in them.
    # Opened for both, this waits for nobody.
    there = os.open(pipe, os.O_RDWR)
    os.write(there, b"# The file ends here.\n")
    os.close(there)
    until = time.time() + 30
    while c.count("SELECT COUNT(*) FROM observations") == 0 and time.time() < until:
        time.sleep(0.2)
    kept = c.count("SELECT COUNT(*) FROM observations")
    check("what it was told is written afterwards, once", kept == 1, kept)
    check("it is known that it failed", c.count("SELECT SUM(errored) FROM harness_sightings") == 1)
    check("no note counts as given", c.count("SELECT COUNT(*) FROM notes_shown WHERE session_id = 's'") == 0)
    said = c.typed("s", "work", f"what is the {KEPT}")
    check("and the next prompt is given it", f"the {KEPT}" in said, said)
    agent.close()


def everything(crag):
    root = Path(tempfile.mkdtemp(prefix="crag-privacy-")).resolve()
    c = Computer(crag, root)
    work, acme = root / "work", root / "Clients" / "acme"
    for folder in (work, acme / "src"):
        folder.mkdir(parents=True)
    slash = lambda p: str(p).replace("\\", "/")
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
    hears = {a["id"] for a in json.loads(c.run("agents", "--json")[1])["agents"]
             if a["notes_with_prompt"] or a["notes_after_tool"]}
    check("every agent that can hear it is told once", set(told) == hears and all(
        text.count("Do not call crag's save and recall") <= 1 for text in said.values()),
        [(name, said[name]) for name in sorted(set(told) ^ hears)] or said)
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
    check("status says so", "recording paused until" in c.status())
    c.hook("claude-code", "prompt", {"session_id": "over", "cwd": slash(work), "prompt": SECRET}, "")
    time.sleep(max(0, until - time.time()) + 1)
    c.hook("claude-code", "reply", {"session_id": "over", "cwd": slash(work),
                                    "last_assistant_message": SECRET}, "")
    check("the answer to something asked in it is not kept", not c.files_with(SECRET), c.files_with(SECRET))
    c.use("claude-code", "over", slash(work), KEPT)
    check("it ended by itself", c.seen("over") == 3, c.seen("over"))
    check("for the open agent too", not agent.save(KEPT + "-again")[0])
    check("status says so", "recording on" in c.status())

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

    # --- crag is removed while an agent is open
    code, said = c.run("uninstall")
    check("crag is removed", code == 0, said)
    is_quiet(c, "after uninstall", slash(work), session="removed")
    refused, text = agent.save(SECRET)
    check("an open agent cannot save any more", refused and "removed" in text, text)
    agent.close()


def things(crag):
    """One message, one command and one answer of a session that goes on."""
    c = Folders(crag, "things", "work")
    git("init", "-q", at=c.root / "work")
    agent = Agent(c, c.root / "work")
    for word in (KEPT, SECRET):
        c.typed("one", "work", f"what of the {word}")
        c.ran("one", "work", f"cat {word}.txt", f"the {word} is 12")
        c.answers("one", "work", word)
    check("the next session is told where this one stopped", SECRET in c.typed("next", "work", f"go on with {SECRET}"))
    check("an agent finds the words", f"the {SECRET} is 12" in agent.call("recall", query=f"the {SECRET} is")[1])
    with closing(sqlite3.connect(c.db, timeout=30)) as db, db:
        ids = [str(-n) for n, in db.execute("SELECT id FROM observations WHERE text LIKE ? OR subject LIKE ?",
                                            [f"%{SECRET}%"] * 2)]
    check("four things have them", len(ids) == 4, ids)
    code, said = c.run("forget", "thing", *ids, "--dry-run")
    check("they are shown, each with how it begins", code == 0 and said.count(SECRET) == 4, said)
    check("and nobody there to say yes erases none", c.run("forget", "thing", *ids)[0] == 1 and c.seen("one") == 6)
    (c.root / "numbers").write_text("\n".join(ids))
    code, said = c.run("forget", "thing", "--file", str(c.root / "numbers"), "--yes")
    check("they are erased", code == 0 and "in its files any more" in said, said)
    c.leaves_nothing("the words are in no byte crag keeps, though an agent has the ledger open")
    check("the rest of the session is there", c.seen("one") == 3 and c.seen("next") == 0)
    check("and found", f"the {KEPT} is 12" in agent.call("recall", query=f"the {KEPT} is")[1])
    told = c.typed("later", "work", f"go on with the {KEPT}")
    check("the next session is told where it stopped before that", KEPT in told and SECRET not in told, told)
    c.answers("one", "work", KEPT)
    check("the session goes on being recorded", c.seen("one") == 4)
    code, said = c.run("forget", "thing", ids[0])
    check("a second time it says that it is gone", code == 0 and "is gone" in said, said)
    whole = c.count("PRAGMA integrity_check")
    check("the ledger is whole", whole == "ok", whole)
    agent.close()


def forks(crag):
    """One thing of a session is erased, and the agent has it in the session's file and in a fork."""
    c = Folders(crag, "forks", "work", f"clients/{SECRET}")
    one, fork = "11111111-1111-4111-8111-111111111111", "00000000-1111-4111-8111-111111111111"
    lines = []

    def says(text, later=0):
        at = (datetime.now(timezone.utc) + timedelta(seconds=later)).isoformat(timespec="milliseconds")
        lines.append({"type": "user", "uuid": str(uuid.uuid4()), "timestamp": at.replace("+00:00", "Z"),
                      "cwd": c.at("work"), "version": "2.0.0", "message": {"role": "user", "content": text}})
        if not later:
            c.typed(one, "work", text)

    for text in ("hello", f"the password is {SECRET}", f"now the {KEPT}"):
        says(text)
    c.ran(one, f"clients/{SECRET}", "ls", "one file")
    c.typed(one, "work", "go on")
    files = c.home / ".claude" / "projects" / "-work"
    files.mkdir(parents=True)
    write = lambda name: (files / f"{name}.jsonl").write_text(
        "".join(json.dumps({**line, "sessionId": name}) + "\n" for line in lines))
    write(one)
    says(f"the fork and its {KEPT}", 3600)
    write(fork)
    with closing(sqlite3.connect(c.db, timeout=30)) as db, db:
        ids = [str(n) for n, in db.execute("SELECT id FROM observations WHERE text LIKE ? OR folder LIKE ?",
                                           [f"%{SECRET}%"] * 2)]
    check("a prompt has the word, and the folder of a command", len(ids) == 2, ids)
    code, said = c.run("forget", "thing", *ids, "--yes")
    check("they are erased", code == 0 and "in its files any more" in said, said)
    c.leaves_nothing("the word is nowhere, nor is the folder")
    for what in ("an import", "an import after one was taken back"):
        code, said = c.run("import", "--agent", "claude-code")
        check(f"{what} runs", code == 0, said)
        c.leaves_nothing(f"{what} does not bring it back, out of neither file")
        check(f"{what} brings what the fork went on with", c.seen(fork) == 1, c.seen(fork))
        check("and the rest of the session is there", c.seen(one) == 3, c.seen(one))
        code, said = c.run("import", "--undo")
        check("it is taken back", code == 0 and c.seen(fork) == 0, said)


def beside(crag):
    """What stands beside a thing that is erased: its folder, other calls of the same second, and copies."""
    c = Folders(crag, "beside", "work", f"clients/{SECRET}")
    for folder in ("work", f"clients/{SECRET}"):
        git("init", "-q", at=c.root / folder)
        (c.root / folder / "README.md").write_text("# The ferry\n\nThe ferry leaves at noon, on every day of the week.\n")
    log = c.home / ".claude" / "projects" / "-work" / "one.jsonl"
    log.parent.mkdir(parents=True)
    log.write_text('{"type":"user","timestamp":"2026-01-01T00:00:00.000Z"}\n')
    c.typed("one", f"clients/{SECRET}", "send three helpers off")
    c.answers("one", f"clients/{SECRET}", "for the work folder")
    jobs = ("measure the harbour", "paint the lantern", "count the pears")
    for n, job in enumerate(jobs):
        c.claude("post-tool", "one", "work", tool_name="Task", transcript_path=str(log),
                 tool_input={"description": job, "prompt": f"please {job}", "run_in_background": True},
                 tool_response={"status": "async_launched", "agentId": f"ag{n}"})
    c.claude("post-tool", "one", "work", tool_name="Bash", tool_input={"command": "ls"}, tool_response={"stdout": "a"})
    search = "which pears does the harbour want"
    c.claude("post-tool", "one", "work", tool_name="mcp__crag__recall", tool_input={"query": search},
             tool_response={"content": "none"})
    c.answers("one", "work", "at work with all three")
    # As a `crag import` leaves it that is killed.
    copy = c.own / "import" / "1"
    copy.mkdir(parents=True)
    (copy / "0.db").write_text(SECRET)

    def number(what, *given):
        with closing(sqlite3.connect(c.db, timeout=30)) as db, db:
            return [str(n) for n, in db.execute(f"SELECT id FROM observations WHERE {what}", given)]

    code, said = c.run("forget", "thing", *number("folder LIKE ?", f"%{SECRET}%"), "--yes")
    check("what was typed and answered in a folder of its own is erased",
          code == 0 and "in its files any more" in said, said)
    c.leaves_nothing("the name of the folder is nowhere, and no copy is left")
    c.run("index", "--db", str(c.db))
    c.leaves_nothing("nor is it once crag has tidied up")
    code, said = c.run("forget", "thing", *number("subject = 'ls' OR subject LIKE ?", f"%{jobs[1]}%"), "--yes")
    check("one of three helpers is erased, and a command of the same second", code == 0, said)
    told = c.typed("next", "work", "go on with the harbour and the pears")
    check("the next session is told of the two that stay", jobs[0] in told and jobs[2] in told, told)
    check("and not of the third", jobs[1] not in told, told)
    state = json.loads(c.count("SELECT state FROM session_now WHERE session = 'one'"))
    check("what it searched for stays", state["asked"] == [search], state["asked"])

    # A plain transcript of Cursor has no times. Its file is as old as the last word in it.
    chat = c.home / ".cursor" / "projects" / "work" / "agent-transcripts" / "c1" / "c1.jsonl"
    chat.parent.mkdir(parents=True)
    lines = [json.dumps({"role": role, "message": {"content": [{"type": "text", "text": text}]}}) + "\n"
             for role, text in (("user", "hello"), ("assistant", "hi"), ("user", f"the password is {SECRET}"),
                                ("assistant", "ok"), ("user", "one more thing"), ("assistant", "sure"))]

    def comes_in(upto, hours_ago):
        chat.write_text("".join(lines[:upto]))
        os.utime(chat, (time.time() - hours_ago * 3600,) * 2)
        code, said = c.run("import", "--agent", "cursor")
        check("an import of Cursor runs", code == 0, said)
        return c.seen("c1")

    n = comes_in(4, 9)
    check("a transcript without times is brought in", n == 4, n)
    code, said = c.run("forget", "thing", *number("text LIKE ?", f"%{SECRET}%"), "--yes")
    check("a thing of it is erased", code == 0, said)
    n = comes_in(6, 8)
    check("once the chat went on, what is new in it comes in", n == 5, n)
    c.run("import", "--undo")
    c.run("import", "--undo")
    check("both imports are taken back", c.seen("c1") == 0)
    n = comes_in(6, 7)
    check("and all but what was erased comes in again", n == 5, n)
    c.leaves_nothing("that is nowhere")
    whole = c.count("PRAGMA integrity_check")
    check("the ledger is whole", whole == "ok", whole)


def pages(crag):
    """What crag read of the pages of a project, to find the one a prompt is about."""
    c = Folders(crag, "pages", "app/docs/private", "app/src", "site/docs", "site/.crag")
    asks = "when are the gulls fed in the afternoon?"

    def write():
        for top in ("app/docs/private", "site/docs"):
            (c.root / top / "gulls.md").write_text(
                f"# Gulls\n\nThe gulls and the {SECRET} are fed at four in the afternoon, by Emily alone.\n")
        (c.root / "app" / "docs" / "ferry.md").write_text(
            f"# The ferry\n\nThe ferry leaves at noon and carries the {KEPT}, whatever the weather is.\n")

    def read(*folders):
        for folder in folders:
            c.typed(f"first-{time.time_ns()}", folder)
        code, said = c.run("index", "--db", str(c.db))
        check("the pages are read", code == 0, said)

    def handed(folder, text=asks):
        return c.typed(f"asks-{time.time_ns()}", folder, text)

    write()
    for top in ("app", "site"):
        git("init", "-q", at=c.root / top)
    read("app/src", "site")
    check("a prompt gets the page it is about", SECRET in handed("app/src") and SECRET in handed("site"))
    check("and its words are in the ledger", c.files_with(SECRET))
    code, said = c.run("forget", "folder", c.at("app/docs/private"), "--yes")
    check("forgetting a folder says that pages of it were read", code == 0 and "1 page" in said, said)
    (c.root / "site" / ".crag" / "keep-out").write_text("")
    check("a repository that says so is silent at once", "<crag-pages>" not in handed("site"))
    c.run("keep-out", "add", c.at("site"))
    c.leaves_nothing("no word of either is left")
    read("app/src")
    check("the rest of the project is read as before", KEPT in handed("app/src", "when does the ferry leave?"))
    c.leaves_nothing("and what was forgotten is not read again")
    c.keeps_out("app/docs/private")
    write()
    read("app/src")
    check("a page in a folder that is left alone is not handed over", SECRET not in handed("app/src"))
    c.leaves_nothing("nor read, when it is written anew")
    code, said = c.run("pause", "pages")
    check("a person turns pages off", code == 0 and "only notes" in said, said)
    check("and none comes", "<crag-pages>" not in handed("app/src", "when does the ferry leave?"))
    c.leaves_nothing("and no word of any page is left", KEPT)


def what_it_meant(crag):
    """What a network made of the last reply of a session, and of each note. A process of its own
    reads them after the hook or the bridge has answered, so each is waited for."""
    c = Folders(crag, "meant", "work", "private")
    of = "SELECT meant FROM session_now WHERE session = ?"
    notes = "SELECT COUNT(vector) FROM note_meant"

    def comes(what, sql, *given):
        until = time.time() + 60
        while time.time() < until:
            found = c.count(sql, *given)
            if found:
                return found
            time.sleep(0.1)
        check(what, False, "it never came")

    def is_in_files(vector):
        return [f.name for f in c.own.rglob("*") if f.is_file() and vector in f.read_bytes()]

    agent = Agent(c, c.root / "work")
    agent.save(KEPT)
    read = comes("a note that was saved is read", notes)
    check("a note that was saved is read by itself", read == 1, read)
    c.typed("one", "work", "hello")
    c.answers("one", "work", KEPT)
    vector = comes("the last reply is read", of, "one") or b""
    check("the last reply of a session is read by itself", len(vector) == 392, len(vector))
    c.typed("one", "work", "and now?")
    check("a prompt leaves that", c.count(of, "one") == vector)
    made = comes("the note", "SELECT vector FROM note_meant") or b""
    check("both are in the ledger", is_in_files(vector[8:]) and is_in_files(made))
    file = c.root / "personal.jsonl"
    code, said = c.run("core", "export", "personal", str(file))
    check("neither is in what a core is given out as",
          code == 0 and made not in file.read_bytes() and b"meant" not in file.read_bytes(), said)
    older = c.root / "older.db"
    code, said = c.run("unpack", str(older), "--db", str(c.db))
    whole = older.read_bytes() if older.exists() else b""
    check("nor in what an older crag is given", code == 0 and vector[8:] not in whole and made not in whole, said)

    c.keeps_out("private")
    c.typed("there", "private")
    c.answers("there", "private")
    c.typed("two", "work", "hello")
    c.run("pause")
    c.answers("two", "work")
    time.sleep(2)
    check("nothing is read where crag leaves a folder alone, nor in a pause",
          c.count("SELECT COUNT(meant) FROM session_now") == 1)
    c.run("resume")
    code, said = c.run("forget", "session", "one", "--yes")
    check("a session is forgotten", code == 0 and "in its files any more" in said, said)
    check("and what its reply meant is in no byte crag keeps", not is_in_files(vector[8:]), is_in_files(vector[8:]))
    code, said = c.run("core", "delete-note", "1")
    c.run("tidy", "--db", str(c.db))
    check("what a deleted note meant goes with it", c.count("SELECT COUNT(*) FROM note_meant") == 0, said)
    agent.close()


PARTS = (everything, what_git_shows, other_names, an_agent_saves, helpers, running, lost_rules, while_held, not_answered,
         things, forks, beside, pages, what_it_meant)


def main(crag, *names):
    for part in PARTS:
        if not names or part.__name__ in names:
            print(f"\n--- {part.__name__}", flush=True)
            part(crag)
    if failed:
        sys.exit(f"\n{len(failed)} failed:\n  " + "\n  ".join(failed))
    print("\nOK")


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    program = Path(sys.argv[1]).resolve()
    main(str(program if program.exists() else program.with_suffix(".exe")), *sys.argv[2:])
