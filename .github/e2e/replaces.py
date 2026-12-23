"""A note that says it replaces another one, in every way a note gets into a memory.

The tables of versions before 1.1 leave a memory minutes after it is made, and one that
comes from crag 1.0 once it is packed. So each case runs in a memory that has lost them:
saved there, said later of two notes that are there, received by a sync, and brought in
from a file. Everything is real: a server, and a program of its own for each computer.

    python replaces.py <crag, built for this system> [<crag 1.0.8>]

With the older program one more memory is made by it, moved and packed. Linux, with `git`.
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


def check(what, ok, said=""):
    print(("ok     " if ok else "FAIL   ") + what, flush=True)
    if not ok:
        sys.exit(f"{what}\n{said}")


class Computer:
    def __init__(self, crag, root, name):
        self.crag, self.name = crag, name
        self.home = root / name
        self.folder = self.home / "backend"
        self.folder.mkdir(parents=True)
        subprocess.run(["git", "init", "-q", str(self.folder)], check=True)
        self.ledger = self.home / ".crag" / "engine.db"
        self.ledger.parent.mkdir()
        self.env = dict(os.environ, HOME=str(self.home), CRAG_DB=str(self.ledger), CRAG_TELEMETRY="off", CI="true")

    def run(self, *args, crag=None):
        done = subprocess.run([crag or self.crag, *args], cwd=self.folder, env=self.env, capture_output=True,
                              text=True, timeout=300)
        if done.returncode:
            sys.exit(f"FAIL   {self.name}: crag {' '.join(args)}: exit {done.returncode}\n{done.stdout}{done.stderr}")
        return done.stdout.strip()

    def call(self, tool, crag=None, **given):
        calls = [{"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"clientInfo": {"name": "replaces"}}},
                 {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": given}}]
        done = subprocess.run([crag or self.crag, "mcp"], cwd=self.folder, env=self.env, capture_output=True,
                              text=True, input="".join(json.dumps(call) + "\n" for call in calls), timeout=60)
        for line in done.stdout.splitlines():
            answer = json.loads(line)
            if answer.get("id") == 1:
                return answer["result"]["content"][0]["text"]
        sys.exit(f"FAIL   {self.name}: {tool} did not answer\n{done.stdout}{done.stderr}")

    def save(self, story, subject, replaces=None, crag=None):
        refs = [{"note": replaces, "rel": "replaces"}] if replaces else []
        said = self.call("save", crag, story=story, headline=story, subject=subject, refs=refs)
        check(f"{self.name} saves {story!r}", said.startswith("Saved #"), said)
        return int(said.split("#")[1].split()[0].rstrip("."))

    def ask(self, sql, *given):
        conn = sqlite3.connect(self.ledger)
        try:
            return conn.execute(sql, given).fetchall()
        finally:
            conn.close()

    def packed(self):
        """Waits until the tables of older versions are gone."""
        self.run("index")
        for _ in range(120):
            if not self.ask("SELECT 1 FROM sqlite_master WHERE name = 'checks'"):
                check(f"{self.name} has a memory without the old tables", True)
                return
            time.sleep(0.5)
        check(f"{self.name} has a memory without the old tables", False, self.run("status"))

    def stands(self, story, status):
        found = self.ask("SELECT status FROM insights WHERE content LIKE ?", f"%{story}%")
        check(f"{self.name}: {story!r} is {status}", found == [(status,)], str(found))


def both_ways(at, old):
    """`old` is replaced by a new note, and then one note by another that is there."""
    at.save("The port is 4002.", "address", replaces=old)
    a, b = at.save("The kettle is blue.", "kettle"), at.save("The kettle is red.", "tea")
    said = at.call("save", note=b, refs=[{"note": a, "rel": "replaces"}])
    check(f"{at.name} says it of two notes that are there", "no such table" not in said and "rror" not in said, said)
    at.stands("The port is 4001.", "superseded"), at.stands("The port is 4002.", "active")
    at.stands("The kettle is blue.", "superseded")


def story(crag, old_crag, root, url):
    emily, josh, sam = [Computer(crag, root, name) for name in ["emily", "josh", "sam"]]
    emily.run("core", "new", CORE), emily.run("core", "use", CORE)
    emily.run("core", "share", CORE, "--server", url, "--admin-token", ADMIN)
    josh.run("core", "join", emily.run("core", "invite", CORE, "--label", "josh")), josh.run("core", "use", CORE)
    emily.packed(), josh.packed(), sam.packed()

    first = emily.save("The port is 4001.", "port")
    for one in [emily, josh]:
        one.run("core", "sync", CORE)
    both_ways(emily, first)
    emily.save("The tea is green.", "tea.kind")
    time.sleep(12)  # a note waits so long for the session it was saved in
    for one in [emily, josh]:
        said = one.run("core", "sync", CORE)
        check(f"{one.name} syncs", "no such table" not in said, said)
    josh.stands("The port is 4001.", "superseded"), josh.stands("The port is 4002.", "active")
    josh.stands("The kettle is blue.", "superseded"), josh.stands("The tea is green.", "active")
    josh.run("core", "verify")

    file = str(root / "core.crag")
    emily.run("core", "export", CORE, file)
    sam.run("core", "import", file)
    sam.stands("The port is 4001.", "superseded"), sam.stands("The tea is green.", "active")
    sam.run("core", "verify")

    if old_crag:
        lea = Computer(crag, root, "lea")
        lea.run("init", "--no-service", crag=old_crag)
        daemon = subprocess.Popen([old_crag, "daemon"], env=lea.env, cwd=lea.folder,
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            time.sleep(12)
            old = lea.save("The port is 4001.", "port", crag=old_crag)
        finally:
            daemon.terminate()
            daemon.wait()
        lea.run("init", "--no-import")
        lea.packed()
        both_ways(lea, old)
        lea.run("core", "verify")


def main():
    crag = str(Path(sys.argv[1]).resolve())
    old_crag = str(Path(sys.argv[2]).resolve()) if len(sys.argv) > 2 else None
    root = Path(tempfile.mkdtemp(prefix="crag-replaces-"))
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = str(s.getsockname()[1])
    env = dict(os.environ, HOME=str(root), CRAG_SERVE_ADMIN_TOKEN=ADMIN)
    server = subprocess.Popen([crag, "serve", "--data", str(root / "server"), "--port", port], env=env,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        url = f"http://127.0.0.1:{port}"
        for _ in range(150):
            if subprocess.run([crag, "serve-health", f"{url}/health"], capture_output=True).returncode == 0:
                break
            time.sleep(0.2)
        story(crag, old_crag, root, url)
    finally:
        server.terminate()
        server.wait()
        shutil.rmtree(root, ignore_errors=True)
    print("a note that replaces another is saved, sent, received and brought in")


main()
