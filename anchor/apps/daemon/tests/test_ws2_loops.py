#!/usr/bin/env python3
"""WS2 "close the loops" test suite — T1/T3b/T3c/T3d/T7a/T4b.

T2 (age-based confidence decay) removed 2026-08-26 — see the retirement
comment in the body where its test block used to be, and
docs/THE-LOOP.md:158.

Standalone (no pytest — mirrors apps/mcp/tests/test_mcp_smoke.py style).
Runs the daemon FastAPI app via TestClient against a THROWAWAY temp DB whose
schema is dumped read-only from the live db/engine.db. The live daemon and live
DB are never touched (mode=ro only).

Exit codes: 0 = all pass, 1 = any failure.

Run:
  python apps/daemon/tests/test_ws2_loops.py
"""
from __future__ import annotations

import importlib.util
import os
import sqlite3
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
LIVE_DB = REPO_ROOT / "db" / "engine.db"
DAEMON_PY = REPO_ROOT / "apps" / "daemon" / "engine_daemon.py"

FAILURES: list[str] = []
PASSES: list[str] = []


def check(name: str, cond: bool, detail: str = ""):
    if cond:
        PASSES.append(name)
        print(f"  [v] {name}")
    else:
        FAILURES.append(f"{name}: {detail}")
        print(f"  [X] {name}  -- {detail}")


# ---------------------------------------------------------------------------
# Temp DB from live schema (read-only dump)
# ---------------------------------------------------------------------------

def build_temp_db() -> str:
    src = sqlite3.connect(f"file:{LIVE_DB}?mode=ro", uri=True)
    stmts = [r[0] for r in src.execute(
        "SELECT sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'"
    ).fetchall()]
    src.close()
    fd, path = tempfile.mkstemp(suffix=".db", prefix="ws2test-")
    os.close(fd)
    conn = sqlite3.connect(path)
    applied = skipped = 0
    for s in stmts:
        try:
            conn.execute(s)
            applied += 1
        except sqlite3.OperationalError:
            skipped += 1  # FTS5 shadow tables auto-created by the virtual table
    conn.commit()
    conn.close()
    print(f"temp DB: {path} ({applied} stmts applied, {skipped} shadow/dup skipped)")
    return path


def load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, str(path))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


TEMP_DB = build_temp_db()
daemon = load_module("engine_daemon_ws2test", DAEMON_PY)
daemon.DB_PATH = Path(TEMP_DB)  # get_db() reads the module global

from fastapi.testclient import TestClient  # noqa: E402
client = TestClient(daemon.app)  # no context manager => no lifespan/model/loops


def db() -> sqlite3.Connection:
    conn = sqlite3.connect(TEMP_DB)
    conn.row_factory = sqlite3.Row
    return conn


def seed_insight(conn, content="x", project="infra", conf=0.5, verify_count=0,
                 verify_streak=0, promoted_to=None, created_ago_days=0,
                 last_recalled_ago_days=None, grounding_due=0, status="active") -> int:
    cur = conn.execute(
        """INSERT INTO insights (project, type, content, tags, status, confidence,
                                 verify_count, verify_streak, promoted_to, grounding_due,
                                 created_at, last_recalled_at)
           VALUES (?, 'gotcha', ?, '', ?, ?, ?, ?, ?, ?,
                   datetime('now', ?),
                   CASE WHEN ? IS NULL THEN NULL ELSE datetime('now', ?) END)""",
        (project, content, status, conf, verify_count, verify_streak, promoted_to,
         grounding_due, f"-{created_ago_days} days",
         last_recalled_ago_days,
         f"-{last_recalled_ago_days or 0} days"),
    )
    conn.commit()
    return cur.lastrowid


# 2026-08-07: `set_falsifier()` DELETED. It wrote the `falsifiers` table — the
# last storage leftover of grounding-v2 (producers deleted 2026-08-04, table
# dropped 2026-08-07). Its three callers below were all REGRESSION GUARDS
# proving a falsifier-bearing hit gets no special treatment on the read path.
# With the table gone the premise cannot be constructed at all, so the guards
# now assert the same invariants on plain insights — the only shape that
# exists. The invariants themselves (recall never mutates grounding_due, never
# attaches liveness/stale_banner, ranks on score alone) are UNCHANGED.


# ===========================================================================
# T1 (auto-promote gate) DELETED 2026-08-03 (migration 037): the WS2 T1
# "auto-promote on repetition" trigger this section tested (confidence>=0.85
# + 3 verifies + streak>=2 -> auto-promote to a separate `principles` row)
# is RETIRED. Measured before cutting it (brain insight #4198): 165/167
# promoted rows sat at that SAME confidence band, discriminating nothing —
# a repetition counter, not evidence. Promotion (is_rule=1 on the insight
# itself, in place) is now always an explicit act via /promote_insight,
# never a side effect of /verify_insight. See engine_daemon.py's
# _do_verify_insight and _do_promote_insight docstrings for the full story.

# T2 (age-based confidence decay: lifecycle.decay_insights + daemon
# _run_decay_once/_decay_loop) DELETED 2026-08-26. The weekly loop
# multiplied every non-recalled insight's confidence by 0.90 every 60
# days, silently, forever -- a scheduled truth-policy mutation THE-LOOP.md
# (docs/THE-LOOP.md:158, "Nothing expires. Age is not evidence.") and its
# Rule 2 ("nothing is in charge... no scheduler or truth-policy layer")
# both explicitly forbid. Measured before cutting it: ~44% of the live
# corpus (1,900+/4,349 insights) already carried a value shrunk by this
# loop rather than by any evidence. db/lifecycle.py had no other content
# and was deleted outright; the one non-decay utility it also housed
# (_utcnow_iso) moved local to its three importers (checks_store.py,
# disposition.py, write_gate.py). Pre-removal confidence snapshot:
# _archive/crag-dumps/049_pre_decay_removal_confidence_snapshot.json.

# 2026-08-04: T3a (falsifier_resolvable resolvability predicate) deleted --
# lifecycle.falsifier_resolvable no longer exists, retired with the rest of
# grounding-v2 + Phase 25. THE-LOOP's assertions model is the authority on
# claim liveness now.

# ===========================================================================
print("\n== T3b: recall is a pure read path — no Tier-2 auto-enqueue (2026-08-04) ==")
# 2026-08-04: this used to test the Phase-25 "recall-as-trigger" mechanism —
# a resolvable-falsifier hit got grounding_due=1 + a grounding_queue row set
# ATOMICALLY on every /recall call. That mechanism is DELETED along with the
# rest of the retired liveness/staleness generation it was driven by (see
# engine_daemon.py's _liveness_stamp removal, same commit).
# 2026-08-07: the `grounding_queue` half of the assertion is gone too — the
# table was dropped, so "no queue row" is now structurally guaranteed rather
# than checked. What REMAINS falsifiable, and is what this guard now proves:
# /recall must never set grounding_due=1 on ANY hit. That column still exists
# on `insights`, so a regression is still detectable here.
conn = db()
t3_a = seed_insight(conn, "zorbaflex endpoint claim", conf=0.9)
t3_b = seed_insight(conn, "zorbaflex unix path claim", conf=0.9)
t3_c = seed_insight(conn, "zorbaflex plain claim", conf=0.9)
conn.close()

rr = client.post("/recall", json={"query": "zorbaflex", "project": "infra", "topk": 10}).json()
conn = db()
flags = {r["id"]: r["grounding_due"] for r in conn.execute(
    "SELECT id, grounding_due FROM insights WHERE id IN (?,?,?)", (t3_a, t3_b, t3_c)).fetchall()}
_hits = {h["id"] for h in (rr.get("insights") or rr.get("result", {}).get("insights") or [])}
check("T3b recall returned the seeded hits", {t3_a, t3_b, t3_c} <= _hits, f"hits={_hits} resp keys={list(rr.keys())}")
check("T3b invariant: recall never sets grounding_due on ANY hit",
      all(v == 0 for v in flags.values()), f"flags={flags}")
conn.close()

# 2026-08-04: T3c (POST /admin/reconcile_grounding on a synthetic mixed
# population) deleted -- that endpoint no longer exists, retired with the
# rest of grounding-v2 + Phase 25. THE-LOOP's assertions model is the
# authority on claim liveness now.

# ===========================================================================
print("\n== T3d: the retired liveness/staleness vocabulary stays deleted (2026-08-04) ==")
# 2026-08-04: _liveness_stamp/_attach_stale_banner/liveness_multiplier are
# DELETED entirely (not just neutered to a no-op 1.0 multiplier, which is what
# this test used to assert on 2026-08-03 — that was itself still half the
# retired generation, still computing and surfacing a verdict/banner on every
# hit). Confirmed live before this cut: an ordinary /recall call returned a
# "stale_banner" field on a hit whose only real signal (assertion state) was
# unchecked. Regression guard: a hit must carry NEITHER "liveness" NOR
# "stale_banner" anywhere in its shape, and must still rank on
# confidence/hybrid-score alone, same as before.
# 2026-08-07: the probe used to be seeded with a FAILING falsifier row to make
# the old code path maximally likely to fire. `falsifiers` is dropped, so the
# probe is now a plain high-confidence insight — the shape assertions below
# are unchanged and remain the real content of this guard.
conn = db()
s_stale = seed_insight(conn, "quixotron unique liveness ranking probe", conf=1.0)
f_fresh = seed_insight(conn, "quixotron unique liveness ranking probe", conf=0.9)
conn.close()

rr = client.post("/recall", json={"query": "quixotron", "project": "infra", "topk": 5}).json()
hits = rr.get("insights") or rr.get("result", {}).get("insights") or []
by_id = {h["id"]: h for h in hits}
hs, hf = by_id.get(s_stale), by_id.get(f_fresh)
check("T3d both probes returned", hs is not None and hf is not None, f"ids={list(by_id)}")
if hs and hf:
    check("T3d no liveness field anywhere on the hit",
          "liveness" not in hs and "liveness" not in hs.get("breakdown", {}), f"{hs}")
    check("T3d no stale_banner field on the hit",
          "stale_banner" not in hs, f"{hs}")
    check("T3d no liveness_verdict/liveness_multiplier in breakdown",
          "liveness_verdict" not in hs.get("breakdown", {})
          and "liveness_multiplier" not in hs.get("breakdown", {}),
          f"breakdown={hs.get('breakdown')}")
    check("T3d ordering follows confidence/hybrid-score alone",
          hs["score"] >= hf["score"],
          f"stale={hs['score']} fresh={hf['score']}")

# ===========================================================================
# T7a — REWRITTEN for WS3a: /save_batch was deleted (zero consumers; WS2 already
# folded batch enrichment into _enrich_insight, exercised via /save_insight).
# The original T7a asserted /save_batch went through _enrich_insight; the same
# hooks are now asserted through the singular path, plus the route's absence.
print("\n== T7a: save enrichment hooks (WS3a: /save_batch removed) ==")
rb_gone = client.post("/save_batch", json={"project": "infra", "insights": []})
check("T7a /save_batch removed (404)", rb_gone.status_code == 404, f"{rb_gone.status_code}")
rb = client.post("/save_insight", json={
    "project": "infra",
    "content": "T7a claim: notify reachable at https://notify.example.com/v1/health from cron",
    "role": "operator",  # bypass the staging tier — direct write path
}).json()
conn = db()
iid = rb.get("id")
check("T7a save_insight inserted", rb.get("ok") is True and iid, f"{rb}")
if iid:
    # 2026-08-04: the falsifier-derivation and volatility-classification
    # assertions are deleted with the hooks they tested. _enrich_insight no
    # longer writes falsifiers, grounding_jobs, or volatility_class -- all
    # three were grounding-v2 / Phase 25 and went with it. Entity extraction
    # is the enrichment that survives, so it is what this now proves ran.
    nents = conn.execute(
        f"SELECT COUNT(*) c FROM entity_links WHERE insight_id = {iid}"
    ).fetchone()["c"]
    check("T7a entity_links written via _enrich_insight", nents >= 1, f"entity_links={nents}")
conn.close()

# 2026-08-04: T4b (provenance-chain traversal for apps/cron/auto-clear-fp-
# patterns.py) deleted -- that cron was the Phase 9 contradiction detector's
# FP-triage janitor, deleted outright in the same session (~75% measured
# false-positive rate; insights #2194, #4245). This test file was not
# updated at the time, and every standalone run since has raised
# FileNotFoundError trying to load a file that no longer exists -- caught
# only now, while touching this file for an unrelated reason. Same failure
# shape as the pre-commit gate not covering anchor/db/tests/*.py (task #13):
# a script-level crash still prints a traceback, which is loud, but nothing
# was running this file routinely enough to notice.

# ===========================================================================
print(f"\n{'='*60}\nRESULT: {len(PASSES)} passed, {len(FAILURES)} failed")
for f_ in FAILURES:
    print(f"  FAIL: {f_}")
try:
    os.unlink(TEMP_DB)
except OSError:
    pass  # windows may hold the WAL briefly; temp dir cleans up
sys.exit(1 if FAILURES else 0)
