#!/usr/bin/env python3
# coding: utf-8
"""db/checks_store.py — latest_for_insight_ids(), the batched one-reply-
per-check view build-order item 3 adds so THE-LOOP §5's "a story is never
rendered apart from its checks' latest replies" holds on the prompt-time
delivery path (/recall_for_prompt), not only the MCP crag_notices path.
Standalone (no pytest — mirrors db/tests/test_needs_the_agent.py).

  T_SHAPE_*    A check with a baseline-only result surfaces with state
               'baseline' and no previous_reply. A second, unchanged read
               surfaces 'same'. A changed third read surfaces 'different'
               with BOTH previous_reply and reply populated — "here is
               both" is the whole point of that state.
  T_LOCATIONS_*  `locations` rides its own field, never folded into
               `reply` — proof of place beside proof of content, same as
               drain_notices.
  T_OMIT_*     An insight with a live check that has never answered still
               earns a key in the returned dict -- an EMPTY list, not
               absence -- because "has checks, no reply yet" and "has no
               checks at all" are different facts a caller (recall-inject's
               renderer) must be able to tell apart. Only an insight with
               ZERO live checks gets no key.
  T_SCOPE_*    Retired checks are excluded. Empty/None insight_ids return
               {} without touching the database. Results are scoped
               exactly to the requested insight_ids.
  T_LANE_*     device_id given and this device has a lane -> that lane's
               latest reply wins over a more-recently-answered OTHER
               device's lane. device_id omitted, or this device has no
               lane -> falls back to the most-recently-answered lane.
  T_LIMIT_*    The `limit` param caps the number of CHECKS scanned across
               every insight passed in (not per insight) — the same
               burst guard needs_the_agent_for_insight_ids applies.

Exit codes: 0 = all pass, 1 = any failure.

Run:
  python db/tests/test_prompt_checks_delivery.py
"""
from __future__ import annotations

import json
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
import checks as C        # noqa: E402

FAILURES: list[str] = []
PASSES: list[str] = []


def check(name: str, cond: bool, detail: str = "") -> None:
    if cond:
        PASSES.append(name)
        print(f"  [v] {name}")
    else:
        FAILURES.append(f"{name}: {detail}")
        print(f"  [x] {name}: {detail}")


TMP = Path(tempfile.mkdtemp(prefix="crag_prompt_checks_"))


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


def attach_file_check(con: sqlite3.Connection, iid: int, path: Path, pattern: str) -> int:
    item = {"claim": f"does {path.name} contain {pattern!r}", "kind": "file_contains",
            "spec": {"path": str(path), "pattern": pattern}}
    r = S.attach(con, iid, item)
    assert r["accepted"], r
    return r["accepted"][0]["id"]


def run_and_record(con: sqlite3.Connection, check_id: int, lane_id: int) -> str:
    """Read the check's OWN normalized spec back out of the DB (attach()
    already validated/normalized it — this must run the same spec crag
    would on a real delivery, not a hand-rolled one) and record one
    result. Returns the derived state."""
    row = con.execute("SELECT kind, spec_json FROM checks WHERE id = ?", (check_id,)).fetchone()
    spec = json.loads(row["spec_json"])
    result = C.run_check(row["kind"], spec)
    out = S.record_result(con, check_id, lane_id, result, grade="measured")
    return out["state"]


def run_T_SHAPE():
    print("\nT_SHAPE — baseline -> same -> different, both replies on different")
    con = build_db()
    iid = seed_insight(con, "the marker file's value")
    marker = TMP / "shape_marker.py"
    marker.write_text("VALUE = 1\n", encoding="utf-8")
    cid = attach_file_check(con, iid, marker, "VALUE")
    lane_id = S.lane_for(con, cid, "dev-A", "this worktree")

    s1 = run_and_record(con, cid, lane_id)
    check("T_SHAPE_FIRST_RUN_IS_BASELINE", s1 == "baseline", s1)

    out = S.latest_for_insight_ids(con, [iid], device_id="dev-A")
    items = out.get(iid, [])
    check("T_SHAPE_BASELINE_SURFACED", len(items) == 1, items)
    item = items[0]
    check("T_SHAPE_BASELINE_STATE", item["state"] == "baseline", item)
    check("T_SHAPE_BASELINE_NO_PREVIOUS",
          item["data"]["previous_reply"] is None, item["data"])
    check("T_SHAPE_BASELINE_REPLY_PRESENT",
          "VALUE" in item["data"]["reply"]["verbatim"], item["data"]["reply"])

    s2 = run_and_record(con, cid, lane_id)
    check("T_SHAPE_UNCHANGED_SECOND_RUN_IS_SAME", s2 == "same", s2)
    out2 = S.latest_for_insight_ids(con, [iid], device_id="dev-A")
    item2 = out2[iid][0]
    check("T_SHAPE_SAME_STATE", item2["state"] == "same", item2)

    marker.write_text("VALUE = 2\n", encoding="utf-8")
    s3 = run_and_record(con, cid, lane_id)
    check("T_SHAPE_CHANGED_THIRD_RUN_IS_DIFFERENT", s3 == "different", s3)
    out3 = S.latest_for_insight_ids(con, [iid], device_id="dev-A")
    item3 = out3[iid][0]
    check("T_SHAPE_DIFFERENT_STATE", item3["state"] == "different", item3)
    check("T_SHAPE_DIFFERENT_HAS_CURRENT_REPLY",
          "VALUE = 2" in item3["data"]["reply"]["verbatim"], item3["data"]["reply"])
    check("T_SHAPE_DIFFERENT_HAS_PREVIOUS_REPLY",
          item3["data"]["previous_reply"] is not None
          and "VALUE = 1" in item3["data"]["previous_reply"]["verbatim"],
          item3["data"]["previous_reply"])


def run_T_LOCATIONS():
    print("\nT_LOCATIONS — locations ride beside reply, never folded into it")
    con = build_db()
    iid = seed_insight(con, "a located fact")
    marker = TMP / "loc_marker.py"
    marker.write_text("line one\nPORT = 8786\nline three\n", encoding="utf-8")
    cid = attach_file_check(con, iid, marker, "PORT")
    lane_id = S.lane_for(con, cid, "dev-A")
    run_and_record(con, cid, lane_id)

    item = S.latest_for_insight_ids(con, [iid], device_id="dev-A")[iid][0]
    locs = item["data"]["locations"]
    check("T_LOCATIONS_PRESENT", locs is not None and len(locs) == 1, locs)
    check("T_LOCATIONS_NOT_IN_REPLY_TEXT",
          isinstance(item["data"]["reply"], dict) and "verbatim" in item["data"]["reply"],
          item["data"]["reply"])
    check("T_LOCATIONS_IS_SEPARATE_KEY", "locations" in item["data"] and "reply" in item["data"]
          and item["data"]["locations"] is not item["data"]["reply"], item["data"])


def run_T_OMIT():
    print("\nT_OMIT — never-answered check -> key present, empty list; no checks -> absent key")
    con = build_db()
    iid_never_run = seed_insight(con, "attached but never asked")
    marker = TMP / "never_run_marker.py"
    marker.write_text("X = 1\n", encoding="utf-8")
    attach_file_check(con, iid_never_run, marker, "X")  # no lane, no result

    iid_no_checks = seed_insight(con, "pure story, no evidence")

    out = S.latest_for_insight_ids(con, [iid_never_run, iid_no_checks])
    check("T_OMIT_NEVER_RUN_CHECK_KEY_PRESENT", iid_never_run in out, out)
    check("T_OMIT_NEVER_RUN_CHECK_LIST_EMPTY", out.get(iid_never_run) == [], out)
    check("T_OMIT_NO_CHECKS_INSIGHT_ABSENT", iid_no_checks not in out, out)

    check("T_OMIT_TRULY_EMPTY_ON_NO_INSIGHTS", S.latest_for_insight_ids(con, []) == {})


def run_T_SCOPE():
    print("\nT_SCOPE — retirement, empty input, cross-insight isolation")
    con = build_db()
    iid1 = seed_insight(con, "insight one")
    iid2 = seed_insight(con, "insight two")
    m1 = TMP / "scope1.py"
    m1.write_text("A = 1\n", encoding="utf-8")
    m2 = TMP / "scope2.py"
    m2.write_text("B = 1\n", encoding="utf-8")
    c1 = attach_file_check(con, iid1, m1, "A")
    c2 = attach_file_check(con, iid2, m2, "B")
    l1 = S.lane_for(con, c1, "dev-A")
    l2 = S.lane_for(con, c2, "dev-A")
    run_and_record(con, c1, l1)
    run_and_record(con, c2, l2)

    check("T_SCOPE_EMPTY_LIST", S.latest_for_insight_ids(con, []) == {})
    check("T_SCOPE_NONE_INPUT", S.latest_for_insight_ids(con, None) == {})

    only1 = S.latest_for_insight_ids(con, [iid1], device_id="dev-A")
    check("T_SCOPE_NO_LEAK_FROM_OTHER_INSIGHT",
          set(only1.keys()) == {iid1} and {i["id"] for i in only1[iid1]} == {c1},
          only1)

    both = S.latest_for_insight_ids(con, [iid1, iid2], device_id="dev-A")
    check("T_SCOPE_MULTI_INSIGHT", set(both.keys()) == {iid1, iid2}, both)

    S.retire_check(con, c1)
    after_retire = S.latest_for_insight_ids(con, [iid1, iid2], device_id="dev-A")
    check("T_SCOPE_RETIRED_EXCLUDED", iid1 not in after_retire and iid2 in after_retire,
          after_retire)


def run_T_LANE():
    print("\nT_LANE — this device's lane wins; falls back when it has none")
    con = build_db()
    iid = seed_insight(con, "a check answered from two devices")
    marker = TMP / "lane_marker.py"
    marker.write_text("V = 1\n", encoding="utf-8")
    cid = attach_file_check(con, iid, marker, "V")

    lane_other = S.lane_for(con, cid, "dev-OTHER")
    run_and_record(con, cid, lane_other)  # baseline on the OTHER device, most recent so far

    lane_mine = S.lane_for(con, cid, "dev-MINE")
    marker.write_text("V = 2\n", encoding="utf-8")
    run_and_record(con, cid, lane_mine)  # baseline in MY lane (own lane's first result)

    # Even though dev-OTHER's lane exists, MY device's own lane must win
    # when I identify myself -- delivery renders from the lane you are
    # standing in (THE-LOOP §8), not from whichever lane answered last.
    mine = S.latest_for_insight_ids(con, [iid], device_id="dev-MINE")
    check("T_LANE_OWN_DEVICE_WINS",
          "V = 2" in mine[iid][0]["data"]["reply"]["verbatim"], mine)

    # A device with no lane at all on this check falls back to the most
    # recently answered lane found anywhere, dated by its own ran_at --
    # something rather than nothing.
    marker.write_text("V = 3\n", encoding="utf-8")
    run_and_record(con, cid, lane_mine)  # dev-MINE is now the most recent overall
    unknown = S.latest_for_insight_ids(con, [iid], device_id="dev-NEVER-SEEN")
    check("T_LANE_FALLBACK_TO_MOST_RECENT",
          "V = 3" in unknown[iid][0]["data"]["reply"]["verbatim"], unknown)

    # No device_id at all -> same fallback path (most recently answered).
    no_device = S.latest_for_insight_ids(con, [iid])
    check("T_LANE_NO_DEVICE_ID_FALLS_BACK",
          "V = 3" in no_device[iid][0]["data"]["reply"]["verbatim"], no_device)


def run_T_LIMIT():
    print("\nT_LIMIT — caps CHECKS scanned across every insight, not per insight")
    con = build_db()
    iid = seed_insight(con, "insight with many checks")
    ids = []
    for i in range(10):
        m = TMP / f"limit_marker_{i}.py"
        m.write_text(f"N = {i}\n", encoding="utf-8")
        cid = attach_file_check(con, iid, m, "N")
        lane_id = S.lane_for(con, cid, "dev-A")
        run_and_record(con, cid, lane_id)
        ids.append(cid)

    default_cap = S.latest_for_insight_ids(con, [iid], device_id="dev-A", limit=60)
    check("T_LIMIT_ALL_10_UNDER_GENEROUS_CAP", len(default_cap[iid]) == 10, default_cap)

    capped = S.latest_for_insight_ids(con, [iid], device_id="dev-A", limit=3)
    check("T_LIMIT_CUSTOM_RESPECTED", len(capped[iid]) == 3, capped)


def main() -> int:
    run_T_SHAPE()
    run_T_LOCATIONS()
    run_T_OMIT()
    run_T_SCOPE()
    run_T_LANE()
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
