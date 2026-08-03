# coding: utf-8
"""Memory Sync v1 — cross-device INSIGHT sync with LOCAL re-verification.

DOCTRINE: "Insights sync; truth does not." An insight learned on device A
relays through the user's crag-cloud org and lands on device B as a CANDIDATE
(sync_status='candidate', full provenance). It must earn local truth on B —
its own assertions re-run against B's reality — before it is treated as a
compiled rule here. Naive sync replicates lies across environments; crag
replicates HYPOTHESES and re-verifies per environment.

2026-08-03 REWRITE (migration 037): this used to sync `principles` and match
them through the legacy claim pool (canonical_key/predicate_class). Principles
collapsed into rule-marked insights, and the matching substrate is now THE-LOOP
v2 assertions. The doctrine got SHARPER, not weaker, because the assertions
schema was designed for exactly this and never wired up:

  * What syncs: the STORY (insight content) + the ASSERTION SPECS (kind +
    spec_json + the claim each one makes).
  * What NEVER syncs: `state`, `last_outcome`, `last_run_at`, `last_receipt`,
    `last_evidence`, `run_count`. A verdict is a local fact about a local
    machine. You cannot ship an answer — only the check that produces one.
  * Imported assertions land `trust='imported'`, `state='unchecked'`,
    `origin_device=<sender>`. db/assertions.py's `due_for_reverify` and
    `for_insight_ids` ALREADY refuse to auto-run imported `command_output`
    (running someone else's command is the one thing that cannot be undone)
    and already skip rows host-scoped to another device. The scan and the
    executor enforce this; it is not a convention this module has to police.
  * A `device:<id>` host_scope from the sender is REWRITTEN to that literal
    scope on arrival, so it returns `unverifiable_here` on B rather than a
    false failure — the schema's own stated contract.

This module is a PURE builder pair (mirroring aggregates.py): every function
takes an open sqlite3.Connection and returns plain dicts. The daemon owns HTTP
concerns; this module owns the export/import data logic so it is trivially
unit-tested without a running daemon.

PAYLOAD CONTRACT (versioned): schema = "memory-sync/v2". ORG-AGNOSTIC and
carries NO local filesystem paths in the story; a spec MAY carry a path, which
is exactly why it also carries host_scope — see docs/memory-sync-v1.md.
"""
from __future__ import annotations

import hashlib
import json
import logging
import re
from datetime import datetime, timezone
from typing import Optional

logger = logging.getLogger("crag-anchor")

SYNC_SCHEMA = "memory-sync/v2"

# Accepted on import for one release so a device still running v1 can hand off
# to a device already on v2 (its principles are this device's rule-insights).
SYNC_SCHEMA_LEGACY = "memory-sync/v1"

# Status for an insight that arrived via sync and has NOT yet been re-proved
# here. Distinct from insights.status (active/archived — the soft-delete axis)
# ON PURPOSE: a synced candidate is still fully recallable (capture is sacred,
# and read-threshold != inject-threshold), it just is not yet local truth.
CANDIDATE = "candidate"


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


# ---------------------------------------------------------------------------
# Content hashing — the import idempotency + conflict-detection key.
# ---------------------------------------------------------------------------
_WS_RE = re.compile(r"\s+")
_PUNCT_RE = re.compile(r"[^\w\s]")


def normalize_text(text: str) -> str:
    t = (text or "").lower()
    t = _PUNCT_RE.sub(" ", t)
    t = _WS_RE.sub(" ", t).strip()
    return t


def content_hash(text: str) -> str:
    return hashlib.sha256(normalize_text(text).encode("utf-8")).hexdigest()


# ===========================================================================
# EXPORT — GET /sync/export?since=<cursor>
# ===========================================================================
#
# Cursor = monotonic "<updated_at>|<id>" over insights. We export only
# RULE-marked, locally-true insights: `is_rule=1`, status='active',
# sync_status IS NULL (never re-export another device's unproven candidate),
# superseded_by IS NULL. A candidate that later earns local truth here HAS
# sync_status cleared, and exporting it onward is then correct — it can seed a
# third device on this device's own evidence.
# ---------------------------------------------------------------------------

def _parse_cursor(cursor: Optional[str]) -> tuple:
    """('<updated_at>', <id>) or ('', 0) for a full export. Robust to junk."""
    if not cursor:
        return ("", 0)
    parts = str(cursor).split("|", 1)
    if len(parts) == 2:
        try:
            return (parts[0], int(parts[1]))
        except ValueError:
            return (parts[0], 0)
    return (cursor, 0)


def _make_cursor(updated_at: Optional[str], iid: int) -> str:
    return f"{updated_at or ''}|{iid}"


def _insight_assertions(conn, insight_id: int) -> list:
    """The assertion SPECS backing an insight, in the org-agnostic export
    shape. Ships the CHECK, never its answer: no state, no outcome, no
    receipt, no evidence, no run_count. `host_scope` rides along so the
    receiving device knows a device-pinned check is not for it."""
    if not _table_exists(conn, "assertions"):
        return []
    rows = conn.execute(
        """SELECT claim, proposition_fp, kind, spec_json, spec_version,
                  substrate_fp, host_scope
             FROM assertions
            WHERE insight_id = ?
            ORDER BY id""",
        (insight_id,),
    ).fetchall()
    return [{
        "claim": r["claim"],
        "proposition_fp": r["proposition_fp"],
        "kind": r["kind"],
        "spec": r["spec_json"],
        "spec_version": r["spec_version"],
        "substrate_fp": r["substrate_fp"],
        "host_scope": r["host_scope"],
    } for r in rows]


def build_export(conn, device_id: str, hostname: str,
                 since: Optional[str] = None, limit: int = 500) -> dict:
    """Export rule-marked insights + their assertion SPECS changed since
    `since`.

    Returns a versioned, org-agnostic payload:
      {schema, origin:{device_id, hostname}, generated_at, cursor,
       insights:[{remote_id, content_hash, content, project, tags, type,
                  updated_at, assertions:[...]}]}

    `cursor` is the monotonic high-water mark the caller stores and passes
    back next time."""
    cur_ts, cur_id = _parse_cursor(since)

    if not _table_exists(conn, "insights") or not _has_column(conn, "insights", "is_rule"):
        return _empty_export(device_id, hostname, since)

    rows = conn.execute(
        """SELECT id, content, project, tags, type,
                  COALESCE(updated_at, created_at) AS uat
           FROM insights
           WHERE is_rule = 1
             AND status = 'active'
             AND sync_status IS NULL
             AND superseded_by IS NULL
             AND ( COALESCE(updated_at, created_at) > ?
                   OR ( COALESCE(updated_at, created_at) = ? AND id > ? ) )
           ORDER BY COALESCE(updated_at, created_at), id
           LIMIT ?""",
        (cur_ts, cur_ts, cur_id, max(1, min(limit, 1000))),
    ).fetchall()

    insights = []
    high_ts, high_id = cur_ts, cur_id
    for r in rows:
        d = dict(r)
        insights.append({
            "remote_id": d["id"],
            "content_hash": content_hash(d["content"]),
            "content": d["content"],
            "project": d["project"],
            "tags": d["tags"],
            "type": d["type"],
            "updated_at": d["uat"],
            "assertions": _insight_assertions(conn, d["id"]),
        })
        high_ts, high_id = d["uat"], d["id"]

    return {
        "schema": SYNC_SCHEMA,
        "origin": {"device_id": device_id, "hostname": hostname},
        "generated_at": _now_iso(),
        "cursor": _make_cursor(high_ts, high_id),
        "count": len(insights),
        "insights": insights,
    }


def _empty_export(device_id: str, hostname: str, since: Optional[str]) -> dict:
    return {
        "schema": SYNC_SCHEMA,
        "origin": {"device_id": device_id, "hostname": hostname},
        "generated_at": _now_iso(),
        "cursor": since or _make_cursor("", 0),
        "count": 0,
        "insights": [],
    }


# ===========================================================================
# IMPORT — POST /sync/import
# ===========================================================================
#
# Rules (doctrine):
#   (a) an identical local rule -> LINK (no-op), never a duplicate row;
#   (b) new insights land sync_status='candidate' with provenance set;
#   (c) NEVER mutate a local row that has local verification history —
#       a conflicting arrival becomes a candidate linked to the local row;
#   (d) idempotent — re-importing the same payload is a no-op (dedup by
#       origin_device_id + sync_remote_id + sync_content_hash);
#   (e) assertions arrive as SPECS ONLY, trust='imported', state='unchecked'.
# ---------------------------------------------------------------------------

def import_payload(conn, payload: dict, local_device_id: str,
                   enqueue_checks=None) -> dict:
    """Import a sync payload from another device. Returns a summary dict:
    {ok, imported, skipped_own, duplicate_noop, matched_local, conflicts,
     assertions_imported, checks_enqueued, candidate_ids}.

    `enqueue_checks(conn, insight_id)` is an optional callback the daemon
    passes so an imported candidate's portable assertions get run locally
    (that IS the re-verification). When None (pure unit test) the candidate is
    still created and the summary counts what WOULD be enqueued."""
    summary = {
        "ok": True, "imported": 0, "skipped_own": 0, "duplicate_noop": 0,
        "matched_local": 0, "conflicts": 0, "assertions_imported": 0,
        "checks_enqueued": 0, "candidate_ids": [],
    }
    if not isinstance(payload, dict):
        return {"ok": False, "error": "payload must be an object"}
    schema = payload.get("schema")
    if schema not in (SYNC_SCHEMA, SYNC_SCHEMA_LEGACY):
        return {"ok": False, "error": f"unsupported schema {schema!r} "
                                      f"(expected {SYNC_SCHEMA})"}
    if not _table_exists(conn, "insights") or not _has_column(conn, "insights", "is_rule"):
        return {"ok": False, "error": "insights rule/sync columns missing (run migration 037)"}

    origin = payload.get("origin") or {}
    origin_device = origin.get("device_id")
    origin_host = origin.get("hostname")
    now = _now_iso()

    # v1 payloads carried `principles`; v2 carries `insights`. Same shape for
    # everything this loop reads (remote_id/content/content_hash/project/tags),
    # so a v1 sender is accepted verbatim — its assertions list is simply
    # absent, and the candidate lands with no checks, which is honest.
    items = payload.get("insights")
    if items is None:
        items = payload.get("principles") or []

    for item in items:
        try:
            _import_one(conn, item, origin_device, origin_host, local_device_id,
                        now, enqueue_checks, summary)
        except Exception as exc:
            logger.warning("memory_sync: import of remote insight %s failed (skipped): %s",
                           item.get("remote_id"), exc)
            continue

    try:
        conn.commit()
    except Exception:
        pass
    return summary


def _import_one(conn, item, origin_device, origin_host, local_device_id,
                now, enqueue_checks, summary) -> None:
    remote_id = item.get("remote_id")
    content = item.get("content") or ""
    chash = item.get("content_hash") or content_hash(content)

    # (skip own) Never import what this device exported — guards a relay
    # echoing our own payload back at us.
    if origin_device and origin_device == local_device_id:
        summary["skipped_own"] += 1
        return

    # (d) Idempotency: same (origin_device, remote_id, content_hash) -> no-op.
    if origin_device is not None and remote_id is not None:
        dup = conn.execute(
            "SELECT id FROM insights WHERE origin_device_id = ? AND sync_remote_id = ? "
            "AND sync_content_hash = ? LIMIT 1",
            (origin_device, remote_id, chash),
        ).fetchone()
        if dup:
            summary["duplicate_noop"] += 1
            return

    # (a) The same assertion is already local truth here -> LINK, don't
    # duplicate. Local row is never mutated.
    local_match_id = _find_local_rule_by_hash(conn, chash)
    if local_match_id is not None:
        summary["matched_local"] += 1
        return

    # (c) Overlap signal: a local rule already asserts one of the SAME
    # PROPOSITIONS (proposition_fp is the assertion's stable identity across
    # devices — it is a hash of the normalized claim, computed identically
    # everywhere). Different text, same proposition = a conflict worth a
    # human's eye, so the candidate carries the link.
    conflict_id = _find_local_by_shared_proposition(conn, item.get("assertions") or [])

    cur = conn.execute(
        """INSERT INTO insights
               (project, type, content, tags, status, confidence, is_rule,
                sync_status, origin_device_id, origin_hostname, synced_at,
                sync_remote_id, sync_content_hash, sync_conflict_with,
                created_at, updated_at)
           VALUES (?, ?, ?, ?, 'active', 0.5, 1, ?, ?, ?, ?, ?, ?, ?, ?, ?)""",
        (item.get("project"), item.get("type") or "decision", content,
         item.get("tags"), CANDIDATE, origin_device, origin_host, now,
         remote_id, chash, conflict_id, now, now),
    )
    candidate_id = cur.lastrowid
    summary["imported"] += 1
    summary["candidate_ids"].append(candidate_id)
    if conflict_id is not None:
        summary["conflicts"] += 1

    n = _import_assertions(conn, candidate_id, item.get("assertions") or [],
                           origin_device, now)
    summary["assertions_imported"] += n

    # The candidate's PORTABLE checks run locally — that is the whole
    # re-verification. Imported command_output never auto-runs (assertions.py
    # enforces that in the scan SQL itself), so a payload cannot make this
    # device execute a stranger's command.
    if enqueue_checks is not None:
        try:
            if enqueue_checks(conn, candidate_id):
                summary["checks_enqueued"] += 1
        except Exception as exc:
            logger.debug("memory_sync: check enqueue failed for candidate %s: %s",
                         candidate_id, exc)
    elif n:
        summary["checks_enqueued"] += 1


def _import_assertions(conn, insight_id: int, assertions: list,
                       origin_device: Optional[str], now: str) -> int:
    """Materialize imported assertion SPECS against the new candidate.

    trust='imported' and state='unchecked' are NOT defaults being relied on —
    they are written explicitly, because they are the whole point: the sender
    shipped a check, not an answer, and nothing about the sender's verdict
    survives the wire."""
    if not _table_exists(conn, "assertions") or not assertions:
        return 0
    written = 0
    for a in assertions:
        claim = (a.get("claim") or "").strip()
        kind = a.get("kind")
        spec = a.get("spec")
        if not claim or not kind:
            continue
        if isinstance(spec, (dict, list)):
            spec = json.dumps(spec)
        fp = a.get("proposition_fp") or hashlib.sha256(
            normalize_text(claim).encode("utf-8")).hexdigest()
        try:
            conn.execute(
                """INSERT INTO assertions
                       (insight_id, claim, proposition_fp, kind, spec_json,
                        spec_version, substrate_fp, host_scope, state,
                        authored_by, trust, origin_device, created_at, updated_at)
                   VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'unchecked',
                           'imported', 'imported', ?, ?, ?)""",
                (insight_id, claim, fp, kind, spec or "{}",
                 a.get("spec_version") or 1, a.get("substrate_fp"),
                 a.get("host_scope") or "portable", origin_device, now, now),
            )
            written += 1
        except Exception as exc:
            logger.debug("memory_sync: assertion import skipped (%s): %s", claim[:60], exc)
            continue
    return written


def _find_local_rule_by_hash(conn, chash) -> Optional[int]:
    """A locally-true rule whose normalized content hashes identically — the
    SAME assertion is already local truth here. Returns its id or None."""
    rows = conn.execute(
        "SELECT id, content FROM insights "
        "WHERE is_rule = 1 AND status = 'active' AND sync_status IS NULL "
        "AND superseded_by IS NULL"
    ).fetchall()
    for r in rows:
        if content_hash(r["content"]) == chash:
            return r["id"]
    return None


def _find_local_by_shared_proposition(conn, assertions) -> Optional[int]:
    """A locally-true rule that already asserts one of the incoming
    propositions. proposition_fp is stable across devices by construction
    (sha256 of the normalized claim, never recomputed after birth), so this is
    an exact match, not a similarity guess."""
    if not assertions or not _table_exists(conn, "assertions"):
        return None
    fps = [a.get("proposition_fp") for a in assertions if a.get("proposition_fp")]
    if not fps:
        return None
    placeholders = ",".join("?" * len(fps))
    row = conn.execute(
        f"""SELECT i.id FROM insights i
            JOIN assertions a ON a.insight_id = i.id
            WHERE i.is_rule = 1 AND i.status = 'active'
              AND i.sync_status IS NULL AND i.superseded_by IS NULL
              AND a.proposition_fp IN ({placeholders})
            LIMIT 1""",
        fps,
    ).fetchone()
    return row["id"] if row else None


# ===========================================================================
# PROMOTION — candidate -> local truth, once THIS device's checks pass
# ===========================================================================

def try_promote_candidate(conn, insight_id: int) -> dict:
    """Clear sync_status once the candidate has earned local truth here.

    The bar is EVIDENCE, not elapsed time and not the sender's say-so: at
    least one of this insight's assertions is `passing` on this device, and
    none is `failing`. An insight whose checks are all `unchecked` (nothing
    has run yet) or `unverifiable_here` (device-pinned to the sender) stays a
    candidate — correctly, because this device has proved nothing about it.

    An insight that arrives with NO assertions at all can never self-promote.
    That is the design, not a gap: a story with no check is not something a
    second machine can verify, so it stays visible-but-unproven until someone
    authors a check or an operator adopts it explicitly.

    Never raises. Returns {promoted: bool, reason}."""
    row = conn.execute(
        "SELECT sync_status FROM insights WHERE id = ?", (insight_id,)
    ).fetchone()
    if not row or row["sync_status"] != CANDIDATE:
        return {"promoted": False, "reason": "not a candidate"}
    if not _table_exists(conn, "assertions"):
        return {"promoted": False, "reason": "assertions table missing"}

    counts = {"passing": 0, "failing": 0, "unchecked": 0}
    for r in conn.execute(
        "SELECT state, COUNT(*) AS n FROM assertions WHERE insight_id = ? GROUP BY state",
        (insight_id,),
    ).fetchall():
        if r["state"] in counts:
            counts[r["state"]] = r["n"]

    if counts["failing"] > 0:
        return {"promoted": False, "reason": "failing here", **counts}
    if counts["passing"] == 0:
        return {"promoted": False, "reason": "nothing proved here yet", **counts}

    now = _now_iso()
    conn.execute(
        "UPDATE insights SET sync_status = NULL, verified_locally_at = ?, updated_at = ? "
        "WHERE id = ?",
        (now, now, insight_id),
    )
    try:
        conn.commit()
    except Exception:
        pass
    return {"promoted": True, "reason": "passed locally", **counts}


def candidate_state(conn, insight_id: int) -> str:
    """What a synced candidate reports to a surface: 'unverified-here' until
    one of its checks passes on this device, 'failing-here' if one has already
    failed here, 'active' once promoted."""
    row = conn.execute(
        "SELECT sync_status FROM insights WHERE id = ?", (insight_id,)
    ).fetchone()
    if not row or row["sync_status"] != CANDIDATE:
        return "active"
    if not _table_exists(conn, "assertions"):
        return "unverified-here"
    r = conn.execute(
        "SELECT SUM(state='failing') AS f, SUM(state='passing') AS p "
        "FROM assertions WHERE insight_id = ?", (insight_id,),
    ).fetchone()
    if r and (r["f"] or 0) > 0:
        return "failing-here"
    if r and (r["p"] or 0) > 0:
        return "passing-here"
    return "unverified-here"


# ---------------------------------------------------------------------------
# Small helpers (kept local so this module is import-standalone in tests).
# ---------------------------------------------------------------------------

def _table_exists(conn, name: str) -> bool:
    try:
        return conn.execute(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?", (name,)
        ).fetchone() is not None
    except Exception:
        return False


def _has_column(conn, table: str, col: str) -> bool:
    try:
        return col in {r[1] for r in conn.execute(f"PRAGMA table_info({table})").fetchall()}
    except Exception:
        return False
