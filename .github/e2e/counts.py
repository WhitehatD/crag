"""Usage counts leave this computer only after a yes, and once a day.

The real program runs in empty home folders, with a server of our own in place
of crag's. Each daemon has a finished day with counts to report, and is watched
past its first look, which comes a minute after it starts:

  - the answer is no, and the computer is linked to an account
  - nobody has answered yet
  - the answer is yes, but DO_NOT_TRACK is set
  - an earlier version turned the counts on without asking
  - the answer is yes: one report, and nothing more when the daemon starts again
  - the answer is yes on a linked computer: the account gets the report, and
    nobody else does

Then a person and an agent run it at a terminal (not on Windows, which has no
pty for Python).

    python counts.py <crag>

Standard library only. Takes about two and a half minutes.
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
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

# The daemon's first look at whether a report is due comes after 60 s.
WATCH = 75
YESTERDAY = (datetime.now(timezone.utc) - timedelta(days=1)).strftime("%Y-%m-%d")
NOT_OURS = ("CRAG_", "DO_NOT_TRACK", "CI", "GITHUB_ACTIONS", "BUILD_BUILDID", "GITLAB_CI")
failed = []


def check(what, ok, more=""):
    print(f"{'ok  ' if ok else 'FAIL'} {what}{'' if ok or not more else ': ' + str(more)}", flush=True)
    if not ok:
        failed.append(what)


class Listener:
    """In place of crag's servers. Keeps every request it gets."""

    def __init__(self):
        got = self.got = []

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
                got.append((self.path, self.headers.get("Authorization"), json.loads(body or b"null")))
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(b'{"ok": true}')

            def log_message(self, *_):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def paths(self):
        return [path for path, _, _ in self.got]


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Computer:
    def __init__(self, crag, root, name, linked=False, **more):
        self.crag = crag
        self.name = name
        self.home = root / name
        (self.home / ".crag").mkdir(parents=True)
        self.db = self.home / ".crag" / "engine.db"
        self.server = Listener()
        env = {k: v for k, v in os.environ.items() if not k.startswith(NOT_OURS)}
        # A file where the search model's folder would be: nothing is downloaded.
        no_models = self.home / "no-models"
        no_models.write_text("")
        self.env = {
            **env, "HOME": str(self.home), "USERPROFILE": str(self.home),
            "CRAG_TELEMETRY_URL": self.server.url + "/v1/usage",
            "CRAG_API_URL": self.server.url, "CRAG_MODELS": str(no_models / "models"), **more,
        }
        if linked:
            # As every version up to 1.0.8 wrote it.
            (self.home / ".crag" / "account.toml").write_text(
                f'api = "{self.server.url}"\ntoken = "crag_m_0123456789"\n'
                'machine_id = "0f8fad5b-d9cb-469f-a165-70867728950e"\n'
                'login = "emily"\nlinked_at = "2026-12-01T09:00:00Z"\n')
        self.process = None

    def run(self, *args):
        done = subprocess.run([self.crag, *args], env=self.env, capture_output=True, text=True,
                              stdin=subprocess.DEVNULL, timeout=60)
        return done.returncode, done.stdout + done.stderr

    def start(self):
        port = free_port()
        self.log = open(self.home / f"daemon-{port}.log", "w")
        self.process = subprocess.Popen(
            [self.crag, "daemon", "--db", str(self.db), "--port", str(port)],
            env=self.env, stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log)
        deadline = time.time() + 60
        while time.time() < deadline:
            try:
                socket.create_connection(("127.0.0.1", port), timeout=1).close()
                break
            except OSError:
                time.sleep(0.2)
        else:
            sys.exit(f"the daemon of {self.name} does not answer")

    def stop(self):
        self.process.terminate()
        self.process.wait(20)
        self.log.close()

    def count_yesterday(self):
        """A finished day with something to report, answered for before it began."""
        with sqlite3.connect(self.db, timeout=30) as db:
            for key, n in (("hook\tclaude-code\tprompt\truns", 7),
                           ("hook\tclaude-code\tprompt\tlt250", 7),
                           ("hook\tclaude-code\tprompt\tfine:lt200", 7)):
                db.execute("INSERT INTO usage_counts (day, key, n) VALUES (?, ?, ?)",
                           (YESTERDAY, key, n))
        file = self.home / ".crag" / "telemetry.toml"
        if file.exists():
            lines = [f'from = "{YESTERDAY}"' if line.startswith("from = ") else line
                     for line in file.read_text().splitlines()]
            file.write_text("\n".join(lines) + "\n")


def at_a_terminal(crag, root):
    """Only a person is asked, a typed answer is kept, and they are asked once."""
    import pty
    import select

    c = Computer(crag, root, "terminal")
    c.start()
    c.stop()
    file = c.home / ".crag" / "telemetry.toml"

    def types(answer, *args, **more):
        pid, fd = pty.fork()
        if pid == 0:
            os.execve(crag, [crag, *args], {**c.env, **more})
        said, answered, deadline = b"", False, time.time() + 30
        while time.time() < deadline:
            if not select.select([fd], [], [], 0.2)[0]:
                continue
            try:
                part = os.read(fd, 65536)
            except OSError:
                break
            if not part:
                break
            said += part
            if not answered and b"Type yes or no:" in said:
                os.write(fd, answer.encode())
                answered = True
        os.waitpid(pid, 0)
        return answered

    check("an agent at a terminal is not asked", not types("yes\n", "whoami", CLAUDECODE="1"))
    check("nor is anybody where tracking is refused", not types("yes\n", "whoami", DO_NOT_TRACK="1"))
    check("and nothing was decided", not file.exists())
    check("a person is asked", types("\n\n", "whoami"))
    kept = file.read_text()
    check("Enter is no answer", "left_open" in kept and "choice" not in kept, kept)
    check("nobody is asked twice", not types("yes\n", "whoami"))
    init = ("init", "--no-service", "--agent", "claude-code")
    check("init asks what is still open", types("no\n", *init))
    kept = file.read_text()
    check("a typed no is kept", 'choice = "no"' in kept, kept)
    check("and is not asked about again", not types("yes\n", *init) and file.read_text() == kept)


def main(crag):
    root = Path(tempfile.mkdtemp(prefix="crag-counts-"))
    no = Computer(crag, root, "said-no", linked=True)
    silent = Computer(crag, root, "not-answered")
    dnt = Computer(crag, root, "do-not-track")
    old = Computer(crag, root, "old-default", linked=True)
    yes = Computer(crag, root, "said-yes")
    linked = Computer(crag, root, "said-yes-linked", linked=True)
    everyone = [no, silent, dnt, old, yes, linked]

    # A short run of the daemon makes each ledger.
    for c in everyone:
        c.start()
        c.stop()
    for c in everyone:
        c.server.got.clear()

    check("telemetry off is taken", no.run("telemetry", "off")[0] == 0)
    for c in (yes, linked, dnt):
        code, said = c.run("telemetry", "on")
        check(f"telemetry on is taken ({c.name})", code == 0, said)
    dnt.env["DO_NOT_TRACK"] = "1"
    (old.home / ".crag" / "telemetry.toml").write_text(
        'enabled = true\ninstall = "0123456789abcdef0123456789abcdef"\n')
    for c in everyone:
        c.count_yesterday()

    status = yes.run("telemetry", "status")[1]
    for c in everyone:
        c.start()
    print(f"watching six daemons for {WATCH} s", flush=True)
    time.sleep(WATCH)
    for c in everyone:
        c.stop()

    check("no, on a linked computer: nothing was sent", not no.server.got, no.server.paths())
    check("not answered: nothing was sent", not silent.server.got, silent.server.paths())
    check("DO_NOT_TRACK: nothing was sent", not dnt.server.got, dnt.server.paths())
    check("on by an earlier version: nothing was sent", not old.server.got, old.server.paths())
    check("yes: one report", yes.server.paths() == ["/v1/usage"], yes.server.paths())
    check("yes, linked: one card and one report, to the account only",
          linked.server.paths() == ["/v1/machine/heartbeat", "/v1/machine/usage"],
          linked.server.paths())
    check("the account's token goes with both",
          all(auth == "Bearer crag_m_0123456789" for _, auth, _ in linked.server.got))
    sent = yes.server.got[0][2] if yes.server.got else None
    if sent:
        check("the report is of the finished day", sent["day"] == YESTERDAY, sent["day"])
        check("telemetry status had printed the same report",
              "{" in status and json.loads(status[status.index("{"):status.rindex("}") + 1]) == sent,
              status)

    # A second start within the day.
    for c in (yes, linked):
        c.server.got.clear()
        c.start()
    print(f"started again: watching for {WATCH} s", flush=True)
    time.sleep(WATCH)
    for c in (yes, linked):
        c.stop()
        check(f"nothing is sent again within a day ({c.name})", not c.server.got, c.server.paths())

    check("telemetry off after a yes", yes.run("telemetry", "off")[0] == 0)
    kept = (yes.home / ".crag" / "telemetry.toml").read_text()
    check("the random number went with it", sent and sent["install"] not in kept, kept)
    if os.name != "nt":
        at_a_terminal(crag, root)
    if failed:
        sys.exit(f"\n{len(failed)} failed. The files are in {root}")
    print("\nOK")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(str(Path(sys.argv[1]).resolve()))
