#!/usr/bin/env python3
# coding: utf-8
"""End-to-end grounding loop — deterministic regression (G6).

Standalone (no pytest, no network/LLM). Drives the REAL pipeline
(persist_claims -> classify_claim -> author_predicate template -> verify_claim)
against a temp repo with a resolved cwd, proving the whole chain — not just the
units — produces correct verdicts and is device-independent.

  PASS  a true P1 claim about a file that EXISTS in the project repo -> 'pass'
  FAIL  a P1 claim about a file that is ABSENT -> 'fail' (not a false pass)
  ENTRY process_insight_claims (top-level daemon entry) produces claims
  DEV   a claim scoped to a project not on this device -> 'unverifiable_here'

Deterministic (template author, no LLM) so it is CI-safe. The live-DeepSeek
proof is scripts/grounding_smoke_deepseek.py (gated, run manually).

Exit codes: 0 = all pass, 1 = any failure.
Run:  python db/tests/test_grounding_e2e.py
"""
from __future__ import annotations

import os
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

REPO_ROOT = Path(__file__).resolve().parents[2]
DB_DIR = REPO_ROOT / "db"
if str(DB_DIR) not in sys.path:
    sys.path.insert(0, str(DB_DIR))

import claim_layer as cl  # noqa: E402
from claim_layer import ClaimDraft  # noqa: E402
import claim_verify  # noqa: E402


FAILURES: list[str] = []
PASSES: list[str] = []


def check(name, cond, detail=""):
    if cond:
        PASSES.append(name); print(f"  [v] {name}")
    else:
        FAILURES.append(name); print(f"  [X] {name}  {detail}")


_SNAPSHOT = Path(__file__).resolve().parent / "_schema_snapshot.sql"


def build_db():
    """In-memory DB from the static shipped-schema snapshot — self-contained,
    OS-portable, no live-DB/daemon dependency."""
    con = sqlite3.connect(":memory:")
    con.row_factory = sqlite3.Row
    con.executescript(_SNAPSHOT.read_text(encoding="utf-8"))
    return con


def generic_insert(con, table, values: dict):
    cols = con.execute(f"PRAGMA table_info({table})").fetchall()
    row = dict(values)
    for c in cols:
        name, typ, notnull, dflt, pk = c[1], c[2], c[3], c[4], c[5]
        if name in row or pk:
            continue
        if notnull and dflt is None:
            row[name] = 0 if (typ or "").upper() in ("INTEGER", "REAL") else ""
    keys = list(row)
    con.execute(f"INSERT INTO {table} ({','.join(keys)}) VALUES ({','.join('?' for _ in keys)})",
                [row[k] for k in keys])


# --- temp repo with a real marker file + a resolvable project root ------------
tmp = tempfile.mkdtemp(prefix="crag_e2e_")
(Path(tmp) / "crag_e2e_marker.txt").write_text("present\n", encoding="utf-8")

con = build_db()
generic_insert(con, "session_meta",
               {"session_uuid": "e2e", "project": "e2eproj", "cwd": tmp,
                "started_at": "2026-07-20T00:00:00Z", "last_seen_at": "2026-07-20T00:00:00Z"})
con.commit()


def seed_insight(iid, content, project):
    generic_insert(con, "insights",
                   {"id": iid, "content": content, "project": project,
                    "created_at": "2026-07-20T00:00:00Z"})
    con.commit()


def draft(text, entities):
    return ClaimDraft(text=text, role="core", entities=entities)


print("\n[PASS] true file-exists claim -> pass, run in the repo")
seed_insight(1, "marker file present", "e2eproj")
r = cl.persist_claims(con, "insight", 1,
                      [draft("the file crag_e2e_marker.txt is present in the repo",
                             [{"entity": "crag_e2e_marker.txt", "entity_type": "file"}])],
                      llm=None)
cid = r["claim_ids"][0]
cls = con.execute("SELECT predicate_class, predicate_spec FROM claims WHERE id=?", (cid,)).fetchone()
print(f"      claim {cid}: class={cls[0]} spec={cls[1]}")
v = claim_verify.verify_claim(con, cid)
check("PASS true claim grounds to pass", v and v.get("verdict") == "pass", f"got {v}")

print("\n[FAIL] absent-file claim -> fail (no false pass)")
seed_insight(2, "ghost file claim", "e2eproj")
r2 = cl.persist_claims(con, "insight", 2,
                       [draft("the file crag_ghost_absent_zzz.txt is present in the repo",
                              [{"entity": "crag_ghost_absent_zzz.txt", "entity_type": "file"}])],
                       llm=None)
cid2 = r2["claim_ids"][0]
v2 = claim_verify.verify_claim(con, cid2)
check("FAIL absent claim grounds to fail", v2 and v2.get("verdict") == "fail", f"got {v2}")

print("\n[ENTRY] process_insight_claims top-level entry produces claims")
seed_insight(3, "The service model-router listens on port 8788 per the launcher config.", "e2eproj")
r3 = cl.process_insight_claims(con, 3, "The service model-router listens on port 8788 per the launcher config.", llm=None)
check("ENTRY produces >=1 claim", r3.get("claim_ids") and len(r3["claim_ids"]) >= 1, f"got {r3}")

print("\n[DEV] off-device claim -> unverifiable_here")
seed_insight(4, "some file in an off-device repo", "ghost-not-on-this-device")
r4 = cl.persist_claims(con, "insight", 4,
                       [draft("the file whatever_xyz.txt is present",
                              [{"entity": "whatever_xyz.txt", "entity_type": "file"}])],
                       llm=None)
cid4 = r4["claim_ids"][0]
v4 = claim_verify.verify_claim(con, cid4)
check("DEV off-device -> unverifiable_here", v4 and v4.get("verdict") == "unverifiable_here", f"got {v4}")


print()
print(f"PASS {len(PASSES)}  FAIL {len(FAILURES)}")
if FAILURES:
    print("FAILURES:", FAILURES)
    sys.exit(1)
sys.exit(0)
