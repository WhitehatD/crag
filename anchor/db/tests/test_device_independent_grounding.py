#!/usr/bin/env python3
# coding: utf-8
"""Device-independent grounding execution — G3 regression suite.

Standalone (no pytest). Proves the load-bearing device-independence fixes:

  C1  CWD-BLIND EXECUTION — falsifiers ran in the daemon's own dir, so a claim
      about repo X grepped the wrong tree -> false FAIL. FIX: _run_ro(cmd, cwd);
      verify_claim resolves claim -> project -> root and runs THERE.
  DEV UNVERIFIABLE-HERE — a claim scoped to a project not present on THIS device
      must NOT be run in a random dir (that fabricates a verdict). FIX: yield
      'unverifiable_here', logged to history, leaving last_verdict/grounding_due
      UNTOUCHED (a repo you don't have can never make a claim 'false' here).

The temp DB is built from the LIVE deployed DDL (real table shapes), so the test
tracks the shipped schema, not a hand-rolled mock.

Exit codes: 0 = all pass, 1 = any failure.
Run:  python db/tests/test_device_independent_grounding.py
"""
from __future__ import annotations

import sqlite3
import sys
import tempfile
from pathlib import Path

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

REPO_ROOT = Path(__file__).resolve().parents[2]
DB_DIR = REPO_ROOT / "db"
if str(DB_DIR) not in sys.path:
    sys.path.insert(0, str(DB_DIR))

import project_roots  # noqa: E402
import claim_verify  # noqa: E402
import claim_layer as cl  # noqa: E402


FAILURES: list[str] = []
PASSES: list[str] = []


def check(name, cond, detail=""):
    if cond:
        PASSES.append(name)
        print(f"  [v] {name}")
    else:
        FAILURES.append(name)
        print(f"  [X] {name}  {detail}")


_SNAPSHOT = Path(__file__).resolve().parent / "_schema_snapshot.sql"


def build_db() -> sqlite3.Connection:
    """Temp in-memory DB from a static DDL snapshot of the shipped schema
    (db/tests/_schema_snapshot.sql). Self-contained: no live DB, no daemon, and
    identical on every OS (a WAL-mode live DB can't be read across the Windows
    -> WSL 9p boundary while the daemon holds it)."""
    con = sqlite3.connect(":memory:")
    con.row_factory = sqlite3.Row
    con.executescript(_SNAPSHOT.read_text(encoding="utf-8"))
    return con


def generic_insert(con, table, values: dict):
    """Insert filling every NOT NULL column lacking a default with '' or 0."""
    cols = con.execute(f"PRAGMA table_info({table})").fetchall()
    row = dict(values)
    for c in cols:
        name, notnull, dflt, pk = c[1], c[3], c[4], c[5]
        if name in row or pk:
            continue
        if notnull and dflt is None:
            row[name] = 0 if c[2].upper() in ("INTEGER", "REAL") else ""
    keys = list(row)
    con.execute(
        f"INSERT INTO {table} ({','.join(keys)}) VALUES ({','.join('?' for _ in keys)})",
        [row[k] for k in keys],
    )


# ---------------------------------------------------------------------------
print("\n[C1] _run_ro honors cwd")
tmp = tempfile.mkdtemp(prefix="crag_g3_")
marker = Path(tmp) / "marker.txt"
marker.write_text("SENTINEL_PRESENT\n", encoding="utf-8")

_probe = "grep -q SENTINEL_PRESENT marker.txt && echo YESFOUND || echo NOTFOUND"
out_in = claim_verify._run_ro(_probe, cwd=tmp)
check("C1 finds file when cwd=repo", "YESFOUND" in out_in, f"got: {out_in!r}")
out_out = claim_verify._run_ro(_probe, cwd=None)
check("C1 misses file when cwd=None", "YESFOUND" not in out_out, f"got: {out_out!r}")

# ---------------------------------------------------------------------------
print("\n[REG] project_roots resolution")
con = build_db()
# session_meta self-populates the registry from real cwd
generic_insert(con, "session_meta",
               {"session_uuid": "u1", "project": "cragtest", "cwd": tmp,
                "started_at": "2026-07-20T00:00:00Z", "last_seen_at": "2026-07-20T00:00:00Z"})
con.commit()
r = project_roots.resolve_root(con, "cragtest")
check("REG resolve_root from session_meta", r is not None and Path(r).samefile(tmp), f"got {r}")
check("REG resolve_root None for absent project", project_roots.resolve_root(con, "ghostproj") is None)
check("REG resolve_root None for empty slug", project_roots.resolve_root(con, None) is None)

# ---------------------------------------------------------------------------
print("\n[E2E] verify_claim runs in project root + unverifiable_here")

def add_claim(cid, text, pclass, spec_json, project):
    iid = 1000 + cid
    generic_insert(con, "insights",
                   {"id": iid, "content": text, "project": project,
                    "created_at": "2026-07-20T00:00:00Z"})
    generic_insert(con, "claims",
                   {"id": cid, "canonical_key": f"k{cid}", "text": text,
                    "predicate_class": pclass, "predicate_spec": spec_json,
                    "predicate_version": 1, "status": "active",
                    "created_at": "2026-07-20T00:00:00Z"})
    generic_insert(con, "insight_claims",
                   {"insight_id": iid, "claim_id": cid, "role": "core",
                    "weight": 1.0, "created_at": "2026-07-20T00:00:00Z"})
    con.commit()

# claim scoped to cragtest (root resolves to tmp) -> P1 finds the marker -> pass
add_claim(1, "marker.txt contains SENTINEL_PRESENT", cl.P1_MECHANICAL,
          '{"cmd": "grep -q SENTINEL_PRESENT marker.txt && echo FOUND", "expect": "FOUND", "safety_class": "read_only"}',
          "cragtest")
res1 = claim_verify.verify_claim(con, 1)
check("E2E scoped claim runs in root -> pass", res1 and res1.get("verdict") == "pass",
      f"got {res1}")

# claim scoped to a project with NO registry entry -> unverifiable_here, verdict untouched
add_claim(2, "some file in a repo not on this device exists", cl.P1_MECHANICAL,
          '{"cmd": "grep -q ANYTHING nope.txt && echo FOUND", "expect": "FOUND", "safety_class": "read_only"}',
          "ghostproj-not-here")
res2 = claim_verify.verify_claim(con, 2)
check("E2E absent-project -> unverifiable_here", res2 and res2.get("verdict") == "unverifiable_here",
      f"got {res2}")
lv = con.execute("SELECT last_verdict FROM claims WHERE id=2").fetchone()[0]
check("E2E unverifiable_here does NOT write last_verdict (neutral)", lv is None, f"last_verdict={lv!r}")
gd = con.execute("SELECT grounding_due FROM claims WHERE id=2").fetchone()[0]
check("E2E unverifiable_here does NOT set grounding_due", gd in (0, None), f"grounding_due={gd!r}")
hist = con.execute("SELECT verdict FROM grounding_history WHERE claim_id=2").fetchone()
check("E2E unverifiable_here IS logged to history", hist and hist[0] == "unverifiable_here",
      f"hist={hist}")

print()
print(f"PASS {len(PASSES)}  FAIL {len(FAILURES)}")
if FAILURES:
    print("FAILURES:", FAILURES)
    sys.exit(1)
sys.exit(0)
