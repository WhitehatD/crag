#!/usr/bin/env python3
# coding: utf-8
"""Backfill `checks` / `check_lanes` / `check_results` from THE-LOOP v2's
`assertions` table, BEFORE migration 046 drops it.

NOT part of the `engine-cli.py migrate` auto-chain (same reason as
migrations/039 and /040: this is a by-hand, one-time data-shape migration
with cross-referencing logic, not a pure schema change). Run once, by hand,
in this order:

    1. python anchor/scripts/backfill-checks-v3-from-assertions-v2.py <db_path>
    2. crag-anchor-cli migrate     # applies 045 (creates tables -- IF NOT
                                    # EXISTS makes this a no-op after step 1
                                    # already created them) then 046 (drops
                                    # the old tables)

ALWAYS run against a copy first, or confirm the dump exists: an
operator-local archive OUTSIDE this repo entirely (not merely gitignored),
045_assertions_v2_substrate.json -- full schema + rows for
assertions/assertion_runs/assertion_anchors, integrity checked before this
script was written.

WHAT THIS DOES

For every row in `assertions` (492 on the operator's corpus at authoring
time): one `checks` row (drop `expect` out of spec_json entirely; derive
`reads_json` from the spec fields THE-LOOP's read-surface gate would want),
one `check_lanes` row keyed to THIS device (device_identity.get_device_id),
and -- since every row in the corpus had actually run at least once
(last_run_at IS NOT NULL on all 492, confirmed before writing this script) --
exactly one seed `check_results` row derived from the row's last observed
outcome:

    last_outcome=pass|fail, target_present=1  -> REPLY,  state=baseline
    last_outcome=unverifiable_here, target_present=0     -> ABSENT,  state=gone
    last_outcome=unverifiable_here, target_present=NULL  -> UNREACHABLE, state=not_on_this_machine
    anything else (e.g. a stray 'error')                 -> SKIPPED, logged --
        an executor fault does not map cleanly onto the reader contract's
        three outcomes, and fabricating one would be dishonest. The check
        row is still created; it just starts with no results, exactly like
        a freshly authored check, and gets an honest first observation
        under the new code on next delivery.

The 94,488 `assertion_runs` rows (background-sweep history) are
DELIBERATELY NOT replayed -- see migration 045's own header for why.
`assertion_anchors` (493 rows, the reanchor audit trail) has no successor
and is not migrated -- see migration 046's header.

Idempotency: refuses to run twice. Checks for any existing `checks` row
whose spec_json.migrated_from_assertion_id is set before doing anything.
"""
from __future__ import annotations

import json
import sqlite3
import sys
from datetime import datetime, timezone
from pathlib import Path

if len(sys.argv) != 2:
    print(f"usage: {sys.argv[0]} <db_path>")
    sys.exit(2)

DB_PATH = sys.argv[1]
_THIS_DIR = Path(__file__).resolve().parent
_DB_DIR = _THIS_DIR.parent / "db"
sys.path.insert(0, str(_DB_DIR))

from device_identity import get_device_id  # noqa: E402


def _utcnow_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


def _derive_reads(kind: str, spec: dict) -> list:
    """Best-effort read-surface declaration for a v2 row that never carried
    one explicitly (v2 kept this implicit inside spec_json). Mechanical
    kinds derive cleanly from their own typed fields -- the same derivation
    THE-LOOP §8 describes for `attach`'s `reads` parameter ("derived from
    `asks` where crag can read it itself"). `command_output` could not
    declare a read surface in v2 at all; flagged honestly rather than
    guessed, so item 8's UNDECLARED occasion has something real to offer
    against it later."""
    if kind in ("file_contains", "config_key"):
        return [spec.get("path", "")]
    if kind == "port":
        return [f"{spec.get('host', '')}:{spec.get('port', '')}"]
    if kind == "http":
        return [spec.get("url", "")]
    if kind == "git_history":
        out = [spec.get("repo") or f"project:{spec.get('project', '')}"]
        if spec.get("path"):
            out.append(spec["path"])
        return out
    if kind == "command_output":
        argv = " ".join(spec.get("argv", []))
        return [f"undeclared (migrated from v2 command_output; argv={argv!r}; "
                f"needs a real reads[] declaration -- item 8)"]
    if kind == "judged":
        return list(spec.get("evidence", []))
    return []


def _grade_for(kind: str) -> str:
    if kind == "command_output":
        return "witnessed"
    if kind == "judged":
        return "attested"
    return "measured"


def _result_for(row: sqlite3.Row) -> tuple | None:
    """Return (outcome, state, reply) for one assertions row's LAST
    observation, or None if it does not map onto the reader contract
    (e.g. a stray 'error' -- see module docstring)."""
    outcome = row["last_outcome"]
    present = row["target_present"]
    if outcome in ("pass", "fail") and present == 1:
        reply = row["last_evidence"] or row["last_receipt"] or ""
        return ("REPLY", "baseline", reply)
    if outcome == "unverifiable_here" and present == 0:
        return ("ABSENT", "gone", None)
    if outcome == "unverifiable_here" and present is None:
        return ("UNREACHABLE", "not_on_this_machine", None)
    return None


def main() -> int:
    conn = sqlite3.connect(DB_PATH)
    conn.row_factory = sqlite3.Row

    for t in ("checks", "check_lanes", "check_results"):
        if not conn.execute(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?", (t,)
        ).fetchone():
            print(f"ABORT: table '{t}' does not exist -- apply "
                  f"migrations/045_checks_v3.sql's CREATE TABLE statements "
                  f"first (run this script BEFORE `crag-anchor-cli migrate`, "
                  f"or apply 045.sql manually before running this).")
            return 1

    already = conn.execute(
        "SELECT COUNT(*) n FROM checks WHERE spec_json LIKE '%migrated_from_assertion_id%'"
    ).fetchone()["n"]
    if already:
        print(f"Already applied ({already} migrated rows found in `checks`). "
              f"Refusing to run twice. Exiting cleanly.")
        return 0

    if not conn.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='assertions'").fetchone():
        print("Nothing to backfill: `assertions` table does not exist on this DB "
              "(fresh install, or the legacy table is already gone). Exiting cleanly.")
        return 0

    rows = conn.execute("SELECT * FROM assertions ORDER BY id ASC").fetchall()
    device_id = get_device_id(DB_PATH)
    now = _utcnow_iso()

    n_checks = n_lanes = n_results = n_skipped_result = n_bad_spec = 0

    for r in rows:
        try:
            spec = json.loads(r["spec_json"])
        except (TypeError, ValueError):
            n_bad_spec += 1
            spec = {}
        spec.pop("expect", None)  # the entire point of this migration
        spec["migrated_from_assertion_id"] = r["id"]  # idempotency marker + audit trail

        reads = _derive_reads(r["kind"], spec)

        cur = conn.execute(
            """INSERT INTO checks
                 (insight_id, label, asks, proposition_fp, kind, spec_json,
                  reads_json, substrate_fp, host_scope, authored_by, trust,
                  replaces_check_id, retired_at, created_at, updated_at)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, ?, ?)""",
            (r["insight_id"], r["claim"][:120], r["claim"], r["proposition_fp"],
             r["kind"], json.dumps(spec, sort_keys=True), json.dumps(reads),
             r["substrate_fp"], r["host_scope"], r["authored_by"], r["trust"],
             r["created_at"], r["updated_at"]),
        )
        check_id = cur.lastrowid
        n_checks += 1

        lane_cur = conn.execute(
            """INSERT INTO check_lanes (check_id, device_id, binding_desc, created_at)
               VALUES (?, ?, ?, ?)""",
            (check_id, device_id, "migrated from v2 assertions substrate", now),
        )
        lane_id = lane_cur.lastrowid
        n_lanes += 1

        seeded = _result_for(r)
        if seeded is None:
            n_skipped_result += 1
            continue
        outcome, state, reply = seeded
        receipt = {
            "receipt": r["last_receipt"] or "",
            "migrated_from": "assertions_v2",
            "assertion_id": r["id"],
        }
        conn.execute(
            """INSERT INTO check_results
                 (check_lane_id, seq, outcome, reply, state, grade, receipt_json,
                  world_commit, world_dirty, session_id, harness, answering_model,
                  ran_at, duration_ms)
               VALUES (?, 1, ?, ?, ?, ?, ?, NULL, NULL, NULL, NULL, NULL, ?, NULL)""",
            (lane_id, outcome, reply, state, _grade_for(r["kind"]),
             json.dumps(receipt), r["last_run_at"]),
        )
        n_results += 1

    conn.commit()
    print(f"checks:        {n_checks}")
    print(f"check_lanes:   {n_lanes}")
    print(f"check_results: {n_results}  (skipped, no clean mapping: {n_skipped_result})")
    if n_bad_spec:
        print(f"WARNING: {n_bad_spec} rows had unparseable spec_json (backfilled with empty spec)")
    conn.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
