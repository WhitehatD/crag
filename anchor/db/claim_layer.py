# coding: utf-8
"""Claim rollup — insight/principle liveness derivation.

`claims` rows are read-only history, written by no live path. This module
answers "given a parent's linked claims, what is its liveness verdict right
now" — the two functions engine_daemon.py calls to back the console's Claims
view and an insight's detail drawer.

House style (db/lifecycle.py): pure functions take an open sqlite3.Connection
as an arg, never open/close connections themselves.
"""
from __future__ import annotations

# P5 axiomatic claims (preference/decision/cost/history) are terminal and
# never count as stale in the rollup.
P5_AXIOMATIC = "P5"

# Verdict ordering, worst -> best. worst-of-core picks the minimum.
_VERDICT_RANK = {"stale": 0, "revalidating": 1, "unverified": 2, "aging": 3, "fresh": 4}
# P5 axiomatic claims are terminal — they never count as stale in the rollup.
_AXIOMATIC_VERDICT = "axiomatic"


def _claim_verdict(claim_row: dict) -> str:
    """Derive a single claim's liveness verdict from its columns.
    P5 -> 'axiomatic' (terminal). Else map grounding_due/last_verdict/grounded_at."""
    if claim_row.get("predicate_class") == P5_AXIOMATIC:
        return _AXIOMATIC_VERDICT
    last = claim_row.get("last_verdict")
    if claim_row.get("grounding_due"):
        return "stale" if last == "fail" else "revalidating"
    if last == "pass" and claim_row.get("grounded_at"):
        return "fresh"
    if last == "fail":
        return "stale"
    return "unverified"


def claim_rollup(conn, parent_kind: str, parent_id: int) -> dict:
    """Roll a parent's claims up into a single liveness summary.

    Returns {verdict, fresh_fraction, claims_summary:{total,fresh,stale,axiomatic,
    unverified}}. `verdict` = worst of the CORE claims (non-core claims inform
    the fraction but do not gate the verdict), with P5 axiomatic claims excluded
    from worst-of (they are terminal, never stale). If a parent has no claims
    yet, verdict='unverified'.
    """
    # Principles are rule-marked insights; a "principle" parent's claim links
    # live in insight_claims too, same table an ordinary insight uses. No
    # caller passes parent_kind='principle' — both call sites in
    # engine_daemon.py use 'insight' — kept consistent with the write side
    # rather than left to silently 500 if ever invoked that way.
    tbl = "insight_claims"
    col = "insight_id"
    rows = conn.execute(
        f"""SELECT c.predicate_class, c.grounding_due, c.grounded_at, c.last_verdict,
                   pc.role
            FROM {tbl} pc JOIN claims c ON c.id=pc.claim_id
            WHERE pc.{col}=? AND c.status='active'""",
        (parent_id,),
    ).fetchall()

    summary = {"total": 0, "fresh": 0, "stale": 0, "axiomatic": 0,
               "unverified": 0, "revalidating": 0, "aging": 0}
    core_verdicts: list = []
    fresh_or_axiom = 0

    for r in rows:
        rd = dict(r)
        v = _claim_verdict(rd)
        summary["total"] += 1
        summary[v] = summary.get(v, 0) + 1
        if v in ("fresh", _AXIOMATIC_VERDICT):
            fresh_or_axiom += 1
        if rd.get("role") == "core" and v != _AXIOMATIC_VERDICT:
            core_verdicts.append(v)

    if summary["total"] == 0:
        return {"verdict": "unverified", "fresh_fraction": 0.0, "claims_summary": summary}

    if core_verdicts:
        worst = min(core_verdicts, key=lambda v: _VERDICT_RANK.get(v, 2))
    else:
        # No non-axiomatic core claims: all-axiomatic parent is 'fresh' by
        # terminality; else fall back to the best available signal.
        worst = "fresh" if summary["total"] == summary["axiomatic"] else "unverified"

    fresh_fraction = round(fresh_or_axiom / summary["total"], 3)
    return {"verdict": worst, "fresh_fraction": fresh_fraction, "claims_summary": summary}
