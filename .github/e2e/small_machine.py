"""Save, export, check and import a core of 5,000 notes on a small machine.

The machine is a container with 64 MB of memory and no swap, a read-only root,
no network, no HOME, and one folder it can write to. Nothing but crag runs in
it. Notes are saved the way an agent saves them, through `crag mcp` and the
daemon. Every step after that is a process of its own, with no daemon.

    python small_machine.py <crag, built for Linux> [<image>]

The image only lends its C library: it has to be at least as new as the system
crag was built on. Docker is needed. Where Python's `cryptography` package is
installed, verify_core.py checks the export as well.
"""

import importlib.util
import json
import os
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

    def crag(self, *args):
        """Runs one command in a process of its own, and gives what it printed."""
        started = time.time()
        done = run(["docker", "run", "--rm", *self.limits, *CRAG, *args])
        said = done.stderr.decode(errors="replace").strip()
        if done.returncode != 0:
            why = "it ran out of memory" if done.returncode == 137 else f"exit {done.returncode}"
            fail(f"crag {' '.join(args)}: {why}\n{done.stdout.decode(errors='replace')}{said}")
        print(f"crag {' '.join(args)}: {time.time() - started:.1f} s", flush=True)
        return done.stdout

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
    export = docker("run", "--rm", *machine.limits, "cat", "/data/core.jsonl")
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


if __name__ == "__main__":
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    small = Machine(Path(sys.argv[1]).resolve(), (sys.argv[2:] or ["debian:bookworm-slim"])[0])
    try:
        check(small)
    finally:
        small.remove()
    print("\nOK")
