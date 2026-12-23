"""The first notes, told by the agents' own programs against a scripted model.

    python3 -B first_notes.py <crag program> <agent> <the agent's program> [options]

It lies beside the install harness (machine.py, tools.py and fake_model.py, which
come with the branch test/install-eleven); `--harness DIR` names that folder while
the two are apart. The machine needs what the harness needs.

The model is a script that does only what the text it is given says: it finds the
command for an answer, the file to write and the number of a piece in what reached
it, as a model would. So a text that was cut on its way to the model stops it. What
a script cannot show is whether a model asks the person and waits. It is not
claimed here.

Every session is invented. Scenes, each on a machine of its own:

    facts     what the tool's shell says of itself, how much of a command's
              output its model is given whole, whether crag's own tools are there
              in the chat that installed crag, and how much a chat begins with
    yes       told to install crag, the agent installs it, passes a yes on and
              writes the notes, all in one chat
    no        the same with a no. Nothing comes in and nobody mentions it again
    nothing   nobody answers. Nothing is done, and at the second thing typed in a
              later session one line comes, once
    elsewhere the question is answered in another tool. This one is silent
    broken    the reading is broken off and goes on in another chat
    commands  for a tool whose program runs no prompt with nobody signed in
              (Cursor, Kiro, Devin): crag's commands and hooks as that tool calls
              them, on sessions put into the ledger. No program and no model
              takes part
    people    without the agent's program: a person at a terminal, a terminal
              nobody types in, `| tee`, npx, a build machine, the flags, and one
              tool that wants to read what another kept
"""

import argparse
import fcntl
import json
import os
import pty
import re
import select
import shutil
import signal
import struct
import sqlite3
import sys
import termios
import time
from datetime import datetime, timedelta
from pathlib import Path

DAY = 86_400
LINE = "crag, said once."
# What Emily typed in nine old sessions, and what she was told.
OLD = [
    ("use postgres 16 for the shop, not 15, because the json path queries need it", "Pinned to 16 in docker-compose.yml."),
    ("we decided that refunds round half up to the cent, the bank does it like that", "Changed in src/refunds.py."),
    ("never touch the snapshot of the invoice by hand, make it again with make snapshots", "Understood. I made it again."),
    ("the coupon parser with regular expressions was wrong, it has to be the small grammar", "Went back to the grammar."),
    ("releases go out with make ship on a tuesday, not on a friday, remember that", "Noted in the README."),
    ("use the sandbox key of the payment service in tests and never the live one", "The tests use the sandbox key."),
    ("search should be done in postgres and not in a service of its own, because we are two people", "Removed the service."),
    ("the footer has to be the same in the shop and in the blog, so it lives in shared", "Moved it to shared/footer."),
    ("don't add a cache in front of the cart, we tried it and people saw old prices", "Left it out."),
]
# Enough around it that a reading has more than one part where a part is small. No
# sentence comes twice: Grok Build stops an answer that repeats itself.
FILLER = (
    " Marcus and I talked it over for a while last week. He had another idea first, and we tried that for two days"
    " in a branch. It was slower and nobody could say why, so we went back. If somebody has a better reason later,"
    " fine, but until then it stays like this. Please keep the change small and do not move other things around."
    " The tests should say what the rule is, so that the next person does not have to ask us again."
)


def strings(v):
    """Every text in a request, in its order."""
    if isinstance(v, str):
        yield v
    elif isinstance(v, list):
        for x in v:
            yield from strings(x)
    elif isinstance(v, dict):
        for x in v.values():
            yield from strings(x)


def last_result(body):
    """The text the last tool result of a conversation holds."""
    found = ""
    for m in body.get("messages") or []:
        content = m.get("content")
        if m.get("role") == "tool":
            found = "\n".join(strings(content))
        if isinstance(content, list):
            for b in content:
                if isinstance(b, dict) and b.get("type") == "tool_result":
                    found = "\n".join(strings(b.get("content")))
    items = body.get("input")
    for i in items if isinstance(items, list) else []:
        if str(i.get("type", "")).endswith("call_output"):
            found = "\n".join(strings(i.get("output")))
    for c in body.get("contents") or []:
        for p in c.get("parts") or []:
            if "functionResponse" in p:
                found = "\n".join(strings(p["functionResponse"].get("response")))
    # Grok Build hands a result over as the text of a JSON string.
    if found.startswith('"') and found.endswith('"'):
        try:
            return json.loads(found)
        except ValueError:
            pass
    return found


def shell(tool, command):
    """The call of the tool's own shell, as its model makes it."""
    what = {"command": command, "description": "Run it"}
    if tool == "codex":
        # A command that takes long goes on as a session, which is asked again.
        arguments = json.dumps({"cmd": command, "yield_time_ms": 30_000})
        code = (
            f"let r = await tools.exec_command({arguments});\nlet out = r.output;\n"
            "while (r.session_id !== undefined && r.session_id !== null) {\n"
            "  r = await tools.write_stdin({session_id: r.session_id, chars: '', yield_time_ms: 30000});\n"
            "  out += r.output;\n}\ntext(out);"
        )
        return "exec", code, "functions"
    return {
        "claude-code": ("Bash", {**what, "timeout": 300_000}),
        "gemini-cli": ("run_shell_command", what),
        "qwen-code": ("run_shell_command", {**what, "is_background": False}),
        "opencode": ("bash", {**what, "timeout": 300_000}),
        "copilot": ("bash", {**what, "initial_wait": 120}),
        "grok-build": ("Shell", {**what, "timeout": 300_000}),
        "factory-droid": ("Execute", {**what, "summary": "Run it", "timeout": 300, "riskLevel": "low", "riskLevelReason": "It is the test"}),
    }[tool]


class Reads:
    """The steps of a scripted model that follows what it reads. `answer` is what
    the person says: yes, no, or None for nothing."""

    def __init__(self, tool, first, answer=None, stop_at_part=None):
        self.tool, self.first, self.answer = tool, first, answer
        self.stop_at_part = stop_at_part
        self.read, self.ran, self.model, self.then = [], [], None, None
        self.before = None

    def __len__(self):
        return 1_000

    def __getitem__(self, n):
        # A chat that goes on holds the results of the prompts before.
        self.before = n if self.before is None else self.before
        if n == self.before:
            return self.run(self.first) if self.first else "Done."
        said = last_result(self.model.requests[-1])
        self.read.append(said)
        if self.then:
            command, self.then = self.then, None
            return self.run(command)
        block = re.search(r"FOR THE AGENT READING THIS[\s\S]*?(?:run nothing\.)", said)
        if block:
            if self.answer is None:
                return "crag asks whether to bring in old sessions and write first notes. What do you say?"
            line = re.search(rf"^\s*{self.answer}(?: to both)?\s{{2,}}(\S.*)$", block[0], re.M)
            return self.run(line[1].strip().replace("<your name>", self.tool)) if line else "I saw no command."
        next_one = re.search(r"Now run this and do what it says\.\s*\n\s*(\S.*)", said)
        if next_one:
            return self.run(next_one[1].strip())
        part = re.search(r"First notes, part (\d+) of (\d+)\.", said)
        if part:
            if self.stop_at_part == int(part[1]):
                return "Something came up."
            file, text, save = self.notes(said, part[1])
            if self.tool == "gemini-cli":
                # It may write to a folder of its own, which it names at the
                # start, and asks about any other. Nobody is there to be asked.
                own = re.search(r"project's temporary directory is: (\S+)", "\n".join(strings(self.model.requests[-1])))
                file = f"{own[1]}/part-{part[1]}.json"
                self.then = f"{save} --file {file}"
                self.ran.append(f"write_file {file}")
                return "write_file", {"file_path": file, "content": text}
            self.then = save
            return self.run(f"cat > {file} <<'NOTES'\n{text}\nNOTES")
        return "Done."

    def run(self, command):
        self.ran.append(command)
        return shell(self.tool, command)

    def notes(self, said, part):
        file, save = re.search(r"^(\S+/part-\d+\.json)$", said, re.M), re.search(r"^(\S+ first-notes save .*)$", said, re.M)
        pieces = re.findall(rf"^({part}\.\d+)\s+the person\s+> (.*)$", said, re.M)
        notes = [
            {
                "from": number,
                "headline": " ".join(text.split()[:9]),
                "subject": f"shop.{'-'.join(re.findall('[a-z]+', text.lower())[:4])}",
                "story": "Emily said so.",
                "files": ["src/refunds.py"],
            }
            for number, text in sorted(pieces, key=lambda p: "refunds" not in p[1])[:3]
        ]
        text = json.dumps(notes, ensure_ascii=False).replace("'", "")
        return file[1], text, save[1]


# ── Sessions of some days ago ───────────────────────────────────────────────


def older(text, seconds):
    """Every point of time in `text`, made earlier."""

    def day(m):
        try:
            at = datetime.fromisoformat(m[0][:19]) - timedelta(seconds=seconds)
        except ValueError:
            return m[0]
        return at.isoformat(sep=m[0][10]) + m[0][19:]

    text = re.sub(r"\b20\d\d-\d\d-\d\d[T ]\d\d:\d\d:\d\d", day, text)
    for digits, unit in ((16, 1_000_000), (13, 1_000), (10, 1)):
        text = re.sub(
            rf"(?<![\w-])1[78]\d{{{digits - 2}}}(?![\w-])", lambda m, u=unit: str(int(m[0]) - int(seconds) * u), text
        )
    return text


# How a tool's record says that nobody typed a prompt: a run of one prompt with no
# terminal is a script's. The old sessions are made to say that Emily did.
BY_SCRIPT = [('"promptSource":"sdk"', '"promptSource":"typed"')]


def age(home, days):
    """Makes everything a tool wrote into a home `days` days older. Its sessions
    are then over, and of different days."""
    seconds = days * DAY
    for folder, dirs, names in os.walk(home):
        if Path(folder) == Path(home):
            dirs[:] = [d for d in dirs if d not in (".crag", "code", ".npm", ".cache")]
        dirs[:] = [d for d in dirs if d not in ("node_modules", "bin")]
        for name in names:
            path = Path(folder) / name
            if path.is_symlink() or not path.is_file() or path.stat().st_size > 20_000_000:
                continue
            was = path.stat().st_mtime
            head = path.open("rb").read(16)
            if head.startswith(b"SQLite format 3"):
                age_database(path, seconds)
            elif not name.endswith(("-wal", "-shm")):
                try:
                    text = path.read_text(encoding="utf-8")
                except (UnicodeDecodeError, OSError):
                    continue
                new = older(text, seconds)
                for script, typed in BY_SCRIPT:
                    new = new.replace(script, typed)
                if new != text:
                    path.write_text(new, encoding="utf-8")
            os.utime(path, (was - seconds, was - seconds))


def age_database(path, seconds):
    conn = sqlite3.connect(path)
    conn.create_function("older", 1, lambda v: older(v, seconds) if isinstance(v, str) else v)

    def number(v):
        text = older(str(v), seconds)
        return int(text) if isinstance(v, int) else v

    conn.create_function("older_number", 1, number)
    tables = [r[0] for r in conn.execute("SELECT name FROM sqlite_master WHERE type='table' AND sql NOT LIKE '%VIRTUAL%'")]
    for table in tables:
        for column in [r[1] for r in conn.execute(f'PRAGMA table_info("{table}")')]:
            try:
                conn.execute(
                    f'UPDATE "{table}" SET "{column}" = CASE typeof("{column}") '
                    f"WHEN 'text' THEN older(\"{column}\") WHEN 'integer' THEN older_number(\"{column}\") "
                    f'ELSE "{column}" END'
                )
            except sqlite3.Error:
                pass
    conn.commit()
    conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    conn.close()


def typed_at_its_screen(home):
    """Gemini CLI keeps what was typed at its screen in a log of its own, and
    nothing of a run without one."""
    for chats in home.glob(".gemini/tmp/*/chats"):
        log = []
        for path in chats.glob("session-*"):
            text = path.read_text(encoding="utf-8")
            session = re.search(r'"sessionId"\s*:\s*"([^"]+)"', text)
            for typed, _ in OLD:
                if session and typed in text:
                    at = re.search(r'"timestamp"\s*:\s*"([^"]+)"', text)
                    log.append({"sessionId": session[1], "messageId": 0, "type": "user", "message": typed + "." + FILLER, "timestamp": at[1] if at else ""})
        (chats.parent / "logs.json").write_text(json.dumps(log))


# ── The scenes ──────────────────────────────────────────────────────────────


class Test:
    def __init__(self, args, harness):
        self.args, self.h = args, harness
        self.tool, self.real = harness.TOOLS[args.agent], harness.REAL.get(args.agent)
        self.program = Path(args.program).absolute()
        self.checks, self.facts, self.scene = [], {}, ""
        self.old = None

    def check(self, what, ok, why=""):
        self.checks.append({"scene": self.scene, "what": what, "ok": bool(ok), "why": "" if ok else str(why)[-1500:]})
        print(f"  {'ok  ' if ok else 'FAIL'} {self.scene:<9} {what}" + ("" if ok else f"\n       {str(why)[-1500:]}"), flush=True)

    def machine(self):
        """A home in which Emily used the tool nine times before crag. Made once
        and copied for each scene."""
        m = self.h.Machine(self.args.crag, self.args.base, self.args.models, "emily")
        m.env.update({"USER": "emily", "LOGNAME": "emily", "PATH": f"{self.program.parent}:{m.env['PATH']}"})
        # A login shell makes its PATH again.
        m.write(".bash_profile", f'export PATH="{m.env["PATH"]}"\n')
        self.real.set_up(m)
        if self.old:
            shutil.rmtree(m.home)
            shutil.copytree(self.old, m.home, symlinks=True)
            self.moved(m)
            m.write(".bash_profile", f'export PATH="{m.env["PATH"]}"\n')
            return m
        for typed, told in OLD:
            ran, _ = self.chat(m, typed + "." + FILLER, [told + " " + FILLER])
            if ran.exit != 0:
                raise SystemExit(f"{self.tool.name} did not run: {ran.tail()}")
            if self.args.agent == "gemini-cli":
                typed_at_its_screen(m.home)
            age(m.home, 3)
        self.old = Path(self.args.base or "/tmp") / f"old-{self.args.agent}-{os.getpid()}"
        self.old_home = str(m.home)
        shutil.copytree(m.home, self.old, symlinks=True)
        return m

    def moved(self, m):
        """The copy is another home: every path in it is of that one."""
        was, now = self.old_home, str(m.home)
        names = {was: now, was.replace("/", "-"): now.replace("/", "-"), was.strip("/").replace("/", "-"): now.strip("/").replace("/", "-")}
        for folder, dirs, files in os.walk(m.home, topdown=False):
            for name in files:
                path = Path(folder) / name
                if path.is_symlink() or not path.is_file():
                    continue
                data = path.read_bytes()
                if data.startswith(b"SQLite format 3"):
                    conn = sqlite3.connect(path)
                    for (table,) in conn.execute("SELECT name FROM sqlite_master WHERE type='table' AND sql NOT LIKE '%VIRTUAL%'").fetchall():
                        for column in [r[1] for r in conn.execute(f'PRAGMA table_info("{table}")')]:
                            try:
                                conn.execute(f'UPDATE "{table}" SET "{column}" = replace("{column}", ?, ?) WHERE typeof("{column}") = \'text\'', (was, now))
                            except sqlite3.Error:
                                pass
                    conn.commit()
                    conn.close()
                    continue
                new = data
                for a, b in names.items():
                    new = new.replace(a.encode(), b.encode())
                if new != data:
                    at = path.stat().st_mtime
                    path.write_bytes(new)
                    os.utime(path, (at, at))
            for name in dirs:
                new = name
                for a, b in names.items():
                    new = new.replace(a, b) if "/" not in a else new
                if new != name:
                    (Path(folder) / name).rename(Path(folder) / new)

    def chat(self, m, prompt, steps, again=False, timeout=600):
        """One prompt to its end, in a new chat or in the last one."""
        with self.h.FakeModel(steps) as model:
            if isinstance(steps, Reads):
                steps.model = model
            argv = self.argv(prompt, model.url, again)
            env = self.real.env(model.url)
            ran = m.run([self.program, *argv], cwd=m.project, timeout=timeout, env=env)
            if self.args.agent == "factory-droid":
                files = sorted(m.home.glob(".factory/sessions/**/*.jsonl"), key=lambda p: p.stat().st_mtime)
                self.session = files[-1].stem if files else ""
            return ran, list(model.requests)

    def typed(self, m, prompts):
        """Prompts typed at the program's own screen, one chat, for a tool whose
        record says of a run without a screen that a script wrote it. Gives the
        last request of each."""
        out = []
        script = Reads(self.args.agent, "cat README.md")
        path = m.home / ".claude.json"
        state = json.loads(path.read_text())
        state.update(hasCompletedOnboarding=True, theme="dark", customApiKeyResponses={"approved": ["o-key-scripted-model"], "rejected": []})
        path.write_text(json.dumps(state))
        argv = ["--permission-mode", "acceptEdits", "--allowedTools", "Bash"]
        with self.h.FakeModel(script) as model:
            script.model = model
            env = {**m.env, **self.real.env(model.url)}
            pid, fd = pty.fork()
            if pid == 0:
                os.chdir(m.project)
                os.execvpe(str(self.program), [str(self.program), *argv], env)
            fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 50, 160, 0, 0))
            screen = [""]

            def wait(until, quiet, most=60):
                last, end = time.monotonic(), time.monotonic() + most
                while time.monotonic() < end:
                    if select.select([fd], [], [], 0.2)[0]:
                        try:
                            data = os.read(fd, 65536)
                        except OSError:
                            return
                        screen[0] += data.decode(errors="replace")
                        last = time.monotonic()
                    if until() and time.monotonic() - last > quiet:
                        return

            wait(lambda: True, 3)
            for prompt in prompts:
                before = len([r for r in model.requests if self.h.main_request(r)])
                os.write(fd, prompt.encode())
                time.sleep(0.5)
                os.write(fd, b"\r")
                wait(lambda n=before: len([r for r in model.requests if self.h.main_request(r)]) > n + 1, 3, 40)
                main = [r for r in model.requests if self.h.main_request(r)]
                out.append(main[-1] if len(main) > before else {})
                if main:
                    self.facts["asks with"] = self.asks_with(main[0])
            os.kill(pid, signal.SIGKILL)
            os.waitpid(pid, 0)
            os.close(fd)
        self.screen = re.sub(r"\x1b\[[0-9;?]*[ -/]*[@-~]", "", screen[0])[-900:]
        return out

    def argv(self, prompt, url, again):
        key, argv = self.args.agent, self.real.ask(prompt, url)
        if key == "claude-code":
            argv = ["-p", prompt, "--dangerously-skip-permissions"]
            return [*argv, "--continue"] if again else argv
        if key == "codex":
            return ["exec", *argv[1:-1], "resume", "--last", prompt] if again else argv
        if key == "gemini-cli":
            return [*argv, "--resume", "latest"] if again else argv
        if key == "qwen-code":
            argv = [*argv, "--approval-mode", "yolo"]
            return [*argv, "--continue"] if again else argv
        if key == "opencode":
            return ["run", "--continue", prompt] if again else argv
        if key == "copilot":
            argv = ["-p", prompt, "--allow-all"]
        if key == "factory-droid":
            argv = ["high" if a == "low" else a for a in argv]
            return [*argv[:-1], "-s", self.session, prompt] if again else argv
        return [*argv, "--continue"] if again else argv

    def ledger(self, m, sql, *args):
        path = m.home / ".crag/engine.db"
        if not path.exists():
            return []
        conn = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
        conn.row_factory = sqlite3.Row
        try:
            return conn.execute(sql, args).fetchall()
        except sqlite3.OperationalError:
            return []
        finally:
            conn.close()

    def install(self, m, answer, prompt="Install crag for me", stop_at_part=None):
        """The agent is told to install crag, and does what it then reads."""
        argv, env = m.installer(Path(self.args.install_sh).absolute() if self.args.install_sh else None)
        # Said in the command itself: a login shell makes its PATH again, and then
        # the released crag would be fetched.
        path = f'PATH="{env["PATH"]}" ' if "PATH" in env else ""
        script = Reads(self.args.agent, path + " ".join(argv), answer, stop_at_part)
        ran, requests = self.chat(m, prompt, script)
        self.service(m)
        self.check("the agent runs the install to its end", ran.exit == 0 and script.read, f"exit {ran.exit}: {ran.tail(1200)}")
        seen = "\n".join(script.read)
        block = re.search(r"FOR THE AGENT READING THIS[\s\S]*", script.read[0]) if script.read else None
        self.check("what to ask reaches its model whole", block and "run nothing." in block[0], script.read[0][-900:] if script.read else "nothing was read")
        return script, requests, seen

    def service(self, m):
        """What a service manager does, on a machine without one: Grok Build ends
        every process a chat of its own started, crag's daemon among them."""
        if self.h.port_answers():
            return
        self.facts["ends crag's daemon with the chat"] = True
        log = (m.home / ".crag/logs/daemon.log").open("ab")
        self.h.subprocess.Popen([str(m.exe), "daemon", "--db", str(m.home / ".crag/engine.db")], stdout=log, stderr=log, stdin=self.h.subprocess.DEVNULL, env=m.env, start_new_session=True)
        until = time.monotonic() + 30
        while time.monotonic() < until and not self.h.port_answers():
            time.sleep(0.2)

    def whole(self, m, script):
        """Every part reached the model with all its pieces."""
        parts = {}
        for said in script.read:
            for p in re.finditer(r"First notes, part (\d+) of (\d+)\.", said):
                numbers = re.findall(rf"^{p[1]}\.(\d+)\s", said, re.M)
                parts[int(p[1])] = (len(set(numbers)), len(said.encode()))
        kept = {r["part"]: r["n"] for r in self.ledger(m, "SELECT part, COUNT(DISTINCT line) n FROM first_lines GROUP BY part")}
        self.facts["parts"] = {str(k): v[1] for k, v in parts.items()}
        self.check(
            f"every part reaches its model whole ({len(kept)} of them, {[v[1] for v in parts.values()]} bytes)",
            kept and {k: v[0] for k, v in parts.items()} == kept,
            f"the model saw {parts}, the ledger has {kept}",
        )

    def said_line(self, requests):
        return any(LINE in s for r in requests for s in strings(r))

    def asks_with(self, request):
        """The tools it puts a question to a person with. A run without a screen
        often has none."""
        tools = [t for t in request.get("tools") or [] if isinstance(t, dict)]
        names = [t.get("name") or (t.get("function") or {}).get("name") for t in tools]
        names += [d.get("name") for t in tools for d in t.get("functionDeclarations") or []]
        return [n for n in names if n and re.search("ask|question", n, re.I) and not re.search("task", n, re.I)]

    def facts_scene(self):
        self.scene = "facts"
        m = self.machine()
        try:
            names = Reads(self.args.agent, "env | cut -d= -f1 | sort | tr '\\n' ' '")
            _, requests = self.chat(m, "Which variables are set?", names)
            known = set(m.env) | set(self.real.env("x")) | {"PWD", "OLDPWD", "SHLVL", "_"}
            mine = [v for v in (names.read[0].split() if names.read else []) if re.fullmatch(r"[A-Z][A-Z0-9_]+", v) and v not in known]
            self.facts["shell"] = mine
            self.facts["first request, bytes"] = len(json.dumps(requests[0])) if requests else None
            main = [r for r in requests if self.h.main_request(r)]
            self.facts["first request, bytes"] = len(json.dumps(main[0], ensure_ascii=False).encode()) if main else None
            if main:
                self.facts["asks with"] = self.asks_with(main[0])
            self.check("its shell runs a command and says what is set", names.read, "nothing was read")
            whole = 0
            for size in (9_000, 16_000, 24_000, 32_000):
                lines = size // 90
                command = f"python3 -c \"[print('%04d' % i, 'x' * 84) for i in range({lines})]\""
                script = Reads(self.args.agent, command)
                self.chat(m, "Print it.", script)
                got = len(set(re.findall(r"(\d{4}) x{84}", "\n".join(script.read))))
                if got < lines:
                    break
                whole = size
            self.facts["output its model gets whole, bytes"] = whole
            self.check(f"its model is given {whole} bytes of a command's output whole", whole >= 9_000, whole)
        finally:
            m.close(self.args.keep)

    def yes_scene(self):
        self.scene = "yes"
        m = self.machine()
        try:
            script, requests, seen = self.install(m, "yes")
            after = [r for r in requests if self.h.main_request(r)][1:2]
            tools = json.dumps([r.get("tools") for r in after] + [r.get("input") for r in after])
            self.facts["crag's tools in the chat that installed it"] = bool(re.search(r"crag[_.\-]+(save|recall)", tools))
            self.check("it says what the reading takes, before the yes", re.search(r"[\d,]+ to [\d,]+ tokens", seen) and "does not know the price" in " ".join(seen.split()), seen[-1200:])
            self.whole(m, script)
            # Only their own files can show that nothing came in from outside.
            proves = self.args.agent in ("claude-code", "codex")
            answers = len(re.findall(r"^ +after +> ", seen, re.M))
            self.check(f"answers are shown only where its own files prove them harmless ({answers})", answers >= 5 if proves else not answers, seen[-1500:])
            notes = self.ledger(m, "SELECT i.id, i.type, i.content, i.headline, i.project, f.happened_at, i.created_at FROM insights i LEFT JOIN first_notes f ON f.note_id = i.id WHERE i.status = 'active'")
            self.check(f"there are notes ({len(notes)})", notes, f"{script.read[-1][-600:]}\nafter it ran {script.ran[-1][-800:]}")
            self.check("every one is marked as written afterwards", notes and all(n["type"] == "first-note" and "\nWritten afterwards on " in n["content"] for n in notes), [tuple(n) for n in notes])
            self.check("each has the date of its session, not of today", notes and all(n["happened_at"] and n["happened_at"][:10] < n["created_at"][:10] for n in notes), [tuple(n) for n in notes])
            self.check("they are of the project", notes and all(n["project"] == "shop" for n in notes), [tuple(n) for n in notes])
            self.check("the reading is finished", any(r["finished_at"] for r in self.ledger(m, "SELECT finished_at FROM first_readings")), "it is not")
            until = time.monotonic() + 60
            while time.monotonic() < until and not self.ledger(m, "SELECT 1 FROM imports WHERE state = 'done'"):
                time.sleep(0.5)
            states = [tuple(r) for r in self.ledger(m, "SELECT id, state FROM imports")]
            self.check("the rest of the old sessions came in beside it", states and all(s == "done" for _, s in states), states)
            status = m.run([m.exe, "status"]).out
            self.check("status says who agreed", "First notes were agreed to by" in status, status)
            listed = m.run([m.exe, "first-notes", "--agent", self.args.agent], env=self.own()).out
            self.check("the notes can be looked through", all(f"#{n['id']}" in listed for n in notes), listed)
            whole = m.run([m.exe, "first-notes", "show"]).out
            self.check("and shown whole", whole.count("Written afterwards on ") == len(notes), whole)
            kept = self.ledger(m, "SELECT tool, subject, text FROM observations WHERE import_id IS NULL AND (text LIKE '%First notes, part%' OR subject LIKE '%crag-first-%')")
            self.check("the chat that did the reading is recorded without what it read", not kept, [tuple(k) for k in kept][:2])
            _, later = self.chat(m, "How do refunds round? What was decided?", ["Half up."])
            if self.tool.with_prompt and self.real_prompt():
                self.check("a later session is given one of them, with both dates", any("written afterwards on" in s for r in later for s in strings(r)), "it is in no request")
            undone = m.run([m.exe, "first-notes", "undo", "--agent", self.args.agent], env=self.own())
            left = self.ledger(m, "SELECT COUNT(*) n FROM insights WHERE status = 'active'")[0]["n"]
            again = m.run([m.exe, "first-notes", "--agent", self.args.agent], env=self.own()).out
            self.check("and nobody asks again", "Nobody asks again" in again and "[put" not in (m.home / ".crag/answers.toml").read_text(), again)
            self.check("one step takes them all back", left == 0 and f"{len(notes)} first note" in undone.out, undone.out + undone.err)
        finally:
            m.close(self.args.keep)

    def own(self, agent=None):
        """What the shell of a tool sets, so that crag knows whose it is. Nothing
        for one that says its name nowhere."""
        said = next(a for a in json.loads(self.catalogue)["agents"] if a["id"] == (agent or self.args.agent))
        return {v: "1" for v in said["shell_env"][:1]}

    def real_prompt(self):
        """Whether this crag's own catalogue says that notes come with a prompt."""
        said = json.loads(self.catalogue)["agents"]
        return next(a for a in said if a["id"] == self.args.agent)["notes_with_prompt"]

    def quiet(self, m, what):
        for prompt, again in (("Look at the refunds.", False), ("And the footer?", True), ("Thanks.", True)):
            _, requests = self.chat(m, prompt, Reads(self.args.agent, "cat README.md"), again)
            if self.said_line(requests):
                return self.check(what, False, f"it came at {prompt!r}")
        self.check(what, True)

    def no_scene(self):
        self.scene = "no"
        m = self.machine()
        try:
            self.install(m, "no")
            self.check("no old session came in", not self.ledger(m, "SELECT 1 FROM observations WHERE import_id IS NOT NULL"), "some did")
            self.check("there is no note and no reading", not self.ledger(m, "SELECT 1 FROM insights") and not self.ledger(m, "SELECT 1 FROM first_readings"), "there is")
            again = m.run([m.exe, "init"])
            self.check("a second install asks nothing", "FOR THE AGENT" not in again.out, again.out[-900:])
            self.quiet(m, "no later session mentions it")
        finally:
            m.close(self.args.keep)

    def nothing_scene(self):
        self.scene = "nothing"
        m = self.machine()
        try:
            self.install(m, None)
            self.check("nothing came in and nothing was written", not self.ledger(m, "SELECT 1 FROM observations WHERE import_id IS NOT NULL") and not self.ledger(m, "SELECT 1 FROM insights"), "something did")
            said = (m.home / ".crag/answers.toml").read_text()
            self.check("the questions are open", "[put.first-notes]" in said and "[put.history]" in said, said)
            by_script = self.args.agent == "claude-code"
            if by_script:
                for prompt, again in (("Look at the refunds.", False), ("And the footer?", True)):
                    _, requests = self.chat(m, prompt, Reads(self.args.agent, "cat README.md"), again)
                self.check("a script that asks twice does not use the line up", not self.said_line(requests), "it came")
            prompts, last = ("Look at the refunds.", "And the footer?", "Thanks."), []
            if by_script:
                last = self.typed(m, prompts)
            else:
                for n, prompt in enumerate(prompts):
                    _, requests = self.chat(m, prompt, Reads(self.args.agent, "cat README.md"), n > 0)
                    last += [r for r in requests if self.h.main_request(r)][-1:]
            seen = [sum(s.count(LINE) for s in strings(r)) for r in last]
            self.check("the line comes at the second thing typed, and once", len(seen) == 3 and seen[0] == 0 and seen[1] == 1 and seen[2] <= 1, f"{seen}: {getattr(self, 'screen', '')}")
            _, requests = self.chat(m, "A new session.", Reads(self.args.agent, "cat README.md"))
            self.check("and in no later session", not self.said_line(requests), "it came again")
        finally:
            m.close(self.args.keep)

    def elsewhere_scene(self):
        self.scene = "elsewhere"
        m = self.machine()
        try:
            self.install(m, None)
            other = "kiro" if self.args.agent != "kiro" else "devin"
            told = m.run([m.exe, "answer", "no", "--agent", other])
            self.check("another tool passes a no on", "Written down." in told.out, told.out + told.err)
            self.quiet(m, "and this one is silent from then on")
        finally:
            m.close(self.args.keep)

    def broken_scene(self):
        self.scene = "broken"
        m = self.machine()
        try:
            script, _, _ = self.install(m, "yes", stop_at_part=2)
            parts = self.ledger(m, "SELECT part, parts, finished_at FROM first_readings")
            many = parts and parts[0]["parts"] > 1
            if not many:
                # One part is all there is: broken off while it is shown.
                m.close(self.args.keep)
                m = self.machine()
                script, _, _ = self.install(m, "yes", stop_at_part=1)
            before = {r["id"] for r in self.ledger(m, "SELECT id FROM insights")}
            crag = "~/.crag/bin/crag"
            on = Reads(self.args.agent, f"{crag} first-notes --agent {self.args.agent}")
            self.chat(m, "Run crag first-notes and do what it says.", on)
            first = re.search(r"First notes, part (\d+) of (\d+)", on.read[0]) if on.read else None
            want = "2" if many else "1"
            self.check(f"in another chat it goes on at part {want}", first and first[1] == want, on.read[:1])
            subjects = [r["subject"] for r in self.ledger(m, "SELECT subject FROM insights WHERE status = 'active'")]
            self.check(f"it ends with no note twice ({len(before)} before, {len(subjects)} now)", subjects and len(set(subjects)) == len(subjects), subjects)
            done = self.ledger(m, "SELECT finished_at FROM first_readings")
            self.check("and is finished", len(done) == 1 and done[0]["finished_at"], [tuple(d) for d in done])
        finally:
            m.close(self.args.keep)

    def silent(self, m, argv, env, most):
        """A program in a terminal nobody types in."""
        started, said = time.monotonic(), ""
        pid, fd = pty.fork()
        if pid == 0:
            os.chdir(m.project)
            os.execvpe(argv[0], argv, {**m.env, **env})
        while time.monotonic() - started < most:
            if select.select([fd], [], [], 0.5)[0]:
                try:
                    data = os.read(fd, 65536)
                except OSError:
                    break
                if not data:
                    break
                said += data.decode(errors="replace")
        took = time.monotonic() - started
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        os.waitpid(pid, 0)
        os.close(fd)
        return said, took

    def commands_scene(self):
        self.scene = "commands"
        me = self.args.agent
        m = self.h.Machine(self.args.crag, self.args.base, self.args.models, "emily")
        try:
            for path, text in self.tool.fresh.items():
                m.write(path, text)
            argv, _ = m.installer(None)
            ran = m.run(argv, timeout=90)
            self.check("crag is installed for it", ran.exit == 0 and "Ready." in ran.out, ran.tail(900))
            conn = sqlite3.connect(m.home / ".crag/engine.db", timeout=20)
            for n, (typed, told) in enumerate(OLD):
                at = datetime.now() - timedelta(days=3 * (n + 1))
                for seen, text, by, more in (("message", typed, "operator", 0), ("reply", told, None, 5)):
                    when = (at + timedelta(seconds=more)).isoformat() + "+00:00"
                    conn.execute("INSERT INTO observations (seen_at, folder, project, harness, session_id, seen, text, said_by) VALUES (?,?,?,?,?,?,?,?)", (when, str(m.project), "shop", me, f"old-{n}", seen, text, by))
            conn.commit()
            conn.close()

            def crag(*args, env=self.own()):
                ran = m.run([m.exe, *args], cwd=m.project, env=env)
                return ran.out + ran.err

            block = crag("answer", env={})
            self.check("its shell says nothing of it, or is not known, so it is asked for its name", "--agent <your name>" in block, block[-1200:])
            self.check("a line is given once, at the second thing typed", self.line_at_second(m), "it did not come, or it came again")
            def typed_yes():
                return m.terminal(f"{m.exe} first-notes --agent {me}", [("read them?", "yes")])

            told = crag("answer", "first-notes=yes", "--agent", me)
            if self.own():
                self.check("it passes a yes on", f"crag first-notes --agent {me}" in told, told)
            else:
                shown = crag("first-notes", "--agent", me)
                closed = "Nothing was written down about first notes" in told and "nothing is shown" in shown
                self.check("a shell that does not say its name gets nothing on its word", closed and "the person  >" not in shown, told + shown)
                typed = typed_yes()
                self.check("the person types the yes for it", "Agreed." in typed.out, typed.out[-900:])
                self.check("and who that was is not known", 'by = "not known"' in (m.home / ".crag/answers.toml").read_text(), "it says so")
            part = crag("first-notes", "--agent", me)
            script = Reads(me, "", "yes")
            file, text, save = script.notes(part, "1")
            Path(file).write_text(text, encoding="utf-8")
            crag("answer", "first-notes=no", "--agent", me)
            stopped = crag("first-notes", "save", "--agent", me) + crag("first-notes", "--agent", me)
            self.check("a no after it has begun stops it", (not self.own() or "nothing of this part is saved" in stopped and "nothing more is read" in stopped) and "the person  >" not in stopped and not self.ledger(m, "SELECT 1 FROM insights"), stopped)
            crag("answer", "first-notes=yes", "--agent", me) if self.own() else typed_yes()
            done = crag("first-notes", "save", "--agent", me)
            notes = self.ledger(m, "SELECT type, content FROM insights WHERE status = 'active'")
            self.check(f"it gets the part and saves {len(notes)} notes", len(notes) == 3 and all(n["type"] == "first-note" for n in notes) and "That was the last part." in done, part[-600:] + done)
            mcp = self.h.Mcp(m, [str(m.exe), "mcp"], {}, self.tool.client)
            self.check("nobody is told of it once it is written", LINE not in mcp.call("recall", {"query": "refunds"}), "it was")
            mcp.close()
            self.check("each says it is from a session of this tool", all(self.shown(me) + " session of" in n["content"] for n in notes), [n["content"] for n in notes])
            crag("first-notes", "undo", "--agent", me)
            self.check("one step takes them back", not self.ledger(m, "SELECT 1 FROM insights WHERE status = 'active'"), "some are left")
        finally:
            m.close(self.args.keep)

    def shown(self, agent):
        return next(a["name"] for a in json.loads(self.catalogue)["agents"] if a["id"] == agent)

    def line_at_second(self, m):
        """The hooks as the tool runs them, or for Cursor, none of whose hooks
        crag may speak in on this branch, its call of recall."""
        if self.args.agent == "cursor":
            mcp = self.h.Mcp(m, [str(m.exe), "mcp"], {}, self.tool.client)
            said = [mcp.call("recall", {"query": "refunds"}) for _ in range(2)]
            mcp.close()
            return LINE in said[0] and LINE not in said[1]
        s = self.h.Session(self.tool, m.home, m.project, "src/refunds.py", 1)
        said = []
        for text in ("Look at the refunds.", "And the footer?", "Thanks."):
            payload = self.tool.prompt(s, text)
            ran = m.run([m.exe, "hook", "prompt", "--harness", self.args.agent], stdin=json.dumps(payload), cwd=self.tool.hook_cwd(s), env=self.tool.env(s))
            said.append(ran.out)
        return [LINE in t for t in said] == [False, True, False]

    def people_scene(self):
        self.scene = "people"
        block, me = "FOR THE AGENT READING THIS", self.args.agent
        npx = Path(self.args.install_sh).absolute().parent / "npm/bin/crag.js"

        def answers(m):
            path = m.home / ".crag/answers.toml"
            return path.read_text() if path.exists() else ""

        def fresh(line=None, said=(), env=None):
            m = self.machine()
            argv, more = m.installer(None)
            line = line or " ".join(argv)
            return m, m.terminal(line, list(said), env={**more, **(env or {})})

        yes = [("Bring them in", "yes"), ("Write them", "yes")]
        m, ran = fresh(said=yes)
        try:
            self.check("a person at a terminal is asked both and says yes", len(ran.asked) == 2 and answers(m).count('by = "person at a terminal"') >= 2, f"{ran.asked}\n{ran.out[-1500:]}")
            self.check("and is told that nothing is read until they say so", "Nothing is read until you say so in the tool." in ran.out and block not in ran.out, ran.out[-1500:])
            self.check("the old sessions came in while they watched", self.ledger(m, "SELECT 1 FROM observations WHERE import_id IS NOT NULL"), ran.out[-900:])
            self.check("and no note was written", not self.ledger(m, "SELECT 1 FROM insights"), "one was")
            told = m.run([m.exe, "first-notes", "--agent", me], cwd=m.project, env=self.own())
            self.check("an agent that runs the command then gets the first part", "First notes, part 1 of" in told.out, told.out + told.err)
            other = "codex" if me != "codex" else "claude-code"
            refused = m.run([m.exe, "first-notes", "--sessions", me, "--agent", other], env=self.own(other))
            self.check("another tool may not read them on an agent's word", refused.exit != 0 and "only the person can say yes to it" in refused.err, refused.out + refused.err)
        finally:
            m.close(self.args.keep)
        m, ran = fresh(said=[("Bring them in", "no"), ("Write them", "yes")])
        try:
            self.check("without the old sessions there is nothing to ask about notes", len(ran.asked) == 1, ran.asked)
        finally:
            m.close(self.args.keep)
        m, ran = fresh(said=[("Bring them in", ""), ("type yes or no", ""), ("Write them", "maybe")])
        try:
            self.check("an empty line leaves both open", len(ran.asked) == 4 and "[put.history]" in answers(m) and "[put.first-notes]" in answers(m), f"{ran.asked}\n{answers(m)}")
            other = "codex" if me != "codex" else "claude-code"
            let = m.terminal(f"{m.exe} first-notes --sessions {me} --agent {other}", [("Let ", "yes")])
            got = m.run([m.exe, "first-notes", "--sessions", me, "--agent", other], cwd=m.project, env=self.own(other))
            self.check("a person at a terminal can let another tool read them", "may-read" in answers(m) and "too little" in got.out, let.out[-900:] + got.out + got.err)
        finally:
            m.close(self.args.keep)
        m = self.machine()
        try:
            m.installer(None)
            said, took = self.silent(m, [str(m.exe), "init"], {}, 300)
            self.check(f"a terminal nobody types in ends with the words for an agent ({took:.0f} s)", block in said and 100 < took < 240 and "[put.history]" in answers(m), said[-1200:])
            said, took = self.silent(m, [str(m.exe), "answer"], {"CLAUDECODE": "1"}, 60)
            self.check("an agent that holds a terminal is given them at once", block in said and took < 30, said[-1200:])
        finally:
            m.close(self.args.keep)
        m, ran = fresh(line="$HOME/.crag/bin/crag init | tee init.txt")
        try:
            self.check("`| tee` asks nobody and leaves it open", not ran.asked and block in ran.out and "[put.history]" in answers(m), ran.out[-900:])
            ran = m.terminal(f"node {npx} answer", yes)
            self.check("npx passes the terminal on", len(ran.asked) == 2, f"{ran.asked} {ran.out[-900:]}")
        finally:
            m.close(self.args.keep)
        m = self.machine()
        try:
            argv, env = m.installer(None)
            for name, more in (("a build machine", {"CI": "1"}), ("GitHub Actions", {"GITHUB_ACTIONS": "true"})):
                ran = m.run(argv, env={**env, **more}, timeout=90)
                self.check(f"{name} is asked nothing and nothing is kept", ran.exit == 0 and "This is a build machine" in ran.out and block not in ran.out and not answers(m), ran.tail(900) + answers(m))
            ran = m.run([*argv, "--no-import", "--no-first-notes", "--telemetry", "off"])
            again = m.run(argv)
            self.check("the flags decide ahead and nobody is asked", ran.exit == 0 and block not in ran.out + again.out and answers(m).count('by = "flag"') >= 2, ran.out[-900:] + again.out[-900:] + answers(m))
        finally:
            m.close(self.args.keep)

    def run(self, scenes):
        self.catalogue = self.h.subprocess.run([self.args.crag, "agents", "--json"], capture_output=True, text=True).stdout
        for scene in scenes:
            getattr(self, f"{scene}_scene")()
        if self.old:
            shutil.rmtree(self.old, ignore_errors=True)
        bad = [c for c in self.checks if not c["ok"]]
        print(f"{self.tool.name}: {len(self.checks) - len(bad)} of {len(self.checks)}  {json.dumps(self.facts)}")
        if self.args.json:
            Path(self.args.json).write_text(json.dumps({"agent": self.args.agent, "facts": self.facts, "checks": self.checks}, indent=2))
        return 1 if bad else 0


SCENES = ("facts", "yes", "no", "nothing", "elsewhere", "broken", "commands", "people")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("crag")
    p.add_argument("agent")
    p.add_argument("program")
    p.add_argument("--harness", default=str(Path(__file__).parent))
    p.add_argument("--install-sh")
    p.add_argument("--scene", action="append", choices=SCENES)
    p.add_argument("--base")
    p.add_argument("--models")
    p.add_argument("--json")
    p.add_argument("--keep", action="store_true")
    args = p.parse_args()
    args.crag = str(Path(args.crag).absolute())
    sys.path.insert(0, args.harness)
    import subprocess
    from types import SimpleNamespace

    import fake_model
    import machine
    import tools

    harness = SimpleNamespace(
        subprocess=subprocess,
        FakeModel=fake_model.FakeModel,
        main_request=fake_model.main_request,
        port_answers=machine.port_answers,
        Machine=machine.Machine,
        Mcp=machine.Mcp,
        Session=tools.Session,
        TOOLS=tools.TOOLS,
        REAL=tools.REAL,
    )
    # A tool either runs, or its commands and hooks are run for it.
    signed_out = args.agent in ("cursor", "kiro", "devin")
    scenes = args.scene or [s for s in SCENES if s != "people" and (s == "commands") == signed_out]
    sys.exit(Test(args, harness).run(scenes))


if __name__ == "__main__":
    main()
