"""Run the same checks through Python's executor and record_result, so the
ROWS the two engines write can be diffed — not just the replies they compute.

A reply that matches but lands with a different seq, state, grade or receipt
shape is still a divergence: the ledger is the product, not the reader.

    python crates/crag-core/write_parity.py <db> <kind> <limit>
"""
from __future__ import annotations

import json
import sqlite3
import sys
from pathlib import Path

sys.stdout.reconfigure(encoding="utf-8", newline="\n")

DB = Path(sys.argv[1]).resolve()
KIND = sys.argv[2] if len(sys.argv) > 2 else "file_contains"
LIMIT = int(sys.argv[3]) if len(sys.argv) > 3 else 200

ANCHOR_DB = Path("anchor/db").resolve()
sys.path.insert(0, str(ANCHOR_DB))

import checks  # noqa: E402
import checks_store  # noqa: E402
import project_roots  # noqa: E402

# The roots registry is keyed off the LIVE ledger's session_meta; the copy
# carries the same rows, so resolution is identical.
conn = sqlite3.connect(str(DB), timeout=30)
conn.row_factory = sqlite3.Row

_cache: dict = {}


def resolve_root(project):
    if project not in _cache:
        _cache[project] = project_roots.resolve_root(conn, project)
    return _cache[project]


ctx = checks.ExecContext(resolve_root=resolve_root)

rows = conn.execute(
    "SELECT id, kind, spec_json FROM checks WHERE retired_at IS NULL AND kind = ? "
    "ORDER BY id",
    (KIND,),
).fetchall()

written = 0
for row in rows[:LIMIT]:
    try:
        spec = json.loads(row["spec_json"])
    except Exception:
        continue
    result = checks.run_check(row["kind"], spec, ctx)

    lane = conn.execute(
        "SELECT id FROM check_lanes WHERE check_id = ? ORDER BY id LIMIT 1", (row["id"],)
    ).fetchone()
    if lane is None:
        continue
    checks_store.record_result(conn, row["id"], lane["id"], result, "measured")
    written += 1

print(f"appended {written} result(s) to {DB}")
