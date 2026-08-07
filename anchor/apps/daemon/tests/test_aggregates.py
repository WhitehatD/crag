#!/usr/bin/env python3
# coding: utf-8
"""Surface aggregates test suite — /overview /inbox /rules /console/modules.

The read-model that feeds ALL four surface consumers (CLI status/inbox/why,
console nav, app.crag.sh snapshot, overlay Infra module). ONE contract, so this
suite pins its shapes — a surface must never re-derive an aggregate it can
read, and these assertions are what keeps the shapes from drifting apart.

Rewired 2026-08-03 (Phase 1.5 cutover): every trust/health number here now
comes from THE-LOOP v2's assertions model (db/assertions.py: passing/failing/
unchecked, "no-check" derived for zero coverage). 2026-08-04 (rot wave 3):
claim_layer's decompose/classify/author/persist pipeline was deleted outright
(write path had been off since 2026-07-31 with no live caller); bind() no
longer takes a `claim_layer` kwarg at all — `_inbox_synced_candidates` reads
`memory_sync.candidate_state()` directly and never depended on claim_layer.

Standalone (no pytest — mirrors test_disposition_engine.py).

Covers:
  T_EMPTY_*    — every builder runs on a FRESH migrated DB (no rows) and returns
                 a well-formed, non-crashing payload. This is the evaluator's
                 first-run path: `crag-anchor up` on an empty DB must render.
  T_ASSERT_*   — assertion rollup/health: passing/failing/unchecked counted
                 correctly, worst-first verdict (a failing assertion wins),
                 no-check when zero assertion rows exist.
  T_OVERVIEW   — counts + today strip + verification + red_list reflect seeded
                 rows; NO trust_score, NO needs_you key (THE-LOOP v2 shape).
  T_INBOX_*    — each inbox kind (red assertion / t1+t2 disposition /
                 stale rule) appears with the unified shape
                 (id kind title why evidence actions), and total is accurate.
                 A pending t0 disposition must NOT appear (auto-drain territory).
  T_RULES      — active principle appears; superseded one does not; claim_health
                 present (passing/failing/unchecked/no-check vocabulary); stale
                 flag set when the rollup verdict is failing.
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
    "036_assertions.sql",
    "037_collapse_principles.sql",
]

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


agg.bind(get_db=db, table_exists=_table_exists, assertions=None)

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
    check("T_EMPTY_pass_rate_none", ov["verification"]["pass_rate"] is None, str(ov["verification"]))
    check("T_EMPTY_counts_zero", ov["counts"] == {"insights": 0, "principles": 0, "assertions": 0},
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


def _seed_assertion(conn, insight_id, state, run_count=1, claim="a checked claim",
                    last_outcome=None, kind="command_output"):
    last_outcome = last_outcome or ("pass" if state == "passing" else "fail")
    conn.execute(
        "INSERT INTO assertions (insight_id, claim, proposition_fp, kind, spec_json, "
        "state, last_outcome, last_run_at, run_count, authored_by, trust, "
        "created_at, updated_at) "
        "VALUES (?,?,?,?, '{}', ?, ?, ?, ?, 'agent', 'local', ?, ?)",
        (insight_id, claim, f"fp-{insight_id}-{claim[:20]}", kind, state,
         last_outcome, ISO, run_count, ISO, ISO),
    )


def test_assertion_rollup():
    """Worst-first verdict: a failing assertion wins even alongside passing
    ones. No-check when an insight has zero assertion rows."""
    path = _build_temp_db()
    conn = db(path)
    i1 = _seed_insight(conn, "insight with mixed assertions")
    _seed_assertion(conn, i1, "passing")
    _seed_assertion(conn, i1, "failing", run_count=1)
    i2 = _seed_insight(conn, "insight with only passing")
    _seed_assertion(conn, i2, "passing")
    conn.commit()

    roll_mixed = agg._assertion_rollup(conn, [i1])
    check("T_ASSERT_worst_first_failing", roll_mixed["verdict"] == "failing", str(roll_mixed))
    check("T_ASSERT_failing_born_refuted_countable", roll_mixed["failing"] == 1, str(roll_mixed))

    roll_pass = agg._assertion_rollup(conn, [i2])
    check("T_ASSERT_all_passing", roll_pass["verdict"] == "passing", str(roll_pass))

    roll_empty = agg._assertion_rollup(conn, [999999])
    check("T_ASSERT_no_check_missing_insight", roll_empty["verdict"] == "no-check", str(roll_empty))

    roll_none = agg._assertion_rollup(conn, [])
    check("T_ASSERT_no_check_empty_list", roll_none["verdict"] == "no-check", str(roll_none))
    conn.close()
    os.unlink(path)


def test_overview_seeded():
    path = _build_temp_db()
    conn = db(path)
    i1 = _seed_insight(conn, "i", project=None)
    _seed_assertion(conn, i1, "passing")
    i2 = _seed_insight(conn, "i2", project=None)
    _seed_assertion(conn, i2, "failing")
    conn.execute(
        "INSERT INTO insights (content, status, confidence, is_rule, created_at, updated_at) "
        "VALUES ('p','active',0.9,1,?,?)", (ISO, ISO))
    conn.commit()
    ov = agg.build_overview(conn)
    # 3 insights total (i1, i2, and the rule-insight 'p' -- a rule IS an
    # insight now, migration 037), of which 1 is_rule=1.
    check("T_OVERVIEW_insight_count", ov["counts"]["insights"] == 3, str(ov["counts"]))
    check("T_OVERVIEW_principle_count", ov["counts"]["principles"] == 1, str(ov["counts"]))
    check("T_OVERVIEW_assertion_count", ov["counts"]["assertions"] == 2, str(ov["counts"]))
    check("T_OVERVIEW_today_promoted", ov["today"]["promoted"] == 1, str(ov["today"]))
    check("T_OVERVIEW_today_captured", ov["today"]["captured"] == 3, str(ov["today"]))
    check("T_OVERVIEW_verification_split",
          ov["verification"]["passing"] == 1 and ov["verification"]["failing"] == 1,
          str(ov["verification"]))
    check("T_OVERVIEW_red_list_size", ov["red_list"]["size"] == 1, str(ov["red_list"]))
    conn.close()
    os.unlink(path)


def test_inbox_kinds():
    path = _build_temp_db()
    conn = db(path)
    # red assertion (failing)
    i1 = _seed_insight(conn, "insight that got refuted")
    _seed_assertion(conn, i1, "failing", run_count=1)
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
    check("T_INBOX_has_red_assertion", "red_assertion" in kinds, str(kinds))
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
    _seed_assertion(conn, i1, "passing")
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
    check("T_RULES_passing_health", r1["claim_health"] == "passing", str(r1))
    check("T_RULES_not_stale", r1["stale"] is False, str(r1))
    r3 = next(r for r in ru["rules"] if r["principle_id"] == i3)
    check("T_RULES_no_check_when_no_source_insights", r3["claim_health"] == "no-check", str(r3))
    conn.close()
    os.unlink(path)


def test_rules_failing_marks_stale():
    path = _build_temp_db()
    conn = db(path)
    i1 = _seed_insight(conn, "backing insight that regressed")
    _seed_assertion(conn, i1, "failing")
    conn.execute("UPDATE insights SET is_rule=1, confidence=0.9 WHERE id=?", (i1,))
    conn.commit()
    ru = agg.build_rules(conn)
    r = next(r for r in ru["rules"] if r["principle_id"] == i1)
    check("T_RULES_failing_is_stale", r["stale"] is True and r["claim_health"] == "failing", str(r))
    conn.close()
    os.unlink(path)


def test_red_list_agrees_overview_vs_inbox():
    """Regression (found live 2026-08-03): an ARCHIVED insight's failing
    assertion appeared in /inbox's red-assertion list but was correctly
    excluded from /overview's red_list.size (which joins on i.status='active'
    like _assertion_health does) — the two surfaces disagreed about how many
    memories are red. _inbox_red_assertions must apply the SAME active filter."""
    path = _build_temp_db()
    conn = db(path)
    i_active = _seed_insight(conn, "active insight with a failing check")
    _seed_assertion(conn, i_active, "failing")
    i_archived = _seed_insight(conn, "archived insight with a failing check")
    _seed_assertion(conn, i_archived, "failing")
    conn.execute("UPDATE insights SET status='archived' WHERE id=?", (i_archived,))
    conn.commit()
    ov = agg.build_overview(conn)
    ib = agg.build_inbox(conn)
    red_items = [i for i in ib["items"] if i["kind"] == "red_assertion"]
    check("T_REDLIST_overview_excludes_archived", ov["red_list"]["size"] == 1, str(ov["red_list"]))
    check("T_REDLIST_inbox_excludes_archived", len(red_items) == 1, str(red_items))
    check("T_REDLIST_surfaces_agree", ov["red_list"]["size"] == len(red_items),
          f"overview={ov['red_list']['size']} inbox={len(red_items)}")
    conn.close()
    os.unlink(path)


def test_modules():
    m = agg.build_modules()
    ids = [x["id"] for x in m["modules"]]
    check("T_MODULES_five_core",
          ids == ["loop", "claims", "review", "corpus", "sessions"], str(ids))
    check("T_MODULES_routes", all("route" in x and "panels" in x for x in m["modules"]), str(m))


def test_modules_v3_gate():
    """The staged flip: CRAG_CONSOLE_V3=1 returns the five v3 surfaces; unset
    returns the shipped v2 five (was six -- grounding removed 2026-08-04).
    Default MUST stay v2 (do-not-flip contract)."""
    prev = os.environ.get("CRAG_CONSOLE_V3")
    try:
        os.environ.pop("CRAG_CONSOLE_V3", None)
        d = agg.build_modules()
        check("T_MODULES_default_v2", d.get("variant") == "v2" and len(d["modules"]) == 5,
              str(d.get("variant")))
        os.environ["CRAG_CONSOLE_V3"] = "1"
        v3 = agg.build_modules()
        ids = [x["id"] for x in v3["modules"]]
        check("T_MODULES_v3_five",
              ids == ["memory", "needs-you", "browser", "rules", "systems"], str(ids))
        check("T_MODULES_v3_variant", v3.get("variant") == "v3", str(v3.get("variant")))
        # Every v3 route must be a real page (compile-time route contract).
        routes = {x["route"] for x in v3["modules"]}
        check("T_MODULES_v3_routes",
              routes == {"/memory", "/needs-you", "/browser", "/rules", "/systems"}, str(routes))
    finally:
        if prev is None:
            os.environ.pop("CRAG_CONSOLE_V3", None)
        else:
            os.environ["CRAG_CONSOLE_V3"] = prev


def test_projects():
    """Per-project breakdown + the machine-global layer. NULL and 'global' both
    collapse into the global row; every other project is its own row;
    pass_rate is the passing/(passing+failing) fraction of that scope's
    checked assertions."""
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
    _seed_assertion(conn, iid, "passing")
    conn.commit()
    pj = agg.build_projects(conn)
    by = {p["project"]: p for p in pj["projects"]}
    check("T_PROJECTS_infra_present", "infra" in by, str(list(by)))
    check("T_PROJECTS_infra_insights", by.get("infra", {}).get("insights") == 2, str(by.get("infra")))
    check("T_PROJECTS_global_collapsed",
          pj["global"] is not None and pj["global"]["insights"] == 2, str(pj["global"]))
    check("T_PROJECTS_infra_pass_rate",
          by.get("infra", {}).get("passing") == 1 and by["infra"]["pass_rate"] == 1.0,
          str(by.get("infra")))
    conn.close()
    os.unlink(path)


def test_lineage():
    """The Browser drawer chain: insight -> assertion(+verdict) -> promoted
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
    _seed_assertion(conn, 10, "passing")
    conn.commit()
    ln = agg.build_lineage(conn, "insight", 10)
    check("T_LINEAGE_ok", ln.get("ok") is True, str(ln))
    check("T_LINEAGE_item", ln["item"]["id"] == 10, str(ln.get("item")))
    check("T_LINEAGE_principle", ln["principle"] and ln["principle"]["id"] == 5, str(ln.get("principle")))
    check("T_LINEAGE_compiled", ln["compiled_rule"] and ln["compiled_rule"]["principle_id"] == 5,
          str(ln.get("compiled_rule")))
    check("T_LINEAGE_compiled_passing", ln["compiled_rule"]["claim_health"] == "passing",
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
    _seed_assertion(conn, i1, "failing")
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

    Regression (found live 2026-08-03 by the verification subagent):
    assertion_sweep.red_count re-derived its count with NO insights.status
    filter, so it disagreed with /overview's red_list.size and /inbox's
    red-assertion count whenever an ARCHIVED insight had a failing assertion.
    A fixture with only ONE active-insight failing assertion (no archived
    one) would have let that bug pass vacuously — this seeds both, exactly
    like test_red_list_agrees_overview_vs_inbox, so red_count == 1 actually
    proves the archived one was excluded, not just that counting works."""
    path = _build_temp_db()
    conn = db(path)
    conn.execute(
        "INSERT INTO insights_staging (source, project, payload, status, tier, created_at) "
        "VALUES ('gate_failure','x','{}','pending','t2',?)", (ISO,))
    i1 = _seed_insight(conn, "systems test insight")
    _seed_assertion(conn, i1, "failing")
    i2 = _seed_insight(conn, "archived insight, must not count as red here either")
    _seed_assertion(conn, i2, "failing")
    conn.execute("UPDATE insights SET status='archived' WHERE id=?", (i2,))
    conn.commit()
    sy = agg.build_systems(conn)
    check("T_SYSTEMS_shape",
          # 2026-08-07: grounding_queue_legacy + grounding_throughput_legacy
          # dropped from build_systems along with the grounding_jobs /
          # grounding_history tables they read. assertion_sweep is the
          # surviving verification-throughput block; their ABSENCE is asserted
          # too so the removal cannot silently regress back in.
          set(sy) >= {"assertion_sweep", "embedding", "capture", "generated_at"}
          and not ({"grounding_queue_legacy", "grounding_throughput_legacy"} & set(sy)),
          str(list(sy)))
    check("T_SYSTEMS_capture_pending",
          sy["capture"]["available"] and sy["capture"]["pending_total"] == 1, str(sy["capture"]))
    check("T_SYSTEMS_embedding_block", "insights_missing" in sy["embedding"], str(sy["embedding"]))
    check("T_SYSTEMS_red_count_excludes_archived",
          sy["assertion_sweep"]["red_count"] == 1, str(sy["assertion_sweep"]))
    # Cross-surface agreement, the actual invariant this bug violated.
    ov = agg.build_overview(conn)
    check("T_SYSTEMS_agrees_with_overview",
          sy["assertion_sweep"]["red_count"] == ov["red_list"]["size"],
          f"systems={sy['assertion_sweep']['red_count']} overview={ov['red_list']['size']}")
    conn.close()
    os.unlink(path)


def test_failsoft():
    # A DB with NO grounding-v3/assertions tables at all — only base insights/principles.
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
    check("T_FAILSOFT_overview_ok", (not raised) and ov["counts"]["assertions"] == 0, str(ov))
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
    for fn in (test_empty, test_assertion_rollup, test_overview_seeded, test_inbox_kinds,
               test_red_list_agrees_overview_vs_inbox,
               test_rules, test_rules_failing_marks_stale, test_modules, test_modules_v3_gate,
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
