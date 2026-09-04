"""Ask every readable check through the Python executor and emit one JSON
object per line, in the same shape `crag parity --json` emits.

Diffing the two outputs is what "the corpus does not move" has to mean: the
same ledger, the same questions, the same replies, byte for byte.

    python crates/crag-core/parity.py anchor/db/engine.db > /tmp/py.jsonl
    cargo run -q --bin crag -- parity --db anchor/db/engine.db --json > /tmp/rs.jsonl
"""
from __future__ import annotations

import json
import sqlite3
import sys
from pathlib import Path

# A reply is whatever the file said, and files say things in every language the
# corpus touches. Windows' default cp1252 stdout cannot encode most of them, so
# the harness would die on the first non-Latin-1 byte rather than report a diff.
sys.stdout.reconfigure(encoding="utf-8", newline="\n")

DB = Path(sys.argv[1] if len(sys.argv) > 1 else "anchor/db/engine.db").resolve()
ANCHOR_DB_DIR = DB.parent
sys.path.insert(0, str(ANCHOR_DB_DIR))

import checks  # noqa: E402
import project_roots  # noqa: E402

PORTED = {"file_contains", "git_history", "config_key", "port", "http"}

conn = sqlite3.connect(f"file:{DB}?mode=ro", uri=True)
conn.row_factory = sqlite3.Row

_root_cache: dict = {}


def resolve_root(project):
    if project not in _root_cache:
        _root_cache[project] = project_roots.resolve_root(conn, project)
    return _root_cache[project]


ctx = checks.ExecContext(resolve_root=resolve_root)

rows = conn.execute(
    "SELECT id, kind, spec_json FROM checks WHERE retired_at IS NULL ORDER BY id"
).fetchall()

for row in rows:
    if row["kind"] not in PORTED:
        continue
    try:
        spec = json.loads(row["spec_json"])
    except Exception:
        continue

    result = checks.run_check(row["kind"], spec, ctx)

    lane = conn.execute(
        "SELECT id FROM check_lanes WHERE check_id = ? ORDER BY id LIMIT 1", (row["id"],)
    ).fetchone()
    if lane is None:
        state = "unbound"
    else:
        previous = conn.execute(
            "SELECT outcome, reply FROM check_results WHERE check_lane_id = ? "
            "ORDER BY seq DESC LIMIT 1",
            (lane["id"],),
        ).fetchone()
        state = checks.derive_state(result.outcome, result.reply, previous)

    print(json.dumps({
        "check_id": row["id"],
        "kind": row["kind"],
        "outcome": result.outcome,
        "state": state,
        "reply": result.reply,
        "locations": [loc["line"] for loc in result.locations] if result.locations else None,
        "reason": result.reason,
    }, ensure_ascii=False))
