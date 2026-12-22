"""Save, export, check and import a core of 5,000 notes on a small machine.

The machine is a container with 64 MB of memory and no swap, a read-only root,
no network, no HOME, and one folder it can write to. Nothing but crag runs in
it. Notes are saved the way an agent saves them, through `crag mcp` and the
daemon. Every step after that is a process of its own, with no daemon.

Then a ledger from before the record, on a machine that has a home folder with
more transcripts in it than it has memory. The first command that signs reads
them for the sessions of the old notes.

    python small_machine.py <crag, built for Linux> [<image>]

The image only lends its C library: it has to be at least as new as the system
crag was built on. Docker is needed. Where Python's `cryptography` package is
installed, verify_core.py checks the export as well.
"""

import importlib.util
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

NOTES = 5000
SUBJECTS = 900
MEMORY = "64m"
URL = "http://127.0.0.1:8799"
VERIFIER = Path(__file__).parents[2] / "crates/crag-record/tests/verify_core.py"
NAME = f"crag-small-{os.getpid()}"
# `env` takes away the HOME Docker gives every process.
CRAG = ["env", "-u", "HOME", "/crag"]
HOME = "/data/home"
# A ledger from before the record: its notes, and the megabytes of the transcript
# that shows who saved them.
OLD_NOTES = 200
TRANSCRIPT = 150


def fail(why):
    print(f"\nFAIL: {why}", flush=True)
    sys.exit(1)


def run(args, **kw):
    return subprocess.run(args, capture_output=True, **kw)


def docker(*args, **kw):
    done = run(["docker", *args], **kw)
    if done.returncode != 0:
        fail(f"docker {args[0]}: {done.stderr.decode(errors='replace').strip()}")
    return done.stdout


class Machine:
    def __init__(self, binary, image):
        # Without `nocopy` Docker gives the empty folder back to root at each start.
        self.limits = [
            "--read-only", "--network", "none", "--cap-drop", "ALL", "--user", "1000:1000",
            "--memory", MEMORY, "--memory-swap", MEMORY,
            "--volume", f"{NAME}:/data:nocopy", "--workdir", "/data",
            "--volume", f"{binary}:/crag:ro", image,
        ]
        docker("volume", "create", NAME)
        docker("run", "--rm", "--volume", f"{NAME}:/data:nocopy", image,
               "chown", "1000:1000", "/data")

    def crag(self, *args, crag=CRAG):
        """Runs one command in a process of its own, and gives what it printed."""
        started = time.time()
        done = run(["docker", "run", "--rm", *self.limits, *crag, *args])
        said = done.stderr.decode(errors="replace").strip()
        if done.returncode != 0:
            why = "it ran out of memory" if done.returncode == 137 else f"exit {done.returncode}"
            fail(f"crag {' '.join(args)}: {why}\n{done.stdout.decode(errors='replace')}{said}")
        print(f"crag {' '.join(args)}: {time.time() - started:.1f} s", flush=True)
        return done.stdout

    def read(self, file):
        return docker("run", "--rm", *self.limits, "cat", file)

    def write(self, file, content):
        """Puts a file there, as it was before the machine was so small: what waits
        for a slow disk counts as memory too."""
        docker("run", "--rm", "--interactive", "--network", "none", "--user", "1000:1000",
               "--volume", f"{NAME}:/data:nocopy", self.limits[-1], "sh", "-c",
               f'mkdir -p "$(dirname {file})" && cat > {file}', input=content)

    def save(self, notes):
        """Saves notes through the bridge an agent starts, beside the daemon."""
        docker("run", "--detach", "--name", NAME, *self.limits, *CRAG,
               "daemon", "--db", "/data/engine.db", "--port", URL.rsplit(":", 1)[1])
        deadline = time.time() + 60
        while run(["docker", "exec", NAME, *CRAG, "serve-health", f"{URL}/health"]).returncode != 0:
            if time.time() > deadline or not self.runs():
                fail(f"the daemon does not answer\n{self.log()}")
            time.sleep(0.5)
        calls = [{"jsonrpc": "2.0", "id": 0, "method": "initialize",
                  "params": {"clientInfo": {"name": "small-machine"}}}]
        calls += [{"jsonrpc": "2.0", "id": i, "method": "tools/call",
                   "params": {"name": "save", "arguments": note}} for i, note in enumerate(notes, 1)]
        started = time.time()
        done = run(["docker", "exec", "--interactive", NAME, *CRAG, "mcp", "--url", URL],
                   input="".join(json.dumps(call) + "\n" for call in calls).encode())
        replies = [json.loads(line) for line in done.stdout.splitlines()]
        refused = [r for r in replies if "error" in r or r["result"].get("isError")]
        if done.returncode != 0 or refused or len(replies) != len(calls):
            fail(f"{len(replies)} of {len(calls)} calls were answered, {len(refused)} with a "
                 f"refusal: {refused[:1]}\n{self.log()}")
        print(f"{len(notes)} notes saved: {time.time() - started:.1f} s", flush=True)
        # What comes next finds the ledger as a process that was killed leaves it.
        docker("rm", "--force", NAME)

    def runs(self):
        return docker("inspect", "--format", "{{.State.Running}}", NAME).strip() == b"true"

    def log(self):
        done = run(["docker", "logs", "--tail", "40", NAME])
        return (done.stdout + done.stderr).decode(errors="replace")

    def remove(self):
        run(["docker", "rm", "--force", NAME])
        run(["docker", "volume", "rm", NAME])


def check(machine):
    machine.save([{
        "headline": f"Value {i} is decided",
        "story": f"Value {i} was measured again and holds. " + "It is written down here. " * 20,
        "subject": f"value.{i % SUBJECTS}",
        "project": "small",
    } for i in range(NOTES)])

    machine.crag("core", "export", "personal", "/data/core.jsonl", "--db", "/data/engine.db")
    export = machine.read("/data/core.jsonl")
    core = json.loads(export.split(b"\n", 1)[0])["core"]
    kinds = [line for line in export.splitlines()[1:] if b'"story":' in line]
    if len(kinds) != NOTES:
        fail(f"the export has {len(kinds)} notes")

    # The ledger, the file in one that never had it, and the ledger that takes it in.
    whole = "Every signature, link and word verifies."
    for args in (["personal", "--db", "/data/engine.db"], ["/data/core.jsonl", "--db", "/data/none.db"]):
        said = machine.crag("core", "verify", *args, "--core", core, "--complete").decode()
        if whole not in " ".join(said.split()):
            fail(said)
    other = ["--db", "/data/other.db"]
    machine.crag("core", "import", "/data/core.jsonl", "--core", core, *other)
    machine.crag("core", "verify", "--core", core, "--complete", *other)
    again = machine.crag("core", "export", f"personal~{core[:4]}", *other)
    if again != export:
        fail("the core that was imported does not export the same bytes")

    if importlib.util.find_spec("cryptography") is None:
        print("skipped: verify_core.py needs Python's cryptography package")
        return
    with tempfile.TemporaryDirectory() as folder:
        file = Path(folder) / "core.jsonl"
        file.write_bytes(export)
        said = run([sys.executable, "-B", str(VERIFIER), str(file)]).stdout.decode()
    entries = export.count(b"\n") - 1
    if not said.startswith(f"{entries} entries verify. Not counted: 0. Deleted: 0."):
        fail(f"verify_core.py says otherwise: {said[:300]}")
    if said.count(": stands at ") != SUBJECTS or "open between" in said:
        fail(f"verify_core.py finds other subjects: {said[:300]}")
    print(f"verify_core.py finds the same {entries} entries and {SUBJECTS} subjects")


def check_old(machine):
    """Signs a ledger whose notes were saved before crag kept their session."""
    db = ["--db", "/data/old.db"]
    machine.crag("core", "list", *db)
    with tempfile.TemporaryDirectory() as folder:
        file = Path(folder) / "old.db"
        file.write_bytes(machine.read("/data/old.db"))
        ledger = sqlite3.connect(file)
        with ledger:
            for i in range(1, OLD_NOTES + 1):
                ledger.execute(
                    "INSERT INTO insights (id, project, type, content, status, created_at, origin, subject)"
                    " VALUES (?, 'old', 'decision', ?, 'active', ?, 'ledger', ?)",
                    (i, f"Old value {i}.", saved_at(i), f"old.{i}"))
                ledger.execute("INSERT INTO note_origin (note_id) VALUES (?)", (i,))
            ledger.execute("DELETE FROM jobs_done WHERE name = 'sessions_from_transcripts'")
        ledger.close()
        machine.write("/data/old.db", file.read_bytes())
    machine.write(f"{HOME}/.claude/projects/old/s.jsonl", transcript())

    machine.crag("core", "export", "personal", "/data/old.jsonl", *db, crag=["env", f"HOME={HOME}", "/crag"])
    export = machine.read("/data/old.jsonl")
    said = export.count(b'"chain":[["agent","claude-code"],["session","the-old-session"]]')
    if said != OLD_NOTES:
        fail(f"{said} of {OLD_NOTES} old notes were signed with the session that saved them")
    print(f"{said} old notes signed with their session, from a transcript of {TRANSCRIPT} MB")


def saved_at(note):
    return f"2026-06-01T10:{note // 60:02}:{note % 60:02}.000000+00:00"


def transcript():
    """What Claude Code keeps of a session: the saves, and between them everything
    the agent read, in lines of a megabyte and in one that is as long as half of
    the machine's memory."""
    def line(note, content):
        return json.dumps({"sessionId": "the-old-session", "timestamp": saved_at(note),
                           "message": {"content": [content]}}).encode() + b"\n"

    lines = []
    for i in range(1, OLD_NOTES + 1):
        lines.append(line(i, {"type": "tool_use", "id": f"t{i}", "name": "mcp__crag__save", "input": {}}))
        lines.append(line(i, {"type": "tool_result", "tool_use_id": f"t{i}", "content": f"Saved #{i} in old."}))
    large = [1 << 20] * (TRANSCRIPT - 32) + [32 << 20]
    for n, size in enumerate(large):
        read = {"type": "tool_result", "tool_use_id": "a file", "content": "Saved #1 in old. " + "x" * size}
        lines.insert(n * 3, line(1, read))
    return b"".join(lines)


if __name__ == "__main__":
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    small = Machine(Path(sys.argv[1]).resolve(), (sys.argv[2:] or ["debian:bookworm-slim"])[0])
    try:
        check(small)
        check_old(small)
    finally:
        small.remove()
    print("\nOK")
