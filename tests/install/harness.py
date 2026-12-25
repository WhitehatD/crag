"""Install crag for one agent on a clean machine and use it as the agent does.

    python3 harness.py <crag program> <agent> [options]

README.md says what is checked, in which order, and how to run it. Standard
library only, Linux only. One line per check, a count at the end, and exit code
1 when any check failed.
"""

import argparse
import contextlib
import difflib
import json
import os
import re
import shlex
import shutil
import sqlite3
import subprocess
import sys
import time
import uuid
from pathlib import Path

try:
    import tomllib
except ImportError:
    sys.exit("this harness needs Python 3.11 or later (for tomllib)")

from fake_model import FakeModel
from machine import HERE, RC_FILES, Machine, Mcp
from tools import POST, PRE, PROMPT, REAL, REPLY, TOOLS, Session, has, pretty

REPO = HERE.parents[1]
FILE = "src/refunds.py"
FIRST = "How are refunds rounded in src/refunds.py?"
LATER = "What did we decide about rounding refunds?"
# What crag prints when it could not do its job.
BROKEN = re.compile(r"hook failed|daemon down")


def short(text, n=220):
    text = " ".join(str(text).split())
    return text if len(text) <= n else text[: n - 1] + "…"


class Report:
    def __init__(self):
        self.lines = []
        self.scene = ""

    def check(self, name, what, ok, why=""):
        ok = bool(ok)
        why = "" if ok else str(why)
        self.lines.append({"scene": self.scene, "check": name, "what": what, "ok": ok, "why": why})
        line = f"{'ok  ' if ok else 'FAIL'}  {self.scene:<9} {name:<19} {short(what)}"
        print(line + (f" -- {short(why, 420)}" if why else ""), flush=True)
        return ok

    def note(self, text):
        print(f"note  {self.scene:<9} {short(text, 600)}", flush=True)


# ── reading what is in a file ─────────────────────────────────────────────


def once(pairs):
    """A JSON object's pairs, refusing a key written twice."""
    keys = [k for k, _ in pairs]
    twice = {k for k in keys if keys.count(k) > 1}
    if twice:
        raise ValueError(f"key written twice: {', '.join(sorted(twice))}")
    return dict(pairs)


def uncommented(text):
    """JSON without the comments and trailing commas agents allow in it."""
    string = r'"(?:\\.|[^"\\])*"'
    text = re.sub(rf"({string})|//[^\n]*|/\*.*?\*/", lambda m: m[1] or "", text, flags=re.S)
    return re.sub(rf"({string})|,(?=\s*[\]}}])", lambda m: m[1] or "", text, flags=re.S)


def parse(kind, raw):
    """A file in its own format, or a ValueError that says why it is not."""
    text = raw.decode("utf-8")
    if kind == "json":
        return json.loads(uncommented(text), object_pairs_hook=once)
    if kind == "toml":
        return tomllib.loads(text)
    if kind == "js":
        node = shutil.which("node")
        if node is None:
            raise ValueError("node is needed to read it")
        p = subprocess.run(
            [node, "--input-type=module", "--check"], input=text, capture_output=True, text=True
        )
        if p.returncode:
            raise ValueError(p.stderr.strip())
        config = re.search(r"^const CRAG = (.*);$", text, re.M)
        return json.loads(config.group(1)) if config else {}
    return text


def documents(machine, tool):
    """Every file of the agent's that parses, by path."""
    docs = {}
    for path, kind in tool.files.items():
        raw = machine.read(path)
        try:
            docs[path] = parse(kind, raw) if raw is not None else None
        except ValueError:
            docs[path] = None
    return docs


def own_program(command, exe):
    try:
        return shlex.split(command)[0] == str(exe)
    except (ValueError, IndexError):
        return False


def installed_hooks(tool, doc, exe):
    """crag's hooks as the agent's own layout holds them."""
    hooks = (doc or {}).get("hooks") or {}
    found = []

    def add(event, moment, command, entry, matcher):
        if own_program(command, exe):
            words = shlex.split(command)
            found.append(
                {
                    "event": event,
                    "moment": moment or (words[2] if len(words) > 2 else ""),
                    "command": command,
                    "seconds": (entry.get("timeout") or 0) * tool.unit,
                    "matcher": matcher,
                    "entry": entry,
                }
            )

    if tool.layout == "plugin":
        for moment, run in hooks.items():
            add(None, moment, shlex.join([doc["exe"], *run["args"]]), run, None)
    elif tool.layout == "kiro":
        for h in hooks:
            add(h.get("trigger"), None, h.get("action", {}).get("command", ""), h, h.get("matcher"))
    else:
        for event, entries in hooks.items():
            for entry in entries:
                if tool.layout == "flat":
                    add(event, None, entry.get("command", ""), entry, entry.get("matcher"))
                for h in entry.get("hooks", []):
                    add(event, None, h.get("command", ""), h, entry.get("matcher"))
    return found


def mcp_entry(tool, docs):
    """The MCP entry as the agent reads it: (entry, argv, environment)."""
    entry = has(docs, tool.mcp_file, *tool.mcp_at)
    if not isinstance(entry, dict):
        return None, [], {}
    command = entry.get("command")
    argv = command if isinstance(command, list) else [command, *entry.get("args", [])]
    return entry, argv, entry.get("env") or entry.get("environment") or {}


# ── comparing before and after ────────────────────────────────────────────


def lost(before, after, path=()):
    """What `before` holds that `after` does not, at the same place."""
    if isinstance(before, dict) and isinstance(after, dict):
        gone = []
        for k, v in before.items():
            gone += lost(v, after[k], (*path, k)) if k in after else [(*path, k)]
        return gone
    if isinstance(before, list) and isinstance(after, list):
        rest = list(after)
        for item in before:
            if item not in rest:
                return [path]
            rest = rest[rest.index(item) + 1 :]
        return []
    return [] if before == after else [path]


def difference(kind, before, after):
    """Why two versions of a file are not the same bytes, in one line."""
    if after is None:
        return "the file is gone"
    if before == after:
        return ""
    if before.strip() == after.strip():
        return "only the blank space at its end differs"
    a, b = before.decode(errors="replace").splitlines(), after.decode(errors="replace").splitlines()
    same = ""
    if kind in ("json", "toml"):
        try:
            was, now = parse(kind, before), parse(kind, after)
            left = [".".join(map(str, p)) or "a list" for p in lost(now, was)]
            gone = [".".join(map(str, p)) or "a list" for p in lost(was, now)]
            same = "the same settings, written differently"
            if left or gone:
                same = f"left in it: {', '.join(left) or 'nothing'}; lost: {', '.join(gone) or 'nothing'}"
        except ValueError as e:
            same = f"it no longer parses: {e}"
    if kind not in ("json", "toml"):
        lines = [x for x in difflib.ndiff(a, b) if x[:2] in ("+ ", "- ")]
        return "lines added or taken: " + ", ".join(repr(x) for x in lines[:6])
    n = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
    was = a[n] if n < len(a) else "(end)"
    now = b[n] if n < len(b) else "(end)"
    if was.strip() == now.strip():
        deep = [len(x) - len(x.lstrip()) for x in (was, now)]
        return f"{same}; first at line {n + 1}: {deep[0]} spaces before {was.strip()!r} are now {deep[1]}"
    return f"{same}; first at line {n + 1}: {was!r} is now {now!r}"


# ── an agent, as the harness plays it ─────────────────────────────────────


class Answer:
    """What one hook run gave back: what reaches the model, and what is wrong
    with it for this agent."""

    def __init__(self, given="", wrong="", ms=0):
        self.given = given
        self.wrong = wrong
        self.ms = ms


def reading(tool, moment, event, ran, limit):
    """A hook's answer, read as this agent reads it."""
    ms = int(ran.seconds * 1000)
    if ran.timed_out:
        return Answer(wrong=f"still running after the {limit:g} s its entry allows", ms=ms)
    if ran.exit != 0:
        return Answer(wrong=f"exit {ran.exit}: {short(ran.err)}", ms=ms)
    out = ran.out.strip()
    how = tool.reads_prompt if moment == PROMPT else tool.reads_tool
    given = wrong = ""
    if BROKEN.search(out):
        wrong = f"crag said: {short(out)}"
    elif moment == REPLY or how in ("envelope", "context", "snake", "dropped-json"):
        # Cursor counts a run that printed nothing as a failed one.
        if not out and tool.reads_tool == "snake":
            wrong = f"{tool.name} wants JSON here and it printed nothing"
        if out:
            try:
                v = json.loads(out)
                if not isinstance(v, dict):
                    raise ValueError("not an object")
                if how == "envelope" and moment != REPLY:
                    inside = v.get("hookSpecificOutput", {})
                    given = inside.get("additionalContext", "")
                    if given and inside.get("hookEventName") != event:
                        wrong = f"hookEventName is {inside.get('hookEventName')!r}, not {event!r}"
                elif moment == REPLY and set(v) - {"systemMessage"}:
                    # Whatever it says there makes the agent go on.
                    wrong = f"at a turn's end it says {short(out)}"
                elif how in ("context", "snake"):
                    given = v.get("additionalContext" if how == "context" else "additional_context", "")
            except ValueError as e:
                wrong = f"{tool.name} reads JSON here ({e}): {short(out)}"
    elif how == "text":
        given = out
    return Answer(given, wrong, ms)


class HookAgent:
    """An agent that runs a command per event."""

    def __init__(self, machine, tool, hooks, api=None):
        self.machine = machine
        self.tool = tool
        self.hooks = {h["event"]: h for h in hooks}
        self.wrong = []
        self.fired = {}

    def start(self, n, path=FILE):
        return Session(self.tool, self.machine.home, self.machine.project, path, n)

    def fire(self, s, payload, event, env=None):
        hook = self.hooks.get(event)
        if hook is None:
            return Answer()
        limit = hook["seconds"] or 60
        ran = self.machine.run(
            [*self.tool.shell, hook["command"]],
            stdin=json.dumps(payload),
            timeout=limit,
            cwd=self.tool.hook_cwd(s),
            env={**self.tool.env(s), **(env or {})},
        )
        answer = reading(self.tool, hook["moment"], event, ran, limit)
        self.fired.setdefault(event, []).append(answer)
        if answer.wrong:
            self.wrong.append(f"{event}: {answer.wrong}")
        return answer

    def event_of(self, payload, moment):
        """The event a payload is for: by its own name where it says one."""
        named = payload.get("hook_event_name") or payload.get("hookEventName")
        if named in self.hooks:
            return named
        return next((e for e, h in self.hooks.items() if h["moment"] == moment), None)

    def send(self, s, payload, moment):
        if payload is None:
            return Answer()
        if isinstance(payload, list):
            return [self.send(s, p, moment) for p in payload][0]
        return self.fire(s, payload, self.event_of(payload, moment))

    def prompt(self, s, text):
        return self.send(s, self.tool.prompt(s, text), PROMPT)

    def opened(self, s):
        self.send(s, self.tool.before(s), PRE)
        payload = self.tool.opened(s)
        return self.send(s, payload, POST) if payload else None

    def edited(self, s):
        return self.send(s, self.tool.edited(s), POST)

    def saved(self, s, args, reply):
        return self.send(s, self.tool.saved(s, args, reply), POST)

    def failed(self, s, payload=None):
        payload = payload or self.tool.failed(s)
        if payload and self.tool.failed_event:
            return self.fire(s, payload, self.tool.failed_event)
        return self.send(s, payload, POST)

    def not_opened(self, s):
        payload = self.tool.not_opened(s)
        return self.failed(s, payload) if payload else None

    def ended(self, s, text):
        return self.send(s, self.tool.ended(s, text), REPLY)

    def broken(self, s):
        """The end of a turn with a ledger that cannot be read."""
        payload = self.tool.ended(s, "Done.")
        if payload is None or self.event_of(payload, REPLY) is None:
            return None
        ledger = self.machine.root / "not-a-ledger.db"
        ledger.write_text("this is not a database, and it is longer than a header would be\n" * 40)
        event = self.event_of(payload, REPLY)
        fired = self.fired.pop(event, [])
        answer = self.fire(s, payload, event, {"CRAG_DB": str(ledger)})
        self.fired[event] = fired
        return answer

    def close(self):
        pass


class PluginAgent(HookAgent):
    """OpenCode: its plugin host, one process for all its sessions."""

    def __init__(self, machine, tool, hooks, api):
        super().__init__(machine, tool, hooks)
        self.api = api
        self.names = {
            "file": "filePath" if api == "1.x" else "path",
            "shell": "bash" if api == "1.x" else "shell",
        }
        self.p = subprocess.Popen(
            [
                "node",
                str(HERE / "opencode_host.mjs"),
                str(machine.home / tool.hooks_file),
                api,
                str(machine.project),
            ],
            cwd=machine.project,
            env=machine.env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

    def ask(self, moments, **request):
        started = time.monotonic()
        self.p.stdin.write(json.dumps(request) + "\n")
        self.p.stdin.flush()
        line = self.p.stdout.readline()
        ms = int((time.monotonic() - started) * 1000)
        if not line:
            answer = Answer(wrong=f"the plugin ended: {short(self.p.stderr.read())}", ms=ms)
        else:
            v = json.loads(line)
            answer = Answer(v.get("said", ""), v.get("error", ""), ms)
            if BROKEN.search(answer.given):
                answer.wrong = f"crag said: {short(answer.given)}"
        for m in moments:
            self.fired.setdefault(m, []).append(answer)
        if answer.wrong:
            self.wrong.append(f"{request['do']}: {answer.wrong}")
        return answer

    def not_opened(self, s):
        return None

    def broken(self, s):
        return None

    def by_script(self, s):
        """A file its model opens from a script, OpenCode 2.x's Code Mode."""
        args = {self.names["file"]: s.file}
        return self.ask((PRE, POST), do="script", session=s.id, tool="read", args=args, result=s.text)

    def tool_call(self, s, tool, args, result):
        return self.ask((PRE, POST), do="tool", session=s.id, tool=tool, args=args, result=result)

    def prompt(self, s, text):
        return self.ask((PROMPT,), do="prompt", session=s.id, text=text)

    def opened(self, s):
        return self.tool_call(s, "read", {self.names["file"]: s.file}, s.text)

    def edited(self, s):
        args = {self.names["file"]: s.file, "oldString": s.old, "newString": s.new}
        return self.tool_call(s, "edit", args, "Edit applied successfully.")

    def saved(self, s, args, reply):
        return self.tool_call(s, "crag_save", args, reply)

    def failed(self, s):
        args = {"command": "npm test", "description": "Run the tests"}
        return self.ask(
            (PRE, POST), do="failed", session=s.id, tool=self.names["shell"], args=args, error="exit 1"
        )

    def ended(self, s, text):
        return self.ask((REPLY,), do="ended", session=s.id, text=text)

    def close(self):
        try:
            self.ask((), do="close")
            self.p.wait(timeout=15)
        except (OSError, subprocess.TimeoutExpired):
            self.p.kill()


# ── the checks ────────────────────────────────────────────────────────────


class Test:
    def __init__(self, tool, args):
        self.tool = tool
        self.args = args
        self.r = Report()

    def machine(self, stand_in=False):
        a = self.args
        m = Machine(a.crag, a.base, a.home_name, stand_in)
        self.make(m, self.tool)
        return m

    def make(self, m, tool):
        """What `tool` leaves in a home once it is installed and was used."""
        for path, text in tool.fresh.items():
            m.write(path, text)
        m.stand_in(tool.programs)

    def install(self, m, how="nobody"):
        argv, env = m.installer(self.args.install_sh)
        if how == "terminal":
            return m.terminal(shlex.join(argv), self.args.answer, env=env)
        return m.run(argv, timeout=240, env=env)

    def known(self, m, before):
        """Files that are new or changed since `before` and are nobody's
        surprise: the agent's, the service's, the PATH line."""
        ours = (
            set(self.tool.files)
            | set(self.tool.if_there)
            | {".config/systemd/user/crag.service"}
            | set(RC_FILES)
        )
        return [
            p
            for p, raw in m.files().items()
            if before.get(p) != raw
            and p not in ours
            and not p.startswith((".claude/projects/", ".codex/sessions/", "dotfiles/"))
        ]

    # (b) every file and key, each file in its own format
    def written(self, m, before):
        r, tool = self.r, self.tool
        docs = {}
        for path, kind in tool.files.items():
            raw = m.read(path)
            try:
                docs[path] = parse(kind, raw) if raw is not None else None
                why = "" if raw is not None else "it was not written"
            except ValueError as e:
                docs[path], why = None, f"it does not parse as {kind}: {short(e)}"
            label = "is there" if kind == "text" else f"is there and is valid {kind.upper()}"
            r.check("files", f"~/{path} {label}", not why, why)

        found = installed_hooks(tool, docs.get(tool.hooks_file), m.exe)
        want = [(h.event, h.moment) for h in tool.hooks]
        got = [(h["event"], h["moment"]) for h in found]
        names = " ".join(f"{e or ''}{'=' if e else ''}{moment}" for e, moment in want)
        missing = [w for w in want if got.count(w) != 1]
        extra = [g for g in got if g not in want]
        r.check(
            "hooks",
            f"one crag hook for each of: {names}",
            not missing and not extra,
            f"not once: {missing}; not expected: {extra}; found {got}",
        )
        wrong = [
            f"{h['event'] or h['moment']}: {h['seconds']:g} s" for h in found if not 1 <= h["seconds"] <= 60
        ]
        r.check("hooks", "every hook has between 1 and 60 seconds, in the agent's own unit", not wrong, wrong)
        by_event = {(h.event, h.moment): h.matcher for h in tool.hooks}
        wrong = [
            f"{h['event']}: {h['matcher']!r}"
            for h in found
            if h["matcher"] != by_event.get((h["event"], h["moment"]), h["matcher"])
        ]
        r.check("hooks", "a matcher only where the agent has a tool to match", not wrong, wrong)

        entry, argv, _ = mcp_entry(tool, docs)
        at = ".".join(tool.mcp_at)
        good = bool(argv) and argv[0] == str(m.exe) and "mcp" in argv[1:]
        r.check(
            "mcp.entry",
            f"{at} in ~/{tool.mcp_file} starts this crag as an MCP server",
            good,
            f"it is {entry}",
        )
        if tool.mcp_holds:
            wrong = {k: (entry or {}).get(k) for k, v in tool.mcp_holds.items() if (entry or {}).get(k) != v}
            r.check("mcp.entry", f"it holds {json.dumps(tool.mcp_holds)}", not wrong, f"it holds {wrong}")

        if tool.block:
            text = (m.read(tool.block) or b"").decode(errors="replace")
            marks = (text.count("<!-- crag:begin"), text.count("<!-- crag:end"))
            r.check(
                "instructions",
                f"one crag block in ~/{tool.block}",
                marks == (1, 1),
                f"begin and end: {marks}",
            )
            r.check("instructions", "it says how to save and recall", all(word in text for word in ("save", "recall")))
        for name_, what, ok in tool.extra(m.home, docs):
            r.check(name_, what, ok, "it is not")
        odd = self.known(m, before)
        r.check("files.only", "nothing else in the home was written", not odd, ", ".join(odd))
        return docs, found

    # (d) the MCP entry, exactly as written
    def mcp(self, m, docs, quiet=False):
        _, argv, env = mcp_entry(self.tool, docs)
        name = "mcp.start"
        what = f"started as written, it lists save and recall to {self.tool.client}"
        try:
            cwd, says = self.tool.mcp_from(m)
            server = Mcp(m, argv, {**env, **says}, self.tool.client, cwd)
            tools = server.tools()
            if not quiet:
                self.r.check(name, what, {"save", "recall"} <= set(tools), f"it lists {tools}")
            return server
        except (OSError, RuntimeError, ValueError, TypeError, IndexError) as e:
            self.r.check(name, what, False, e)
            return None

    # (c) the hooks and the memory, across sessions
    def used(self, m, docs, found, api=None, brief=False):
        r, tool = self.r, self.tool
        token = "rnd" + uuid.uuid4().hex[:6]
        at = f" ({api})" if api else ""
        agent = (PluginAgent if tool.layout == "plugin" else HookAgent)(m, tool, found, api)
        note = {
            "headline": f"Refunds round half up to the cent ({token})",
            "subject": f"refunds.rounding-{token}",
            # It lists no file: it is about the one this session changed.
            "story": f"Ana decided that refunds round half up to the cent, as the bank does. Token {token}.",
        }

        # Another repository crag knows, so a note can go to the wrong one.
        elsewhere = {"session_id": "blog", "cwd": str(m.other), "hook_event_name": "UserPromptSubmit"}
        m.run([m.exe, "hook", "prompt"], stdin=json.dumps({**elsewhere, "prompt": "Hello."}), cwd=m.other)

        # The first session: a question, a file read and changed, a decision saved.
        one = agent.start(1)
        agent.prompt(one, FIRST)
        agent.opened(one)
        self.edit(m, one)
        agent.edited(one)
        reply = ""
        server = self.mcp(m, docs, quiet=brief)
        if server:
            try:
                reply = server.call("save", note)
            except RuntimeError as e:
                reply = str(e)
        r.check(
            "save" + at,
            "a note is saved through that server",
            re.search(r"Saved #\d+", reply),
            reply or "no server",
        )
        r.check("save.project" + at, "it goes to the project the agent works in", " in shop" in reply, reply)
        agent.saved(one, note, reply)
        agent.failed(one)
        agent.ended(one, "Refunds now round half up.")
        answer = agent.broken(one)
        if answer is not None:
            r.check(
                "hook.broken" + at,
                "at a turn's end it says nothing, whatever went wrong",
                not answer.wrong and not answer.given,
                answer.wrong or answer.given,
            )
        if server:
            r.check(
                "mcp.stop" + at, "it ends when its input closes", server.close(), "still running after 10 s"
            )

        # The second: another process, another id, the same person.
        two = agent.start(2)
        answer = agent.prompt(two, LATER)
        if tool.with_prompt:
            r.check(
                "note.prompt" + at,
                "in a second session the note comes with the prompt",
                token in answer.given,
                answer.wrong or f"the model is given: {short(answer.given) or 'nothing'}",
            )
        else:
            r.check(
                "note.prompt" + at,
                f"nothing is given with the prompt, as {tool.name} would drop it",
                not answer.given and not answer.wrong,
                answer.wrong or answer.given,
            )
        server = self.mcp(m, docs, quiet=True)
        if server:
            try:
                back = server.call("recall", {"query": LATER})
            except RuntimeError as e:
                back = str(e)
            server.close()
            r.check("note.recall" + at, "in a second session recall returns the note", token in back, back)
        if brief:
            self.hooks_fired(agent, at)
            agent.close()
            return

        # Two more: one opens the file, one changes it. A prompt that already
        # brought the note would leave nothing to say here, so only an agent
        # that gets none with its prompts is given one first.
        acts = {"opened": agent.opened, "edited": agent.edited}
        if api == "2.x":
            acts["opened by a script"] = agent.by_script
        answers = {}
        for n, (what, act) in enumerate(acts.items(), 3):
            s = agent.start(n)
            if not tool.with_prompt:
                agent.prompt(s, "Add a line to the changelog.")
            answers[what] = act(s)
        # A file that is gone is when a note about it matters most.
        s = agent.start(5)
        if not tool.with_prompt:
            agent.prompt(s, "Add a line to the changelog.")
        answer = agent.not_opened(s)
        if answer is not None:
            answers["not there"] = answer
        for what, answer in answers.items():
            if answer is None:
                r.note(
                    f"{tool.name} is not checked for a file {what}: it has no event that names a file it only reads"
                )
            elif tool.after_tool:
                r.check(
                    f"note.{what.split()[-1]}" + at,
                    f"in a new session the note comes when the file is {what}",
                    token in answer.given,
                    answer.wrong or f"the model is given: {short(answer.given) or 'nothing'}",
                )
            else:
                r.check(
                    f"note.{what}" + at,
                    f"nothing is given when the file is {what}, as {tool.name} would drop it",
                    not answer.given and not answer.wrong,
                    answer.wrong or answer.given,
                )
        if tool.after_tool and tool.key != "claude-code":
            self.from_claude_code(m, agent, {w: acts[w] for w, a in answers.items() if a and w in acts}, at)
        if tool.after_tool:
            self.listed(m, docs, agent, at)
        self.recorded(m, at)
        self.hooks_fired(agent, at)
        agent.close()

    def listed(self, m, docs, agent, at):
        """A note that lists a file its session never changed is about it."""
        token = "lst" + uuid.uuid4().hex[:6]
        note = {
            "headline": f"The readme is for customers ({token})",
            "subject": f"readme.readers-{token}",
            "story": f"Keep build steps out of it. Token {token}.",
            "files": ["README.md"],
        }
        s = agent.start(6, "README.md")
        server = self.mcp(m, docs, quiet=True)
        if not server:
            return
        try:
            reply = server.call("save", note)
        except RuntimeError as e:
            reply = str(e)
        server.close()
        agent.saved(s, note, reply)
        s = agent.start(7, "README.md")
        if not self.tool.with_prompt:
            agent.prompt(s, "Add a line to the changelog.")
        answer = agent.opened(s)
        self.r.check(
            "note.listed" + at,
            "a note that lists a file comes when that file is opened",
            answer and token in answer.given,
            answer and (answer.wrong or f"the model is given: {short(answer.given) or 'nothing'}"),
        )

    def recorded(self, m, at):
        """crag keeps what an agent saw, and never its own answers."""
        ledger = m.home / ".crag/engine.db"
        with contextlib.closing(sqlite3.connect(f"file:{ledger}?mode=ro", uri=True)) as db:
            own = db.execute("SELECT count(*) FROM observations WHERE tool LIKE '%crag%'").fetchone()[0]
            whose = [w for (w,) in db.execute("SELECT DISTINCT harness FROM note_origin WHERE harness IS NOT NULL")]
        self.r.check("record.own" + at, "crag's own calls are not kept as things seen", own == 0, f"{own} are")
        wrong = sorted(set(whose) - {self.tool.id, "claude-code"})
        self.r.check("record.whose" + at, f"its notes are {self.tool.name}'s", not wrong, f"they are {wrong}'s")

    def hooks_fired(self, agent, at=""):
        for event, answers in agent.fired.items():
            wrong = [a.wrong for a in answers if a.wrong]
            slowest = max(a.ms for a in answers)
            self.r.check(
                "hook.run" + at,
                f"{event}: run {len(answers)} times as {self.tool.name} runs it, slowest {slowest} ms",
                not wrong,
                "; ".join(wrong),
            )
        for h in self.tool.hooks:
            if h.event in self.tool.unknown_events:
                self.r.note(f"crag installs a hook for {h.event}, which {self.tool.name}'s pages do not name")
        never = [
            h.event or h.moment
            for h in self.tool.hooks
            if (h.event or h.moment) not in agent.fired and h.event not in self.tool.unknown_events
        ]
        if never:
            self.r.check(
                "hook.run" + at, f"run: {', '.join(never)}", False, "installed or not, it was never run"
            )

    def edit(self, m, s):
        """The change of the first session, on disk and in what the next
        payloads say."""
        path = m.project / FILE
        s.new = s.old.replace("ROUND_HALF_EVEN", "ROUND_HALF_UP")
        path.write_text(s.text.replace("ROUND_HALF_EVEN", "ROUND_HALF_UP"), encoding="utf-8")

    def from_claude_code(self, m, agent, acts, at):
        """The same with a note Claude Code saved after it changed the file:
        beside the agent's own note, it tells a note that is not delivered from
        one that was never tied to the file."""
        claude, token = TOOLS["claude-code"], "alt" + uuid.uuid4().hex[:6]
        s = Session(claude, m.home, m.project, FILE, 9)
        (m.root / "claude").mkdir(exist_ok=True)
        s.home = m.root / "claude"
        note = {
            "headline": f"Refunds are logged ({token})",
            "subject": f"refunds.log-{token}",
            "story": f"Token {token}.",
        }

        def hook(moment, payload):
            m.run([m.exe, "hook", moment], stdin=json.dumps(payload), cwd=m.project)

        hook("prompt", claude.prompt(s, FIRST))
        hook("post-tool", claude.edited(s))
        try:
            server = Mcp(m, [str(m.exe), "mcp"], {}, claude.client)
            reply = server.call("save", note)
            server.close()
        except (OSError, RuntimeError) as e:
            reply = str(e)
        hook("post-tool", claude.saved(s, note, reply))
        for what, act in acts.items():
            fresh = agent.start(8)
            if not self.tool.with_prompt:
                agent.prompt(fresh, "Add a line to the changelog.")
            answer = act(fresh)
            self.r.check(
                f"note.{what}.other" + at,
                f"a note Claude Code saved comes when the file is {what} in {self.tool.name}",
                token in answer.given,
                answer.wrong
                or f"the model is given: {short(answer.given) or 'nothing'}; the save said: {short(reply, 80)}",
            )

    # (e) a second install
    def again(self, m, before):
        r, tool = self.r, self.tool
        first = {p: m.read(p) for p in tool.files}
        rc = {p: m.read(p) for p in RC_FILES}
        running = len(m.processes())
        ran = self.install(m)
        r.check(
            "again.exit", f"a second install ends with 0, in {ran.seconds:.1f} s", ran.exit == 0, ran.tail()
        )
        for path, kind in tool.files.items():
            now = m.read(path)
            r.check(
                "again.same",
                f"~/{path} is byte for byte what the first install left",
                now == first[path],
                difference(kind, first[path] or b"", now),
            )
        docs = documents(m, tool)
        got = [(h["event"], h["moment"]) for h in installed_hooks(tool, docs.get(tool.hooks_file), m.exe)]
        twice = sorted({str(g) for g in got if got.count(g) > 1})
        r.check(
            "again.once",
            "no hook is installed twice",
            got and not twice,
            ", ".join(twice) or "there are none",
        )
        changed = [p for p in RC_FILES if m.read(p) != rc[p]]
        r.check("again.path", "PATH is not added to the shell files again", not changed, ", ".join(changed))
        odd = self.known(m, before)
        r.check("again.only", "nothing else in the home was written", not odd, ", ".join(odd))
        now = m.processes()
        r.check("again.running", "no second background process was started", len(now) <= running, now)

    # (g) uninstall
    def uninstalled(self, m, before):
        r, tool = self.r, self.tool
        ran = m.run([m.exe, "uninstall"], timeout=60)
        r.check("uninstall.exit", "crag uninstall ends with 0", ran.exit == 0, ran.tail())
        after = m.files()
        made = (".claude/projects/", ".codex/sessions/")
        for path, raw in before.items():
            kind = tool.files.get(path, "json" if path.endswith(".json") else "text")
            why = difference(kind, raw, after.get(path))
            r.check("uninstall.bytes", f"~/{path} is byte for byte what it was before crag", not why, why)
        left = [p for p in after if p not in before and not p.startswith(made)]
        for path in left:
            text = after[path].decode(errors="replace")
            holds = "it still names crag" if "crag" in text.lower() else "nothing of crag's in it"
            r.check(
                "uninstall.left",
                f"~/{path}, which was not there before crag, is gone",
                False,
                f"{holds}: {short(text, 160)!r}",
            )
        if not left:
            r.check("uninstall.left", "no file is left that was not there before crag", True)
        # `crag tidy` ends by itself, once it has done what a session left.
        until = time.monotonic() + 20
        while m.processes() and time.monotonic() < until:
            time.sleep(0.2)
        now = m.processes()
        r.check("uninstall.running", "nothing of crag's is still running", not now, now)
        r.check(
            "uninstall.memory",
            "the notes are kept",
            list((m.home / ".crag").glob("*.db")),
            "no ledger in ~/.crag",
        )

    # ── the scenes ─────────────────────────────────────────────────────────

    def clean(self):
        """A machine crag has never been on, and nobody at a terminal."""
        r, tool, m = self.r, self.tool, self.machine()
        try:
            before = m.files()
            ran = self.install(m)
            via = "install.sh" if self.args.install_sh else "crag init"
            r.check(
                "install.exit",
                f"{via} ends with 0 with nobody there, in {ran.seconds:.1f} s",
                ran.exit == 0,
                ran.tail(),
            )
            r.check(
                "install.found",
                f"it found {tool.name}",
                f"{tool.id} " in ran.out and not re.search(rf"^\s*{tool.id}\s+not present", ran.out, re.M),
                ran.tail(),
            )
            said = re.findall(r"SKIPPED.*|could not.*", ran.out)
            r.check("install.whole", "it skipped nothing", not said, "; ".join(said))
            docs, found = self.written(m, before)
            self.claims(m)
            for api in tool.apis:
                self.used(m, docs, found, api)
            seen, shown = self.shown(m)
            blocked = re.findall(r"!! (.*)$", shown.get(tool.id, ""), re.M)
            r.check(
                "status",
                f"crag status shows {tool.name} with nothing in its way",
                tool.id in shown and not blocked,
                "; ".join(blocked) or seen.tail(),
            )
            others = sorted(shown.keys() - {tool.id})
            r.check("status", "it shows no agent that is not here", not others, ", ".join(others))
            said = [name for name, text in (("init", ran.out), ("status", seen.out)) if "legacy" in text]
            r.check(
                "status",
                "it is said that its maker calls it legacy" if tool.legacy else "nothing is called legacy",
                said == (["init", "status"] if tool.legacy else []),
                f"said by {said}",
            )
            self.again(m, before)
            self.uninstalled(m, before)
        finally:
            m.close(self.args.keep)

    def shown(self, m):
        """What crag status says of each agent."""
        seen = m.run([m.exe, "status"])
        parts = re.split(r"^  (\S+) +prompt hook ", seen.out, flags=re.M)
        return seen, dict(zip(parts[1::2], parts[2::2]))

    def claims(self, m):
        """What agents.json (and so the site) says, against what is described
        in tools.py."""
        ran = m.run([m.exe, "agents", "--json"])
        try:
            mine = next(a for a in json.loads(ran.out)["agents"] if a["id"] == self.tool.id)
        except (ValueError, StopIteration, KeyError):
            self.r.check("claims", "crag agents --json lists it", False, ran.tail())
            return
        t = self.tool
        want = {
            "notes_with_prompt": t.with_prompt,
            "notes_after_tool": t.after_tool,
            "instructions": t.block is not None,
        }
        wrong = {k: mine.get(k) for k, v in want.items() if mine.get(k) != v}
        self.r.check(
            "claims",
            f"crag agents --json says what the site says: {json.dumps(want)}",
            not wrong,
            f"it says {wrong}",
        )

    def family(self):
        """The programs of Grok Build beside each other: the desktop app, once
        Cursor, keeps its settings in ~/.cursor, and the command line, which
        looks there too, in ~/.grok."""
        r, cli = self.r, self.tool
        app, old = TOOLS["cursor"], TOOLS["cursor-cli"]

        def crags(m):
            """The files in ~/.cursor that name crag."""
            return [p for p, raw in m.files().items() if p.startswith(".cursor/") and b"crag" in raw]

        def one_each(m, when):
            """Both connected, each through files of its own, and once."""
            docs = {**documents(m, cli), **documents(m, app)}
            found = installed_hooks(app, docs[app.hooks_file], m.exe)
            r.check(
                "family.hooks",
                f"{when}: five hooks for the app, and the command line passes over each",
                len(found) == 5 and all(h["entry"].get("hooks") == [] for h in found),
                found,
            )
            mine = installed_hooks(cli, docs[cli.hooks_file], m.exe)
            r.check("family.hooks", f"{when}: the command line has its own", len(mine) == len(cli.hooks), mine)
            names = [
                [k for k, v in (has(docs, t.mcp_file, t.mcp_at[0]) or {}).items() if "crag" in str(v)]
                for t in (app, cli)
            ]
            r.check("family.mcp", f"{when}: one server, by one name, in both", names == [["crag"], ["crag"]], names)
            told = [p for p, raw in m.files().items() if b"<!-- crag:begin" in raw]
            r.check("family.told", f"{when}: the instructions are there once", told == [cli.block], told)
            _, shown = self.shown(m)
            r.check("family.status", f"{when}: crag status shows the two", set(shown) == {app.id, cli.id}, list(shown))
            return docs, mine

        # The app and the command line.
        m = self.machine()
        try:
            self.make(m, app)
            before = m.files()
            ran = self.install(m)
            tools = re.search(r"connected to (.*)", ran.out)
            r.check(
                "family.count", "they are one tool", tools and tools[1] == "1 tool: Grok Build.", tools and tools[1]
            )
            docs, mine = one_each(m, "with both")
            self.used(m, docs, mine, brief=True)
            # A person who has the command line run what is in the app's file.
            text = m.read(".grok/config.toml").decode()
            m.write(".grok/config.toml", text + "\n[features]\ncursor_hook_entries = true\n")
            self.install(m)
            entries = [h["entry"] for h in installed_hooks(app, documents(m, app)[app.hooks_file], m.exe)]
            r.check(
                "family.hooks",
                "told to run the app's hooks, it finds crag's as it wants them",
                len(entries) == 5 and not any("hooks" in e for e in entries),
                entries,
            )
            m.write(".grok/config.toml", text)
            self.install(m)
            self.uninstalled(m, before)
        finally:
            m.close(self.args.keep)

        # The command line alone, where an older crag saw a Cursor.
        m = self.machine()
        try:
            exe = f'"{m.exe}"' if " " in str(m.exe) else m.exe
            entry = {"command": f"{exe} hook prompt", "timeout": 8}
            m.write(app.hooks_file, pretty({"version": 1, "hooks": {"beforeSubmitPrompt": [entry]}}))
            m.write(app.mcp_file, pretty({"mcpServers": {"crag": {"command": str(m.exe), "args": ["mcp"]}}}))
            self.install(m)
            r.check("family.alone", "what an older crag wrote for a Cursor that is not here is out", not crags(m), crags(m))
            _, shown = self.shown(m)
            r.check("family.alone", "crag status shows the command line alone", set(shown) == {cli.id}, list(shown))
        finally:
            m.close(self.args.keep)

        # The old Cursor CLI with crag, which then becomes this one.
        m = Machine(self.args.crag, self.args.base, self.args.home_name)
        try:
            self.make(m, old)
            self.install(m)
            self.make(m, cli)
            seen, shown = self.shown(m)
            r.check(
                "family.moved",
                "crag status says that crag is not connected to the new one",
                re.search(rf"not connected to .*\({cli.id}\)", seen.out) and set(shown) == {app.id},
                seen.tail(),
            )
            self.install(m)
            one_each(m, "after crag init")
        finally:
            m.close(self.args.keep)

    def terminal(self):
        """The same machine with a person at a terminal, who closes it after."""
        r, tool, m = self.r, self.tool, self.machine()
        try:
            before = m.files()
            ran = self.install(m, "terminal")
            r.check(
                "install.exit",
                f"it ends with 0 at a terminal, in {ran.seconds:.1f} s",
                ran.exit == 0,
                ran.tail(),
            )
            r.note("it asked nothing" if not ran.asked else f"it asked: {ran.asked}")
            docs, found = self.written(m, before)
            r.note("the terminal is closed now")
            self.used(m, docs, found, tool.apis[-1], brief=True)
        finally:
            m.close(self.args.keep)

    def codespace(self):
        """A machine whose systemctl does nothing and says it went well."""
        r, tool, m = self.r, self.tool, self.machine(stand_in=True)
        try:
            ran = self.install(m)
            r.check("install.exit", f"it ends with 0, in {ran.seconds:.1f} s", ran.exit == 0, ran.tail())
            docs = documents(m, tool)
            found = installed_hooks(tool, docs.get(tool.hooks_file), m.exe)
            self.used(m, docs, found, tool.apis[0], brief=True)
        finally:
            m.close(self.args.keep)

    def own(self):
        """A person who already has hooks, servers and instructions of their
        own, in files they wrote by hand: one of them private, in a dotfiles
        folder, with a link in its place."""
        r, tool, m = self.r, self.tool, self.machine()
        try:
            for path, text in tool.own(m.home).items():
                m.write(path, text)
            settings = [p for p in tool.own(m.home) if tool.files.get(p) in ("json", "toml")]
            for path in settings[1:]:
                (m.home / path).chmod(0o600)
            m.link(settings[0])
            modes = m.modes(settings)
            before = m.files()
            ran = self.install(m)
            r.check(
                "install.exit", f"it ends with 0 over them, in {ran.seconds:.1f} s", ran.exit == 0, ran.tail()
            )
            docs, found = self.written(m, before)
            self.same_modes(m, modes, "after the install")
            after = m.files()
            for path, raw in before.items():
                if path not in tool.own(m.home):
                    continue
                kind = tool.files.get(path, "json" if path.endswith(".json") else "text")
                self.survived(path, kind, raw, after.get(path))
            self.used(m, docs, found, tool.apis[0], brief=True)
            self.again(m, before)
            self.uninstalled(m, before)
            self.same_modes(m, modes, "after uninstall")
        finally:
            m.close(self.args.keep)

    def same_modes(self, m, was, when):
        now = m.modes(was)
        wrong = [f"~/{p}: {was[p]} is now {now.get(p)}" for p in was if now.get(p) != was[p]]
        self.r.check("own.private", f"private files are private and links are links {when}", not wrong, "; ".join(wrong))

    # (f) what the person had is still there
    def survived(self, path, kind, before, after):
        r = self.r
        if after is None:
            r.check("own.kept", f"~/{path} is still there", False, "it is gone")
            return
        if kind not in ("json", "toml"):
            now = after.decode(errors="replace").splitlines()
            gone = [line for line in before.decode().splitlines() if line not in now]
            r.check("own.kept", f"every line of ~/{path} is still there", not gone, gone)
            return
        try:
            gone = lost(parse(kind, before), parse(kind, after))
        except ValueError as e:
            r.check("own.kept", f"the person's settings in ~/{path} are still there", False, e)
            return
        areas = {"hooks": "hooks", "mcpServers": "servers", "mcp_servers": "servers", "mcp": "servers"}
        for area in sorted({areas.get(k, "other settings") for k in parse(kind, before)}):
            mine = [".".join(map(str, p)) for p in gone if areas.get(p[0], "other settings") == area]
            r.check(
                "own.kept",
                f"the person's {area} in ~/{path} are still there",
                not mine,
                f"lost: {', '.join(mine)}",
            )
        if kind == "toml":
            notes = [line.split("#", 1)[1] for line in before.decode().splitlines() if "#" in line]
            gone = [n for n in notes if n not in after.decode(errors="replace")]
            r.check("own.kept", f"the comments in ~/{path} are still there", not gone, gone)

    def commented(self):
        """A settings file with comments in it, which the agent reads."""
        r, tool, m = self.r, self.tool, self.machine()
        try:
            for path, text in tool.commented.items():
                m.write(path, text)
            ran = self.install(m)
            r.check("install.exit", "it ends with 0 over a commented file", ran.exit == 0, ran.tail())
            for path, text in tool.commented.items():
                now = (m.read(path) or b"").decode(errors="replace")
                marks = [line.strip() for line in text.splitlines() if line.strip().startswith(("//", "/*"))]
                r.check(
                    "comments.kept",
                    f"the comments in ~/{path} are still there",
                    all(c in now for c in marks),
                    now,
                )
                r.check(
                    "comments.crag",
                    f"crag is connected through ~/{path} all the same",
                    '"crag"' in now,
                    "it is not: " + ("; ".join(re.findall(r"SKIPPED: (.*)", ran.out)) or ran.tail()),
                )
            backups = [p for p in m.files() if p.endswith(".bak")]
            r.check("comments.backups", "no backup files are left beside it", not backups, ", ".join(backups))
            m.run([m.exe, "uninstall"], timeout=60)
            for path, text in tool.commented.items():
                why = difference("json", text.encode(), m.read(path))
                r.check("comments.back", f"~/{path} is byte for byte what it was before crag", not why, why)
        finally:
            m.close(self.args.keep)

    def beside(self):
        """The same with another program of its maker's there."""
        self.real(REAL[self.tool.key].beside)

    def real(self, beside=None):
        """The agent's own program: somebody uses it once before crag, then it
        is asked what it made of crag's entries and given three sessions, with
        a model that is a script on this machine and no account."""
        r, tool, m = (
            self.r,
            self.tool,
            Machine(self.args.crag, self.args.base, self.args.home_name),
        )
        program = Path(self.args.real).absolute()
        m.env["PATH"] = f"{program.parent}:{m.env['PATH']}"
        real = REAL.get(tool.key)
        if real is None:
            r.check(
                "real",
                f"tools.py says how to run {tool.name}",
                False,
                "add it to REAL there: README.md, 'The real program'",
            )
            return
        try:
            said = m.run([program, *real.version], cwd=m.project)
            r.check(
                "real.version", f"{program.name} runs: {short(said.out, 60)}", said.exit == 0, said.tail()
            )
            real.set_up(m)
            for path, text in (beside or {}).items():
                m.write(path, text)
            if real.sessions:
                with FakeModel(["Hello."]) as model:
                    said = m.run(
                        [program, *real.ask("Say hello.", model.url)],
                        cwd=m.project,
                        timeout=500,
                        env=real.env(model.url),
                    )
                r.check(
                    "real.first",
                    "it answers a prompt before crag is there",
                    said.exit == 0 and model.main(),
                    said.tail(),
                )
            else:
                real.show(m, program, real.first)
                r.note(f"{tool.name} runs no prompt with nobody signed in: only what it makes of crag's entries is asked")
            made = sorted({"/".join(p.split("/")[:2]) for p in m.files().keys() - RC_FILES.keys()})
            r.note(f"used once, before crag, {tool.name} made: {', '.join(made) or 'no file'}")
            ran = self.install(m)
            found = not re.search(rf"^\s*{tool.id}\s+not present", ran.out, re.M)
            r.check(
                "real.found",
                f"crag finds {tool.name} after it was used once",
                ran.exit == 0 and found,
                ran.tail(160),
            )
            if not found:
                r.note("the folder crag looks for is made by hand, and crag installed again")
                for path, text in tool.fresh.items():
                    m.write(path, text)
                self.install(m)
            # After the sessions: asked first, OpenCode 2.x starts its
            # background service without the scripted model's address, and every
            # later session joins it.
            if real.sessions:
                self.real_sessions(m, program, real)
                self.real_asks(m, program, real)
            for argv, want in real.accepts:
                said = real.show(m, program, argv)
                if not re.search(want, said.out + said.err):
                    # OpenCode 2.x answers once before it has loaded anything.
                    time.sleep(3)
                    said = real.show(m, program, argv)
                why = "it was still running at its time limit" if said.timed_out else f"exit {said.exit}"
                r.check(
                    "real.accepts",
                    f"`{' '.join([program.name, *argv])}` shows crag working: {short(want, 90)}",
                    re.search(want, said.out + said.err),
                    f"{why}: {said.tail() or 'it printed nothing'}",
                )
            for argv, bad in real.refuses:
                said = real.show(m, program, argv)
                hit = re.search(bad, said.out + said.err)
                r.check(
                    "real.refuses",
                    f"`{' '.join([program.name, *argv])}` does not say {bad}",
                    said.exit == 0 and not hit,
                    hit and short(hit.string[hit.start() :]) or f"exit {said.exit}",
                )
            m.run([m.exe, "uninstall"], timeout=60)
            named = [p for p in tool.files if b"crag" in (m.read(p) or b"").lower()]
            r.check(
                "real.uninstall",
                f"no file {tool.name} reads names crag after uninstall",
                not named,
                ", ".join(named),
            )
        finally:
            m.close(self.args.keep)

    def real_sessions(self, m, program, real):
        r, tool = self.r, self.tool
        token = "rnd" + uuid.uuid4().hex[:6]
        s = Session(tool, m.home, m.project, FILE, 1)
        self.edit(m, s)
        (m.project / FILE).write_text(s.text, encoding="utf-8")
        note = {
            "headline": f"Refunds round half up to the cent ({token})",
            "subject": f"refunds.rounding-{token}",
            "story": f"Ana decided that refunds round half up to the cent. Token {token}.",
        }
        plans = [
            (
                "work",
                FIRST,
                [real.read(s), real.edit(s), *real.load(), real.save(note), "Refunds now round half up."],
            ),
            ("prompt", LATER, ["Half up."]),
            ("touch", "Add a line to the changelog.", [real.touch(s), "Done."]),
        ]
        seen, aside, said = {}, [], ""
        for name, prompt, steps in plans:
            with FakeModel(steps) as model:
                ran = m.run(
                    [program, *real.ask(prompt, model.url)],
                    cwd=m.project,
                    # 1.x of OpenCode installs a package the first time it
                    # finds a plugin.
                    timeout=500,
                    env=real.env(model.url),
                )
                seen[name] = model.main()
                aside += model.aside()
                said += ran.out + ran.err
            r.check(
                f"real.{name}",
                f"a session runs to its end against a scripted model ({len(seen[name])} requests)",
                ran.exit == 0 and len(seen[name]) >= len(steps),
                f"exit {ran.exit}, {len(seen[name])} requests for {len(steps)} steps: {ran.tail()}",
            )
        work, prompt, touched = seen["work"], seen["prompt"], seen["touch"]
        edited = "ROUND_HALF_UP" in (m.project / FILE).read_text(encoding="utf-8")
        r.check("real.tools", "its own tools changed the file", edited, "the file is as it was")
        r.check(
            "real.save",
            "it called crag's save and was told the note's number",
            work and re.search(r"Saved #\d+", work[-1]),
            short(work[-1][-400:]) if work else "no request",
        )
        r.check("real.allowed", "and it asked nobody if it may", not real.asked(aside), "it asked its classifier")
        if real.never:
            hit = re.search(rf".*{real.never}.*", said)
            r.check("real.quiet", f"no session says: {real.never}", not hit, hit and hit[0])
        if tool.block:
            r.check(
                "real.told",
                "crag's instructions reached the model",
                # Claude Code leaves HTML comments, crag's marks, out.
                work and "crag is shared memory, not a topic" in work[0],
                "the first request does not hold the block",
            )
        if tool.with_prompt:
            r.check(
                "real.note.prompt",
                "in a second session the note reached the model with the prompt",
                prompt and token in prompt[0],
                "the first request does not hold it",
            )
        if tool.after_tool:
            before = bool(touched) and token in touched[0]
            came = len(touched) > 1 and token in touched[1]
            if before:
                r.note(
                    f"the third session's prompt brought the note already, so a file {real.touches} has nothing to add"
                )
            r.check(
                f"real.note.{real.touches}",
                f"in a third session the note is there once the file is {real.touches}",
                came,
                "the request after that does not hold it",
            )

    def real_asks(self, m, program, real):
        """Somebody says in their own words that they want to be asked first, and later
        that they no longer do. The same in every tool. Before that its agent tries it
        without them, and at the end they name the note and the agent does nothing."""
        own = "Intreaba-ma inainte sa schimbi asta."
        note = {
            "headline": "Tests never run on the live database",
            "subject": "tests.database",
            "story": "Tests never run on the live database. They delete everything.",
            "ask_first": own,
        }

        def listed():
            return m.run([m.exe, "ask-first"], cwd=m.project).out

        def says(prompt, args=None):
            calls = [*real.load(), real.save(args)] if args else []
            with FakeModel([*calls, "Done."]) as model:
                ran = m.run(
                    [program, *real.ask(prompt, model.url)],
                    cwd=m.project,
                    timeout=500,
                    env=real.env(model.url),
                )
                asked = model.main()
            return (short(asked[-1][-400:]) if asked else ran.tail()), listed()

        r, one = self.r, "want to be asked first about 1 note"
        heard, was = says("Clean up the tests.", note)
        r.check("real.asks.alone", "its agent marks nothing by itself", one not in was, f"{was} {heard}")
        heard, was = says(f"Testele nu ruleaza pe baza live. {own}", note)
        if real.says_script:
            r.check("real.asks.script", "a script that says it for somebody marks nothing", one not in was, f"{was} {heard}")
            return
        r.check("real.asks.words", "somebody says it in their own words and it holds", one in was, f"{was} {heard}")
        number = re.search(r"#(\d+).*live database", was)
        if not number:
            return
        ends = "Nu mai trebuie sa ma intrebi de baza de date."
        heard, was = says(ends, {"note": int(number[1]), "ask_first": f"stop: {ends}"})
        r.check("real.asks.ends", "they no longer want it and it ends", one not in was, f"{was} {heard}")
        heard, was = says(f"Ask me first about #{number[1]}.")
        r.check("real.asks.number", "they name a note and need no agent for it", one in was, f"{was} {heard}")

    def run(self, scenes):
        started = time.monotonic()
        for name in scenes:
            self.r.scene = name
            try:
                getattr(self, name)()
            except Exception as e:  # a broken scene must not hide the others
                self.r.check("harness", f"the {name} scene ran to its end", False, f"{type(e).__name__}: {e}")
                if self.args.keep:
                    raise
        failed = [x for x in self.r.lines if not x["ok"]]
        for what in self.tool.unconfirmed:
            self.r.note(f"not confirmed by any page or source: {what}")
        print(
            f"\n{self.tool.key}: {len(self.r.lines)} checks, {len(self.r.lines) - len(failed)} ok, "
            f"{len(failed)} failed, in {time.monotonic() - started:.0f} s"
        )
        return self.r.lines


def answer(text):
    pattern, sep, reply = text.partition("=")
    if not sep:
        raise argparse.ArgumentTypeError("PATTERN=TEXT")
    return pattern, reply


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("crag", type=Path, help="the crag program to test, built for this machine")
    p.add_argument("agent", choices=[*TOOLS, "all"])
    p.add_argument(
        "--scene",
        action="append",
        choices=["clean", "terminal", "own", "commented", "family", "real", "beside", "codespace"],
        help="only this one; may be repeated",
    )
    p.add_argument("--real", metavar="PROGRAM", help="the agent's own program: adds the scene that runs it")
    p.add_argument(
        "--answer",
        action="append",
        type=answer,
        default=[],
        metavar="PATTERN=TEXT",
        help="what the person at the terminal answers to a question that matches",
    )
    p.add_argument(
        "--install-sh",
        type=Path,
        default=REPO / "install.sh",
        help="the installer (default: the repository's)",
    )
    p.add_argument(
        "--no-install-sh", action="store_true", help="put the program in place and run `crag init` instead"
    )
    p.add_argument("--home-name", default="ana", help="the home folder's name, to try one with a space")
    p.add_argument("--base", type=Path, help="where the homes are made (default: the temporary folder)")
    p.add_argument("--json", type=Path, help="also write every check here")
    p.add_argument("--keep", action="store_true", help="leave the homes behind, to look at")
    a = p.parse_args()
    if not sys.platform.startswith("linux"):
        sys.exit("this harness runs on Linux: put it in a sandbox or a container")
    if not a.crag.is_file():
        sys.exit(f"{a.crag} is not a file")
    # Everything runs from a home folder of its own.
    for name in ("install_sh", "base"):
        if getattr(a, name):
            setattr(a, name, getattr(a, name).resolve())
    program = Path.home() / ".cache/crag-install-test/crag"
    program.parent.mkdir(parents=True, exist_ok=True)
    if a.crag.resolve() != program.resolve():
        shutil.copy(a.crag, program)
    program.chmod(0o755)
    a.crag = program
    if a.no_install_sh:
        a.install_sh = None
    elif not a.install_sh.is_file():
        sys.exit(f"{a.install_sh} is not there: give --install-sh, or --no-install-sh to do without")
    version = subprocess.run([a.crag, "--version"], capture_output=True, text=True)
    if version.returncode:
        sys.exit(f"{a.crag} does not run here: {version.stderr.strip()}")
    print(f"{version.stdout.strip()} on {os.uname().sysname} {os.uname().release}\n")

    every = {}
    for key in TOOLS if a.agent == "all" else [a.agent]:
        tool = TOOLS[key]
        scenes = ["clean", "terminal", "own"]
        scenes += ["commented"] if tool.commented else []
        scenes += ["family"] if tool.id == "grok-build" else []
        if a.real:
            scenes += ["real"] + (["beside"] if key in REAL and REAL[key].beside else [])
        scenes = a.scene or scenes
        every[key] = Test(tool, a).run(scenes)
        print()
    if a.json:
        a.json.write_text(
            json.dumps({"crag": version.stdout.strip(), "agents": every}, indent=1, ensure_ascii=False)
        )
    failed = [(key, x) for key, lines in every.items() for x in lines if not x["ok"]]
    if len(every) > 1:
        total = sum(map(len, every.values()))
        print(f"all: {total} checks, {total - len(failed)} ok, {len(failed)} failed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
