"""A shared core whose computers do not agree on the date.

Everything is real: a server, and a program of its own for each computer, which has its own
folder, ledger and key. `faketime` gives one command another clock. A clock that is hours off
keeps nobody out. One that is days off is named, the others go on, and the team stays the one
it is: whoever makes it again for that has everybody let in again, at every sync.

    python clocks.py <crag, built for this system>

Linux, with `faketime` and `git`. It takes about a minute.
"""

import json
import os
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

CORE = "acme/backend"
ADMIN = "an admin token that is only for this run"
FIRST_KEY = "SELECT first FROM core_teams"


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Fail(Exception):
    pass


def check(what, ok, said=""):
    print(("ok     " if ok else "FAIL   ") + what, flush=True)
    if not ok:
        raise Fail(f"{what}\n{said}")


class Computer:
    def __init__(self, crag, root, name):
        self.crag, self.name = crag, name
        self.folder = root / name / "backend"
        self.folder.mkdir(parents=True)
        subprocess.run(["git", "init", "-q", str(self.folder)], check=True)
        self.ledger = root / name / "engine.db"
        self.env = dict(os.environ, HOME=str(root / name), CRAG_DB=str(self.ledger), CRAG_TELEMETRY="off")

    def run(self, *args, clock=None, may_fail=False):
        """Runs one command, under another clock when one is given, and gives what it said."""
        before = ["faketime", "-f", clock] if clock else []
        done = subprocess.run([*before, self.crag, *args], cwd=self.folder, env=self.env,
                              capture_output=True, text=True, timeout=120)
        if done.returncode and not may_fail:
            raise Fail(f"{self.name}: crag {' '.join(args)}: exit {done.returncode}\n{done.stdout}{done.stderr}")
        self.printed = done.stdout.strip()
        return " ".join((done.stdout + done.stderr).split())

    def core(self, command, *args, **how):
        return self.run("core", command, CORE, *args, **how)

    def sync(self, **how):
        return self.core("sync", **how)

    def save(self, story):
        """Saves a note on the subject `refunds` as an agent does, through the bridge and a daemon."""
        port = str(free_port())
        url = f"http://127.0.0.1:{port}"
        daemon = subprocess.Popen([self.crag, "daemon", "--db", str(self.ledger), "--port", port], cwd=self.folder,
                                  env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            wait_for(self.crag, url)
            note = {"story": story, "headline": story, "subject": "refunds"}
            calls = [{"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"clientInfo": {"name": "clocks"}}},
                     {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "save", "arguments": note}}]
            done = subprocess.run([self.crag, "mcp", "--url", url], cwd=self.folder, env=self.env, text=True,
                                  input="".join(json.dumps(call) + "\n" for call in calls), capture_output=True)
            if "Saved #" not in done.stdout:
                raise Fail(f"{self.name}: the note was not saved\n{done.stdout}{done.stderr}")
        finally:
            daemon.terminate()
            daemon.wait()

    def reads(self, words):
        check(f"{self.name} has {words!r}", words in self.core("show", "refunds"), self.printed)

    def first_key(self):
        conn = sqlite3.connect(self.ledger)
        try:
            return conn.execute(FIRST_KEY).fetchone()[0]
        finally:
            conn.close()


def wait_for(crag, url):
    for _ in range(150):
        if subprocess.run([crag, "serve-health", f"{url}/health"], capture_output=True).returncode == 0:
            return
        time.sleep(0.2)
    raise Fail(f"nothing answers at {url}")


def join(owner, other, clock=None):
    owner.core("invite", "--label", other.name)
    other.run("core", "join", owner.printed, clock=clock)
    other.run("core", "use", CORE)


def story(crag, root, url):
    names = ["emily", "sarah", "ben", "dan", "tom", "desktop", "amy"]
    emily, sarah, ben, dan, tom, desktop, amy = [Computer(crag, root, name) for name in names]
    emily.run("core", "new", CORE)
    emily.run("core", "use", CORE)
    emily.core("share", "--server", url, "--admin-token", ADMIN)
    join(emily, sarah)
    emily.save("Refunds take 30 days.")
    emily.sync(), sarah.sync()
    sarah.reads("30 days")

    print("Ben's clock is 30 hours ahead.")
    join(emily, ben, clock="+30h")
    said = emily.sync()
    check("he is let in", "could not" not in said, said)
    said = sarah.sync()
    check("nobody is left behind", "clock" not in said, said)
    ben.sync(clock="+30h")
    ben.reads("30 days")

    print("Dan's clock is 4 days ahead.")
    join(emily, dan, clock="+4d")
    said = emily.sync()
    check("Emily is told whose clock it is", "dan could not be let into the team: its clock" in said, said)
    emily.save("Refunds take 60 days.")
    emily.sync(), sarah.sync()
    sarah.reads("60 days")

    print("Sarah's clock is 4 days behind when Tom comes.")
    join(emily, tom)
    emily.sync()
    said = sarah.sync(clock="-4d", may_fail=True)
    check("she is told that it is the date", "because of the date" in said, said)
    emily.sync()
    said = sarah.sync()
    check("with the right date she goes on", "date" not in said, said)
    emily.save("Refunds take 90 days.")
    emily.sync(), sarah.sync(), tom.sync()
    sarah.reads("90 days"), tom.reads("90 days")

    print("Emily's own clock is 4 days behind, and her desktop lets Amy in.")
    emily.run("device", "add", "desktop")
    desktop.run("device", "join", emily.printed)
    desktop.run("core", "use", CORE)
    for owner in [emily, desktop, emily, desktop]:
        owner.sync()
    join(desktop, amy)
    desktop.sync()
    before = desktop.first_key()
    said = emily.sync(clock="-4d", may_fail=True)
    check("she is told that it is the date", "because of the date" in said, said)
    for owner in [desktop, emily, desktop, emily]:
        owner.sync()
    team = [emily.first_key(), desktop.first_key()]
    check("the team is the one it was", team == [before, before], f"{before} {team}")
    desktop.save("Refunds take 120 days.")
    desktop.sync(), emily.sync(), amy.sync()
    emily.reads("120 days"), amy.reads("120 days")
    for computer in [emily, desktop, sarah, ben, tom, amy]:
        computer.sync()
        computer.core("verify")


def main():
    crag = str(Path(sys.argv[1]).resolve())
    for needed in ["faketime", "git"]:
        if not shutil.which(needed):
            sys.exit(f"{needed} is not installed")
    root = Path(tempfile.mkdtemp(prefix="crag-clocks-"))
    port = str(free_port())
    env = dict(os.environ, HOME=str(root), CRAG_SERVE_ADMIN_TOKEN=ADMIN)
    server = subprocess.Popen([crag, "serve", "--data", str(root / "server"), "--port", port], env=env,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        url = f"http://127.0.0.1:{port}"
        wait_for(crag, url)
        story(crag, root, url)
    except Fail as why:
        sys.exit(f"\nFAIL: {why}")
    finally:
        server.terminate()
        server.wait()
        shutil.rmtree(root, ignore_errors=True)


main()
