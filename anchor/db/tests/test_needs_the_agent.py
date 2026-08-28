#!/usr/bin/env python3
# coding: utf-8
"""db/checks_store.py — needs_the_agent_for_insight_ids(), THE-LOOP §5's
third non-observation state surfaced at delivery. Standalone (no pytest —
mirrors db/tests/test_checks_save.py / test_attach_retire.py).

  T_NEEDS_*  judged/command_output checks (crag structurally cannot run
             either) are returned; file_contains/config_key/port/http/
             git_history checks (crag CAN run these) are not — that
             population belongs to pending_for_insight instead, never
             here, so a check is never double-announced.
  T_SCOPE_*  Retired checks are excluded (retiring stops future offers,
             this counts). Results are scoped exactly to the requested
             insight_ids — no leakage from other insights, no crash on
             an empty list.

Exit codes: 0 = all pass, 1 = any failure.

Run:
  python db/tests/test_needs_the_agent.py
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

import checks_store as S  # noqa: E402

FAILURES: list[str] = []
PASSES: list[str] = []


def check(name: str, cond: bool, detail: str = "") -> None:
    if cond:
        PASSES.append(name)
        print(f"  [v] {name}")
    else:
        FAILURES.append(f"{name}: {detail}")
        print(f"  [x] {name}: {detail}")


TMP = Path(tempfile.mkdtemp(prefix="crag_needs_agent_"))
MARKER = TMP / "marker.py"
MARKER.write_text("VALUE = 1\n", encoding="utf-8")


def build_db() -> sqlite3.Connection:
    con = sqlite3.connect(":memory:")
    con.row_factory = sqlite3.Row
    con.executescript((DB_DIR / "schema.sql").read_text(encoding="utf-8"))
    for m in sorted((DB_DIR / "migrations").glob("*.sql")):
        try:
            con.executescript(m.read_text(encoding="utf-8"))
        except sqlite3.OperationalError as exc:
            if "duplicate column" not in str(exc):
                raise
    return con


def seed_insight(con: sqlite3.Connection, content: str = "an insight") -> int:
    con.execute(
        "INSERT INTO insights (project, type, content, tags, created_at, updated_at) "
        "VALUES ('crag', 'gotcha', ?, '', '2026-08-24T00:00:00+00:00', '2026-08-24T00:00:00+00:00')",
        (content,),
    )
    con.commit()
    return con.execute("SELECT last_insert_rowid() AS i").fetchone()["i"]


JUDGED_ITEM = {"claim": "is this codebase's error handling consistent with its own stated style",
               "kind": "judged",
               "spec": {"question": "is error handling consistent with the stated style?",
                        "evidence": [str(MARKER)]},
               "reads": [str(MARKER)]}
COMMAND_ITEM = {"claim": "what does `git status --short` report for this repo",
                "kind": "command_output", "spec": {"argv": ["git", "status", "--short"]},
                "reads": [str(TMP)]}
RUNNABLE_ITEM = {"claim": "what does marker.py say VALUE is", "kind": "file_contains",
                 "spec": {"path": str(MARKER), "pattern": "VALUE = 1"}}


def run_T_NEEDS():
    print("\nT_NEEDS — judged/command_output surfaced, crag-runnable kinds are not")
    con = build_db()
    iid = seed_insight(con)

    judged_id = S.attach(con, iid, JUDGED_ITEM)["accepted"][0]["id"]
    cmd_id = S.attach(con, iid, COMMAND_ITEM)["accepted"][0]["id"]
    runnable_id = S.attach(con, iid, RUNNABLE_ITEM)["accepted"][0]["id"]

    rows = S.needs_the_agent_for_insight_ids(con, [iid])
    ids = {r["id"] for r in rows}
    check("T_NEEDS_JUDGED_PRESENT", judged_id in ids, ids)
    check("T_NEEDS_COMMAND_PRESENT", cmd_id in ids, ids)
    check("T_NEEDS_RUNNABLE_ABSENT", runnable_id not in ids,
          "a check crag CAN run must never appear in needs_the_agent")
    check("T_NEEDS_COUNT_EXACT", len(rows) == 2, rows)

    pending_ids = {r["id"] for r in S.pending_for_insight(con, iid)}
    check("T_NEEDS_NEVER_DOUBLE_ANNOUNCED",
          ids.isdisjoint(pending_ids),
          "a check must appear in needs_the_agent XOR pending_for_insight, never both")

    row = next(r for r in rows if r["id"] == judged_id)
    check("T_NEEDS_ROW_SHAPE", row["insight_id"] == iid and row["kind"] == "judged" and row["claim"], row)


def run_T_SCOPE():
    print("\nT_SCOPE — retirement, empty input, and multi-insight isolation")
    con = build_db()
    iid1 = seed_insight(con, "insight one")
    iid2 = seed_insight(con, "insight two")

    j1 = S.attach(con, iid1, JUDGED_ITEM)["accepted"][0]["id"]
    j2 = S.attach(con, iid2, JUDGED_ITEM)["accepted"][0]["id"]

    check("T_SCOPE_EMPTY_LIST", S.needs_the_agent_for_insight_ids(con, []) == [])
    check("T_SCOPE_NONE_INPUT", S.needs_the_agent_for_insight_ids(con, None) == [])

    only1 = S.needs_the_agent_for_insight_ids(con, [iid1])
    check("T_SCOPE_NO_LEAK_FROM_OTHER_INSIGHT",
          {r["id"] for r in only1} == {j1},
          f"querying insight {iid1} alone must not surface insight {iid2}'s check")

    both = S.needs_the_agent_for_insight_ids(con, [iid1, iid2])
    check("T_SCOPE_MULTI_INSIGHT", {r["id"] for r in both} == {j1, j2}, both)

    S.retire_check(con, j1)
    after_retire = S.needs_the_agent_for_insight_ids(con, [iid1, iid2])
    check("T_SCOPE_RETIRED_EXCLUDED",
          {r["id"] for r in after_retire} == {j2},
          "a retired judged/command_output check must stop being surfaced here too")


def run_T_LIMIT():
    print("\nT_LIMIT — this is a notice, not a growing backlog")
    con = build_db()
    iid = seed_insight(con, "insight with many judged checks")
    for i in range(30):
        item = {"claim": f"is fixture question number {i} internally consistent",
                "kind": "judged",
                "spec": {"question": f"is fixture question {i} consistent?", "evidence": [str(MARKER)]},
                "reads": [str(MARKER)]}
        r = S.attach(con, iid, item)
        assert r["accepted"], r  # sanity — not the thing under test

    default_cap = S.needs_the_agent_for_insight_ids(con, [iid])
    check("T_LIMIT_DEFAULT_CAPS_AT_20", len(default_cap) == 20,
          f"30 live checks exist, default limit=20 must cap the notice, got {len(default_cap)}")

    custom = S.needs_the_agent_for_insight_ids(con, [iid], limit=5)
    check("T_LIMIT_CUSTOM_RESPECTED", len(custom) == 5, len(custom))

    generous = S.needs_the_agent_for_insight_ids(con, [iid], limit=100)
    check("T_LIMIT_ALL_30_WHEN_LIMIT_EXCEEDS_COUNT", len(generous) == 30, len(generous))


def main() -> int:
    run_T_NEEDS()
    run_T_SCOPE()
    run_T_LIMIT()

    print(f"\n{len(PASSES)} passed, {len(FAILURES)} failed")
    if FAILURES:
        for f in FAILURES:
            print(f"FAIL: {f}")
        return 1
    print("ALL PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
