#!/usr/bin/env python3
# coding: utf-8
"""db/lane_identity.py — opaque per-checkout lane identity (THE-LOOP §8,
build item 2). Standalone (no pytest — mirrors db/tests/test_checks_save.py).

What is being defended:

  T_MINT_*      Minting is stable for one checkout, distinct across
                checkouts, and survives a rename — proving identity is
                persisted BESIDE the checkout, never derived from its path,
                name, or any other inferrable string ("equivalence is
                identity, not inference", §8).
  T_DEGRADE_*   A missing project root, and a present-but-corrupt lane
                file, both degrade to a fresh mint rather than crash or
                silently collapse into another checkout's identity.
  T_STANDING_*  standing_binding_for_project resolves a project slug to its
                device-local root (db/project_roots.py) and mints/reads
                THAT root's token — and falls back to the pre-item-2
                literal "local" when the project/root can't be resolved,
                so unattributed checks keep landing in the one lane they
                always have.
  T_LANES_*     Two checkouts on one device (device_id constant, binding
                real per-checkout tokens) mint two distinct check_lanes
                rows and record independent result sequences whose
                same/different comparisons never cross — end to end through
                checks_store, using REAL lane_identity-minted bindings
                rather than hand-typed literals like "this worktree".

Exit codes: 0 = all pass, 1 = any failure.

Run:
  python db/tests/test_lane_identity.py
"""
from __future__ import annotations

import os
import shutil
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

import checks              # noqa: E402
import checks_store as S   # noqa: E402
import lane_identity as L  # noqa: E402

FAILURES: list[str] = []
PASSES: list[str] = []


def check(name: str, cond: bool, detail: str = "") -> None:
    if cond:
        PASSES.append(name)
        print(f"  [v] {name}")
    else:
        FAILURES.append(f"{name}: {detail}")
        print(f"  [x] {name}: {detail}")


SCRATCH = Path(tempfile.mkdtemp(prefix="crag_lane_identity_"))


def new_checkout(name: str) -> Path:
    """A fresh, real directory standing in for one worktree/clone."""
    p = SCRATCH / name
    p.mkdir(parents=True, exist_ok=True)
    return p


def build_db() -> sqlite3.Connection:
    """Schema + every migration, exactly as CI bootstraps its fixture."""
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


def seed_insight(con: sqlite3.Connection, project=None, content: str = "an insight") -> int:
    con.execute(
        "INSERT INTO insights (project, type, content, tags, created_at, updated_at) "
        "VALUES (?, 'gotcha', ?, '', '2026-08-24T00:00:00+00:00', '2026-08-24T00:00:00+00:00')",
        (project, content),
    )
    con.commit()
    return con.execute("SELECT last_insert_rowid() AS i").fetchone()["i"]


def seed_check(con: sqlite3.Connection, insight_id: int, label: str = "a check") -> int:
    """A minimal checks row — no need to go through checks.author() here,
    these tests are about lane_identity + checks_store.lane_for/record_result,
    not about check capture."""
    now = "2026-08-24T00:00:00+00:00"
    cur = con.execute(
        "INSERT INTO checks (insight_id, label, asks, proposition_fp, kind, spec_json, "
        "reads_json, host_scope, authored_by, trust, created_at, updated_at) "
        "VALUES (?,?,?,?, 'file_contains', '{}', '[]', 'portable', 'agent', 'local', ?, ?)",
        (insight_id, label, label, f"fp-{label}", now, now),
    )
    con.commit()
    return cur.lastrowid


def rec(con, check_id, lane_id, reply, outcome="REPLY"):
    return S.record_result(con, check_id, lane_id,
                           checks.CheckResult(outcome, reply, "r", ""), grade="measured")


# ---------------------------------------------------------------------------
# Minting: stable, distinct, path-independent
# ---------------------------------------------------------------------------

def run_T_MINT():
    print("\nT_MINT — minting is stable, distinct per checkout, and path-independent")
    L.reset_cache()

    a = new_checkout("checkout-a")
    b = new_checkout("checkout-b")

    tok_a1 = L.lane_binding(a)
    tok_a2 = L.lane_binding(a)
    check("T_MINT_STABLE_SAME_CHECKOUT", tok_a1 == tok_a2, f"{tok_a1} vs {tok_a2}")

    tok_b = L.lane_binding(b)
    check("T_MINT_DIFFERENT_CHECKOUTS_DIFFER", tok_b != tok_a1, f"{tok_b} vs {tok_a1}")

    check("T_MINT_PERSISTED_ON_DISK", (a / ".crag" / "lane").exists())
    on_disk = (a / ".crag" / "lane").read_text(encoding="utf-8").strip()
    check("T_MINT_FILE_MATCHES_RETURNED_TOKEN", on_disk == tok_a1, f"{on_disk} vs {tok_a1}")

    # `.crag/` is self-ignoring regardless of what the HOST project's own
    # .gitignore covers -- verified 2026-08-26 that a real sibling project
    # on this machine ignores only `.crag/mcp.json` and has other `.crag/*`
    # files committed, so a lane minted while checking THAT project cannot
    # rely on the host repo's own .gitignore to keep the token untracked.
    gi = a / ".crag" / ".gitignore"
    check("T_MINT_WRITES_SELF_IGNORING_GITIGNORE", gi.exists() and gi.read_text(encoding="utf-8").strip() == "*",
          f"exists={gi.exists()} content={gi.read_text(encoding='utf-8') if gi.exists() else None!r}")

    # An existing .crag/.gitignore (a project managing that dir its own way)
    # must never be overwritten.
    c = new_checkout("checkout-c")
    (c / ".crag").mkdir(parents=True, exist_ok=True)
    (c / ".crag" / ".gitignore").write_text("custom-managed\n", encoding="utf-8")
    L.lane_binding(c)
    check("T_MINT_NEVER_OVERWRITES_EXISTING_GITIGNORE",
          (c / ".crag" / ".gitignore").read_text(encoding="utf-8") == "custom-managed\n",
          (c / ".crag" / ".gitignore").read_text(encoding="utf-8"))

    check("T_MINT_NOT_PATH_DERIVED",
          tok_a1 != tok_b and str(a) != str(b),
          "two distinct paths must not coincidentally collide")

    # Rename the checkout — the token lives INSIDE the directory, so it must
    # travel with it. A path-derived scheme (hash of the directory name/repo
    # root) would fail this; a token persisted beside the checkout does not.
    renamed = SCRATCH / "checkout-a-renamed"
    shutil.move(str(a), str(renamed))
    tok_a_renamed = L.lane_binding(renamed)
    check("T_MINT_SURVIVES_RENAME", tok_a_renamed == tok_a1,
          f"{tok_a_renamed} vs {tok_a1}")


# ---------------------------------------------------------------------------
# Degradation: missing root, corrupt file — never crash, never silently
# collapse into someone else's identity
# ---------------------------------------------------------------------------

def run_T_DEGRADE():
    print("\nT_DEGRADE — missing/corrupt roots degrade, never crash, never collide")
    L.reset_cache()

    fb1 = L.lane_binding(None)
    fb2 = L.lane_binding(None)
    check("T_DEGRADE_MISSING_ROOT_NO_CRASH", isinstance(fb1, str) and len(fb1) > 0)
    check("T_DEGRADE_MISSING_ROOT_STABLE_IN_PROCESS", fb1 == fb2, f"{fb1} vs {fb2}")

    fb_empty_str = L.lane_binding("")
    check("T_DEGRADE_EMPTY_STRING_ALSO_FALLS_BACK", fb_empty_str == fb1, f"{fb_empty_str} vs {fb1}")

    # A checkout with a genuinely different real root must NOT collapse into
    # the same fallback identity as a missing root.
    real = new_checkout("checkout-degrade-real")
    tok_real = L.lane_binding(real)
    check("T_DEGRADE_REAL_ROOT_NEVER_COLLIDES_WITH_FALLBACK", tok_real != fb1,
          f"{tok_real} vs {fb1}")

    # A present-but-corrupt lane file (invalid utf-8 bytes) must be treated
    # as absent — minted fresh, not crash, not propagate garbage.
    corrupt_root = new_checkout("checkout-corrupt")
    lane_dir = corrupt_root / ".crag"
    lane_dir.mkdir(parents=True, exist_ok=True)
    (lane_dir / "lane").write_bytes(b"\xff\xfe\x00\x01\x02")
    try:
        tok_corrupt = L.lane_binding(corrupt_root)
        crashed = False
    except Exception as exc:  # pragma: no cover — this is exactly what must NOT happen
        tok_corrupt = None
        crashed = True
        print(f"    (unexpected exception: {exc})")
    check("T_DEGRADE_CORRUPT_FILE_NO_CRASH", not crashed)
    check("T_DEGRADE_CORRUPT_FILE_REMINTS", bool(tok_corrupt), str(tok_corrupt))

    # An empty (zero-byte) lane file is likewise treated as absent.
    empty_root = new_checkout("checkout-empty-file")
    lane_dir2 = empty_root / ".crag"
    lane_dir2.mkdir(parents=True, exist_ok=True)
    (lane_dir2 / "lane").write_text("", encoding="utf-8")
    tok_empty = L.lane_binding(empty_root)
    check("T_DEGRADE_EMPTY_FILE_REMINTS", bool(tok_empty) and tok_empty.strip() == tok_empty,
          str(tok_empty))


# ---------------------------------------------------------------------------
# standing_binding_for_project — the project-slug -> root -> token chain
# ---------------------------------------------------------------------------

def run_T_STANDING():
    print("\nT_STANDING — standing_binding_for_project resolves through project_roots")
    L.reset_cache()
    con = build_db()

    project_root = new_checkout("checkout-project-demo")
    now = "2026-08-24T00:00:00+00:00"
    con.execute(
        "INSERT INTO session_meta (session_uuid, project, cwd, started_at, last_seen_at, source) "
        "VALUES ('sess-1', 'demo', ?, ?, ?, 'hook')",
        (str(project_root), now, now),
    )
    con.commit()

    expected = L.lane_binding(project_root)
    got = L.standing_binding_for_project(con, "demo")
    check("T_STANDING_RESOLVES_SAME_TOKEN_AS_DIRECT_MINT", got == expected, f"{got} vs {expected}")

    check("T_STANDING_NO_PROJECT_FALLS_BACK_TO_LOCAL",
          L.standing_binding_for_project(con, None) == "local")
    check("T_STANDING_UNRESOLVABLE_PROJECT_FALLS_BACK",
          L.standing_binding_for_project(con, "no-such-project-anywhere") == "local")
    check("T_STANDING_CUSTOM_FALLBACK_HONORED",
          L.standing_binding_for_project(con, None, fallback="custom") == "custom")
    con.close()


# ---------------------------------------------------------------------------
# End to end through checks_store: two checkouts, one device, independent
# lanes, comparisons never cross
# ---------------------------------------------------------------------------

def run_T_LANES():
    print("\nT_LANES — two checkouts on one device are two lanes, end to end")
    L.reset_cache()
    con = build_db()
    iid = seed_insight(con)
    cid = seed_check(con, iid)

    worktree1 = new_checkout("checkout-lanes-1")
    worktree2 = new_checkout("checkout-lanes-2")
    binding1 = L.lane_binding(worktree1)
    binding2 = L.lane_binding(worktree2)
    check("T_LANES_BINDINGS_DIFFER", binding1 != binding2, f"{binding1} vs {binding2}")

    device = "devA"  # one machine
    lane1 = S.lane_for(con, cid, device, binding1)
    lane2 = S.lane_for(con, cid, device, binding2)
    check("T_LANES_MINT_DISTINCT_LANE_ROWS", lane1 != lane2, f"{lane1} vs {lane2}")
    # Get-or-mint is stable for the same binding.
    check("T_LANES_GET_OR_MINT_STABLE", S.lane_for(con, cid, device, binding1) == lane1)

    r1a = rec(con, cid, lane1, "8786")
    r1b = rec(con, cid, lane1, "9000")
    check("T_LANES_1_SEQ_STARTS_AT_ONE_AND_DIFFERS", [r1a["seq"], r1a["state"]] == [1, "baseline"]
          and [r1b["seq"], r1b["state"]] == [2, "different"], str((r1a, r1b)))

    # Lane 2 has never answered — its first reply is its OWN baseline, even
    # though it happens to equal lane 1's very first reply, and even though
    # it happens to equal lane 1's CURRENT latest reply. Two lanes never
    # produce a `different` against each other (§8).
    r2a = rec(con, cid, lane2, "8786")
    check("T_LANES_2_STARTS_ITS_OWN_BASELINE", [r2a["seq"], r2a["state"]] == [1, "baseline"],
          str(r2a))
    r2b = rec(con, cid, lane2, "8786")
    check("T_LANES_2_SAME_AGAINST_ITS_OWN_PAST_ONLY", r2b["state"] == "same", str(r2b))
    # Lane 2's latest ("8786") now differs from lane 1's latest ("9000") —
    # that comparison is never made by record_result; assert only that
    # lane 2's own sequence stayed self-consistent.
    check("T_LANES_2_SEQ_INDEPENDENT_OF_LANE_1", r2b["seq"] == 2, str(r2b))

    rows1 = con.execute(
        "SELECT seq, state FROM check_results WHERE check_lane_id=? ORDER BY seq", (lane1,)
    ).fetchall()
    rows2 = con.execute(
        "SELECT seq, state FROM check_results WHERE check_lane_id=? ORDER BY seq", (lane2,)
    ).fetchall()
    check("T_LANES_SEQUENCES_INDEPENDENT",
          [r["seq"] for r in rows1] == [1, 2] and [r["seq"] for r in rows2] == [1, 2],
          str((list(rows1), list(rows2))))
    con.close()


# ---------------------------------------------------------------------------
# Delivery: a drain never consumes a lane it is not standing in
# ---------------------------------------------------------------------------

def run_T_DRAIN():
    print("\nT_DRAIN — delivery renders from the lane you are standing in")
    L.reset_cache()
    con = build_db()
    iid = seed_insight(con)
    cid = seed_check(con, iid)

    mine = L.lane_binding(new_checkout("checkout-drain-mine"))
    lane_mine = S.lane_for(con, cid, "devA", mine)
    lane_theirs = S.lane_for(con, cid, "devB", "their worktree")

    # One `different` in each lane.
    rec(con, cid, lane_mine, "8786")
    rec(con, cid, lane_mine, "9000")
    rec(con, cid, lane_theirs, "8786")
    rec(con, cid, lane_theirs, "7777")

    out = S.drain_notices(con, device_id="devA")
    check("T_DRAIN_ONLY_STANDING_DEVICE_DELIVERED",
          len(out.get("items") or []) == 1
          and out["items"][0]["lane"]["device_id"] == "devA", str(out))
    check("T_DRAIN_ITEM_NAMES_ITS_LANE",
          out["items"][0]["lane"]["binding_desc"] == mine, str(out["items"][0]["lane"]))

    # The other device's `different` was NOT consumed — it is a real signal
    # that belongs to a vantage this drain never stood in (§8/§10).
    undelivered = con.execute(
        "SELECT COUNT(*) AS n FROM check_results cr JOIN check_lanes cl "
        "ON cl.id = cr.check_lane_id WHERE cl.device_id = 'devB' "
        "AND cr.state = 'different' AND cr.delivered_at IS NULL"
    ).fetchone()["n"]
    check("T_DRAIN_FOREIGN_LANE_NOT_MARKED_DELIVERED", undelivered == 1, str(undelivered))

    # ...and it is still there for a drain that IS standing in it.
    theirs = S.drain_notices(con, device_id="devB")
    check("T_DRAIN_FOREIGN_LANE_STILL_AVAILABLE_TO_ITS_OWN",
          len(theirs.get("items") or []) == 1
          and theirs["items"][0]["lane"]["device_id"] == "devB", str(theirs))

    # Exactly-once still holds per lane.
    check("T_DRAIN_EXACTLY_ONCE_PER_LANE", S.drain_notices(con, device_id="devA") == {})

    # Unscoped drain (no device_id) keeps the pre-item-2 behaviour: every
    # lane, so no existing caller is orphaned.
    rec(con, cid, lane_mine, "5555")
    rec(con, cid, lane_theirs, "4444")
    everything = S.drain_notices(con)
    check("T_DRAIN_UNSCOPED_STILL_DRAINS_EVERY_LANE",
          len(everything.get("items") or []) == 2, str(everything))

    # Both axes: exactly one (device_id, binding_desc) lane.
    other_mine = L.lane_binding(new_checkout("checkout-drain-mine-2"))
    lane_mine2 = S.lane_for(con, cid, "devA", other_mine)
    rec(con, cid, lane_mine, "3333")
    rec(con, cid, lane_mine2, "2222")
    rec(con, cid, lane_mine2, "1111")
    one_lane = S.drain_notices(con, device_id="devA", binding_desc=other_mine)
    check("T_DRAIN_BOTH_AXES_SCOPE_TO_ONE_LANE",
          len(one_lane.get("items") or []) == 1
          and one_lane["items"][0]["lane"]["binding_desc"] == other_mine, str(one_lane))
    sibling_left = con.execute(
        "SELECT COUNT(*) AS n FROM check_results WHERE check_lane_id = ? "
        "AND state = 'different' AND delivered_at IS NULL", (lane_mine,)
    ).fetchone()["n"]
    check("T_DRAIN_SIBLING_WORKTREE_NOT_CONSUMED", sibling_left == 1, str(sibling_left))
    con.close()


# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

def main():
    try:
        run_T_MINT()
        run_T_DEGRADE()
        run_T_STANDING()
        run_T_LANES()
        run_T_DRAIN()
    finally:
        shutil.rmtree(SCRATCH, ignore_errors=True)

    total = len(PASSES) + len(FAILURES)
    print(f"\n{'=' * 60}")
    print(f"Results: {len(PASSES)}/{total} passed, {len(FAILURES)} failed")
    if FAILURES:
        print("\nFailed:")
        for f in FAILURES:
            print(f"  - {f}")
        sys.exit(1)
    print("All tests passed.")
    sys.exit(0)


if __name__ == "__main__":
    main()
