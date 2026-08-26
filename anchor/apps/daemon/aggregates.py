"""Read-model aggregates for the surface consumers (CLI, console, cloud, ops).

ONE contract, four consumers. `crag status`/`inbox`/`why`, the embedded
console nav, the app.crag.sh snapshot push, and any overlay Infra module all
read these same shapes — so they are defined ONCE here and mounted as a router
on the daemon. The invariant: a surface renders the read-model, it never
re-derives it. Two surfaces disagreeing about "is this memory still true" is a
bug this module structurally prevents.

Design invariants:
- READ-ONLY. Nothing here mutates state; every function takes an open sqlite
  connection and returns plain dicts. This keeps the surfaces safe to call at
  any cadence and trivially testable without a running daemon.
- FAIL-SOFT. A missing table or an unmigrated DB yields empty/degraded data
  with an explicit marker, never a 500. A fresh `crag-anchor up` on an empty DB
  must render, not crash (the evaluator's first-run path).
- ONE COVERAGE SOURCE, NO VERDICT (docs/THE-LOOP.md, frozen at 1de6dc0):
  "is this memory still true" is not a question this module answers — crag
  never concludes (§3). What it CAN say is whether a memory's checks are
  still confirming what they last said: the `checks`/`check_lanes`/
  `check_results` tables (schema: db/migrations/045_checks_v3.sql), read
  directly via `_check_rollup`/`_check_health` below (plain grouped SQL — no
  need to go through db/checks_store.py's helpers, which are shaped for
  authoring/lane binding, not state-counting). Vocabulary throughout this
  module is `fresh` (every live check's latest reply still matches) /
  `stale` (some check's latest reply changed) / `no-check` (no live checks)
  — never passing/failing, because there is no verdict to have.
- ONE RULE STORAGE: `principles` is rule-marked insights
  (`insights.is_rule = 1`) — not a separate table. Genuine multi-source
  distillation is the supersede mechanism (N source insights superseded by
  one new merged insight carrying `rule_source_insights`).

The daemon owns HTTP concerns (executor offload, request logging). This module
owns the data. `router` is included by engine_daemon.py with one line.
"""
from __future__ import annotations

from datetime import datetime, timezone
from typing import Optional

from fastapi import APIRouter

# The daemon injects these at import-mount time (see engine_daemon.py). We take
# them as module globals rather than importing the 10k-line daemon (circular).
# Set via `aggregates.bind(get_db=..., table_exists=..., memory_sync=..., device_id=...)`.
_get_db = None
_table_exists = None
_memory_sync = None   # db/memory_sync.py — candidate_state() for synced-candidate display
_device_id = None     # Memory Sync v1: stable id of THIS device, if resolvable


def bind(*, get_db, table_exists, memory_sync=None, device_id=None) -> None:
    """Wire the daemon's DB accessors into this module. Called once at startup.

    `memory_sync` is INJECTED, never imported, so this module stays a pure
    builder pair with no hard dependency on Memory Sync v1 — the same reason
    `get_db`/`table_exists` are injected rather than imported. This kwarg was
    dropped during the THE-LOOP item-1 rewrite (2026-08-24) and
    `_inbox_synced_candidates` fell back to a hardcoded 'unverified-here'
    string with a docstring justifying it as deliberate — it was not; it was
    a live liveness read silently replaced with a lie, caught by the
    operator, not by either verification pass that ran that day (a real gap
    in what those passes checked, not a false claim about their PASS
    verdicts). Restored: `memory_sync.candidate_state()` reads
    `checks`/`check_lanes`/`check_results` directly and is called again.

    `device_id` (Memory Sync v1) is optional; when present it is surfaced in
    build_overview() AND passed to `candidate_state()` (required there since
    the same 2026-08-24 session closed a separate device-scoping gap — see
    memory_sync.py's `_local_check_states` docstring)."""
    global _get_db, _table_exists, _memory_sync, _device_id
    _get_db = get_db
    _table_exists = table_exists
    _memory_sync = memory_sync
    _device_id = device_id


router = APIRouter()


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


def _iso_hours_ago(hours: int) -> str:
    from datetime import timedelta
    return (datetime.now(timezone.utc) - timedelta(hours=hours)).isoformat()


# ----------------------------------------------------------------------------
# Check rollups — THE ONE PLACE "is this memory's coverage still confirming
# itself" is computed. Worst-first: a single `different` check makes the
# rollup 'stale' even if nine others are quietly `same` (THE-LOOP: one
# disagreement is exactly one disagreement, it never gets averaged away).
# 'no-check' means zero LIVE checks exist across the given insights, or none
# of them has ever produced a result yet — pure story, or story with a check
# still waiting on its first read, never presented as confirmed.
# ----------------------------------------------------------------------------

def _latest_states_by_check(conn, check_ids: list) -> dict:
    """{check_id: {state, state, ...}} — every LANE's latest state for each
    check, not just one lane. A rollup has no device context to prefer "the
    standing lane" (THE-LOOP §8) the way a live delivery would, so it applies
    the same worst-first rule one level up: any lane disagreeing is enough to
    call the check `different`, exactly as one `different` check is enough to
    call a whole rollup `stale`."""
    if not check_ids:
        return {}
    placeholders = ",".join("?" for _ in check_ids)
    rows = conn.execute(
        f"""SELECT cl.check_id AS check_id, cr.state AS state
              FROM check_lanes cl
              JOIN check_results cr ON cr.check_lane_id = cl.id
             WHERE cl.check_id IN ({placeholders})
               AND cr.seq = (SELECT MAX(seq) FROM check_results
                               WHERE check_lane_id = cl.id)""",
        check_ids,
    ).fetchall()
    out: dict = {}
    for r in rows:
        out.setdefault(r["check_id"], set()).add(r["state"])
    return out


def _classify_checks(check_ids: list, by_check: dict) -> dict:
    """Bucket each check by its worst lane state: `different` beats
    `confirmed` (latest state baseline/same) beats `unresolved` (no result
    yet, or every lane gone/not_on_this_machine — nothing has actually
    confirmed anything about this check)."""
    different = confirmed = unresolved = 0
    for cid in check_ids:
        states = by_check.get(cid, set())
        if "different" in states:
            different += 1
        elif states & {"baseline", "same"}:
            confirmed += 1
        else:
            unresolved += 1
    return {"different": different, "confirmed": confirmed, "unresolved": unresolved}


def _check_rollup(conn, insight_ids: list) -> dict:
    """Roll up check coverage across a specific set of insight ids (used for
    one rule's own id + its `rule_source_insights`, or one lineage leg). For a
    corpus-wide or per-project number use `_check_health` instead — it does
    one grouped SQL scan rather than materializing an id list first.

    Returns `claim_health`, never `verdict` — THE-LOOP has no verdicts (§3:
    "crag never concludes"). `claim_health` takes fresh | stale | no-check,
    describing whether the evidence still agrees with itself, not whether
    anything passed or failed (renamed 2026-08-24; the callers already
    consumed it under this name, only the dict key itself still said
    'verdict' — naming residue from the pre-rewrite vocabulary, flagged by
    adversarial verification)."""
    ids = [int(i) for i in (insight_ids or []) if i is not None]
    empty = {"claim_health": "no-check", "total": 0, "different": 0, "confirmed": 0, "unresolved": 0}
    if not ids or not _table_exists(conn, "checks"):
        return empty
    placeholders = ",".join("?" for _ in ids)
    check_ids = [r["id"] for r in conn.execute(
        f"SELECT id FROM checks WHERE insight_id IN ({placeholders}) AND retired_at IS NULL",
        ids,
    ).fetchall()]
    if not check_ids:
        return empty
    counts = _classify_checks(check_ids, _latest_states_by_check(conn, check_ids))
    if counts["different"]:
        claim_health = "stale"
    elif counts["confirmed"]:
        claim_health = "fresh"
    else:
        claim_health = "no-check"
    return {"claim_health": claim_health, "total": len(check_ids), **counts}


def _check_health(conn, project: Optional[str] = None) -> dict:
    """Corpus-wide (or project-scoped) check-state counts — one grouped SQL
    scan joined to `insights`, no Python-side id list. Backs the headline
    numbers in build_overview/build_systems (red-list size, today's activity)."""
    empty = {"total": 0, "different": 0, "confirmed": 0, "unresolved": 0}
    if not (_table_exists(conn, "checks") and _table_exists(conn, "insights")):
        return empty
    sql = ("SELECT c.id AS id FROM checks c JOIN insights i ON i.id = c.insight_id "
           "WHERE i.status = 'active' AND c.retired_at IS NULL")
    params: list = []
    if project:
        sql += " AND i.project = ?"
        params.append(project)
    check_ids = [r["id"] for r in conn.execute(sql, params).fetchall()]
    if not check_ids:
        return empty
    counts = _classify_checks(check_ids, _latest_states_by_check(conn, check_ids))
    return {"total": len(check_ids), **counts}


def _last_check_activity(conn) -> Optional[str]:
    """Newest check_results.ran_at — the honest "last read activity" signal
    (no separate sweep-stats table: the background sweep THE-LOOP §5 retires
    by name has no successor to report on)."""
    if not _table_exists(conn, "check_results"):
        return None
    row = conn.execute("SELECT MAX(ran_at) FROM check_results").fetchone()
    return row[0] if row else None


def _principle_insight_ids(source_insights_raw) -> list:
    """Parse a comma-separated insight-id string (`insights.rule_source_
    insights` for a distilled rule) into an int list."""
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


def _rule_where(conn) -> str:
    """The WHERE fragment selecting compile-eligible rules: is_rule=1,
    'active' (not archived), not superseded, and — when the sync-candidacy
    columns exist (migration 037) — not an unverified synced candidate
    ('truth does not sync').

    On a pre-037 DB (no `is_rule` column at all — the concept of a rule
    didn't exist yet) this returns the literal `"0"`, an always-false WHERE
    fragment: every caller combines it with `AND`/`GROUP BY` and gets a
    correct empty result instead of `no such column: is_rule` — fail-soft,
    matching every other builder in this file, rather than a per-caller
    guard repeated at each of the 5 call sites."""
    if not _has_column(conn, "insights", "is_rule"):
        return "0"
    where = "is_rule = 1 AND status = 'active' AND superseded_by IS NULL"
    if _has_column(conn, "insights", "sync_status"):
        where += " AND sync_status IS NULL"
    return where


# ----------------------------------------------------------------------------
# Pure builders — take a connection, return a dict. Unit-tested in isolation.
# ----------------------------------------------------------------------------

def build_overview(conn, project: Optional[str] = None) -> dict:
    """The cockpit payload: corpus counts, check coverage, red-list size,
    today's loop activity, last check activity, coarse health. ONE round-trip
    for `crag status` and the console home.

    Deliberately NO `trust_score` (a single smoothed number that hides a
    `different` check inside an average) and NO persistent `needs_you`
    counter (a backlog widget that only grows), and deliberately NO pass
    rate — there is no pass (THE-LOOP §3). A `different` check is surfaced by
    id + reply in /inbox, not folded into a score here."""
    proj_and = " AND project = ?" if project else ""
    proj_params: list = [project] if project else []

    counts = {"insights": 0, "principles": 0}
    if _table_exists(conn, "insights"):
        counts["insights"] = conn.execute(
            f"SELECT COUNT(*) FROM insights WHERE status='active'{proj_and}",
            proj_params,
        ).fetchone()[0]
        counts["principles"] = conn.execute(
            f"SELECT COUNT(*) FROM insights WHERE {_rule_where(conn)}{proj_and}",
            proj_params,
        ).fetchone()[0]

    health = _check_health(conn, project)
    counts["checks"] = health["total"]

    # Memory Sync v1: how many synced candidates await LOCAL re-verification.
    synced_candidates = 0
    if _table_exists(conn, "insights") and _has_column(conn, "insights", "sync_status"):
        try:
            synced_candidates = conn.execute(
                "SELECT COUNT(*) FROM insights WHERE sync_status='candidate'"
                + (" AND project = ?" if project else ""),
                proj_params,
            ).fetchone()[0]
        except Exception:
            synced_candidates = 0

    return {
        "counts": counts,
        # No pass_rate: THE-LOOP has no verdict. Counts per state instead.
        "verification": {
            "different": health["different"],
            "confirmed": health["confirmed"],
            "unresolved": health["unresolved"],
        },
        "red_list": {"size": health["different"]},
        "today": _today_activity(conn, project),
        "last_check_at": _last_check_activity(conn),
        "health": {"daemon": "ok"},  # deep health lives in /stats + ops /infra
        # Memory Sync v1: this device's stable identity + pending sync candidates.
        "device": {"id": _device_id, "synced_candidates": synced_candidates},
        "generated_at": _now_iso(),
    }


def _today_activity(conn, project: Optional[str]) -> dict:
    """captured / verified / promoted counts for the local day, project-scoped
    when given. Fail-soft: any table absent contributes 0.

    `captured` counts straight from `insights` (every save lands there
    directly — "capture is sacred"), not the write-rejection quarantine
    `insights_staging`. `verified` counts check_results rows appended TODAY
    whose state is `baseline` or `same` — a check that ran today and
    confirmed what it already believed (there is no "passed" to count;
    `different` is not counted here because it belongs in the red list, not
    a daily-activity tally).

    `promoted` counts rule-insights whose `updated_at` is today — this is
    imprecise for a same-day content edit to an existing rule (which also
    bumps updated_at without a new promotion happening), a known minor gap
    accepted at migration 037 rather than adding a dedicated promoted_at
    column for one observability number. A genuine multi-source distillation
    (rule_source_insights set) always creates a brand-new row, so THAT case
    is exact."""
    day = datetime.now(timezone.utc).strftime("%Y-%m-%d")
    out = {"captured": 0, "verified": 0, "promoted": 0}
    if _table_exists(conn, "insights"):
        sql = "SELECT COUNT(*) FROM insights WHERE substr(created_at,1,10)=?"
        params: list = [day]
        if project:
            sql += " AND project = ?"
            params.append(project)
        out["captured"] = conn.execute(sql, params).fetchone()[0]
        if _has_column(conn, "insights", "is_rule"):
            sql = ("SELECT COUNT(*) FROM insights WHERE is_rule = 1 "
                   "AND substr(updated_at,1,10)=?")
            params = [day]
            if project:
                sql += " AND project = ?"
                params.append(project)
            out["promoted"] = conn.execute(sql, params).fetchone()[0]
    if _table_exists(conn, "check_results") and _table_exists(conn, "check_lanes") \
            and _table_exists(conn, "checks"):
        sql = ("SELECT COUNT(*) FROM check_results cr "
               "JOIN check_lanes cl ON cl.id = cr.check_lane_id "
               "JOIN checks c ON c.id = cl.check_id "
               "WHERE cr.state IN ('baseline','same') AND substr(cr.ran_at,1,10)=?")
        params = [day]
        if project and _table_exists(conn, "insights"):
            sql += " AND c.insight_id IN (SELECT id FROM insights WHERE project = ?)"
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


def _check_health_by_project(conn) -> dict:
    """Check-state counts bucketed by project (global collapses NULL/'global'
    exactly like the corpus counts above). Not a single grouped SQL scan like
    the old assertions version (a lane's LATEST state cannot be expressed as
    a bare GROUP BY), so this reuses `_classify_checks` per project bucket."""
    if not (_table_exists(conn, "checks") and _table_exists(conn, "insights")):
        return {}
    rows = conn.execute(
        "SELECT c.id AS id, i.project AS project FROM checks c "
        "JOIN insights i ON i.id = c.insight_id "
        "WHERE i.status = 'active' AND c.retired_at IS NULL"
    ).fetchall()
    by_project: dict = {}
    for r in rows:
        by_project.setdefault(_project_key(r["project"]), []).append(r["id"])
    all_ids = [cid for ids in by_project.values() for cid in ids]
    by_check = _latest_states_by_check(conn, all_ids)
    return {key: _classify_checks(ids, by_check) for key, ids in by_project.items()}


def build_projects(conn) -> dict:
    """Per-project corpus + check-coverage breakdown for the Memory cockpit.

    Returns {projects: [{project, is_global, insights, principles, checks,
    different, confirmed}], global: <the universal-layer row or None>}.
    Fail-soft: a missing table contributes zeros. No pass_rate (THE-LOOP has
    no verdict)."""
    buckets: dict[str, dict] = {}

    def _bucket(key: str) -> dict:
        return buckets.setdefault(key, {
            "project": key, "is_global": key == _GLOBAL_KEY,
            "insights": 0, "principles": 0,
            "checks": 0, "different": 0, "confirmed": 0,
        })

    if _table_exists(conn, "insights"):
        for r in conn.execute(
            "SELECT project, COUNT(*) AS n FROM insights WHERE status='active' "
            "GROUP BY project"
        ).fetchall():
            _bucket(_project_key(r["project"]))["insights"] += r["n"]

        for r in conn.execute(
            f"SELECT project, COUNT(*) AS n FROM insights "
            f"WHERE {_rule_where(conn)} GROUP BY project"
        ).fetchall():
            _bucket(_project_key(r["project"]))["principles"] += r["n"]

    for key, h in _check_health_by_project(conn).items():
        b = _bucket(key)
        b["different"] = h["different"]
        b["confirmed"] = h["confirmed"]
        b["checks"] = h["different"] + h["confirmed"] + h["unresolved"]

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
    cloud render it without kind-specific branching. The one signal that
    matters is a `different` check — nothing here dilutes it with noise
    nobody can action."""
    items: list = []
    items += _inbox_red_checks(conn, project)
    items += _inbox_dispositions(conn, project)
    items += _inbox_stale_rules(conn, project)
    items += _inbox_synced_candidates(conn, project)
    # Newest-first, stable; cap for payload sanity.
    items.sort(key=lambda i: i.get("created_at") or "", reverse=True)
    return {"items": items[: max(1, min(limit, 500))], "total": len(items)}


def _inbox_red_checks(conn, project: Optional[str]) -> list:
    """Checks whose latest result is `different` — THE-LOOP's red list (§5:
    "different... yes, with both"). Nothing else is surfaced here:
    baseline/same/gone/not_on_this_machine are silent by design (§5's states
    table), never smoothed into a count and never listed as a problem.

    The `i.status = 'active'` filter is NOT optional: it is the same filter
    `_check_health` applies. Without it, an archived insight's `different`
    check can appear here while /overview's red_list.size (which does apply
    the filter) disagrees — an archived memory's check must not raise an
    alarm about a memory nobody holds anymore."""
    if not (_table_exists(conn, "checks") and _table_exists(conn, "insights")
            and _table_exists(conn, "check_lanes") and _table_exists(conn, "check_results")):
        return []
    sql = (
        "SELECT c.id AS check_id, c.insight_id AS insight_id, c.asks AS asks, "
        "c.kind AS kind, i.project AS project, cr.reply AS reply, cr.ran_at AS ran_at, "
        "cl.id AS lane_id "
        "FROM check_results cr "
        "JOIN check_lanes cl ON cl.id = cr.check_lane_id "
        "JOIN checks c ON c.id = cl.check_id "
        "JOIN insights i ON i.id = c.insight_id "
        "WHERE cr.state = 'different' AND c.retired_at IS NULL AND i.status = 'active' "
        "AND cr.seq = (SELECT MAX(seq) FROM check_results WHERE check_lane_id = cl.id)"
    )
    params: list = []
    if project:
        sql += " AND i.project = ?"
        params.append(project)
    sql += " ORDER BY cr.ran_at DESC LIMIT 200"
    out = []
    for r in conn.execute(sql, params).fetchall():
        d = dict(r)
        out.append({
            "id": f"check:{d['check_id']}:{d['lane_id']}",
            "kind": "different_check",
            "title": "A check's reply changed",
            "why": d.get("asks") or "A saved check's latest reply no longer matches its previous one.",
            "evidence": {
                "insight_id": d["insight_id"], "check_kind": d["kind"],
                "reply": d.get("reply"), "project": d.get("project"),
            },
            "actions": ["review", "supersede", "defer"],
            "created_at": d.get("ran_at"),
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

    This is not a "capture is sacred" violation: `insights_staging` does not
    gate ordinary agent saves — a normal save_insight call lands directly in
    `insights`. What routes here is a HARD-gate rejection (schema violation,
    secret-scan hit) or an external capture-event ingestion — a safety
    quarantine, not a bureaucracy queue."""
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
    """Memory Sync v1 — insights that arrived from ANOTHER device and await
    LOCAL re-verification before they count as a compiled rule here.
    "Insights sync; truth does not": these are hypotheses this device must
    re-prove, surfaced in Needs You so the operator sees what another device
    is asserting that hasn't been proven locally yet.

    `memory_sync.candidate_state()` is the real liveness read — reads
    `checks`/`check_lanes`/`check_results` directly and returns one of
    unreachable-here/unverified-here/reached-here/active. Called here via the
    injected `_memory_sync` (see `bind()`), exactly the way `_get_db`/
    `_table_exists` are injected rather than imported, so this module stays
    a pure builder pair with no hard dependency on Memory Sync v1. `_memory_sync`
    may be None (bind() never called with it, or the daemon's own import of
    memory_sync failed) — falls back to "unverified-here", the correct floor
    for a candidate that has not yet been read: never a false 'active' or
    'reached-here', only ever wrong toward the safe direction."""
    if not (_table_exists(conn, "insights") and _has_column(conn, "insights", "sync_status")):
        return []
    sql = ("SELECT id, content, project, origin_device_id, origin_hostname, "
           "synced_at, sync_conflict_with FROM insights WHERE sync_status='candidate'")
    params: list = []
    if project:
        sql += " AND project = ?"
        params.append(project)
    out = []
    for r in conn.execute(sql, params).fetchall():
        d = dict(r)
        verdict = "unverified-here"
        if _memory_sync is not None:
            try:
                # NOT threaded to a real per-checkout lane (THE-LOOP §8
                # item 2): a candidate's live checks can span more than one
                # spec, each with its own (or no) `project`, so there is no
                # single honest binding for "this insight" the way there is
                # for one check's own write — see candidate_state's
                # docstring. Stays on its "local" default.
                verdict = _memory_sync.candidate_state(conn, d["id"], _device_id)
            except Exception:
                verdict = "unverified-here"
        title = "Synced insight awaits local verification"
        why = (f"Arrived via sync from {d.get('origin_hostname') or 'another device'} "
               f"— must pass THIS device's checks before it counts as a rule here.")
        if d.get("sync_conflict_with"):
            why += (f" Overlaps local rule #{d['sync_conflict_with']} "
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
    """Compiled rules (rule-marked insights) whose check coverage has gone
    stale — the rule is live in governance but at least one of its checks'
    latest reply disagrees with its previous one, so it needs a re-distill."""
    out = []
    for rule in build_rules(conn, project)["rules"]:
        if rule.get("stale"):
            out.append({
                "id": f"stale_rule:{rule['principle_id']}",
                "kind": "stale_rule",
                "title": f"Compiled rule (principle #{rule['principle_id']}) has a `different` check",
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

def build_rules(conn, project: Optional[str] = None) -> dict:
    """Active rule-marked insights with their live check coverage — the
    compiled governance inventory. `stale=True` marks a rule with a
    `different` check.  Synced CANDIDATES are EXCLUDED — they are hypotheses,
    not compiled rules, until they pass local grounding ('truth does not
    sync').

    Field names (`principle_id`, `claim_health`, `checks_summary`, `stale`)
    are kept stable so `crag why`/`crag status`/the console read one
    contract regardless of storage shape. `principle_id` is the backing
    insight's id. `claim_health` takes the values fresh | stale | no-check
    (§3: crag never concludes, so there is no passing/failing here — only
    whether the evidence still agrees with itself)."""
    # is_rule is the gate for "any rules exist at all" pre-037; confidence
    # predates rules by many migrations but a maximally-minimal fail-soft
    # fixture (a bare insights table, no recent migrations at all) can lack
    # it too -- guard both so a pre-any-migration DB degrades to [] instead
    # of "no such column".
    if not (_table_exists(conn, "insights") and _has_column(conn, "insights", "is_rule")
            and _has_column(conn, "insights", "confidence")):
        return {"rules": []}
    where = "WHERE " + _rule_where(conn)
    params: list = []
    if project:
        where += " AND project = ?"
        params.append(project)
    has_rsi = _has_column(conn, "insights", "rule_source_insights")
    cols = "id, content, confidence, project, tags" + (
        ", rule_source_insights" if has_rsi else "")
    rows = conn.execute(
        f"SELECT {cols} FROM insights {where} ORDER BY id", params,
    ).fetchall()
    rules = []
    for r in rows:
        src_ids = _principle_insight_ids(r["rule_source_insights"]) if has_rsi else []
        roll = _check_rollup(conn, [r["id"]] + src_ids)
        rules.append({
            "principle_id": r["id"],
            "text": r["content"],
            "confidence": r["confidence"],
            "project": r["project"],
            "tags": r["tags"],
            "claim_health": roll["claim_health"],
            "checks_summary": roll,
            "stale": roll["claim_health"] == "stale",
        })
    return {"rules": rules}


# ----------------------------------------------------------------------------
# Lineage — the Browser drawer's payload: the full evidence chain for one item,
# session -> insight -> checks -> principle -> compiled rule. Composed
# server-side from the existing link tables so the console renders ONE call, not
# a stitch of 4 endpoints. Cheap: every leg is LIMITed and keyed on an index.
# ----------------------------------------------------------------------------

def build_lineage(conn, kind: str, item_id: int) -> dict:
    """Full lineage for an insight or principle (a rule-marked insight,
    migration 037 — `kind='principle'` still resolves, filtered to is_rule=1
    rows only, so an id that exists but isn't a rule reports not-found).

    Shape: {ok, kind, id, item:{id,text,project,...}, session, claims:[{id,text,
    verdict,role,weight}], principle, compiled_rule, gaps:[...]}. `gaps`
    names any leg the schema can't supply (so the UI can label the missing rung
    honestly rather than imply a broken chain).

    The `claims` leg (insight_claims -> claims table) is read-only history
    from an older decomposition experiment, not rewired here; it has no
    relationship to checks and its own `verdict` field predates THE-LOOP.

    The `principle` leg: for an insight, either the SAME insight (if it is
    itself is_rule=1 — the majority case, promoted in place) or the insight it
    was superseded into (if a multi-source distillation merged it away). The
    `compiled_rule` leg rolls up through the SAME `_check_rollup` helper
    build_rules uses, keyed by the SAME id + rule_source_insights, so the two
    surfaces can never disagree about one rule's coverage — the file's own
    stated invariant."""
    gaps: list[str] = []
    if kind not in ("insight", "principle"):
        return {"ok": False, "error": f"unknown kind '{kind}'"}
    if not _table_exists(conn, "insights"):
        return {"ok": False, "error": "insights table not migrated"}

    has_is_rule = _has_column(conn, "insights", "is_rule")
    has_rsi = _has_column(conn, "insights", "rule_source_insights")
    extra_cols = "type, session_id, promoted_to, superseded_by" + (
        ", rule_source_insights" if has_rsi else "")
    row = conn.execute(
        f"SELECT id, content, project, created_at, confidence, "
        f"{'is_rule' if has_is_rule else '0 AS is_rule'}, {extra_cols} "
        f"FROM insights WHERE id = ?",
        (item_id,),
    ).fetchone()
    if row is None or (kind == "principle" and not row["is_rule"]):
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

    # Claim leg (read-only history — insight_claims covers a rule-insight the
    # same way it covers any insight). `verdict` is the liveness field.
    claims = []
    if _table_exists(conn, "claims") and _table_exists(conn, "insight_claims"):
        crows = conn.execute(
            """SELECT c.id, c.text, c.predicate_class, c.grounding_due,
                       c.grounded_at, c.last_verdict, lk.role, lk.weight
                FROM insight_claims lk JOIN claims c ON c.id = lk.claim_id
                WHERE lk.insight_id = ? AND c.status = 'active'
                ORDER BY lk.role = 'core' DESC, c.id LIMIT 40""",
            (item_id,),
        ).fetchall()
        for cr in crows:
            cd = dict(cr)
            claims.append({
                "id": cd["id"], "text": cd["text"],
                "predicate_class": cd["predicate_class"],
                "role": cd["role"], "weight": cd["weight"],
                "verdict": cd.get("last_verdict"),
            })
    else:
        gaps.append("claim link table absent — no decomposition rung")
    if not claims:
        gaps.append("no claims linked (not yet decomposed)")

    # Principle leg: the rule this item either IS or WAS MERGED INTO.
    principle = None
    if item.get("is_rule"):
        principle = {"id": item["id"], "content": item["content"],
                     "confidence": item.get("confidence"), "project": item.get("project"),
                     "rule_source_insights": item.get("rule_source_insights")}
    elif kind == "insight" and item.get("superseded_by") and has_is_rule:
        p = conn.execute(
            f"SELECT id, content, confidence, project"
            f"{', rule_source_insights' if has_rsi else ''} "
            f"FROM insights WHERE id = ? AND is_rule = 1",
            (item["superseded_by"],),
        ).fetchone()
        if p:
            principle = dict(p)
    if not principle and kind == "insight":
        gaps.append("insight not promoted into a principle")

    # Compiled-rule leg: rolled up from the SAME check source build_rules
    # uses (the rule's own id + its rule_source_insights).
    compiled_rule = None
    if principle:
        insight_ids = [principle["id"]] + _principle_insight_ids(
            principle.get("rule_source_insights"))
        roll = _check_rollup(conn, insight_ids)
        compiled_rule = {
            "principle_id": principle["id"],
            "claim_health": roll["claim_health"],
            "checks_summary": roll,
            "stale": roll["claim_health"] == "stale",
        }

    return {
        "ok": True, "kind": kind, "id": item_id, "item": item,
        "session": session, "claims": claims,
        "principle": principle, "compiled_rule": compiled_rule,
        "gaps": gaps,
    }


# ----------------------------------------------------------------------------
# Systems — the machinery on one page: daemon liveness, queue depths, read
# throughput, embedding lag. Summary-first (design law: progressive disclosure);
# deep per-check drill-down stays on the /checks/* endpoints.
# ----------------------------------------------------------------------------

def build_systems(conn) -> dict:
    """One-page machinery summary. Every block fail-soft: a missing table yields
    zeros with an explicit `available:false`, never a raise."""
    out: dict = {"generated_at": _now_iso()}

    # Check read throughput — results appended in the last 24h, their state
    # split, and the live red count. There is no background sweep any more
    # (THE-LOOP §5 retires it by name: "delete the background sweep" —
    # refresh happens on delivery instead), so this reports READ activity,
    # not a sweep's own progress.
    #
    # red_count MUST use the exact same corpus-wide rollup _check_health
    # uses (which joins insights.status='active'), never re-derived: a bare
    # `check_results WHERE state='different'` with no status filter counts an
    # archived insight's `different` check here while /overview's
    # red_list.size and /inbox's red-check list correctly exclude it —
    # three surfaces reporting a red count that disagree is exactly the bug
    # this module's own docstring says it structurally prevents.
    checks_block = {"available": False, "runs_24h": 0, "state_24h": {}, "red_count": 0}
    if _table_exists(conn, "check_results"):
        checks_block["available"] = True
        cutoff = _iso_hours_ago(24)
        checks_block["runs_24h"] = conn.execute(
            "SELECT COUNT(*) FROM check_results WHERE ran_at >= ?", (cutoff,)
        ).fetchone()[0]
        for r in conn.execute(
            "SELECT state, COUNT(*) AS n FROM check_results "
            "WHERE ran_at >= ? GROUP BY state", (cutoff,)
        ).fetchall():
            checks_block["state_24h"][r["state"]] = r["n"]
    checks_block["red_count"] = _check_health(conn)["different"]
    out["checks"] = checks_block

    # Embedding lag: active rows lacking an embedding (the backfill backlog).
    # principles_missing is a SUBSET of insights_missing (a rule IS an
    # insight), not a disjoint count.
    embedding = {"available": False, "insights_missing": 0, "principles_missing": 0}
    if _table_exists(conn, "insights"):
        embedding["available"] = True
        embedding["insights_missing"] = conn.execute(
            "SELECT COUNT(*) FROM insights WHERE status='active' AND embedding IS NULL"
        ).fetchone()[0]
        embedding["principles_missing"] = conn.execute(
            f"SELECT COUNT(*) FROM insights WHERE {_rule_where(conn)} AND embedding IS NULL"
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

    return out


# ----------------------------------------------------------------------------
# Console modules — nav is DATA. Core returns the OSS surfaces; the ops overlay
# appends its Infra module (see docs §3). Memory (cockpit) · Needs You (inbox)
# · Browser (corpus + lineage) · Rules · Systems · Sessions (cost/SLO/diary,
# no home in the other five). Each route here MUST have a compile-time page
# in router.tsx or the SPA 404s. Truthful-nav rule: real pages only.
# ----------------------------------------------------------------------------

CORE_MODULES = [
    {"id": "memory", "title": "Memory", "icon": "memory", "route": "/memory", "panels": ["overview", "projects"]},
    {"id": "needs-you", "title": "Needs You", "icon": "inbox", "route": "/needs-you", "panels": ["inbox"]},
    {"id": "browser", "title": "Browser", "icon": "browser", "route": "/browser", "panels": ["corpus", "lineage"]},
    {"id": "rules", "title": "Rules", "icon": "rules", "route": "/rules", "panels": ["rules"]},
    {"id": "systems", "title": "Systems", "icon": "systems", "route": "/systems", "panels": ["systems"]},
    {"id": "sessions", "title": "Sessions", "icon": "sessions", "route": "/sessions", "panels": ["sessions"]},
]


def build_modules() -> dict:
    """The nav manifest the console renders itself from. Extended, not forked,
    by the private ops overlay (ops_infra.register() appends Infra)."""
    return {"modules": list(CORE_MODULES), "variant": "v3"}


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
