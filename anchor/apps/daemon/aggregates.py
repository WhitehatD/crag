"""Read-model aggregates for the surface consumers (CLI, console, cloud, ops).

ONE contract, four consumers. `crag status`/`inbox`/`why`, the embedded
console nav, the app.crag.sh snapshot push, and any overlay Infra module all
read these same shapes — so they are defined ONCE here and mounted as a router
on the daemon. The invariant: a surface renders the read-model, it never
re-derives it. Two surfaces disagreeing about "the trust score" is a bug this
module structurally prevents.

Design invariants:
- READ-ONLY. Nothing here mutates state; every function takes an open sqlite
  connection and returns plain dicts. This keeps the surfaces safe to call at
  any cadence and trivially testable without a running daemon.
- FAIL-SOFT. A missing table or an unmigrated DB yields empty/degraded data
  with an explicit marker, never a 500. A fresh `crag-anchor up` on an empty DB
  must render, not crash (the evaluator's first-run path).
- NO NEW VERDICT LOGIC. Trust/claim-health reuses claim_layer so there is one
  source of truth for "is this claim live"; we never re-derive liveness here.

The daemon owns HTTP concerns (executor offload, request logging). This module
owns the data. `router` is included by engine_daemon.py with one line.
"""
from __future__ import annotations

from datetime import datetime, timezone
from typing import Optional

from fastapi import APIRouter

# The daemon injects these at import-mount time (see engine_daemon.py). We take
# them as module globals rather than importing the 10k-line daemon (circular).
# Set via `aggregates.bind(get_db=..., table_exists=..., claim_layer=...)`.
_get_db = None
_table_exists = None
_claim_layer = None  # may be None if the claim layer isn't available
_device_id = None    # Memory Sync v1: stable id of THIS device, if resolvable


def bind(*, get_db, table_exists, claim_layer, device_id=None) -> None:
    """Wire the daemon's DB accessors into this module. Called once at startup.
    `device_id` (Memory Sync v1) is optional so callers/tests that predate sync
    keep working; when present it is surfaced in build_overview()."""
    global _get_db, _table_exists, _claim_layer, _device_id
    _get_db = get_db
    _table_exists = table_exists
    _claim_layer = claim_layer
    _device_id = device_id


router = APIRouter()


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


# ----------------------------------------------------------------------------
# Pure builders — take a connection, return a dict. Unit-tested in isolation.
# ----------------------------------------------------------------------------

def build_overview(conn, project: Optional[str] = None) -> dict:
    """The cockpit payload: trust score, corpus counts, needs-you total,
    today's loop activity, coarse health. ONE round-trip for `crag status`
    and the console home."""
    proj_and = " AND project = ?" if project else ""
    proj_params: list = [project] if project else []

    counts = {"insights": 0, "principles": 0, "claims": 0}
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

    trust = _trust_score(conn)
    if _table_exists(conn, "claims"):
        counts["claims"] = trust["active_claims"]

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
        "trust_score": {"value": trust["value"], "verified": trust["verified"],
                        "active_claims": trust["active_claims"]},
        "counts": counts,
        "needs_you": {"total": _needs_you_total(conn, project)},
        "today": _today_activity(conn, project),
        "health": {"daemon": "ok"},  # deep health lives in /stats + ops /infra
        # Memory Sync v1: this device's stable identity + pending sync candidates.
        "device": {"id": _device_id, "synced_candidates": synced_candidates},
        "generated_at": _now_iso(),
    }


def _trust_score(conn) -> dict:
    """Verified fraction of active claims — THE number this product raises.
    'verified' = a claim whose liveness verdict is 'fresh' or 'axiomatic'
    (terminal-true). Reuses claim_layer's verdict so there is one definition."""
    if not _table_exists(conn, "claims") or _claim_layer is None:
        return {"value": None, "verified": 0, "active_claims": 0}
    rows = conn.execute(
        "SELECT predicate_class, grounding_due, grounded_at, last_verdict "
        "FROM claims WHERE status='active'"
    ).fetchall()
    total = len(rows)
    if total == 0:
        return {"value": None, "verified": 0, "active_claims": 0}
    verified = 0
    for r in rows:
        v = _claim_layer._claim_verdict(dict(r))
        if v in ("fresh", "axiomatic"):
            verified += 1
    return {"value": round(verified / total, 3), "verified": verified,
            "active_claims": total}


def _today_activity(conn, project: Optional[str]) -> dict:
    """captured / verified / promoted / compiled counts for the local day.
    Fail-soft: any table absent contributes 0."""
    day = datetime.now(timezone.utc).strftime("%Y-%m-%d")
    out = {"captured": 0, "verified": 0, "promoted": 0}
    if _table_exists(conn, "insights_staging"):
        out["captured"] = conn.execute(
            "SELECT COUNT(*) FROM insights_staging WHERE substr(created_at,1,10)=?",
            (day,),
        ).fetchone()[0]
    if _table_exists(conn, "principles"):
        out["promoted"] = conn.execute(
            "SELECT COUNT(*) FROM principles WHERE substr(created_at,1,10)=?",
            (day,),
        ).fetchone()[0]
    if _table_exists(conn, "claims"):
        out["verified"] = conn.execute(
            "SELECT COUNT(*) FROM claims WHERE last_verdict='pass' "
            "AND substr(grounded_at,1,10)=?",
            (day,),
        ).fetchone()[0]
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


def build_projects(conn) -> dict:
    """Per-project corpus + trust breakdown for the Memory cockpit.

    Returns {projects: [{project, is_global, insights, principles, claims,
    verified, trust}], global: <the universal-layer row or None>}. `verified`
    and `trust` are the fresh/axiomatic fraction of that scope's active claims,
    reusing claim_layer's verdict (one definition of live). Fail-soft: a missing
    table contributes zeros; a project with no claims gets trust=None."""
    buckets: dict[str, dict] = {}

    def _bucket(key: str) -> dict:
        return buckets.setdefault(key, {
            "project": key, "is_global": key == _GLOBAL_KEY,
            "insights": 0, "principles": 0, "claims": 0,
            "verified": 0, "trust": None,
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

    # Claims carry no project column of their own; attribute a claim to a scope
    # via its strongest parent (insight first, then principle). A claim with no
    # parent falls into the global layer. One grouped pass over the link tables.
    if _table_exists(conn, "claims") and _claim_layer is not None:
        claim_rows = conn.execute(
            "SELECT id, predicate_class, grounding_due, grounded_at, last_verdict "
            "FROM claims WHERE status='active'"
        ).fetchall()
        parent_proj: dict = {}
        if _table_exists(conn, "insight_claims") and _table_exists(conn, "insights"):
            for r in conn.execute(
                "SELECT ic.claim_id AS cid, i.project AS project FROM insight_claims ic "
                "JOIN insights i ON i.id = ic.insight_id"
            ).fetchall():
                parent_proj.setdefault(r["cid"], r["project"])
        if _table_exists(conn, "principle_claims") and _table_exists(conn, "principles"):
            for r in conn.execute(
                "SELECT pc.claim_id AS cid, p.project AS project FROM principle_claims pc "
                "JOIN principles p ON p.id = pc.principle_id"
            ).fetchall():
                parent_proj.setdefault(r["cid"], r["project"])
        for r in claim_rows:
            key = _project_key(parent_proj.get(r["id"]))
            b = _bucket(key)
            b["claims"] += 1
            v = _claim_layer._claim_verdict(dict(r))
            if v in ("fresh", "axiomatic"):
                b["verified"] += 1

    for b in buckets.values():
        if b["claims"] > 0:
            b["trust"] = round(b["verified"] / b["claims"], 3)

    glob = buckets.pop(_GLOBAL_KEY, None)
    # Projects sorted by corpus size desc (biggest scopes first), global pulled
    # out so the cockpit can render the universal layer distinctly.
    projects = sorted(
        buckets.values(),
        key=lambda b: (b["insights"] + b["principles"] + b["claims"]),
        reverse=True,
    )
    return {"projects": projects, "global": glob}


# ----------------------------------------------------------------------------
# Inbox — the union of everything awaiting a human decision, one shape.
# ----------------------------------------------------------------------------

def build_inbox(conn, project: Optional[str] = None, limit: int = 100) -> dict:
    """Everything that needs a human, unified. Each item is kind-prefixed and
    self-describing (title + why + evidence + actions) so the CLI, console, and
    cloud render it without kind-specific branching."""
    items: list = []
    items += _inbox_dispositions(conn, project)
    items += _inbox_proposals(conn)
    items += _inbox_contradictions(conn)
    items += _inbox_stale_rules(conn, project)
    items += _inbox_synced_candidates(conn, project)
    # Newest-first, stable; cap for payload sanity.
    items.sort(key=lambda i: i.get("created_at") or "", reverse=True)
    return {"items": items[: max(1, min(limit, 500))], "total": len(items)}


def _needs_you_total(conn, project: Optional[str]) -> int:
    return build_inbox(conn, project, limit=500)["total"]


def _inbox_dispositions(conn, project: Optional[str]) -> list:
    if not _table_exists(conn, "insights_staging"):
        return []
    sql = ("SELECT id, source, project, reason, tier, deadline, created_at "
           "FROM insights_staging WHERE status='pending' AND tier='t2'")
    params: list = []
    if project:
        sql += " AND project = ?"
        params.append(project)
    out = []
    for r in conn.execute(sql, params).fetchall():
        d = dict(r)
        out.append({
            "id": f"disposition:{d['id']}",
            "kind": "t2_disposition",
            "title": f"Staged insight from {d['source']} awaits approval",
            "why": d.get("reason") or "Tier-2 capture requires human approval.",
            "evidence": {"source": d["source"], "project": d.get("project")},
            "actions": ["approve", "reject", "defer"],
            "created_at": d.get("created_at"),
            "deadline": d.get("deadline"),
        })
    return out


def _inbox_proposals(conn) -> list:
    if not _table_exists(conn, "resolution_proposals"):
        return []
    rows = conn.execute(
        "SELECT id, claim_kind, claim_id, proposed_action, reasoning, stakes, created_at "
        "FROM resolution_proposals WHERE status='pending'"
    ).fetchall()
    out = []
    for r in rows:
        d = dict(r)
        out.append({
            "id": f"proposal:{d['id']}",
            "kind": "grounding_proposal",
            "title": f"Grounding proposes to {d['proposed_action']} "
                     f"{d['claim_kind']} #{d['claim_id']}",
            "why": d.get("reasoning") or "A grounding run produced a resolution proposal.",
            "evidence": {"stakes": d.get("stakes"), "action": d["proposed_action"]},
            "actions": ["approve", "reject", "defer"],
            "created_at": d.get("created_at"),
            "deadline": None,
        })
    return out


def _inbox_contradictions(conn) -> list:
    if not _table_exists(conn, "claim_contradictions"):
        return []
    rows = conn.execute(
        "SELECT id, claim_a_id, claim_b_id, reason, score, detected_at "
        "FROM claim_contradictions WHERE status='open'"
    ).fetchall()
    out = []
    for r in rows:
        d = dict(r)
        out.append({
            "id": f"contradiction:{d['id']}",
            "kind": "contradiction",
            "title": f"Claims #{d['claim_a_id']} and #{d['claim_b_id']} may contradict",
            "why": d.get("reason") or "Detected as a possible claim-level contradiction.",
            "evidence": {"claim_a": d["claim_a_id"], "claim_b": d["claim_b_id"],
                         "score": d.get("score")},
            "actions": ["adjudicate", "dismiss"],
            "created_at": d.get("detected_at"),
            "deadline": None,
        })
    return out


def _inbox_synced_candidates(conn, project: Optional[str]) -> list:
    """Memory Sync v1 — principles that arrived from ANOTHER device and await
    LOCAL grounding before they can become active/compile-eligible here.
    "Insights and principles sync; truth does not": these are hypotheses this
    device must re-verify, surfaced in Needs You so the operator sees what
    another device is asserting that hasn't been proven locally yet."""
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
    """Compiled rules (principles) whose claim-health has drifted — the rule is
    live in governance but its evidence went stale, so it needs a re-distill."""
    out = []
    for rule in build_rules(conn, project)["rules"]:
        if rule.get("stale"):
            out.append({
                "id": f"stale_rule:{rule['principle_id']}",
                "kind": "stale_rule",
                "title": f"Compiled rule (principle #{rule['principle_id']}) has stale evidence",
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
    try:
        cols = {r[1] for r in conn.execute("PRAGMA table_info(principles)").fetchall()}
        return " AND status='active'" if "status" in cols else ""
    except Exception:
        return ""


def build_rules(conn, project: Optional[str] = None) -> dict:
    """Active principles with their live claim-health — the compiled governance
    inventory. `stale=True` marks a rule whose evidence drifted. Synced
    CANDIDATES are EXCLUDED — they are hypotheses, not compiled rules, until
    they pass local grounding ('truth does not sync')."""
    if not _table_exists(conn, "principles"):
        return {"rules": []}
    where = "WHERE superseded_by IS NULL" + _principle_active_filter(conn)
    params: list = []
    if project:
        where += " AND project = ?"
        params.append(project)
    rows = conn.execute(
        f"SELECT id, content, confidence, project, tags FROM principles {where} ORDER BY id",
        params,
    ).fetchall()
    rules = []
    for r in rows:
        health = "unverified"
        if _claim_layer is not None:
            try:
                health = _claim_layer.claim_rollup(conn, "principle", r["id"]).get(
                    "verdict") or "unverified"
            except Exception:
                health = "unverified"
        roll = {}
        if _claim_layer is not None:
            try:
                roll = _claim_layer.claim_rollup(conn, "principle", r["id"])
            except Exception:
                roll = {}
        rules.append({
            "principle_id": r["id"],
            "text": r["content"],
            "confidence": r["confidence"],
            "project": r["project"],
            "tags": r["tags"],
            "claim_health": health,
            "fresh_fraction": roll.get("fresh_fraction"),
            "claims_summary": roll.get("claims_summary"),
            "stale": health in ("stale", "revalidating"),
        })
    return {"rules": rules}


# ----------------------------------------------------------------------------
# Lineage — the Browser drawer's payload: the full evidence chain for one item,
# session -> insight -> claim -> verdict -> principle -> compiled rule. Composed
# server-side from the existing link tables so the console renders ONE call, not
# a stitch of 4 endpoints. Cheap: every leg is LIMITed and keyed on an index.
# ----------------------------------------------------------------------------

def build_lineage(conn, kind: str, item_id: int) -> dict:
    """Full lineage for an insight or principle.

    Shape: {ok, kind, id, item:{id,text,project,...}, session, claims:[{id,text,
    verdict,role,grounding:[...]}], principle, compiled_rule, gaps:[...]}. `gaps`
    names any leg the schema can't supply (so the UI can label the missing rung
    honestly rather than imply a broken chain)."""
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

    # Claim leg + per-claim grounding history (the verdict rung).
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
                "SELECT id, content, confidence, project FROM principles WHERE id = ?",
                (pid,),
            ).fetchone()
            if p:
                principle = dict(p)
        if not principle:
            gaps.append("insight not promoted into a principle")
    else:
        principle = {"id": item["id"], "content": item["content"],
                     "confidence": item.get("confidence"), "project": item.get("project")}

    # Compiled-rule leg: the principle IS the compiled rule (build_rules renders
    # the same principles as governance). We surface its live claim-health so the
    # drawer's terminal rung answers "is this law still true."
    compiled_rule = None
    if principle and _claim_layer is not None:
        try:
            roll = _claim_layer.claim_rollup(conn, "principle", principle["id"])
            compiled_rule = {
                "principle_id": principle["id"],
                "claim_health": roll.get("verdict"),
                "fresh_fraction": roll.get("fresh_fraction"),
                "stale": roll.get("verdict") in ("stale", "revalidating"),
            }
        except Exception:
            gaps.append("claim-health rollup unavailable for compiled rule")

    return {
        "ok": True, "kind": kind, "id": item_id, "item": item,
        "session": session, "claims": claims,
        "principle": principle, "compiled_rule": compiled_rule,
        "gaps": gaps,
    }


# ----------------------------------------------------------------------------
# Systems — the machinery on one page: daemon liveness, queue depths, grounding
# throughput, embedding lag. Summary-first (design law: progressive disclosure);
# deep per-job drill-down stays on the existing /ground/* endpoints.
# ----------------------------------------------------------------------------

def build_systems(conn) -> dict:
    """One-page machinery summary. Every block fail-soft: a missing table yields
    zeros with an explicit `available:false`, never a raise."""
    out: dict = {"generated_at": _now_iso()}

    # Grounding queue depth by status + oldest pending age.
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
    out["grounding_queue"] = queue

    # Grounding throughput (last 24h) + verdict split.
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
    out["grounding_throughput"] = throughput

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

    # Capture pipeline depth: pending staging rows by tier.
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

    # Contradiction detector depth.
    contradictions = {"available": False, "open": 0}
    if _table_exists(conn, "claim_contradictions"):
        contradictions["available"] = True
        contradictions["open"] = conn.execute(
            "SELECT COUNT(*) FROM claim_contradictions WHERE status='open'"
        ).fetchone()[0]
    out["contradictions"] = contradictions

    return out


def _iso_hours_ago(hours: int) -> str:
    from datetime import timedelta
    return (datetime.now(timezone.utc) - timedelta(hours=hours)).isoformat()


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
