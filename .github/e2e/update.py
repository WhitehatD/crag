"""crag keeps itself up to date, with real programs, a release served from here, and agents that go on
using crag all the while.

It builds crag twice, as 1.2.0 and as 1.2.1, for keys made for this run. Then, each on a computer of
its own:

  - a day: crag looks by itself, waits for the next look, and puts the new one in while hooks run one
    after the other and a session is open. None of them fails, and the session goes on
  - releases that must not get in: one signature, a changed program, one that does not start, one
    that says it is another, one that was taken back
  - a ledger that has to change: a copy from before stays, and the notes do
  - the way back, and staying on a version
  - cut off: killed at any moment, and two at once. What is there is a whole crag each time
  - nobody is asked where nobody should be: on a build machine, after `off`, in a pause, offline
  - on Windows no window opens for any of it

    python update.py [name of a part]...

Needs cargo and ssh-keygen. Python's own library only. It takes some minutes, most of them cargo's.
"""

import hashlib
import http.server
import json
import os
import random
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import closing
from datetime import datetime, timedelta, timezone
from pathlib import Path

from privacy import NOT_OURS, check, failed

ROOT = Path(__file__).resolve().parents[2]
END = ".exe" if os.name == "nt" else ""
TARGET = "a-computer-of-a-test"
OLD, NEW = "1.2.0", "1.2.1"
FLAGS = {"creationflags": subprocess.CREATE_NO_WINDOW} if os.name == "nt" else {}
WAITS = 180


# --- What there is to fetch


def frame(data):
    """A zstd file with `data` in it as it is: packed by nobody, and as good as any other. It asks
    for 8 MB of memory to unpack, as `zstd -19` does."""
    out = bytearray(b"\x28\xb5\x2f\xfd\x80\x68" + len(data).to_bytes(4, "little"))
    for at in range(0, max(len(data), 1), 1 << 17):
        block = data[at:at + (1 << 17)]
        is_last = at + (1 << 17) >= len(data)
        out += (len(block) << 3 | is_last).to_bytes(3, "little") + block
    return bytes(out)


class Releases:
    """What GitHub serves, and what it was asked for."""

    def __init__(self, keys):
        self.keys, self.files, self.asked = keys, {}, []
        outer = self

        class Site(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                outer.asked.append(self.path)
                body = outer.files.get(self.path)
                self.send_response(200 if body is not None else 404)
                self.send_header("Content-Length", str(len(body or b"")))
                self.end_headers()
                try:
                    self.wfile.write(body or b"")
                except OSError:
                    pass

            def log_message(self, *_):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Site)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server.server_port}"

    def put(self, version, program, by=("owner", "spare"), change=None):
        """A release, out as the newest."""
        packed, file = frame(program), f"crag-v{version}-{TARGET}.zst"
        said = {"file": file, "size": len(packed), "sha256": hashlib.sha256(packed).hexdigest(),
                "program_size": len(program), "program_sha256": hashlib.sha256(program).hexdigest()}
        text = json.dumps({"format": 1, "version": version, "from": OLD, "programs": {TARGET: said}}).encode()
        at = f"/download/v{version}"
        self.files[f"{at}/update.json"] = self.files["/latest/download/update.json"] = text
        self.files[f"{at}/update.json.sig"] = b"".join(sign(self.keys / k, text) for k in by)
        self.files[f"{at}/{file}"] = change(packed) if change else packed


def sign(key, text):
    p = subprocess.run(["ssh-keygen", "-q", "-Y", "sign", "-n", "update@crag.sh", "-O", "hashalg=sha256", "-f", str(key)],
                       input=text, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True, **FLAGS)
    return p.stdout


# --- A computer


class Machine:
    """A home with crag in it where an installer puts it, and Claude Code and Codex set up."""

    def __init__(self, name, program, releases):
        self.home = Path(tempfile.mkdtemp(prefix=f"crag-update-{name}-")).resolve()
        self.own = self.home / ".crag"
        self.crag = self.own / "bin" / f"crag{END}"
        self.crag.parent.mkdir(parents=True)
        shutil.copy2(program, self.crag)
        for folder in (".claude", ".codex", "work"):
            (self.home / folder).mkdir()
        self.releases = releases
        self.env = {k: v for k, v in os.environ.items() if not k.startswith(NOT_OURS)}
        self.env |= {"HOME": str(self.home), "USERPROFILE": str(self.home), "CRAG_RELEASES": releases.url,
                     "CRAG_TELEMETRY_URL": "http://127.0.0.1:9"}
        self.n = 0
        code, said = self.run("init", "--telemetry", "off", "--no-import")
        check(f"{name}: crag is set up", code == 0, said)

    def run(self, *args, given=None, env=None):
        p = subprocess.run([str(self.crag), *args], input=given, env=self.env | (env or {}), cwd=self.home / "work",
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8", timeout=600, **FLAGS)
        return p.returncode, p.stdout

    def version(self):
        return self.run("--version")[1].strip().removeprefix("crag ")

    def prompt(self, text="what is the lamp's number", session="one"):
        return self.run("hook", "prompt", "--harness", "claude-code", given=json.dumps(
            {"session_id": session, "cwd": str(self.home / "work"), "prompt": text}))

    @property
    def state_file(self):
        return self.own / "update" / "state.json"

    def state(self):
        try:
            return json.loads(self.state_file.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}

    def a_day_passes(self):
        """As if the last look was yesterday, and the last run in the background too."""
        before = (datetime.now(timezone.utc) - timedelta(days=1, minutes=5)).strftime("%Y-%m-%dT%H:%M:%S.000000+00:00")
        state = self.state() | {"looked_at": before, "tried_at": before}
        self.state_file.parent.mkdir(exist_ok=True)
        self.state_file.write_text(json.dumps(state), encoding="utf-8")
        with closing(sqlite3.connect(self.own / "engine.db", timeout=60)) as db, db:
            db.execute("DELETE FROM jobs_done WHERE name IN ('reports')")
        os.utime(self.own / "engine.db-tidy", (0, 0))

    def until(self, what):
        """Waits for something the background does."""
        end = time.monotonic() + WAITS
        while not (done := what()) and time.monotonic() < end:
            time.sleep(0.2)
        return done

    def goes_on_until(self, what):
        """The same while a session goes on. A run in the background that is at something else has
        to end first, and then the next prompt starts another one."""
        def once():
            os.utime(self.own / "engine.db-tidy", (0, 0))
            self.prompt()
            time.sleep(0.5)
            return what()

        return self.until(once)

    def looks(self):
        """A session has the background look, and it is waited for."""
        self.a_day_passes()
        was = self.state()
        looked = self.goes_on_until(lambda: self.state().get("looked_at") not in (None, was.get("looked_at")))
        # It holds this for as long as it is at work.
        return looked and self.until(lambda: free(self.own / "update" / "looking"))

    def bridge(self):
        return Bridge(self)

    def notes(self):
        with closing(sqlite3.connect(self.own / "engine.db", timeout=60)) as db:
            return db.execute("SELECT count(*) FROM insights").fetchone()[0]

    def beside(self):
        return sorted(f.name for f in self.crag.parent.iterdir() if f != self.crag)


def free(path):
    """Whether nobody holds the lock on this file."""
    with open(path, "r+b") as f:
        try:
            if os.name == "nt":
                import msvcrt
                msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)
                msvcrt.locking(f.fileno(), msvcrt.LK_UNLCK, 1)
            else:
                import fcntl
                fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError:
            return False
    return True


class Bridge:
    """A session of an agent that is open, with the crag it began with."""

    def __init__(self, machine):
        self.p = subprocess.Popen([str(machine.crag), "mcp"], env=machine.env, cwd=machine.home / "work", stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, encoding="utf-8", **FLAGS)
        self.n = 0
        self.says = self.ask("initialize", {"clientInfo": {"name": "claude-code"}, "capabilities": {}})["serverInfo"]["version"]

    def ask(self, method, params):
        self.n += 1
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params}) + "\n")
        self.p.stdin.flush()
        return json.loads(self.p.stdout.readline())["result"]

    def call(self, tool, **arguments):
        said = self.ask("tools/call", {"name": tool, "arguments": arguments})
        return not said.get("isError"), said["content"][0]["text"]

    def save(self, what, story):
        return self.call("save", headline=what, story=story, subject=what.replace(" ", "."), project="work")

    def finds(self, query, word):
        ok, said = self.call("recall", query=query, project="work")
        return ok and word in said

    def end(self):
        self.p.stdin.close()
        self.p.wait(60)


# --- The parts


def a_day(new, old, releases):
    m = Machine("day", old, releases)
    releases.asked.clear()
    session = m.bridge()
    check("the session runs the old one", session.says == OLD, session.says)
    ok, said = session.save("lamp number", "When the lamp is asked about: its number is 4711.")
    check("a note is saved", ok, said)
    releases.put(NEW, new)
    check("the first use begins the day", m.goes_on_until(lambda: m.state().get("looked_at")), m.state())
    time.sleep(1)
    check("and asks nobody", not releases.asked, releases.asked)

    check("a day later it looks", m.looks(), m.state())
    check("the new one waits", m.state().get("waits") == NEW and m.version() == OLD, m.state())
    code, said = m.run("status")
    check("status says so", f"crag {NEW} is out. It goes in tomorrow" in said, said)
    asked = len(releases.asked)
    for _ in range(3):
        m.prompt()
    time.sleep(1)
    check("the same day it does not look again", len(releases.asked) == asked, releases.asked)

    # Hooks run one after the other, from three agents, while it is put in.
    wrong, runs, done = [], [0], threading.Event()

    def hooks(n):
        while not done.is_set():
            try:
                code, said = m.prompt(session=f"s{n}")
                if code != 0:
                    wrong.append(said)
            except OSError as e:
                wrong.append(repr(e))
            runs[0] += 1

    agents = [threading.Thread(target=hooks, args=(n,)) for n in range(3)]
    for a in agents:
        a.start()
    looked = m.looks()
    done.set()
    for a in agents:
        a.join()
    check("the day after it goes in", looked and m.version() == NEW, m.state())
    check(f"none of {runs[0]} hooks failed meanwhile", runs[0] > 5 and not wrong, wrong[:3])
    check("the one before is beside it, and nothing else", m.beside() == [f"crag{END}.old-{OLD}"], m.beside())
    u = m.state().get("updated", {})
    check("it is written down", (u.get("from"), u.get("to")) == (OLD, NEW), m.state())
    check("status says so too", f"{NEW} since" in m.run("status")[1])

    # The session that was open has the old one still, on a ledger the new one uses as well.
    ok, said = session.save("rope length", "When the rope is asked about: it is 30 metres long.")
    check("the session that was open goes on saving", ok, said)
    check("and finding", session.finds("what is the lamp's number", "4711"))
    other = m.bridge()
    check("a new session has the new one", other.says == NEW, other.says)
    check("and finds what the old one saved after it", other.finds("how long is the rope", "30 metres"))
    ok, said = other.save("bell colour", "When the bell is asked about: it is green.")
    check("the old one finds what the new one saved", ok and session.finds("which colour has the bell", "green"), said)
    # What an old session starts in the background is the crag that is there now.
    os.utime(m.own / "engine.db-tidy", (0, 0))
    session.save("oar length", "When the oar is asked about: it is 12 feet long.")
    check("the old session still starts the work in the background",
          m.until(lambda: os.path.getmtime(m.own / "engine.db-tidy") > time.time() - 60))
    session.end()
    other.end()
    hooks_file = (m.home / ".claude" / "settings.json").read_text(encoding="utf-8")
    check("the agents start the same path as before", hooks_file.count("hook prompt") == 1, hooks_file)


def not_this_one(new, old, releases):
    m = Machine("not", old, releases)
    garbage = b"MZ this is no program" if os.name == "nt" else b"\x7fELF this is no program"
    flip = lambda packed: packed[:5000] + bytes([packed[5000] ^ 1]) + packed[5001:]
    broken = [
        ("signed once", new, dict(by=("owner",)), "2 of 3 are needed"),
        ("signed twice with one key", new, dict(by=("owner", "owner")), "2 of 3 are needed"),
        ("signed by somebody else", new, dict(by=("owner", "other")), "2 of 3 are needed"),
        ("changed on the way", new, dict(change=flip), "not the file that was signed"),
        ("cut short", new, dict(change=lambda p: p[:-1000]), ""),
        ("no program", garbage, {}, ""),
        ("another version than it says", old.read_bytes(), {}, f"it says it is {OLD}"),
    ]
    if os.name != "nt":
        broken += [
            ("ends at once", b"#!/bin/sh\nexit 3\n", {}, "ended with"),
            ("says it is right and does nothing else", b"#!/bin/sh\n[ \"$1\" = --version ] && echo crag 1.3.7 && exit\necho it has no legs >&2; exit 1\n", {}, "it has no legs"),
        ]
    for n, (what, program, how, why) in enumerate(broken, 1):
        version = f"1.3.{n}" if "1.3.7" not in str(program[:80]) else "1.3.7"
        if what.startswith("says it is right"):
            version = "1.3.7"
            releases.files.clear()
        releases.put(version, program, **how)
        code, said = m.run("update")
        check(f"{what}: by hand it says why", code != 0 and why in said, said)
        check(f"{what}: the old one is there, and nothing beside it", m.version() == OLD and not m.beside(), m.beside())
        check(f"{what}: by itself too", m.looks() and m.looks() and m.version() == OLD and not m.beside(), m.state())
        says = m.run("status")[1]
        check(f"{what}: status says so", f"crag {version}" in says and "not" in says and why in says, says)
        fetched = lambda since: len([a for a in releases.asked[since:] if a.endswith(".zst")])
        for _ in range(2):
            m.looks()
        asked = len(releases.asked)
        m.looks()
        check(f"{what}: after three days it is not fetched any more", fetched(asked) == 0, releases.asked[asked:])
    releases.files.clear()
    releases.put(NEW, new)
    m.looks()
    check("a good one waits", m.state().get("waits") == NEW, m.state())
    del releases.files[f"/download/v{NEW}/update.json.sig"]
    m.looks()
    check("taken back while it waited, it does not go in", m.version() == OLD, m.state())
    releases.put("1.1.9", new)
    code, said = m.run("update")
    check("an older one is none", code == 0 and "is the newest there is" in said and m.version() == OLD, said)


def older_ledger(new, old, releases):
    m = Machine("ledger", old, releases)
    session = m.bridge()
    for n in range(20):
        session.save(f"note {n}", f"When shelf {n} is asked about: it holds {n * 7} jars.")
    # A table the new one brings along: here it is taken away, and the old one never looks.
    with closing(sqlite3.connect(m.own / "engine.db", timeout=60)) as db, db:
        db.executescript("DROP TABLE server_mark; DELETE FROM migrations_run WHERE name = 'server_mark';"
                         if db.execute("SELECT 1 FROM sqlite_master WHERE name = 'server_mark'").fetchone() else
                         "DELETE FROM migrations_run WHERE name = 'server_mark';")
    releases.put(NEW, new)
    notes = m.notes()
    code, said = m.run("update")
    check("it goes in over an older ledger", code == 0 and m.version() == NEW, said)
    copy = m.own / "update" / f"ledger-before-{NEW}.db"
    check("a copy from before is kept", copy.exists(), list((m.own / "update").iterdir()))
    with closing(sqlite3.connect(copy)) as db:
        had = db.execute("SELECT count(*) FROM insights").fetchone()[0]
        names = {n for (n,) in db.execute("SELECT name FROM migrations_run")}
    check("with every note, as it was", had == notes and "server_mark" not in names, (had, notes))
    with closing(sqlite3.connect(m.own / "engine.db", timeout=60)) as db:
        names = {n for (n,) in db.execute("SELECT name FROM migrations_run")}
    check("the ledger is up to date, with every note", "server_mark" in names and m.notes() == notes)
    ok, said = session.save("after", "When the cellar is asked about: it is dry.")
    check("the session from before goes on", ok and session.finds("what does shelf 3 hold", "21 jars"), said)
    session.end()
    code, said = m.run("update", "back")
    check("the way back says where the copy is", code == 0 and copy.name in said and m.version() == OLD, said)
    later = m.bridge()
    check("and the one before goes on with the ledger", later.says == OLD and later.finds("how is the cellar", "dry"))
    later.end()


def staying(new, old, releases):
    m = Machine("stays", old, releases)
    releases.put(NEW, new)
    code, said = m.run("update", "check")
    check("check only looks", code == 0 and f"crag {NEW} is out, signed by" in said and m.version() == OLD, said)
    code, said = m.run("update")
    check("by hand it goes in now", code == 0 and f"crag {NEW} is in place" in said and m.version() == NEW, said)
    code, said = m.run("update", "back")
    check("back is the one before", code == 0 and m.version() == OLD, said)
    for env, why in (({}, "the version before was put back"), ({"CI": "1"}, "CI is set"), ({"CRAG_NO_UPDATE": "1"}, "CRAG_NO_UPDATE is set")):
        if env:
            m.run("update", "on")
        m.a_day_passes()
        releases.asked.clear()
        m.env |= env
        m.prompt()
        time.sleep(4)
        check(f"nobody is asked: {why}", not releases.asked and why in m.run("status")[1], releases.asked)
        for name in env:
            del m.env[name]
    m.run("update", "on")
    m.run("pause", "1h")
    m.a_day_passes()
    m.prompt()
    m.run("tidy")
    time.sleep(2)
    check("nor in a pause", not releases.asked, releases.asked)
    m.run("resume")
    check("on again, it looks", m.looks() and releases.asked)
    # A crag that cannot do its work asks for the next one all the same.
    m.a_day_passes()
    was = m.state().get("looked_at")
    with closing(sqlite3.connect(m.own / "engine.db", timeout=60, isolation_level=None)) as db:
        db.execute("BEGIN IMMEDIATE")
        m.run("tidy")
        looked = m.until(lambda: m.state().get("looked_at") != was)
        db.execute("ROLLBACK")
    check("also while the ledger is not to be had", looked, m.state())
    # A computer that installed one version by its number, from a mirror.
    m = Machine("pinned", old, releases)
    del m.env["CRAG_RELEASES"]
    m.run("update", "--installed", env={"CRAG_VERSION": f"v{OLD}", "CRAG_RELEASES": releases.url})
    check("one installed by its number stays", "asked for when crag was installed" in m.run("status")[1])
    code, said = m.run("update", "check")
    check("and knows the mirror it came from", code == 0 and NEW in said, said)


def offline(new, old, releases):
    m = Machine("offline", old, releases)
    m.env["CRAG_RELEASES"] = "http://127.0.0.1:9"
    m.goes_on_until(lambda: m.state().get("looked_at"))
    m.a_day_passes()
    began = time.monotonic()
    code, said = m.prompt()
    took = time.monotonic() - began
    check("a prompt says nothing of it, and does not wait", code == 0 and "update" not in said and took < 10, (took, said))
    check("status does", m.goes_on_until(lambda: m.state().get("said")) and "cannot be reached" in m.run("status")[1], m.state())
    code, said = m.run("update")
    check("and so does crag update", code != 0 and "cannot be reached" in said, said)


def cut_off(new, old, releases):
    m = Machine("cut", old, releases)
    session = m.bridge()
    session.save("lamp number", "When the lamp is asked about: its number is 4711.")
    session.end()
    releases.put(NEW, new)
    whole = {hashlib.sha256(old.read_bytes()).hexdigest(), hashlib.sha256(new).hexdigest()}
    random.seed(7)
    wrong, cut = [], 0
    for n in range(12):
        p = subprocess.Popen([str(m.crag), "update"], env=m.env, cwd=m.home, stdin=subprocess.DEVNULL,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=os.name != "nt", **FLAGS)
        try:
            p.wait(random.uniform(0.05, 2.5))
        except subprocess.TimeoutExpired:
            cut += 1
            # With everything it started.
            if os.name == "nt":
                subprocess.run(["taskkill", "/F", "/T", "/PID", str(p.pid)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, **FLAGS)
            else:
                os.killpg(p.pid, 9)
            p.wait()
        if hashlib.sha256(m.crag.read_bytes()).hexdigest() not in whole:
            wrong.append(f"{n}: not a whole crag")
        code, said = m.prompt()
        if code != 0:
            wrong.append(f"{n}: {said}")
        if m.version() == NEW:
            m.run("update", "back")
    check(f"killed {cut} times of 12, a whole crag is there each time", cut > 0 and not wrong, wrong)
    # Two at once, by hand.
    both = [subprocess.Popen([str(m.crag), "update"], env=m.env, cwd=m.home, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                             stderr=subprocess.STDOUT, text=True, encoding="utf-8", **FLAGS) for _ in range(2)]
    said = [p.communicate(timeout=300)[0] for p in both]
    codes = sorted(p.returncode for p in both)
    check("of two at once one puts it in, and the other says so or finds it done", codes[0] == 0 and m.version() == NEW, said)
    b = m.bridge()
    check("the note is there after all of it", b.finds("what is the lamp's number", "4711"))
    b.end()
    left = [f for f in m.beside() if "new" in f]
    check("nothing of what was cut off is left", not left, left)


def the_owner(new, old, releases):
    """tools/release/let_out.py, with something that answers like gh."""
    sys.path.insert(0, str(ROOT / "tools" / "release"))
    import keys
    import let_out

    folder = Path(tempfile.mkdtemp(prefix="crag-update-owner-"))
    releases.put(NEW, new, by=())
    at, out = f"/download/v{NEW}/", {}
    for path, body in releases.files.items():
        if path.startswith(at) and body:
            out[path.removeprefix(at)] = body
    did = []

    def gh(*args, ok=True):
        did.append(args)
        if args[:2] == ("release", "view"):
            return json.dumps({"isDraft": False, "isPrerelease": False, "tagName": f"v{NEW}", "assets": [{"name": n} for n in out]})
        if args[:2] == ("release", "download"):
            for name, body in out.items():
                (Path(args[args.index("--dir") + 1]) / name).write_bytes(body)
        if args[:2] == ("release", "upload"):
            out[Path(args[3]).name] = Path(args[3]).read_bytes()
        if args[:2] == ("release", "delete-asset"):
            del out[args[3]]
        return ""

    let_out.gh, let_out.before_it = gh, lambda *_: (f"v{OLD}", str(old))
    tag = f"v{NEW}"
    owner, spare, other = (str(releases.keys / k) for k in ("owner", "spare", "other"))

    def stopped(*with_, ask=lambda _: NEW):
        try:
            let_out.let_out(tag, *with_, None, ask=ask)
        except SystemExit as why:
            return str(why)
        return ""

    check("without GitHub's signature one key is not enough", "both of your keys" in stopped([owner], True))
    check("with gh alone saying yes it is not either", "does not" in stopped([owner], False))
    check("a word that is not the version signs nothing", "nothing was signed" in stopped([owner, spare], True, ask=lambda _: "yes") and len(out) == 2, list(out))
    check("a key nobody knows is found out before anything is sent", "Nothing was sent" in stopped([owner, other], True) and len(out) == 2, list(out))
    said = stopped([owner, spare], True)
    check("the two of them let it out, and the crag before goes to it", not said and let_out.SIGNATURE in out, said)
    check("once", "signed already" in stopped([owner, spare], True))
    let_out.take_back(tag)
    check("and take it back", let_out.SIGNATURE not in out)

    # A key without a passphrase is not kept, and none is made in the repository.
    for name in ("owner", "spare"):
        (folder / f"{name}.pub").write_text("# none yet\n")
    for where, more, why in ((folder / "bare", ("-N", ""), "without a passphrase"), (ROOT / "key", ("-N", "a long one"), "not in the repository")):
        try:
            keys.make("owner", str(where), False, trust=str(folder), more=more)
            said = ""
        except SystemExit as e:
            said = str(e)
        check(f"no key {why}", why in said and not where.exists() and (folder / "owner.pub").read_text().startswith("#"), said)
    keys.make("owner", str(folder / "good"), False, trust=str(folder), more=("-N", "a long one"))
    check("one with a passphrase is, and its public half is where crag reads it", (folder / "owner.pub").read_text().startswith("ssh-ed25519 "))


PARTS = {"owner": the_owner, "day": a_day, "not": not_this_one, "ledger": older_ledger, "stays": staying, "offline": offline, "cut": cut_off}


def made_at():
    """Where cargo puts crag."""
    return Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "debug" / f"crag{END}"


def built(version, keys, folder):
    """crag as a release makes it, but for the keys and the version."""
    env = os.environ | {"CRAG_TEST_VERSION": version, "CRAG_TEST_KEYS": keys, "CRAG_RELEASE_TARGET": TARGET}
    subprocess.run(["cargo", "build", "-q", "-p", "crag", "--locked"], cwd=ROOT, env=env, check=True)
    to = folder / f"crag-{version}{END}"
    shutil.copy2(made_at(), to)
    if sys.platform == "linux" and shutil.which("strip"):
        # What a debugger wants is nine tenths of it there.
        subprocess.run(["strip", str(to)], check=True)
    return to


def main():
    keys = Path(tempfile.mkdtemp(prefix="crag-update-keys-"))
    for k in ("owner", "spare", "other"):
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", k, "-f", str(keys / k)], check=True, **FLAGS)
    public = ",".join((keys / f"{k}.pub").read_text().strip() for k in ("owner", "spare"))
    # Whoever built crag before this finds that one again, and not one that believes other keys.
    before = keys / "before"
    if made_at().exists():
        shutil.copy2(made_at(), before)
    try:
        old, new = built(OLD, public, keys), built(NEW, public, keys)
    finally:
        made_at().unlink(missing_ok=True)
        if before.exists():
            shutil.copy2(before, made_at())
    watch = None
    if os.name == "nt":
        from nothing_shows import Windows
        watch = Windows()
        time.sleep(0.5)
    names = sys.argv[1:] or list(PARTS)
    for name in names:
        print(f"\n{name}", flush=True)
        PARTS[name](new.read_bytes(), old, Releases(keys))
        if watch:
            seen = watch.takes()
            check(f"{name}: no window opened", not seen, seen)
    print(f"\n{len(failed)} failed" if failed else "\nall is well", flush=True)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
