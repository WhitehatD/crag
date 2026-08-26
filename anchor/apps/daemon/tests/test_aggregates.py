#!/usr/bin/env python3
# coding: utf-8
"""Surface aggregates test suite — /overview /inbox /rules /console/modules.

The read-model that feeds ALL four surface consumers (CLI status/inbox/why,
console nav, app.crag.sh snapshot, overlay Infra module). ONE contract, so this
suite pins its shapes — a surface must never re-derive an aggregate it can
read, and these assertions are what keeps the shapes from drifting apart.

Rewired 2026-08-24 (docs/THE-LOOP.md, frozen at 1de6dc0): every coverage
number here now comes from the checks/check_lanes/check_results model
(db/checks.py + db/checks_store.py, migrations 045-047) via
aggregates._check_rollup/_check_health -- fresh/stale/no-check, never
passing/failing (§3: crag never concludes). 2026-08-04 (rot wave 3):
claim_layer's decompose/classify/author/persist pipeline was deleted outright
(write path had been off since 2026-07-31 with no live caller). 2026-08-26:
the rest of claim_layer.py (its read-only rollup) and the `claims` table it
read went too, migration 048 -- nothing referenced it here either way, but
noting it since the module this file's history describes no longer exists
at all. `bind()`
takes get_db/table_exists/memory_sync/device_id — `memory_sync` is INJECTED
(never imported) so `_inbox_synced_candidates` can call
`memory_sync.candidate_state()` for its real per-candidate liveness read
while this module stays a pure builder pair. This suite's own bind() call
below omits `memory_sync` on purpose (none of these tests exercise synced
candidates) — the resulting fallback is the honest floor 'unverified-here',
not a bug; see test_memory_sync.py's `T_TWO_DEVICE_inbox_liveness_is_real_
not_fallback` for the test that actually pins the injected call is live.

Standalone (no pytest — mirrors test_disposition_engine.py).

Covers:
  T_EMPTY_*    — every builder runs on a FRESH migrated DB (no rows) and returns
                 a well-formed, non-crashing payload. This is the evaluator's
                 first-run path: `crag-anchor up` on an empty DB must render.
  T_CHECK_*    — check rollup/health: fresh/stale/no-check counted correctly,
                 worst-first verdict (a `different` check wins), no-check when
                 zero live checks exist.
  T_OVERVIEW   — counts + today strip + verification + red_list reflect seeded
                 rows; NO trust_score, NO needs_you key, NO pass_rate (THE-LOOP
                 has no verdict).
  T_INBOX_*    — each inbox kind (different check / t1+t2 disposition /
                 stale rule) appears with the unified shape
                 (id kind title why evidence actions), and total is accurate.
                 A pending t0 disposition must NOT appear (auto-drain territory).
  T_RULES      — active principle appears; superseded one does not; claim_health
                 present (fresh/stale/no-check vocabulary); stale flag set when
                 the rollup verdict is stale.
  T_MODULES    — the 6 core modules, stable ids/routes.
  T_FAILSOFT   — a builder against a DB missing a table degrades, never raises.

Exit codes: 0 = all pass, 1 = any failure.

Run:
  python apps/daemon/tests/test_aggregates.py
"""
from __future__ import annotations

import importlib.util
import os
import sqlite3
import sys
import tempfile
from datetime import datetime, timezone
from pathlib import Path

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

REPO_ROOT = Path(__file__).resolve().parents[3]
DB_DIR = REPO_ROOT / "db"
DAEMON_DIR = REPO_ROOT / "apps" / "daemon"
MIGRATIONS = [
    "031_grounding_v3_claim_layer.sql",
    "032_grounding_v3_rev3.sql",
    "033_disposition_engine.sql",
    "037_collapse_principles.sql",
]
# checks/check_lanes/check_results (045-047) are NOT listed here: the live
# schema clone below already carries them (engine.db is past 047), so
# re-applying 036_assertions.sql — the table these superseded, dropped by 046
# — would only resurrect a dead, unused table in the fixture.

for p in (str(DB_DIR), str(DAEMON_DIR)):
    if p not in sys.path:
        sys.path.insert(0, p)

FAILURES: list[str] = []
PASSES: list[str] = []


def check(name: str, cond: bool, detail: str = "") -> None:
    if cond:
        PASSES.append(name)
        print(f"  [v] {name}")
    else:
        FAILURES.append(f"{name}: {detail}")
        print(f"  [x] {name}: {detail}")


def _apply_sql_file(conn: sqlite3.Connection, path: Path) -> None:
    raw = path.read_text(encoding="utf-8")
    no_comments = "\n".join(
        ln for ln in raw.splitlines() if not ln.strip().startswith("--")
    )
    # executescript (not a manual `;`-split loop) so a migration wrapped in
    # its own explicit BEGIN/COMMIT (e.g. 037_collapse_principles.sql) runs
    # correctly instead of raising "cannot start a transaction within a
    # transaction" on the naive per-statement path. Tolerance also covers
    # "no such table": once the live-schema clone is past 037, `principles`
    # is gone, so redundantly re-applying an OLDER migration that still
    # ALTERs that table (034/035, pre-dating the collapse) is a no-op, not
    # an error — the live clone already carries whatever that migration
    # would have added, one way or the other.
    try:
        conn.executescript(no_comments)
    except sqlite3.OperationalError as exc:
        msg = str(exc).lower()
        if ("duplicate column name" in msg or "already exists" in msg
                or "no such table" in msg):
            conn.rollback()
            return
        raise


LIVE_DB = DB_DIR / "engine.db"


def _base_tables(conn: sqlite3.Connection) -> None:
    """For the fail-soft test only: a DB with base parents but NONE of the
    grounding-v3/assertions tables, proving the builders degrade rather than
    raise."""
    conn.execute("""
        CREATE TABLE IF NOT EXISTS insights (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            content TEXT, project TEXT, status TEXT DEFAULT 'active',
            embedding BLOB, created_at TEXT, superseded_by INTEGER,
            grounding_due INTEGER DEFAULT 0, grounded_at TEXT
        )""")
    conn.execute("""
        CREATE TABLE IF NOT EXISTS principles (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            content TEXT, confidence REAL, project TEXT, tags TEXT,
            superseded_by INTEGER, created_at TEXT
        )""")


def _build_temp_db() -> str:
    """Clone the live schema (structure only, no rows) into a temp DB, then
    apply the v3+assertions migrations idempotently. Mirrors
    test_disposition_engine.py so inter-migration table dependencies (e.g.
    grounding_jobs from 026) resolve. Falls back to a minimal base if no live
    DB exists (bare CI runner)."""
    if not LIVE_DB.exists():
        print(f"FATAL: {LIVE_DB} missing — CI bootstraps it (see ci.yml); locally run the daemon once.")
        sys.exit(1)
    fd, path = tempfile.mkstemp(suffix=".db", prefix="aggregates-test-")
    os.close(fd)
    conn = sqlite3.connect(path)
    src = sqlite3.connect(f"file:{LIVE_DB}?mode=ro", uri=True)
    stmts = [r[0] for r in src.execute(
        "SELECT sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'"
    ).fetchall()]
    src.close()
    for s in stmts:
        try:
            conn.execute(s)
        except sqlite3.OperationalError:
            pass
    conn.commit()
    for mig in MIGRATIONS:
        _apply_sql_file(conn, DB_DIR / "migrations" / mig)
    conn.commit()
    conn.close()
    print(f"temp DB: {path}")
    return path


def _load(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, str(path))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


TEMP_DB = _build_temp_db()
agg = _load("aggregates", DAEMON_DIR / "aggregates.py")


def _table_exists(conn, name: str) -> bool:
    return conn.execute(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?", (name,)
    ).fetchone() is not None


def db(path: str = None) -> sqlite3.Connection:
    conn = sqlite3.connect(path or TEMP_DB)
    conn.row_factory = sqlite3.Row
    return conn


agg.bind(get_db=db, table_exists=_table_exists)

NOW = datetime.now(timezone.utc)
TODAY = NOW.strftime("%Y-%m-%d")
ISO = NOW.isoformat()


# ---------------------------------------------------------------------------
# T_EMPTY — fresh migrated DB, no rows: everything renders, nothing crashes.
# ---------------------------------------------------------------------------
def test_empty():
    conn = db()
    ov = agg.build_overview(conn)
    check("T_EMPTY_overview_shape",
          set(ov) >= {"counts", "verification", "red_list", "today", "health", "generated_at"},
          str(ov.keys()))
    check("T_EMPTY_no_trust_score", "trust_score" not in ov, str(ov.keys()))
    check("T_EMPTY_no_needs_you", "needs_you" not in ov, str(ov.keys()))
    check("T_EMPTY_verification_zero",
          ov["verification"] == {"different": 0, "confirmed": 0, "unresolved": 0},
          str(ov["verification"]))
    check("T_EMPTY_counts_zero", ov["counts"] == {"insights": 0, "principles": 0, "checks": 0},
          str(ov["counts"]))
    ib = agg.build_inbox(conn)
    check("T_EMPTY_inbox_empty", ib == {"items": [], "total": 0}, str(ib))
    ru = agg.build_rules(conn)
    check("T_EMPTY_rules_empty", ru == {"rules": []}, str(ru))
    conn.close()


# ---------------------------------------------------------------------------
# Seed helpers
# ---------------------------------------------------------------------------
def _seed_insight(conn, content, project=None, iid=None):
    if iid is not None:
        conn.execute(
            "INSERT INTO insights (id, content, project, status, created_at) "
            "VALUES (?,?,?,'active',?)", (iid, content, project, ISO))
        return iid
    cur = conn.execute(
        "INSERT INTO insights (content, project, status, created_at) VALUES (?,?,'active',?)",
        (content, project, ISO))
    return cur.lastrowid


_CHECK_IDS = {"n": 5000}


def _seed_check(conn, insight_id, state, claim="a checked claim",
                kind="command_output", device_id="devTest", binding="local"):
    """One check + one lane + one result in that lane, with `state` as the
    lane's LATEST state. `state` is THE-LOOP §5 vocabulary — baseline/same
    (confirmed), different (the one red signal), gone/not_on_this_machine
    (silent). Returns the check id."""
    _CHECK_IDS["n"] += 1
    cid = _CHECK_IDS["n"]
    outcome = "REPLY" if state in ("baseline", "same", "different") else (
        "ABSENT" if state == "gone" else "UNREACHABLE")
    reply = "x" if outcome == "REPLY" else None
    conn.execute(
        "INSERT INTO checks (id, insight_id, label, asks, proposition_fp, kind, spec_json, "
        "reads_json, host_scope, authored_by, trust, created_at, updated_at) "
        "VALUES (?,?,?,?,?,?, '{}', '[]', 'portable', 'agent', 'local', ?, ?)",
        (cid, insight_id, claim[:120], claim, f"fp-{cid}", kind, ISO, ISO),
    )
    conn.execute(
        "INSERT INTO check_lanes (id, check_id, device_id, binding_desc, created_at) "
        "VALUES (?,?,?,?,?)", (cid, cid, device_id, binding, ISO))
    conn.execute(
        "INSERT INTO check_results (check_lane_id, seq, outcome, reply, state, grade, ran_at) "
        "VALUES (?, 1, ?, ?, ?, 'measured', ?)", (cid, outcome, reply, state, ISO))
    return cid


def test_check_rollup():
    """Worst-first verdict: ONE `different` check makes the rollup stale even
    alongside confirmed ones — a disagreement never gets averaged away.
    No-check when an insight has zero live checks."""
    path = _build_temp_db()
    conn = db(path)
    i1 = _seed_insight(conn, "insight with mixed checks")
    _seed_check(conn, i1, "same")
    _seed_check(conn, i1, "different")
    i2 = _seed_insight(conn, "insight whose checks all still agree")
    _seed_check(conn, i2, "baseline")
    conn.commit()

    roll_mixed = agg._check_rollup(conn, [i1])
    check("T_CHECK_worst_first_stale", roll_mixed["claim_health"] == "stale", str(roll_mixed))
    check("T_CHECK_different_countable", roll_mixed["different"] == 1, str(roll_mixed))
    check("T_CHECK_confirmed_still_counted", roll_mixed["confirmed"] == 1, str(roll_mixed))

    roll_fresh = agg._check_rollup(conn, [i2])
    check("T_CHECK_all_confirmed_is_fresh", roll_fresh["claim_health"] == "fresh", str(roll_fresh))

    # A check that has never answered — or whose every lane is gone/
    # not_on_this_machine — confirms nothing, so it cannot make a rollup
    # fresh; it also disagrees with nothing, so it cannot make one stale.
    i3 = _seed_insight(conn, "insight whose only check is gone")
    _seed_check(conn, i3, "gone")
    conn.commit()
    roll_gone = agg._check_rollup(conn, [i3])
    check("T_CHECK_gone_is_not_stale", roll_gone["claim_health"] != "stale", str(roll_gone))
    check("T_CHECK_gone_is_not_fresh", roll_gone["claim_health"] != "fresh", str(roll_gone))
    check("T_CHECK_gone_counted_unresolved", roll_gone["unresolved"] == 1, str(roll_gone))

    roll_empty = agg._check_rollup(conn, [999999])
    check("T_CHECK_no_check_missing_insight", roll_empty["claim_health"] == "no-check", str(roll_empty))

    roll_none = agg._check_rollup(conn, [])
    check("T_CHECK_no_check_empty_list", roll_none["claim_health"] == "no-check", str(roll_none))

    # A retired check stops being offered AND stops counting — history stays.
    i4 = _seed_insight(conn, "insight whose check was retired")
    cid = _seed_check(conn, i4, "different")
    conn.execute("UPDATE checks SET retired_at = ? WHERE id = ?", (ISO, cid))
    conn.commit()
    check("T_CHECK_retired_not_counted",
          agg._check_rollup(conn, [i4])["claim_health"] == "no-check",
          str(agg._check_rollup(conn, [i4])))
    conn.close()
    os.unlink(path)


def test_overview_seeded():
    path = _build_temp_db()
    conn = db(path)
    i1 = _seed_insight(conn, "i", project=None)
    _seed_check(conn, i1, "same")
    i2 = _seed_insight(conn, "i2", project=None)
    _seed_check(conn, i2, "different")
    conn.execute(
        "INSERT INTO insights (content, status, confidence, is_rule, created_at, updated_at) "
        "VALUES ('p','active',0.9,1,?,?)", (ISO, ISO))
    conn.commit()
    ov = agg.build_overview(conn)
    # 3 insights total (i1, i2, and the rule-insight 'p' -- a rule IS an
    # insight now, migration 037), of which 1 is_rule=1.
    check("T_OVERVIEW_insight_count", ov["counts"]["insights"] == 3, str(ov["counts"]))
    check("T_OVERVIEW_principle_count", ov["counts"]["principles"] == 1, str(ov["counts"]))
    check("T_OVERVIEW_check_count", ov["counts"]["checks"] == 2, str(ov["counts"]))
    check("T_OVERVIEW_today_promoted", ov["today"]["promoted"] == 1, str(ov["today"]))
    check("T_OVERVIEW_today_captured", ov["today"]["captured"] == 3, str(ov["today"]))
    check("T_OVERVIEW_verification_split",
          ov["verification"]["confirmed"] == 1 and ov["verification"]["different"] == 1,
          str(ov["verification"]))
    # THE-LOOP has no verdict, so there is no rate to smooth a `different`
    # check into.
    check("T_OVERVIEW_no_pass_rate", "pass_rate" not in ov["verification"], str(ov["verification"]))
    check("T_OVERVIEW_red_list_size", ov["red_list"]["size"] == 1, str(ov["red_list"]))
    conn.close()
    os.unlink(path)


def test_inbox_kinds():
    path = _build_temp_db()
    conn = db(path)
    # a check whose latest reply changed — the ONE red signal
    i1 = _seed_insight(conn, "insight whose check now answers differently")
    _seed_check(conn, i1, "different")
    # t2 disposition (genuinely awaits a human)
    conn.execute(
        "INSERT INTO insights_staging (source, project, payload, status, tier, reason, created_at) "
        "VALUES ('gate_failure','x','{}','pending','t2','needs approval',?)", (ISO,))
    # t0 disposition — must NOT appear (auto-drain territory, not a human item)
    conn.execute(
        "INSERT INTO insights_staging (source, project, payload, status, tier, created_at) "
        "VALUES ('transcript_extract','x','{}','pending','t0',?)", (ISO,))
    conn.commit()
    ib = agg.build_inbox(conn)
    kinds = [i["kind"] for i in ib["items"]]
    check("T_INBOX_has_different_check", "different_check" in kinds, str(kinds))
    check("T_INBOX_has_t2_disposition", "t2_disposition" in kinds, str(kinds))
    check("T_INBOX_t0_excluded", "t1_disposition" not in kinds, str(kinds))
    check("T_INBOX_total_two", ib["total"] == 2, str(ib["total"]))
    shape_ok = all(
        {"id", "kind", "title", "why", "evidence", "actions"} <= set(i) for i in ib["items"])
    check("T_INBOX_unified_shape", shape_ok, str(ib["items"][0]) if ib["items"] else "empty")
    id_prefixed = all(":" in i["id"] for i in ib["items"])
    check("T_INBOX_id_prefixed", id_prefixed, str([i["id"] for i in ib["items"]]))
    conn.close()
    os.unlink(path)


def test_rules():
    """A rule is an insight with is_rule=1 (migration 037) -- the majority
    case (92% measured) flips the flag IN PLACE on the backing insight
    itself, no separate row."""
    path = _build_temp_db()
    conn = db(path)
    i1 = _seed_insight(conn, "backing insight for live rule")
    _seed_check(conn, i1, "same")
    conn.execute("UPDATE insights SET is_rule=1, confidence=0.9 WHERE id=?", (i1,))
    i2 = _seed_insight(conn, "dead rule")
    conn.execute(
        "UPDATE insights SET is_rule=1, confidence=0.9, superseded_by=? WHERE id=?",
        (i1, i2))
    i3 = _seed_insight(conn, "no coverage rule")
    conn.execute("UPDATE insights SET is_rule=1, confidence=0.9 WHERE id=?", (i3,))
    conn.commit()
    ru = agg.build_rules(conn)
    ids = {r["principle_id"] for r in ru["rules"]}
    check("T_RULES_live_present", i1 in ids, str(ids))
    check("T_RULES_superseded_absent", i2 not in ids, str(ids))
    r1 = next(r for r in ru["rules"] if r["principle_id"] == i1)
    check("T_RULES_health_present", "claim_health" in r1 and "stale" in r1, str(r1))
    check("T_RULES_fresh_health", r1["claim_health"] == "fresh", str(r1))
    check("T_RULES_not_stale", r1["stale"] is False, str(r1))
    r3 = next(r for r in ru["rules"] if r["principle_id"] == i3)
    check("T_RULES_no_check_when_no_source_insights", r3["claim_health"] == "no-check", str(r3))
    conn.close()
    os.unlink(path)


def test_rules_different_marks_stale():
    path = _build_temp_db()
    conn = db(path)
    i1 = _seed_insight(conn, "backing insight that regressed")
    _seed_check(conn, i1, "different")
    conn.execute("UPDATE insights SET is_rule=1, confidence=0.9 WHERE id=?", (i1,))
    conn.commit()
    ru = agg.build_rules(conn)
    r = next(r for r in ru["rules"] if r["principle_id"] == i1)
    check("T_RULES_different_is_stale", r["stale"] is True and r["claim_health"] == "stale", str(r))
    conn.close()
    os.unlink(path)


def test_red_list_agrees_overview_vs_inbox():
    """Regression (found live 2026-08-03, carried forward under checks): an
    ARCHIVED insight's `different` check appeared in /inbox's red-check list
    but was correctly excluded from /overview's red_list.size (which joins on
    i.status='active' like _check_health does) — the two surfaces disagreed
    about how many memories are red. _inbox_red_checks must apply the SAME
    active filter."""
    path = _build_temp_db()
    conn = db(path)
    i_active = _seed_insight(conn, "active insight with a failing check")
    _seed_check(conn, i_active, "different")
    i_archived = _seed_insight(conn, "archived insight with a failing check")
    _seed_check(conn, i_archived, "different")
    conn.execute("UPDATE insights SET status='archived' WHERE id=?", (i_archived,))
    conn.commit()
    ov = agg.build_overview(conn)
    ib = agg.build_inbox(conn)
    red_items = [i for i in ib["items"] if i["kind"] == "different_check"]
    check("T_REDLIST_overview_excludes_archived", ov["red_list"]["size"] == 1, str(ov["red_list"]))
    check("T_REDLIST_inbox_excludes_archived", len(red_items) == 1, str(red_items))
    check("T_REDLIST_surfaces_agree", ov["red_list"]["size"] == len(red_items),
          f"overview={ov['red_list']['size']} inbox={len(red_items)}")
    conn.close()
    os.unlink(path)


def test_modules():
    """One manifest, unconditional -- no env-gated variant. Every route here
    must be a real compile-time page (router.tsx), or the SPA 404s."""
    m = agg.build_modules()
    ids = [x["id"] for x in m["modules"]]
    check("T_MODULES_six_core",
          ids == ["memory", "needs-you", "browser", "rules", "systems", "sessions"], str(ids))
    check("T_MODULES_routes", all("route" in x and "panels" in x for x in m["modules"]), str(m))
    check("T_MODULES_variant", m.get("variant") == "v3", str(m.get("variant")))
    routes = {x["route"] for x in m["modules"]}
    check("T_MODULES_route_set",
          routes == {"/memory", "/needs-you", "/browser", "/rules", "/systems", "/sessions"},
          str(routes))


def test_projects():
    """Per-project breakdown + the machine-global layer. NULL and 'global' both
    collapse into the global row; every other project is its own row; each
    carries COUNTS PER STATE for that scope's checks — never a rate, because
    THE-LOOP has no pass to take a rate of (§3)."""
    path = _build_temp_db()
    conn = db(path)
    conn.execute("INSERT INTO insights (content, project, status, created_at) VALUES ('a','infra','active',?)", (ISO,))
    conn.execute("INSERT INTO insights (content, project, status, created_at) VALUES ('b','infra','active',?)", (ISO,))
    conn.execute("INSERT INTO insights (content, project, status, created_at) VALUES ('c',NULL,'active',?)", (ISO,))
    conn.execute("INSERT INTO insights (content, project, status, created_at) VALUES ('d','global','active',?)", (ISO,))
    iid = conn.execute("SELECT id FROM insights WHERE project='infra' LIMIT 1").fetchone()[0]
    # A rule is an insight with is_rule=1 (migration 037) -- flip one of the
    # existing infra insights in place rather than adding a new row, so the
    # "infra insights == 2" count below is unaffected by adding a rule.
    conn.execute("UPDATE insights SET is_rule=1, confidence=0.9 WHERE id=?", (iid,))
    _seed_check(conn, iid, "same")
    conn.commit()
    pj = agg.build_projects(conn)
    by = {p["project"]: p for p in pj["projects"]}
    check("T_PROJECTS_infra_present", "infra" in by, str(list(by)))
    check("T_PROJECTS_infra_insights", by.get("infra", {}).get("insights") == 2, str(by.get("infra")))
    check("T_PROJECTS_global_collapsed",
          pj["global"] is not None and pj["global"]["insights"] == 2, str(pj["global"]))
    check("T_PROJECTS_infra_check_counts",
          by.get("infra", {}).get("confirmed") == 1 and by["infra"]["checks"] == 1
          and by["infra"]["different"] == 0,
          str(by.get("infra")))
    check("T_PROJECTS_no_pass_rate", "pass_rate" not in by.get("infra", {}), str(by.get("infra")))
    conn.close()
    os.unlink(path)


def test_lineage():
    """The Browser drawer chain: insight -> check(+reply/state) -> promoted
    principle -> compiled rule (rolled up the SAME way build_rules does).

    2026-08-03 (migration 037): a genuine multi-source distillation creates a
    NEW rule-insight and supersedes the source onto it (the existing
    supersede mechanism) -- insight 10 is superseded_by the rule-insight 5,
    which carries rule_source_insights='10'."""
    path = _build_temp_db()
    conn = db(path)
    conn.execute(
        "INSERT INTO insights (id, content, project, type, status, session_id, "
        "superseded_by, created_at) "
        "VALUES (10,'a lesson','infra','decision','active','sess-1',5,?)", (ISO,))
    conn.execute(
        "INSERT INTO insights (id, content, project, type, status, confidence, "
        "is_rule, rule_source_insights, created_at) "
        "VALUES (5,'the rule','infra','decision','active',0.9,1,'10',?)", (ISO,))
    _seed_check(conn, 10, "same")
    conn.commit()
    ln = agg.build_lineage(conn, "insight", 10)
    check("T_LINEAGE_ok", ln.get("ok") is True, str(ln))
    check("T_LINEAGE_item", ln["item"]["id"] == 10, str(ln.get("item")))
    check("T_LINEAGE_principle", ln["principle"] and ln["principle"]["id"] == 5, str(ln.get("principle")))
    check("T_LINEAGE_compiled", ln["compiled_rule"] and ln["compiled_rule"]["principle_id"] == 5,
          str(ln.get("compiled_rule")))
    check("T_LINEAGE_compiled_fresh", ln["compiled_rule"]["claim_health"] == "fresh",
          str(ln.get("compiled_rule")))
    # no matching session row -> gap named (session-less lineage still renders)
    check("T_LINEAGE_gaps_list", isinstance(ln["gaps"], list), str(ln.get("gaps")))
    # unknown id -> ok:false, not a raise
    missing = agg.build_lineage(conn, "insight", 99999)
    check("T_LINEAGE_missing", missing.get("ok") is False, str(missing))
    conn.close()
    os.unlink(path)


def test_lineage_agrees_with_rules():
    """The file's own stated invariant: build_rules and build_lineage's
    compiled_rule leg must NEVER disagree about the same principle's health."""
    path = _build_temp_db()
    conn = db(path)
    i1 = _seed_insight(conn, "shared source insight")
    _seed_check(conn, i1, "different")
    conn.execute("UPDATE insights SET is_rule=1, confidence=0.9 WHERE id=?", (i1,))
    conn.commit()
    ru = agg.build_rules(conn)
    r = next(r for r in ru["rules"] if r["principle_id"] == i1)
    ln = agg.build_lineage(conn, "principle", i1)
    check("T_AGREE_same_verdict",
          r["claim_health"] == ln["compiled_rule"]["claim_health"],
          f"rules={r['claim_health']} lineage={ln['compiled_rule']['claim_health']}")
    conn.close()
    os.unlink(path)


def test_systems():
    """One-page machinery summary. Every block present + fail-soft flags set.

    Regression (found live 2026-08-03 by the verification subagent, carried
    forward under checks): the systems red-count block re-derived its count
    with NO insights.status filter, so it disagreed with /overview's
    red_list.size and /inbox's different-check count whenever an ARCHIVED
    insight had a `different` check. A fixture with only ONE active-insight
    `different` check (no archived one) would have let that bug pass
    vacuously — this seeds both, exactly like
    test_red_list_agrees_overview_vs_inbox, so red_count == 1 actually
    proves the archived one was excluded, not just that counting works."""
    path = _build_temp_db()
    conn = db(path)
    conn.execute(
        "INSERT INTO insights_staging (source, project, payload, status, tier, created_at) "
        "VALUES ('gate_failure','x','{}','pending','t2',?)", (ISO,))
    i1 = _seed_insight(conn, "systems test insight")
    _seed_check(conn, i1, "different")
    i2 = _seed_insight(conn, "archived insight, must not count as red here either")
    _seed_check(conn, i2, "different")
    conn.execute("UPDATE insights SET status='archived' WHERE id=?", (i2,))
    conn.commit()
    sy = agg.build_systems(conn)
    check("T_SYSTEMS_shape",
          # 2026-08-07: grounding_queue_legacy + grounding_throughput_legacy
          # dropped from build_systems along with the grounding_jobs /
          # grounding_history tables they read. assertion_sweep is the
          # surviving verification-throughput block; their ABSENCE is asserted
          # too so the removal cannot silently regress back in.
          set(sy) >= {"checks", "embedding", "capture", "generated_at"}
          and not ({"grounding_queue_legacy", "grounding_throughput_legacy"} & set(sy)),
          str(list(sy)))
    check("T_SYSTEMS_capture_pending",
          sy["capture"]["available"] and sy["capture"]["pending_total"] == 1, str(sy["capture"]))
    check("T_SYSTEMS_embedding_block", "insights_missing" in sy["embedding"], str(sy["embedding"]))
    check("T_SYSTEMS_red_count_excludes_archived",
          sy["checks"]["red_count"] == 1, str(sy["checks"]))
    # Cross-surface agreement, the actual invariant this bug violated.
    ov = agg.build_overview(conn)
    check("T_SYSTEMS_agrees_with_overview",
          sy["checks"]["red_count"] == ov["red_list"]["size"],
          f"systems={sy['checks']['red_count']} overview={ov['red_list']['size']}")
    conn.close()
    os.unlink(path)


def test_failsoft():
    # A DB with NO grounding-v3/checks tables at all — only base insights/principles.
    fd, path = tempfile.mkstemp(suffix=".db", prefix="agg-failsoft-")
    os.close(fd)
    conn = sqlite3.connect(path)
    conn.row_factory = sqlite3.Row
    _base_tables(conn)
    conn.commit()
    raised = False
    try:
        ov = agg.build_overview(conn)
        ib = agg.build_inbox(conn)
        ru = agg.build_rules(conn)
    except Exception as exc:  # noqa: BLE001
        raised = True
        ov = ib = ru = str(exc)
    check("T_FAILSOFT_no_raise", not raised, str(ov))
    check("T_FAILSOFT_overview_ok", (not raised) and ov["counts"]["checks"] == 0, str(ov))
    check("T_FAILSOFT_inbox_empty", (not raised) and ib["total"] == 0, str(ib))
    check("T_FAILSOFT_rules_empty", (not raised) and ru["rules"] == [], str(ru))
    conn.close()
    os.unlink(path)


def test_http_routes():
    """Route-level check through the real ASGI stack (TestClient). This is the
    layer the pure-builder tests skip — it catches cross-thread sqlite misuse
    in the async wrappers (found by the ops back-port 2026-07-18): the conn
    must be opened INSIDE the executor thread, or every route 500s."""
    try:
        from fastapi import FastAPI
        from fastapi.testclient import TestClient
    except ImportError:
        check("T_HTTP_skipped", True, "fastapi not installed — builders-only env")
        return
    test_app = FastAPI()
    test_app.include_router(agg.router)
    with TestClient(test_app, raise_server_exceptions=False) as client:
        for path in ("/overview", "/inbox", "/rules", "/console/modules"):
            r = client.get(path)
            ok = r.status_code == 200 and r.json().get("ok") is True
            check(f"T_HTTP_{path.strip('/').replace('/','_')}_200_ok", ok,
                  f"status={r.status_code} body={r.text[:200]}")


def main() -> int:
    print("=== surface aggregates suite ===")
    for fn in (test_empty, test_check_rollup, test_overview_seeded, test_inbox_kinds,
               test_red_list_agrees_overview_vs_inbox,
               test_rules, test_rules_different_marks_stale, test_modules,
               test_projects, test_lineage, test_lineage_agrees_with_rules, test_systems,
               test_failsoft, test_http_routes):
        print(f"\n{fn.__name__}:")
        fn()
    print(f"\n{'='*50}\nPASS {len(PASSES)}  FAIL {len(FAILURES)}")
    for f in FAILURES:
        print(f"  FAIL: {f}")
    try:
        os.unlink(TEMP_DB)
    except OSError:
        pass
    return 1 if FAILURES else 0


if __name__ == "__main__":
    sys.exit(main())
