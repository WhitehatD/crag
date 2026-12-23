"""crag itself as a prompt hook of run.py:

    python -I run.py --hook crag="python -I /abs/crag.py /abs/crag"

With the empty prompt run.py starts with, it asks something in the project and has its pages read
(`crag index`). Each prompt then gets a copy of that memory, so nothing asked before is in it."""
import json
import os
import shutil
import sqlite3
import subprocess
import sys
from contextlib import closing
from pathlib import Path

program, home = sys.argv[1], Path(os.environ["HOME"])
own, kept = home / ".crag", home / "crag-kept"
# Nothing here may touch a memory that somebody uses.
if own.exists() and not kept.exists():
    sys.exit(f"{own} is there already, and this script did not make it")
raw = sys.stdin.buffer.read()
said = json.loads(raw)
env = {k: v for k, v in os.environ.items() if not k.startswith("CRAG_")} | {"DO_NOT_TRACK": "1"}
shutil.rmtree(own, ignore_errors=True)
if said["prompt"]:
    shutil.copytree(kept, own)
    sys.exit(subprocess.run([program, "hook", "prompt"], input=raw, env=env).returncode)

shutil.rmtree(kept, ignore_errors=True)
first = json.dumps(said | {"prompt": "hello there, let us begin", "session_id": "first"})
subprocess.run([program, "hook", "prompt"], input=first.encode(), env=env, stdout=subprocess.DEVNULL, check=True)
done = subprocess.run([program, "index"], env=env, stdout=subprocess.PIPE, text=True, check=True)
print(*(line for line in done.stdout.splitlines() if line.startswith("pages")), file=sys.stderr)
with closing(sqlite3.connect(own / "engine.db")) as db:
    for table in ("session_now", "session_meta", "observations", "seen_new"):
        db.execute(f"DELETE FROM {table}")
    db.commit()
    db.execute("PRAGMA wal_checkpoint(TRUNCATE)")
own.rename(kept)
