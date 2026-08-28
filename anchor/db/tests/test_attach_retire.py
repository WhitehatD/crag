#!/usr/bin/env python3
# coding: utf-8
"""db/checks_store.py — attach() / retire_check(), THE-LOOP §8's remaining
two of five calls (save / attach / recall / report / retire). Standalone
(no pytest — mirrors db/tests/test_checks_save.py).

  T_ATTACH_*  attach() adds one check to an insight that already exists,
              any time after its save — reuses author()'s validation, adds
              the one guarantee author() gets for free at save time: the
              insight_id must actually exist.
  T_REPLACES_*  attach()'s replaces_check_id links a new check to the old
              one it repairs (§8's `replaces`), without retiring the old
              one itself — that stays a separate, explicit call.
  T_RETIRE_*  retire_check() stamps retired_at, is idempotent (does not
              re-stamp), never deletes anything, and a retired check stops
              being offered by pending_for_insight while its history stays
              readable.

Exit codes: 0 = all pass, 1 = any failure.

Run:
  python db/tests/test_attach_retire.py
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


TMP = Path(tempfile.mkdtemp(prefix="crag_attach_retire_"))
MARKER = TMP / "marker.py"
MARKER.write_text("VALUE = 1\nOTHER = 2\n", encoding="utf-8")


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


ITEM_A = {"claim": "what does marker.py say VALUE is", "kind": "file_contains",
          "spec": {"path": str(MARKER), "pattern": "VALUE = 1"}}
ITEM_B = {"claim": "what does marker.py say OTHER is", "kind": "file_contains",
          "spec": {"path": str(MARKER), "pattern": "OTHER = 2"}}
ITEM_C = {"claim": "what does marker.py say VALUE is, asked differently", "kind": "file_contains",
          "spec": {"path": str(MARKER), "pattern": "VALUE = 1"}}


def run_T_ATTACH():
    print("\nT_ATTACH — attach() adds one check to an insight that already exists")
    con = build_db()
    iid = seed_insight(con)

    r = S.attach(con, iid, ITEM_A)
    check("T_ATTACH_ACCEPTED", len(r["accepted"]) == 1 and not r["errors"], repr(r))
    cid = r["accepted"][0]["id"]
    row = con.execute("SELECT insight_id, retired_at, replaces_check_id FROM checks WHERE id = ?", (cid,)).fetchone()
    check("T_ATTACH_INSIGHT_ID_CORRECT", row["insight_id"] == iid, dict(row))
    check("T_ATTACH_NOT_RETIRED", row["retired_at"] is None)
    check("T_ATTACH_NO_REPLACES_BY_DEFAULT", row["replaces_check_id"] is None)

    # A second attach after the insight already has one check — proves
    # "any time after save", not just once.
    r2 = S.attach(con, iid, ITEM_B)
    check("T_ATTACH_SECOND_CALL_ACCEPTED", len(r2["accepted"]) == 1, repr(r2))
    check("T_ATTACH_TWO_CHECKS_NOW_ON_INSIGHT",
          con.execute("SELECT COUNT(*) c FROM checks WHERE insight_id = ?", (iid,)).fetchone()["c"] == 2)

    check("T_ATTACH_UNKNOWN_INSIGHT_REJECTED_NOT_RAISED",
          (lambda r: len(r["accepted"]) == 0 and len(r["errors"]) == 1 and "does not exist" in r["errors"][0]["reason"])
          (S.attach(con, 999999, ITEM_A)))

    # Bad spec on an otherwise-valid attach: costs the check, never raises,
    # matches author()'s own T_CAPTURE contract.
    bad = {"claim": "malformed", "kind": "file_contains", "spec": {"path": str(MARKER)}}  # missing pattern
    rbad = S.attach(con, iid, bad)
    check("T_ATTACH_BAD_SPEC_REJECTED_NOT_RAISED", len(rbad["accepted"]) == 0 and len(rbad["errors"]) == 1, repr(rbad))


def run_T_REPLACES():
    print("\nT_REPLACES — attach()'s replaces_check_id performs retire+attach+link as ONE call")
    con = build_db()
    iid = seed_insight(con)
    old_id = S.attach(con, iid, ITEM_A)["accepted"][0]["id"]

    r = S.attach(con, iid, ITEM_C, replaces_check_id=old_id)
    check("T_REPLACES_ACCEPTED", len(r["accepted"]) == 1, repr(r))
    new_id = r["accepted"][0]["id"]
    check("T_REPLACES_LINK_STAMPED",
          con.execute("SELECT replaces_check_id FROM checks WHERE id = ?", (new_id,)).fetchone()["replaces_check_id"] == old_id)
    # Frozen spec (e401712): "replaces = retire + attach + lineage link as
    # ONE call" — not two calls a caller must remember to make together.
    check("T_REPLACES_OLD_CHECK_AUTO_RETIRED",
          con.execute("SELECT retired_at FROM checks WHERE id = ?", (old_id,)).fetchone()["retired_at"] is not None,
          "attach(replaces_check_id=...) must retire the old check itself, atomically, per the frozen spec")
    check("T_REPLACES_RESULT_REPORTS_RETIREMENT",
          r["accepted"][0].get("retired", {}).get("ok") is True, repr(r["accepted"][0]))

    check("T_REPLACES_UNKNOWN_TARGET_REJECTED",
          (lambda r: len(r["accepted"]) == 0 and "does not exist" in r["errors"][0]["reason"])
          (S.attach(con, iid, ITEM_B, replaces_check_id=999999)))

    # A fresh, still-live check — old_id is already retired by the
    # T_REPLACES_ACCEPTED call above (replaces retires atomically now), so
    # reusing it here would test "already retired" rejection, not the
    # cross-insight rule this check is actually for.
    other_iid = seed_insight(con, "a different insight")
    still_live_id = S.attach(con, iid, ITEM_A)["accepted"][0]["id"]
    check("T_REPLACES_CROSS_INSIGHT_REJECTED",
          (lambda r: len(r["accepted"]) == 0 and "same note" in r["errors"][0]["reason"])
          (S.attach(con, other_iid, ITEM_B, replaces_check_id=still_live_id)))

    check("T_REPLACES_RETIRED_TARGET_REJECTED",
          (lambda r: len(r["accepted"]) == 0 and "already retired" in r["errors"][0]["reason"])
          (S.attach(con, iid, ITEM_B, replaces_check_id=old_id)))


def run_T_RETIRE():
    print("\nT_RETIRE — retire_check() stops future offers, deletes nothing")
    con = build_db()
    iid = seed_insight(con)
    cid = S.attach(con, iid, ITEM_A)["accepted"][0]["id"]

    check("T_RETIRE_PENDING_BEFORE", len(S.pending_for_insight(con, iid)) == 1)

    r = S.retire_check(con, cid)
    check("T_RETIRE_OK", r["ok"] is True and r["retired_at"], repr(r))
    check("T_RETIRE_ROW_STAMPED",
          con.execute("SELECT retired_at FROM checks WHERE id = ?", (cid,)).fetchone()["retired_at"] is not None)
    check("T_RETIRE_ROW_STILL_EXISTS", con.execute("SELECT id FROM checks WHERE id = ?", (cid,)).fetchone() is not None,
          "retiring must never delete the row")
    check("T_RETIRE_NO_LONGER_PENDING", len(S.pending_for_insight(con, iid)) == 0)

    # Idempotent: retiring twice reports already_retired, keeps the ORIGINAL
    # timestamp rather than re-stamping it.
    first_ts = r["retired_at"]
    r2 = S.retire_check(con, cid)
    check("T_RETIRE_IDEMPOTENT_FLAG", r2.get("already_retired") is True, repr(r2))
    check("T_RETIRE_IDEMPOTENT_TIMESTAMP_UNCHANGED", r2["retired_at"] == first_ts,
          f"{r2['retired_at']} != {first_ts}")

    check("T_RETIRE_UNKNOWN_CHECK_REPORTS_FALSE_NOT_RAISED",
          S.retire_check(con, 999999)["ok"] is False)


def main() -> int:
    run_T_ATTACH()
    run_T_REPLACES()
    run_T_RETIRE()

    print(f"\n{len(PASSES)} passed, {len(FAILURES)} failed")
    if FAILURES:
        for f in FAILURES:
            print(f"FAIL: {f}")
        return 1
    print("ALL PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
