"""crag-anchor lifecycle helpers shared by the daemon and the operator CLI
(WS2 T2). decay_insights() is the confidence-decay rule (trust must be able
to fall). Called by the daemon's weekly _decay_loop AND by crag-anchor-cli's
`decay` command so there is exactly ONE implementation.

2026-08-04: this module used to also carry falsifier_resolvable() (T3a), the
Tier-A mechanical-falsifier resolvability predicate shared by recall Tier-2,
the groundskeeper cron, and /admin/reconcile_grounding. All three callers
were deleted outright with the rest of grounding-v2 + Phase 25 -- THE-LOOP's
assertions model is the authority on claim liveness now. Deleted alongside
it: _is_windows_abs, _WIN_ABS_RE, _TEST_E_RE, which existed only to serve it.

Pure-ish: functions take an open sqlite3 connection; they never open/close it
and never touch the network. Import-safe from db/ (same dir as scoring.py).
"""
from __future__ import annotations

import sqlite3
from datetime import datetime, timezone
from typing import Optional

import scoring


def _utcnow_iso() -> str:
    """Canonical TEXT timestamp: offset-aware UTC ISO-8601 ('T' separator).
    Never SQLite datetime('now') — its space-separated naive format sorts
    before ISO-T lexically and corrupts same-day comparisons/orderings."""
    return datetime.now(timezone.utc).isoformat()


# ---------------------------------------------------------------------------
# T2 — the decay rule (one implementation for daemon loop + CLI)
# ---------------------------------------------------------------------------

def _select_decay_candidates(conn: sqlite3.Connection, project: Optional[str],
                             window_days: int) -> list:
    """Active, non-promoted insights not recalled within window_days, conf > floor.

    'not recalled' = last_recalled_at older than the window (or NULL and created
    older than the window). Promoted insights are exempt — a rule (is_rule=1,
    migration 037) is never decayed, same guarantee `principles` used to carry
    for its own separate rows before the collapse. `promoted_to NOT NULL` is
    ALSO still checked for backward compat with rows dating from before the
    037 cutover (promotion used to point at a separate principle id instead of
    flipping is_rule in place) — is_rule alone would miss nothing new, but
    checking both costs nothing and protects any row that predates the change.
    """
    win = f"-{int(window_days)} days"
    base = (
        "SELECT id, confidence, last_recalled_at, created_at FROM insights "
        "WHERE status='active' AND is_rule = 0 AND promoted_to IS NULL AND confidence > ? "
        "AND ( (last_recalled_at IS NULL AND created_at < datetime('now', ?)) "
        "   OR (last_recalled_at IS NOT NULL AND last_recalled_at < datetime('now', ?)) )"
    )
    params: list = [scoring.DECAY_FLOOR, win, win]
    if project:
        base += " AND project = ?"
        params.append(project)
    return conn.execute(base, params).fetchall()


def decay_insights(conn: sqlite3.Connection, project: Optional[str] = None,
                   window_days: int = scoring.DECAY_WINDOW_DAYS,
                   factor: float = scoring.DECAY_FACTOR,
                   floor: float = scoring.DECAY_FLOOR,
                   dry_run: bool = False) -> dict:
    """Apply the decay rule. Returns {ok, dry_run, decayed_insights, ids, preview}.

    When dry_run=False the caller is responsible for committing (daemon loop and
    CLI both commit). The function does NOT write operator_audit_log — the daemon
    loop writes ONE summary row (T2); the CLI stays audit-free (operator tool).
    """
    rows = _select_decay_candidates(conn, project, window_days)
    ids: list[int] = []
    preview: list[dict] = []
    for row in rows:
        old_conf = row["confidence"] if row["confidence"] is not None else 0.5
        new_conf = round(max(floor, old_conf * factor), 4)
        if new_conf >= round(old_conf, 4):
            continue  # already at/below floor — nothing to shrink
        ids.append(row["id"])
        if dry_run:
            if len(preview) < 20:
                preview.append({
                    "id": row["id"],
                    "current_confidence": round(old_conf, 4),
                    "new_confidence": new_conf,
                    "last_recalled_at": row["last_recalled_at"],
                })
        else:
            conn.execute(
                "UPDATE insights SET confidence = ?, updated_at = ? WHERE id = ?",
                (new_conf, _utcnow_iso(), row["id"]),
            )
    return {
        "ok": True,
        "dry_run": dry_run,
        "decayed_insights": len(ids),
        "ids": ids,
        "preview": preview,
    }
