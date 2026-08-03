"""Read-model aggregates for the surface consumers (CLI, console, cloud, ops).

ONE contract, four consumers. `crag status`/`inbox`/`why`, the embedded
console nav, the app.crag.sh snapshot push, and any overlay Infra module all
read these same shapes — so they are defined ONCE here and mounted as a router
on the daemon. The invariant: a surface renders the read-model, it never
re-derives it. Two surfaces disagreeing about "is this rule still true" is a
bug this module structurally prevents.

Design invariants:
- READ-ONLY. Nothing here mutates state; every function takes an open sqlite
  connection and returns plain dicts. This keeps the surfaces safe to call at
  any cadence and trivially testable without a running daemon.
- FAIL-SOFT. A missing table or an unmigrated DB yields empty/degraded data
  with an explicit marker, never a 500. A fresh `crag-anchor up` on an empty DB
  must render, not crash (the evaluator's first-run path).
- ONE VERDICT SOURCE (2026-08-03 cutover): "is this memory still true" is
  answered by THE-LOOP v2's assertions model — the `assertions`/
  `assertion_runs` tables (schema: db/migrations/036_assertions.sql), read
  directly via `_assertion_rollup`/`_assertion_health` below (plain grouped
  SQL — no need to go through db/assertions.py's helpers, which are shaped
  for scheduling/authoring, not state-counting). The retiring
  claim_layer.claim_rollup/_claim_verdict path (predicate_class P1-P5, TTL
  liveness) is NOT called from here anymore: its write path has been off
  since 2026-07-31, so a number derived from it gets staler every day with no
  error anywhere — exactly the failure mode this file's own header warned
  against before the cutover. `claim_layer` is still accepted by bind() and
  used ONLY by `_inbox_synced_candidates` (Memory Sync v1 candidate-promotion
  display, a genuinely separate live concern — see that function's docstring).
  Do not add new claim_layer callers here; use `_assertion_rollup` /
  `_assertion_health` instead. `assertions` (the db/assertions.py module) is
  also accepted by bind() and forward-wired for Phase 3.5 (extending
  build_lineage with a per-assertion receipt leg via `assertions.for_insight`)
  — not yet dereferenced anywhere in this file.

The daemon owns HTTP concerns (executor offload, request logging). This module
owns the data. `router` is included by engine_daemon.py with one line.
"""
from __future__ import annotations

from datetime import datetime, timezone
from typing import Optional

from fastapi import APIRouter

# The daemon injects these at import-mount time (see engine_daemon.py). We take
# them as module globals rather than importing the 10k-line daemon (circular).
# Set via `aggregates.bind(get_db=..., table_exists=..., assertions=..., ...)`.
_get_db = None
_table_exists = None
_claim_layer = None  # LEGACY — kept only for _inbox_synced_candidates (Memory Sync v1)
_assertions = None   # THE-LOOP v2 (db/assertions.py) — the live verdict source
_device_id = None    # Memory Sync v1: stable id of THIS device, if resolvable


def bind(*, get_db, table_exists, claim_layer=None, assertions=None,
         device_id=None) -> None:
    """Wire the daemon's DB accessors into this module. Called once at startup.
    `claim_layer` is optional and LEGACY (Memory Sync candidate display only).
    `assertions` (db/assertions.py) backs every trust/health number in this
    file from here on. `device_id` (Memory Sync v1) is optional so callers/
    tests that predate sync keep working; when present it is surfaced in
    build_overview()."""
    global _get_db, _table_exists, _claim_layer, _assertions, _device_id
    _get_db = get_db
    _table_exists = table_exists
    _claim_layer = claim_layer
    _assertions = assertions
    _device_id = device_id


router = APIRouter()


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


def _iso_hours_ago(hours: int) -> str:
    from datetime import timedelta
    return (datetime.now(timezone.utc) - timedelta(hours=hours)).isoformat()


# ----------------------------------------------------------------------------
# Assertion rollups — THE ONE PLACE "is this memory still true" is computed.
# Worst-first: a single failing assertion makes the rollup 'failing' even if
# nine others pass (THE-LOOP: a red assertion is exactly one red assertion, it
# never gets averaged away). 'no-check' means zero assertion rows exist across
# the given insights — pure story, never presented as verified.
# ----------------------------------------------------------------------------

def _assertion_rollup(conn, insight_ids: list) -> dict:
    """Roll up assertion state across a specific set of insight ids (used for
    one principle's `source_insights`, or one lineage leg). For a corpus-wide
    or per-project number use `_assertion_health` instead — it does one
    grouped SQL scan rather than materializing an id list first."""
    ids = [int(i) for i in (insight_ids or []) if i is not None]
    empty = {"verdict": "no-check", "total": 0, "passing": 0, "failing": 0,
             "unchecked": 0, "pass_rate": None}
    if not ids or not _table_exists(conn, "assertions"):
        return empty
    placeholders = ",".join("?" for _ in ids)
    rows = conn.execute(
        f"SELECT state, COUNT(*) AS n FROM assertions "
        f"WHERE insight_id IN ({placeholders}) GROUP BY state",
        ids,
    ).fetchall()
    counts = {"passing": 0, "failing": 0, "unchecked": 0}
    for r in rows:
        if r["state"] in counts:
            counts[r["state"]] = r["n"]
    total = sum(counts.values())
    if total == 0:
        verdict = "no-check"
    elif counts["failing"] > 0:
        verdict = "failing"
    elif counts["passing"] > 0:
        verdict = "passing"
    else:
        verdict = "unchecked"
    checked = counts["passing"] + counts["failing"]
    pass_rate = round(counts["passing"] / checked, 3) if checked > 0 else None
    return {"verdict": verdict, "total": total, "pass_rate": pass_rate, **counts}


def _assertion_health(conn, project: Optional[str] = None) -> dict:
    """Corpus-wide (or project-scoped) assertion counts — one grouped SQL scan
    joined to `insights`, no Python-side id list. Backs the headline numbers in
    build_overview/build_systems (pass rate, red-list size)."""
    empty = {"total": 0, "passing": 0, "failing": 0, "unchecked": 0, "pass_rate": None}
    if not (_table_exists(conn, "assertions") and _table_exists(conn, "insights")):
        return empty
    sql = ("SELECT a.state AS state, COUNT(*) AS n FROM assertions a "
           "JOIN insights i ON i.id = a.insight_id WHERE i.status = 'active'")
    params: list = []
    if project:
        sql += " AND i.project = ?"
        params.append(project)
    sql += " GROUP BY a.state"
    counts = {"passing": 0, "failing": 0, "unchecked": 0}
    for r in conn.execute(sql, params).fetchall():
        if r["state"] in counts:
            counts[r["state"]] = r["n"]
    total = sum(counts.values())
    checked = counts["passing"] + counts["failing"]
    pass_rate = round(counts["passing"] / checked, 3) if checked > 0 else None
    return {"total": total, "pass_rate": pass_rate, **counts}


def _last_check_at(conn) -> Optional[str]:
    """Newest assertion_runs.ran_at — the honest "last verification activity"
    signal (no separate sweep-stats table exists yet; Phase 2 may add one)."""
    if not _table_exists(conn, "assertion_runs"):
        return None
    row = conn.execute("SELECT MAX(ran_at) FROM assertion_runs").fetchone()
    return row[0] if row else None


def _principle_insight_ids(source_insights_raw) -> list:
    """Parse `principles.source_insights` (comma-separated insight ids, the
    join key from insight -> promoted principle) into an int list."""
    if not source_insights_raw:
        return []
    out = []
    for part in str(source_insights_raw).split(","):
        part = part.strip()
        if part.lstrip("-").isdigit():
            try:
                out.append(int(part))
            except ValueError:
                pass
    return out


def _has_column(conn, table: str, col: str) -> bool:
    try:
        cols = {r[1] for r in conn.execute(f"PRAGMA table_info({table})").fetchall()}
        return col in cols
    except Exception:
        return False


def _principles_has_column(conn, col: str) -> bool:
    return _has_column(conn, "principles", col)


# ----------------------------------------------------------------------------
# Pure builders — take a connection, return a dict. Unit-tested in isolation.
# ----------------------------------------------------------------------------

def build_overview(conn, project: Optional[str] = None) -> dict:
    """The cockpit payload: corpus counts, assertion pass rate, red-list size,
    today's loop activity, last check time, coarse health. ONE round-trip for
    `crag status` and the console home.

    THE-LOOP v2 shape (2026-08-03) — deliberately NO `trust_score` (a single
    smoothed number that hid red assertions inside an average) and NO
    persistent `needs_you` counter (a backlog widget that only grows). A
    failing assertion is surfaced by id + receipt in /inbox, not folded into
    a score here."""
    proj_and = " AND project = ?" if project else ""
    proj_params: list = [project] if project else []

    counts = {"insights": 0, "principles": 0}
    if _table_exists(conn, "insights"):
        counts["insights"] = conn.execute(
            f"SELECT COUNT(*) FROM insights WHERE status='active'{proj_and}",
            proj_params,
        ).fetchone()[0]
    if _table_exists(conn, "principles"):
        counts["principles"] = conn.execute(
            "SELECT COUNT(*) FROM principles WHERE superseded_by IS NULL"
            + (" AND project = ?" if project else ""),
            proj_params,
        ).fetchone()[0]

    health = _assertion_health(conn, project)
    counts["assertions"] = health["total"]

    # Memory Sync v1: how many synced principles await LOCAL re-verification.
    synced_candidates = 0
    if _table_exists(conn, "principles"):
        try:
            synced_candidates = conn.execute(
                "SELECT COUNT(*) FROM principles WHERE status='candidate'"
                + (" AND project = ?" if project else ""),
                proj_params,
            ).fetchone()[0]
        except Exception:
            synced_candidates = 0

    return {
        "counts": counts,
        "verification": {
            "pass_rate": health["pass_rate"],
            "passing": health["passing"],
            "failing": health["failing"],
            "unchecked": health["unchecked"],
        },
        "red_list": {"size": health["failing"]},
        "today": _today_activity(conn, project),
        "last_check_at": _last_check_at(conn),
        "health": {"daemon": "ok"},  # deep health lives in /stats + ops /infra
        # Memory Sync v1: this device's stable identity + pending sync candidates.
        "device": {"id": _device_id, "synced_candidates": synced_candidates},
        "generated_at": _now_iso(),
    }


def _today_activity(conn, project: Optional[str]) -> dict:
    """captured / verified / promoted counts for the local day, project-scoped
    when given. Fail-soft: any table absent contributes 0.

    Rewired 2026-08-03 off the assertions model: `captured` counts straight
    from `insights` (every save lands there directly — "capture is sacred",
    THE-LOOP v2), not the write-rejection quarantine `insights_staging`.
    `verified` counts assertion_runs that actually PASSED today (real
    re-verification activity), not frozen `claims.last_verdict` rows (that
    table's write path has been off since 2026-07-31)."""
    day = datetime.now(timezone.utc).strftime("%Y-%m-%d")
    out = {"captured": 0, "verified": 0, "promoted": 0}
    if _table_exists(conn, "insights"):
        sql = "SELECT COUNT(*) FROM insights WHERE substr(created_at,1,10)=?"
        params: list = [day]
        if project:
            sql += " AND project = ?"
            params.append(project)
        out["captured"] = conn.execute(sql, params).fetchone()[0]
    if _table_exists(conn, "principles"):
        sql = "SELECT COUNT(*) FROM principles WHERE substr(created_at,1,10)=?"
        params = [day]
        if project:
            sql += " AND project = ?"
            params.append(project)
        out["promoted"] = conn.execute(sql, params).fetchone()[0]
    if _table_exists(conn, "assertion_runs") and _table_exists(conn, "assertions"):
        sql = ("SELECT COUNT(*) FROM assertion_runs ar "
               "JOIN assertions a ON a.id = ar.assertion_id "
               "WHERE ar.outcome='pass' AND substr(ar.ran_at,1,10)=?")
        params = [day]
        if project and _table_exists(conn, "insights"):
            sql += " AND a.insight_id IN (SELECT id FROM insights WHERE project = ?)"
            params.append(project)
        out["verified"] = conn.execute(sql, params).fetchone()[0]
    return out


# ----------------------------------------------------------------------------
# Projects — the per-project (+ machine-global) breakdown the Memory cockpit
# renders. "global" is the universal layer: rows with NULL project OR the
# sentinel string 'global' (both mean "not scoped to a project"). Every other
# distinct project value is its own row. Single grouped scan, LIMITed.
# ----------------------------------------------------------------------------

_GLOBAL_KEY = "global"


def _project_key(raw) -> str:
    """Map a stored project value to a display bucket. NULL and the sentinel
    'global' both collapse to the universal layer so the cockpit shows ONE
    machine-global row, distinctly labeled."""
    if raw is None or str(raw).strip() == "" or str(raw).strip().lower() == "global":
        return _GLOBAL_KEY
    return str(raw)


def _assertion_health_by_project(conn) -> dict:
    """One grouped scan: assertion state counts bucketed by project (global
    collapses NULL/'global' exactly like the corpus counts above)."""
    buckets: dict[str, dict] = {}
    if not (_table_exists(conn, "assertions") and _table_exists(conn, "insights")):
        return buckets
    rows = conn.execute(
        "SELECT i.project AS project, a.state AS state, COUNT(*) AS n "
        "FROM assertions a JOIN insights i ON i.id = a.insight_id "
        "WHERE i.status = 'active' GROUP BY i.project, a.state"
    ).fetchall()
    for r in rows:
        key = _project_key(r["project"])
        b = buckets.setdefault(key, {"passing": 0, "failing": 0, "unchecked": 0})
        if r["state"] in b:
            b[r["state"]] += r["n"]
    return buckets


def build_projects(conn) -> dict:
    """Per-project corpus + assertion-health breakdown for the Memory cockpit.

    Returns {projects: [{project, is_global, insights, principles, assertions,
    passing, failing, pass_rate}], global: <the universal-layer row or None>}.
    Fail-soft: a missing table contributes zeros; a project with no checked
    assertions gets pass_rate=None."""
    buckets: dict[str, dict] = {}

    def _bucket(key: str) -> dict:
        return buckets.setdefault(key, {
            "project": key, "is_global": key == _GLOBAL_KEY,
            "insights": 0, "principles": 0,
            "assertions": 0, "passing": 0, "failing": 0, "pass_rate": None,
        })

    if _table_exists(conn, "insights"):
        for r in conn.execute(
            "SELECT project, COUNT(*) AS n FROM insights WHERE status='active' "
            "GROUP BY project"
        ).fetchall():
            _bucket(_project_key(r["project"]))["insights"] += r["n"]

    if _table_exists(conn, "principles"):
        for r in conn.execute(
            "SELECT project, COUNT(*) AS n FROM principles "
            "WHERE superseded_by IS NULL GROUP BY project"
        ).fetchall():
            _bucket(_project_key(r["project"]))["principles"] += r["n"]

    for key, h in _assertion_health_by_project(conn).items():
        b = _bucket(key)
        b["passing"] = h["passing"]
        b["failing"] = h["failing"]
        checked = h["passing"] + h["failing"]
        b["assertions"] = h["passing"] + h["failing"] + h["unchecked"]
        b["pass_rate"] = round(h["passing"] / checked, 3) if checked > 0 else None

    glob = buckets.pop(_GLOBAL_KEY, None)
    # Projects sorted by corpus size desc (biggest scopes first), global pulled
    # out so the cockpit can render the universal layer distinctly.
    projects = sorted(
        buckets.values(),
        key=lambda b: (b["insights"] + b["principles"]),
        reverse=True,
    )
    return {"projects": projects, "global": glob}


# ----------------------------------------------------------------------------
# Inbox — the union of everything awaiting a human decision, one shape.
# ----------------------------------------------------------------------------

def build_inbox(conn, project: Optional[str] = None, limit: int = 100) -> dict:
    """Everything that needs a human, unified. Each item is kind-prefixed and
    self-describing (title + why + evidence + actions) so the CLI, console, and
    cloud render it without kind-specific branching.

    Rewired 2026-08-03: the retired grounding-v2 worker's `resolution_proposals`
    (1255 pending rows found frozen in the corpus, 2026-08-03 audit) and the
    dead-by-nesting `claim_contradictions` table (243 rows; the REAL detector
    has stored flags on insights.suspect_of/principles.suspect_of since Phase 9
    — this table was never the live one) are DROPPED from this surface, not
    migrated: mixing 1200+ stale rows about a retired verdict model into a
    "needs you" list would drown the one signal that matters (failing
    assertions) in noise nobody can action. They remain queryable directly in
    the DB for a one-time operator cleanup pass; see docs/current-state.md."""
    items: list = []
    items += _inbox_red_assertions(conn, project)
    items += _inbox_contradictions(conn, project)
    items += _inbox_dispositions(conn, project)
    items += _inbox_stale_rules(conn, project)
    items += _inbox_synced_candidates(conn, project)
    # Newest-first, stable; cap for payload sanity.
    items.sort(key=lambda i: i.get("created_at") or "", reverse=True)
    return {"items": items[: max(1, min(limit, 500))], "total": len(items)}


def _inbox_red_assertions(conn, project: Optional[str]) -> list:
    """Failing assertions — THE-LOOP v2's red list. A red assertion is
    surfaced by name with its receipt, never smoothed into a score.
    `born_refuted` (run_count == 1, i.e. it failed on its very first
    execution — the memory contradicted reality from birth) is called out
    distinctly from a check that regressed after previously passing.

    The `i.status = 'active'` filter is NOT optional: it is the same filter
    `_assertion_health` applies, and without it /overview's red_list.size and
    this list disagree (found live 2026-08-03 — an archived test-artifact
    insight's failing assertion appeared here but not in the count). An
    archived memory's check must not raise an alarm about a memory nobody
    holds anymore."""
    if not (_table_exists(conn, "assertions") and _table_exists(conn, "insights")):
        return []
    sql = (
        "SELECT a.id, a.insight_id, a.claim, a.kind, a.run_count, a.last_outcome, "
        "a.last_receipt, a.last_evidence, a.last_reason, a.last_run_at, "
        "i.project AS project "
        "FROM assertions a JOIN insights i ON i.id = a.insight_id "
        "WHERE a.state = 'failing' AND i.status = 'active'"
    )
    params: list = []
    if project:
        sql += " AND i.project = ?"
        params.append(project)
    sql += " ORDER BY a.last_run_at DESC LIMIT 200"
    out = []
    for r in conn.execute(sql, params).fetchall():
        d = dict(r)
        born_refuted = d.get("run_count") == 1
        out.append({
            "id": f"assertion:{d['id']}",
            "kind": "red_assertion",
            "title": ("Born-refuted: this memory contradicted reality on its "
                      "first check" if born_refuted else
                      "Assertion regressed to failing"),
            "why": d.get("claim") or "A saved assertion is currently failing.",
            "evidence": {
                "insight_id": d["insight_id"], "check_kind": d["kind"],
                "receipt": d.get("last_receipt"), "outcome": d.get("last_outcome"),
                "reason": d.get("last_reason"), "born_refuted": born_refuted,
                "project": d.get("project"),
            },
            "actions": ["reanchor", "supersede", "defer"],
            "created_at": d.get("last_run_at"),
            "deadline": None,
        })
    return out


def _inbox_contradictions(conn, project: Optional[str]) -> list:
    """The REAL contradiction detector's flags (Phase 9, contradiction.py):
    `suspect_of`/`suspect_reason`/`suspect_score`/`suspect_detected_at`
    columns directly on `insights`/`principles`. Replaces a prior version of
    this function that queried `claim_contradictions` — a table nothing has
    written to via this code path (dead-by-nesting; confirmed by tracing the
    detector's actual write site, engine_daemon.py's audit_contradictions
    endpoint uses these exact columns)."""
    out = []
    if _table_exists(conn, "insights") and _has_column(conn, "insights", "suspect_of"):
        sql = ("SELECT id, suspect_of, suspect_reason, suspect_score, suspect_detected_at "
               "FROM insights WHERE suspect_of IS NOT NULL AND superseded_by IS NULL")
        params: list = []
        if project:
            sql += " AND project = ?"
            params.append(project)
        sql += " ORDER BY suspect_detected_at DESC LIMIT 200"
        for r in conn.execute(sql, params).fetchall():
            d = dict(r)
            out.append({
                "id": f"contradiction:insight:{d['id']}",
                "kind": "contradiction",
                "title": f"Insight #{d['id']} may contradict #{d['suspect_of']}",
                "why": d.get("suspect_reason") or "Flagged by the contradiction detector.",
                "evidence": {"a": d["id"], "b": d["suspect_of"], "score": d.get("suspect_score")},
                "actions": ["adjudicate", "dismiss"],
                "created_at": d.get("suspect_detected_at"),
                "deadline": None,
            })
    if _table_exists(conn, "principles") and _principles_has_column(conn, "suspect_of"):
        sql = ("SELECT id, suspect_of, suspect_reason, suspect_score, suspect_detected_at "
               "FROM principles WHERE suspect_of IS NOT NULL AND superseded_by IS NULL")
        params = []
        if project:
            sql += " AND project = ?"
            params.append(project)
        sql += " ORDER BY suspect_detected_at DESC LIMIT 200"
        for r in conn.execute(sql, params).fetchall():
            d = dict(r)
            out.append({
                "id": f"contradiction:principle:{d['id']}",
                "kind": "contradiction",
                "title": f"Principle #{d['id']} may contradict #{d['suspect_of']}",
                "why": d.get("suspect_reason") or "Flagged by the contradiction detector.",
                "evidence": {"a": d["id"], "b": d["suspect_of"], "score": d.get("suspect_score")},
                "actions": ["adjudicate", "dismiss"],
                "created_at": d.get("suspect_detected_at"),
                "deadline": None,
            })
    return out


def _inbox_dispositions(conn, project: Optional[str]) -> list:
    """Staging rows genuinely awaiting a DECISION — tier t1 (agent-delegable,
    needs granted capability) or t2 (human-required). Deliberately excludes
    t0: t0's whole contract is AUTO — "executes, zero humans, logged" via
    disposition.drain_due()'s sweep — so a pending t0 row signals the
    drain-SLA sweep is stuck, not that a human owes a decision (that shows in
    build_systems' capture-depth block instead).

    This is NOT the old "capture is sacred" violation it might look like:
    `insights_staging` no longer gates ordinary agent saves (that changed
    2026-07-04, confirmed in engine_daemon.py's write path — a normal
    save_insight call lands directly in `insights`). What still routes here is
    a HARD-gate rejection (schema violation, secret-scan hit) or an external
    capture-event ingestion — a safety quarantine, not a bureaucracy queue."""
    if not _table_exists(conn, "insights_staging"):
        return []
    sql = ("SELECT id, source, project, reason, tier, deadline, created_at "
           "FROM insights_staging WHERE status='pending' AND tier IN ('t1','t2')")
    params: list = []
    if project:
        sql += " AND project = ?"
        params.append(project)
    out = []
    for r in conn.execute(sql, params).fetchall():
        d = dict(r)
        human = d["tier"] == "t2"
        out.append({
            "id": f"disposition:{d['id']}",
            "kind": "t2_disposition" if human else "t1_disposition",
            "title": f"{'Human' if human else 'Agent'}-tier capture from "
                     f"{d['source']} awaits a decision",
            "why": d.get("reason") or f"{d['tier']} capture requires a decision before it lands.",
            "evidence": {"source": d["source"], "project": d.get("project"), "tier": d["tier"]},
            "actions": ["approve", "reject", "defer"],
            "created_at": d.get("created_at"),
            "deadline": d.get("deadline"),
        })
    return out


def _inbox_synced_candidates(conn, project: Optional[str]) -> list:
    """Memory Sync v1 — principles that arrived from ANOTHER device and await
    LOCAL grounding before they can become active/compile-eligible here.
    "Insights and principles sync; truth does not": these are hypotheses this
    device must re-verify, surfaced in Needs You so the operator sees what
    another device is asserting that hasn't been proven locally yet.

    LEGACY NOTE (kept intentionally): this still calls claim_layer.claim_rollup
    for its display verdict, matching the daemon's own candidate-promotion
    background task (engine_daemon.py's Memory Sync promote loop), which ALSO
    still gates on claim_layer. Rewiring both to the assertions model is a
    distinct, riskier change (redefining "passed local grounding" for a live
    sync feature) — out of scope for the 2026-08-03 aggregates cutover."""
    if not _table_exists(conn, "principles"):
        return []
    # The status='candidate' column ships with migration 035; degrade quietly
    # on a pre-035 DB.
    try:
        cols = {r[1] for r in conn.execute("PRAGMA table_info(principles)").fetchall()}
        if "status" not in cols or "origin_device_id" not in cols:
            return []
    except Exception:
        return []
    sql = ("SELECT id, content, project, origin_device_id, origin_hostname, "
           "synced_at, sync_conflict_with FROM principles WHERE status='candidate'")
    params: list = []
    if project:
        sql += " AND project = ?"
        params.append(project)
    out = []
    for r in conn.execute(sql, params).fetchall():
        d = dict(r)
        verdict = "unverified-here"
        if _claim_layer is not None:
            try:
                roll = _claim_layer.claim_rollup(conn, "principle", d["id"])
                v = roll.get("verdict")
                if v and v != "unverified":
                    verdict = v
            except Exception:
                verdict = "unverified-here"
        title = "Synced principle awaits local verification"
        why = (f"Arrived via sync from {d.get('origin_hostname') or 'another device'} "
               f"— must pass THIS device's grounding before it becomes active.")
        if d.get("sync_conflict_with"):
            why += (f" Overlaps local principle #{d['sync_conflict_with']} "
                    "(candidate linked; local truth NOT overwritten).")
        out.append({
            "id": f"synced_candidate:{d['id']}",
            "kind": "synced_candidate",
            "title": title,
            "why": why,
            "evidence": {
                "principle_id": d["id"],
                "origin_device_id": d.get("origin_device_id"),
                "origin_hostname": d.get("origin_hostname"),
                "synced_at": d.get("synced_at"),
                "liveness_verdict": verdict,
                "conflict_with": d.get("sync_conflict_with"),
            },
            "actions": ["ground-now", "reject", "defer"],
            "created_at": d.get("synced_at"),
            "deadline": None,
        })
    return out


def _inbox_stale_rules(conn, project: Optional[str]) -> list:
    """Compiled rules (principles) whose assertion coverage has gone failing —
    the rule is live in governance but its evidence contradicts reality, so it
    needs a re-distill."""
    out = []
    for rule in build_rules(conn, project)["rules"]:
        if rule.get("stale"):
            out.append({
                "id": f"stale_rule:{rule['principle_id']}",
                "kind": "stale_rule",
                "title": f"Compiled rule (principle #{rule['principle_id']}) has a failing assertion",
                "why": f"claim_health={rule['claim_health']} — re-distill recommended.",
                "evidence": {"claim_health": rule["claim_health"],
                             "confidence": rule["confidence"]},
                "actions": ["re-distill", "defer"],
                "created_at": rule.get("adopted"),
                "deadline": None,
            })
    return out


# ----------------------------------------------------------------------------
# Rules — the distilled-rule inventory (memory become law). The payoff view.
# ----------------------------------------------------------------------------

def _principle_active_filter(conn) -> str:
    """Return " AND status='active'" iff the sync-candidacy column exists
    (migration 035), else "". Keeps compiled-rule / export views free of synced
    CANDIDATES ('truth does not sync') while degrading cleanly on a pre-035 DB
    where every principle is implicitly active."""
    return " AND status='active'" if _principles_has_column(conn, "status") else ""


def build_rules(conn, project: Optional[str] = None) -> dict:
    """Active principles with their live assertion health — the compiled
    governance inventory. `stale=True` marks a rule with a failing assertion.
    Synced CANDIDATES are EXCLUDED — they are hypotheses, not compiled rules,
    until they pass local grounding ('truth does not sync').

    Field names (`claim_health`, `fresh_fraction`, `claims_summary`, `stale`)
    are unchanged from the pre-2026-08-03 claim_layer version so `crag why`
    and the console don't need a parallel rewrite; only the MEANING and the
    verdict vocabulary changed — `claim_health` now takes the values
    passing | failing | unchecked | no-check (THE-LOOP v2), never
    fresh/stale/revalidating/axiomatic."""
    if not _table_exists(conn, "principles"):
        return {"rules": []}
    where = "WHERE superseded_by IS NULL" + _principle_active_filter(conn)
    params: list = []
    if project:
        where += " AND project = ?"
        params.append(project)
    has_source_insights = _principles_has_column(conn, "source_insights")
    cols = "id, content, confidence, project, tags" + (
        ", source_insights" if has_source_insights else "")
    rows = conn.execute(
        f"SELECT {cols} FROM principles {where} ORDER BY id", params,
    ).fetchall()
    rules = []
    for r in rows:
        insight_ids = _principle_insight_ids(r["source_insights"]) if has_source_insights else []
        roll = _assertion_rollup(conn, insight_ids)
        rules.append({
            "principle_id": r["id"],
            "text": r["content"],
            "confidence": r["confidence"],
            "project": r["project"],
            "tags": r["tags"],
            "claim_health": roll["verdict"],
            "fresh_fraction": roll["pass_rate"],
            "claims_summary": roll,
            "stale": roll["verdict"] == "failing",
        })
    return {"rules": rules}


# ----------------------------------------------------------------------------
# Lineage — the Browser drawer's payload: the full evidence chain for one item,
# session -> insight -> assertions -> principle -> compiled rule. Composed
# server-side from the existing link tables so the console renders ONE call, not
# a stitch of 4 endpoints. Cheap: every leg is LIMITed and keyed on an index.
# ----------------------------------------------------------------------------

def build_lineage(conn, kind: str, item_id: int) -> dict:
    """Full lineage for an insight or principle.

    Shape: {ok, kind, id, item:{id,text,project,...}, session, claims:[{id,text,
    verdict,role,grounding:[...]}], principle, compiled_rule, gaps:[...]}. `gaps`
    names any leg the schema can't supply (so the UI can label the missing rung
    honestly rather than imply a broken chain).

    The `claims` leg (insight_claims/principle_claims -> claims table) is
    UNCHANGED legacy history from the pre-assertions grounding-v3 generation —
    still queryable, not rewired here; Phase 3.5 adds an assertion-run leg
    alongside it (additive), not a replacement. The `compiled_rule` leg IS
    rewired (2026-08-03) to the assertions rollup, because it must never
    disagree with build_rules about the same principle — the file's own
    stated invariant."""
    gaps: list[str] = []
    if kind not in ("insight", "principle"):
        return {"ok": False, "error": f"unknown kind '{kind}'"}
    parent_tbl = "insights" if kind == "insight" else "principles"
    if not _table_exists(conn, parent_tbl):
        return {"ok": False, "error": f"{parent_tbl} table not migrated"}

    row = conn.execute(
        f"SELECT id, content, project, created_at, confidence, "
        f"{'type, session_id, promoted_to' if kind == 'insight' else 'source_insights'} "
        f"FROM {parent_tbl} WHERE id = ?",
        (item_id,),
    ).fetchone()
    if row is None:
        return {"ok": False, "error": f"{kind} {item_id} not found"}
    item = dict(row)

    # Session leg (insights only carry session_id).
    session = None
    sid = item.get("session_id")
    if sid and _table_exists(conn, "sessions"):
        s = conn.execute(
            "SELECT session_uuid, project, date, accomplished, git_branch, created_at "
            "FROM sessions WHERE session_uuid = ? LIMIT 1",
            (sid,),
        ).fetchone()
        if s:
            session = dict(s)
    if kind == "insight" and not session and sid:
        gaps.append("session row not found for session_id")
    if kind == "insight" and not sid:
        gaps.append("insight has no session_id (captured pre-lineage)")

    # Claim leg + per-claim grounding history (LEGACY — unchanged this pass).
    claims = []
    link_tbl = "insight_claims" if kind == "insight" else "principle_claims"
    link_col = "insight_id" if kind == "insight" else "principle_id"
    if _table_exists(conn, "claims") and _table_exists(conn, link_tbl):
        crows = conn.execute(
            f"""SELECT c.id, c.text, c.predicate_class, c.grounding_due,
                       c.grounded_at, c.last_verdict, lk.role, lk.weight
                FROM {link_tbl} lk JOIN claims c ON c.id = lk.claim_id
                WHERE lk.{link_col} = ? AND c.status = 'active'
                ORDER BY lk.role = 'core' DESC, c.id LIMIT 40""",
            (item_id,),
        ).fetchall()
        for cr in crows:
            cd = dict(cr)
            verdict = (_claim_layer._claim_verdict(cd)
                       if _claim_layer is not None else cd.get("last_verdict"))
            grounding = []
            if _table_exists(conn, "grounding_history"):
                grounding = [dict(g) for g in conn.execute(
                    "SELECT ts, job_type, verdict, reasoning, evidence, lane, "
                    "recipe_version FROM grounding_history "
                    "WHERE claim_kind = 'claim' AND claim_id = ? "
                    "ORDER BY ts DESC LIMIT 5",
                    (cd["id"],),
                ).fetchall()]
            claims.append({
                "id": cd["id"], "text": cd["text"],
                "predicate_class": cd["predicate_class"],
                "role": cd["role"], "weight": cd["weight"],
                "verdict": verdict, "grounding": grounding,
            })
    else:
        gaps.append("claim link table absent — no decomposition rung")
    if not claims:
        gaps.append("no claims linked (not yet decomposed)")

    # Principle leg: for an insight, the principle it was promoted into; for a
    # principle, itself as the terminal rung.
    principle = None
    if kind == "insight":
        pid = item.get("promoted_to")
        if pid and _table_exists(conn, "principles"):
            p = conn.execute(
                "SELECT id, content, confidence, project, source_insights "
                "FROM principles WHERE id = ?" if _principles_has_column(conn, "source_insights")
                else "SELECT id, content, confidence, project FROM principles WHERE id = ?",
                (pid,),
            ).fetchone()
            if p:
                principle = dict(p)
        if not principle:
            gaps.append("insight not promoted into a principle")
    else:
        principle = {"id": item["id"], "content": item["content"],
                     "confidence": item.get("confidence"), "project": item.get("project"),
                     "source_insights": item.get("source_insights")}

    # Compiled-rule leg: the principle IS the compiled rule (build_rules renders
    # the same principles as governance). Rolled up from the SAME assertion
    # source build_rules uses (source_insights), so the two surfaces can never
    # disagree about one principle's health.
    compiled_rule = None
    if principle:
        insight_ids = _principle_insight_ids(principle.get("source_insights"))
        roll = _assertion_rollup(conn, insight_ids)
        compiled_rule = {
            "principle_id": principle["id"],
            "claim_health": roll["verdict"],
            "fresh_fraction": roll["pass_rate"],
            "stale": roll["verdict"] == "failing",
        }

    return {
        "ok": True, "kind": kind, "id": item_id, "item": item,
        "session": session, "claims": claims,
        "principle": principle, "compiled_rule": compiled_rule,
        "gaps": gaps,
    }


# ----------------------------------------------------------------------------
# Systems — the machinery on one page: daemon liveness, queue depths, sweep
# throughput, embedding lag. Summary-first (design law: progressive disclosure);
# deep per-job drill-down stays on the existing /ground/* and /assertions/*
# endpoints.
# ----------------------------------------------------------------------------

def build_systems(conn) -> dict:
    """One-page machinery summary. Every block fail-soft: a missing table yields
    zeros with an explicit `available:false`, never a raise."""
    out: dict = {"generated_at": _now_iso()}

    # LEGACY grounding-v3 queue depth by status + oldest pending age. The
    # grounding-v2 workers that drove this queue were gated off 2026-08-03
    # (CRAG_ANCHOR_GROUNDING_V2_WORKERS, default off) — this block now reads a
    # frozen-going-forward historical queue, kept read-only for visibility
    # during the transition (docs/current-state.md tracks the cutover).
    queue = {"available": False, "by_status": {}, "oldest_pending_age_sec": None}
    if _table_exists(conn, "grounding_jobs"):
        queue["available"] = True
        for r in conn.execute(
            "SELECT status, COUNT(*) AS n FROM grounding_jobs GROUP BY status"
        ).fetchall():
            queue["by_status"][r["status"]] = r["n"]
        oldest = conn.execute(
            "SELECT MIN(enqueued_at) FROM grounding_jobs WHERE status = 'pending'"
        ).fetchone()[0]
        if oldest:
            try:
                dt = datetime.fromisoformat(str(oldest).replace(" ", "T"))
                if dt.tzinfo is None:
                    dt = dt.replace(tzinfo=timezone.utc)
                queue["oldest_pending_age_sec"] = int(
                    (datetime.now(timezone.utc) - dt).total_seconds())
            except Exception:
                pass
    out["grounding_queue_legacy"] = queue

    # LEGACY grounding throughput (last 24h) + verdict split — same note as above.
    throughput = {"available": False, "jobs_24h": 0, "verdict_24h": {}}
    if _table_exists(conn, "grounding_history"):
        throughput["available"] = True
        cutoff = _iso_hours_ago(24)
        throughput["jobs_24h"] = conn.execute(
            "SELECT COUNT(*) FROM grounding_history WHERE ts >= ?", (cutoff,)
        ).fetchone()[0]
        for r in conn.execute(
            "SELECT verdict, COUNT(*) AS n FROM grounding_history "
            "WHERE ts >= ? AND verdict IS NOT NULL GROUP BY verdict", (cutoff,)
        ).fetchall():
            throughput["verdict_24h"][r["verdict"]] = r["n"]
    out["grounding_throughput_legacy"] = throughput

    # THE-LOOP v2 assertion sweep — the CURRENT verification engine. Runs
    # executed in the last 24h, their outcome split, and the live red count.
    #
    # red_count MUST use the exact same corpus-wide rollup _assertion_health
    # uses (which joins insights.status='active') — a regression found live
    # 2026-08-03: this block used to count `assertions WHERE state='failing'`
    # with NO status filter, so an archived insight's failing assertion was
    # counted here but correctly excluded from /overview's red_list.size and
    # /inbox's red-assertion list. Three surfaces reporting a red count and
    # one of them disagreeing is exactly the bug this module's own docstring
    # says it structurally prevents — reuse the helper, never re-derive.
    sweep = {"available": False, "runs_24h": 0, "outcome_24h": {}, "red_count": 0}
    if _table_exists(conn, "assertion_runs"):
        sweep["available"] = True
        cutoff = _iso_hours_ago(24)
        sweep["runs_24h"] = conn.execute(
            "SELECT COUNT(*) FROM assertion_runs WHERE ran_at >= ?", (cutoff,)
        ).fetchone()[0]
        for r in conn.execute(
            "SELECT outcome, COUNT(*) AS n FROM assertion_runs "
            "WHERE ran_at >= ? GROUP BY outcome", (cutoff,)
        ).fetchall():
            sweep["outcome_24h"][r["outcome"]] = r["n"]
    sweep["red_count"] = _assertion_health(conn)["failing"]
    out["assertion_sweep"] = sweep

    # Embedding lag: active rows lacking an embedding (the backfill backlog).
    embedding = {"available": False, "insights_missing": 0, "principles_missing": 0}
    if _table_exists(conn, "insights"):
        embedding["available"] = True
        embedding["insights_missing"] = conn.execute(
            "SELECT COUNT(*) FROM insights WHERE status='active' AND embedding IS NULL"
        ).fetchone()[0]
    if _table_exists(conn, "principles"):
        embedding["principles_missing"] = conn.execute(
            "SELECT COUNT(*) FROM principles WHERE superseded_by IS NULL AND embedding IS NULL"
        ).fetchone()[0]
    out["embedding"] = embedding

    # Capture admission-quarantine depth: pending write_gate/capture-event rows
    # by tier. t0 is AUTO — it should self-drain via disposition.drain_due();
    # a large/growing t0 bucket signals the drain-SLA sweep is stuck, not that
    # a human owes a decision (t1/t2 for that — see build_inbox instead).
    capture = {"available": False, "pending_by_tier": {}, "pending_total": 0}
    if _table_exists(conn, "insights_staging"):
        capture["available"] = True
        for r in conn.execute(
            "SELECT tier, COUNT(*) AS n FROM insights_staging "
            "WHERE status='pending' GROUP BY tier"
        ).fetchall():
            capture["pending_by_tier"][r["tier"] or "?"] = r["n"]
            capture["pending_total"] += r["n"]
    out["capture"] = capture

    # Contradiction detector depth (Phase 9's REAL storage — suspect_of columns
    # on insights/principles — not the dead-by-nesting `claim_contradictions`
    # table this block read before 2026-08-03).
    contradictions = {"available": False, "open": 0}
    if _table_exists(conn, "insights") and _has_column(conn, "insights", "suspect_of"):
        contradictions["available"] = True
        contradictions["open"] = conn.execute(
            "SELECT COUNT(*) FROM insights WHERE suspect_of IS NOT NULL "
            "AND superseded_by IS NULL"
        ).fetchone()[0]
        if _principles_has_column(conn, "suspect_of"):
            contradictions["open"] += conn.execute(
                "SELECT COUNT(*) FROM principles WHERE suspect_of IS NOT NULL "
                "AND superseded_by IS NULL"
            ).fetchone()[0]
    out["contradictions"] = contradictions

    return out


# ----------------------------------------------------------------------------
# Console modules — nav is DATA. Core returns the OSS surfaces; the ops overlay
# appends its Infra module by overriding CORE_MODULES (see docs §3).
# ----------------------------------------------------------------------------

CORE_MODULES = [
    {"id": "loop", "title": "Loop", "icon": "loop", "route": "/", "panels": ["overview"]},
    {"id": "claims", "title": "Claims", "icon": "claims", "route": "/claims", "panels": ["claims"]},
    {"id": "review", "title": "Review", "icon": "review", "route": "/review", "panels": ["disposition"]},
    {"id": "grounding", "title": "Grounding", "icon": "grounding", "route": "/grounding", "panels": ["grounding"]},
    {"id": "corpus", "title": "Corpus", "icon": "corpus", "route": "/corpus", "panels": ["corpus"]},
    {"id": "sessions", "title": "Sessions", "icon": "sessions", "route": "/sessions", "panels": ["sessions"]},
]

# The v3 five-surface manifest. STAGED — not the default. `console-frontier-plan.md`
# §4: Memory (cockpit) · Needs You (inbox) · Browser (lineage) · Rules · Systems.
# The flip is a ONE-LINE change (return V3_MODULES from build_modules) once every
# v3 surface passes the Playwright gate — the nav is data, so swapping the list
# swaps the console. Gated by CRAG_CONSOLE_V3=1 so it can be exercised in the
# gate + by an operator WITHOUT changing what a stock daemon serves. Each route
# here MUST have a compile-time page in router.tsx or the SPA 404s (insight #3621).
# Each route here has a dedicated compile-time page in router.tsx (Memory lives
# at /memory, NOT /, so the v2 default landing — Loop at / — is untouched until
# the operator sets CRAG_CONSOLE_V3=1). Truthful-nav rule: real pages only.
V3_MODULES = [
    {"id": "memory", "title": "Memory", "icon": "memory", "route": "/memory", "panels": ["overview", "projects"]},
    {"id": "needs-you", "title": "Needs You", "icon": "inbox", "route": "/needs-you", "panels": ["inbox"]},
    {"id": "browser", "title": "Browser", "icon": "browser", "route": "/browser", "panels": ["corpus", "lineage"]},
    {"id": "rules", "title": "Rules", "icon": "rules", "route": "/rules", "panels": ["rules"]},
    {"id": "systems", "title": "Systems", "icon": "systems", "route": "/systems", "panels": ["systems"]},
]


def build_modules() -> dict:
    """The nav manifest the console renders itself from. Extended, not forked,
    by the private ops overlay.

    Default = the shipped v2 six-panel manifest. The v3 five-surface manifest is
    served ONLY when CRAG_CONSOLE_V3=1 — the staged flip. Making v3 the default
    is a one-line change here after the gate is green (design §4)."""
    import os
    if os.environ.get("CRAG_CONSOLE_V3", "") == "1":
        return {"modules": list(V3_MODULES), "variant": "v3"}
    return {"modules": list(CORE_MODULES), "variant": "v2"}


# ----------------------------------------------------------------------------
# HTTP surface — thin async wrappers. DB work offloaded to a thread; the daemon
# already runs handlers on its loop, so we keep executor use consistent.
# ----------------------------------------------------------------------------

import asyncio  # noqa: E402  (local to keep the pure section import-clean)


async def _run(fn, *args):
    # The connection MUST be opened inside the executor thread: sqlite3
    # defaults to check_same_thread=True, so a conn created on the event-loop
    # thread cannot be used in the worker thread (matches the daemon's own
    # handler idiom — open, use, close, all within the offloaded function).
    def _work():
        conn = _get_db()
        try:
            return fn(conn, *args)
        finally:
            conn.close()

    return await asyncio.get_event_loop().run_in_executor(None, _work)


@router.get("/overview")
async def overview(project: Optional[str] = None):
    return {"ok": True, **await _run(build_overview, project)}


@router.get("/inbox")
async def inbox(project: Optional[str] = None, limit: int = 100):
    return {"ok": True, **await _run(lambda c, p: build_inbox(c, p, limit), project)}


@router.get("/rules")
async def rules(project: Optional[str] = None):
    return {"ok": True, **await _run(build_rules, project)}


@router.get("/projects")
async def projects():
    # Per-project + machine-global breakdown for the Memory cockpit.
    return {"ok": True, **await _run(build_projects)}


@router.get("/systems")
async def systems():
    # One-page machinery summary for the Systems surface.
    return {"ok": True, **await _run(build_systems)}


@router.get("/lineage/{kind}/{item_id}")
async def lineage(kind: str, item_id: int):
    # The Browser drawer's evidence chain for one insight/principle.
    return await _run(build_lineage, kind, item_id)


@router.get("/console/modules")
async def console_modules():
    # Pure/static; no DB round-trip.
    return {"ok": True, **build_modules()}
