# coding: utf-8
"""Memory Sync v1 — cross-device INSIGHT sync with LOCAL re-verification.

DOCTRINE: "Insights sync; truth does not." An insight learned on device A
relays through the user's crag-cloud org and lands on device B as a CANDIDATE
(sync_status='candidate', full provenance). It must earn local truth on B —
its own checks re-asked against B's reality — before it is treated as a
compiled rule here. Naive sync replicates lies across environments; crag
replicates HYPOTHESES and re-verifies per environment.

Principles are rule-marked insights; the sync/matching substrate is THE-LOOP's
checks/check_lanes/check_results (docs/THE-LOOP.md, migrations 045-047):

  * What syncs: the STORY (insight content) + the CHECK SPECS (kind, spec,
    the declared read surface, and the question each one asks).
  * What NEVER syncs: any `check_results` row. THE-LOOP §10 states this as a
    structural rule, not a convenience: "a note travels. A result never
    travels as truth." You cannot ship an answer — only the check that
    produces one. An imported check therefore starts with ZERO results —
    not `state='unchecked'` (that column does not exist any more; a result
    IS the record, and there simply isn't one yet).
  * Imported checks land `trust='imported'`, `origin_device=<sender>`.
    db/checks_store.py's `pending_for_insight` / `for_insight_ids` already
    refuse to auto-run an imported `command_output` (running someone else's
    command is the one thing that cannot be undone, THE-LOOP §10) — the scan
    enforces this; it is not a convention this module has to police. As of
    this rewrite, crag does not execute ANY `command_output` check itself
    (THE-LOOP §4: "running is the agent's" — see db/checks.py's module
    docstring for the still-open tension on locally-authored ones), so this
    guard is now belt-and-braces rather than the only thing stopping it.
  * `host_scope` is NEVER taken from the sender's claim — it is DERIVED
    locally, the same way `checks_store.author()` derives it for a local
    author, by running the received spec through `checks.validate_spec()`
    and reading `verdict.device_specific` back. A sender's self-reported
    host_scope is provenance-poor input like any other synced field; trusting
    it would let a lying or buggy sender mark a device-absolute spec
    'portable' and have it selected for execution on a machine the path was
    never meant for. (2026-08-24, closed after adversarial review found this
    exact gap live: an unvalidated `git_history` spec let a synced candidate
    smuggle a git OPTION through its `rev` field, imported to
    `_x_git_history`'s executor unrevalidated. `validate_spec()` is now
    mandatory on every imported check, same as the local authoring path —
    the two entry points must not diverge on this. `_x_git_history` also
    gained a structural fix for `rev` specifically — see checks.py — but
    this validation gate is what stops every OTHER kind's own version of
    the same class of bug from reaching an executor un-checked.)

This module is a PURE builder pair (mirroring aggregates.py): every function
takes an open sqlite3.Connection and returns plain dicts. The daemon owns HTTP
concerns; this module owns the export/import data logic so it is trivially
unit-tested without a running daemon.

PAYLOAD CONTRACT (versioned): schema = "memory-sync/v3" as of the
checks/check_lanes/check_results rewrite — the wire shape of one check
changed (claim -> asks, spec_version dropped, reads added) so this is a real
break, not a compatible extension. "memory-sync/v2" is accepted for one
release from a sender that has not rebuilt yet (its `assertions[]` key and
`claim` field are read as aliases); v1 support (retired for several releases
already per this module's own prior history) is dropped in the same pass —
nothing in the field still emits it. ORG-AGNOSTIC and carries NO local
filesystem paths in the story; a spec MAY carry a path, which is exactly why
it also carries host_scope — see docs/memory-sync-v1.md.
"""
from __future__ import annotations

import hashlib
import json
import logging
import re
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Optional

_THIS_DIR = Path(__file__).resolve().parent
if str(_THIS_DIR) not in sys.path:
    sys.path.insert(0, str(_THIS_DIR))

import checks  # noqa: E402 -- validate_spec() is the import-time safety gate;
               # see _import_checks and this module's own doctrine note above.

logger = logging.getLogger("crag-anchor")

SYNC_SCHEMA = "memory-sync/v3"

# Accepted on import for one release so a device still running v2 can hand
# off to a device already on v3 — its checks[] key is read as `assertions[]`
# and each item's `asks` field is read as `claim` (see _import_checks).
SYNC_SCHEMA_LEGACY = "memory-sync/v2"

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


def _insight_checks(conn, insight_id: int) -> list:
    """The check SPECS backing an insight, in the org-agnostic export shape.
    Ships the CHECK, never a RESULT: no outcome, no reply, no state, no
    receipt, no grade. `host_scope` rides along so the receiving device
    knows a device-pinned check is not for it. Retired checks are local
    history and do not sync — a check the authoring device stopped asking
    is not a question worth handing to a new one."""
    if not _table_exists(conn, "checks"):
        return []
    rows = conn.execute(
        """SELECT label, asks, proposition_fp, kind, spec_json, reads_json,
                  substrate_fp, host_scope
             FROM checks
            WHERE insight_id = ? AND retired_at IS NULL
            ORDER BY id""",
        (insight_id,),
    ).fetchall()
    return [{
        "label": r["label"],
        "asks": r["asks"],
        "proposition_fp": r["proposition_fp"],
        "kind": r["kind"],
        "spec": r["spec_json"],
        "reads": r["reads_json"],
        "substrate_fp": r["substrate_fp"],
        "host_scope": r["host_scope"],
    } for r in rows]


def build_export(conn, device_id: str, hostname: str,
                 since: Optional[str] = None, limit: int = 500) -> dict:
    """Export rule-marked insights + their check SPECS changed since `since`.

    Returns a versioned, org-agnostic payload:
      {schema, origin:{device_id, hostname}, generated_at, cursor,
       insights:[{remote_id, content_hash, content, project, tags, type,
                  updated_at, checks:[...]}]}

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
            "checks": _insight_checks(conn, d["id"]),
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
#   (e) checks arrive as SPECS ONLY, trust='imported', zero results.
# ---------------------------------------------------------------------------

def import_payload(conn, payload: dict, local_device_id: str,
                   enqueue_checks=None) -> dict:
    """Import a sync payload from another device. Returns a summary dict:
    {ok, imported, skipped_own, duplicate_noop, matched_local, conflicts,
     checks_imported, checks_enqueued, candidate_ids}.

    `enqueue_checks(conn, insight_id)` is an optional callback the daemon
    passes so an imported candidate's portable checks get read locally
    (that IS the re-verification). When None (pure unit test) the candidate is
    still created and the summary counts what WOULD be enqueued."""
    summary = {
        "ok": True, "imported": 0, "skipped_own": 0, "duplicate_noop": 0,
        "matched_local": 0, "conflicts": 0, "checks_imported": 0,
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

    items = payload.get("insights") or []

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

    # (a) The same rule is already local truth here -> LINK, don't duplicate.
    # Local row is never mutated.
    local_match_id = _find_local_rule_by_hash(conn, chash)
    if local_match_id is not None:
        summary["matched_local"] += 1
        return

    # (c) Overlap signal: a local rule already asserts one of the SAME
    # PROPOSITIONS (proposition_fp is a check's stable identity across
    # devices — it is a hash of the normalized `asks`, computed identically
    # everywhere). Different text, same proposition = a conflict worth a
    # human's eye, so the candidate carries the link.
    incoming_checks = item.get("checks") or item.get("assertions") or []
    conflict_id = _find_local_by_shared_proposition(conn, incoming_checks)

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

    n = _import_checks(conn, candidate_id, incoming_checks, origin_device, now)
    summary["checks_imported"] += n

    # The candidate's PORTABLE checks are read locally — that is the whole
    # re-verification. Imported command_output never auto-runs
    # (checks_store.py enforces that in the selection SQL itself, and as of
    # this rewrite crag does not execute command_output at all — §4).
    if enqueue_checks is not None:
        try:
            if enqueue_checks(conn, candidate_id):
                summary["checks_enqueued"] += 1
        except Exception as exc:
            logger.debug("memory_sync: check enqueue failed for candidate %s: %s",
                         candidate_id, exc)
    elif n:
        summary["checks_enqueued"] += 1


def _import_checks(conn, insight_id: int, check_items: list,
                   origin_device: Optional[str], now: str) -> int:
    """Materialize imported check SPECS against the new candidate.

    trust='imported' is not a default being relied on — it is written
    explicitly, because it is the whole point: the sender shipped a
    QUESTION, not an answer, and nothing about the sender's own replies
    survives the wire (THE-LOOP §10: "a result never travels as truth").
    No `check_results` row is created here — an imported check starts with
    ZERO results, honestly: this device has not yet asked it.

    EVERY spec is run through `checks.validate_spec()` before it is stored —
    the same gate `checks_store.author()` applies to a local author, applied
    here with EQUAL force to a remote one. This is not a formality: a wire
    payload is untrusted input like any other, and skipping this gate was a
    real, exploitable hole (closed 2026-08-24 after adversarial review) — an
    unvalidated `git_history` spec's `rev` field reached `_x_git_history`'s
    executor as a bare, unchecked argv element and was interpreted as a git
    OPTION rather than a revision, on nothing more than a routine recall
    touching the imported candidate. `validate_spec()`'s existing rejection
    of a leading '-' in `rev` (and every other kind's own shape rules) closes
    that class of bug at the SAME boundary local authoring already enforces
    — two entry points into the same table must apply the same gate, or the
    weaker one is the real gate. A spec that fails validation is simply
    skipped (capture is sacred: the CANDIDATE still lands, just without that
    one check) — never raised, never blocking the insight.

    `host_scope` is DERIVED from `verdict.device_specific`, never taken from
    the sender's own claim (see this module's doctrine note on why) — scoped
    to the ORIGIN device, since a device-absolute path in an imported spec
    is by construction the origin's path, not this device's.

    Accepts both the current wire shape (`asks`) and the one-release-legacy
    v2 shape (`claim`) so a v2 sender's payload still imports cleanly."""
    if not _table_exists(conn, "checks") or not check_items:
        return 0
    written = 0
    for c in check_items:
        asks = (c.get("asks") or c.get("claim") or "").strip()
        kind = c.get("kind")
        spec = c.get("spec")
        if not asks or not kind:
            continue
        if isinstance(spec, str):
            try:
                spec = json.loads(spec)
            except (TypeError, ValueError):
                spec = {}
        if not isinstance(spec, dict):
            spec = {}

        verdict = checks.validate_spec(kind, spec)
        if not verdict.ok:
            logger.debug("memory_sync: check import rejected at validation (%s): %s",
                         asks[:60], verdict.reason)
            continue

        host_scope = f"device:{origin_device}" if (verdict.device_specific and origin_device) \
            else ("device:unknown" if verdict.device_specific else "portable")

        reads = c.get("reads")
        if isinstance(reads, (dict, list)):
            reads = json.dumps(reads)
        elif not reads:
            reads = "[]"
        fp = c.get("proposition_fp") or hashlib.sha256(
            normalize_text(asks).encode("utf-8")).hexdigest()
        label = (c.get("label") or asks)[:120]
        spec_json = json.dumps(verdict.normalized, sort_keys=True)
        try:
            conn.execute(
                """INSERT INTO checks
                       (insight_id, label, asks, proposition_fp, kind, spec_json,
                        reads_json, substrate_fp, host_scope, authored_by, trust,
                        created_at, updated_at)
                   VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'imported', 'imported', ?, ?)""",
                (insight_id, label, asks, fp, kind, spec_json, reads,
                 verdict.substrate_fp, host_scope, now, now),
            )
            written += 1
        except Exception as exc:
            logger.debug("memory_sync: check import skipped (%s): %s", asks[:60], exc)
            continue
    return written


def _find_local_rule_by_hash(conn, chash) -> Optional[int]:
    """A locally-true rule whose normalized content hashes identically — the
    SAME insight is already local truth here. Returns its id or None."""
    rows = conn.execute(
        "SELECT id, content FROM insights "
        "WHERE is_rule = 1 AND status = 'active' AND sync_status IS NULL "
        "AND superseded_by IS NULL"
    ).fetchall()
    for r in rows:
        if content_hash(r["content"]) == chash:
            return r["id"]
    return None


def _find_local_by_shared_proposition(conn, checks) -> Optional[int]:
    """A locally-true rule that already asks one of the incoming
    propositions. proposition_fp is stable across devices by construction
    (sha256 of the normalized `asks`, stamped at birth and never
    recomputed), so this is an exact match, not a similarity guess."""
    if not checks or not _table_exists(conn, "checks"):
        return None
    fps = [c.get("proposition_fp") for c in checks if c.get("proposition_fp")]
    if not fps:
        return None
    placeholders = ",".join("?" * len(fps))
    row = conn.execute(
        f"""SELECT i.id FROM insights i
            JOIN checks c ON c.insight_id = i.id
            WHERE i.is_rule = 1 AND i.status = 'active'
              AND i.sync_status IS NULL AND i.superseded_by IS NULL
              AND c.retired_at IS NULL
              AND c.proposition_fp IN ({placeholders})
            LIMIT 1""",
        fps,
    ).fetchone()
    return row["id"] if row else None


# ===========================================================================
# PROMOTION — candidate -> local truth, once THIS device's checks are reached
# ===========================================================================

def _local_check_states(conn, insight_id: int, device_id: str,
                        binding_desc: str = "local") -> dict:
    """This device's OWN latest observation of each of the insight's live
    checks — not what the sender said, what THIS machine found. `{check_id:
    state}`, one row per check (its latest in the given lane, or absent if
    never asked here). Filtering to a single (device_id, binding_desc) pair
    means each check maps to at most one lane, so 'latest' is simply that
    lane's highest `seq` — no cross-lane comparison is ever made (THE-LOOP
    §8: same/different is strictly intra-lane).

    `device_id` is REQUIRED, not optional (2026-08-24, closed after
    adversarial verification found the gap): an empty/falsy device_id used
    to silently drop the `l.device_id = ?` filter, so a candidate could be
    "promoted" on ANOTHER device's evidence — the exact doctrine inversion
    THE-LOOP exists to prevent ("insights sync; truth does not"). Not
    reachable through the shipped code today (the sole production caller
    always supplies `_this_device_id()`), but a defaulted public signature
    is a footgun waiting for its first careless caller, and a team ledger
    that ever replicates foreign-lane results locally would have hit it.
    Raises ValueError rather than silently degrading to an unscoped query —
    this function has no legitimate "I don't know whose lane this is" case."""
    if not device_id:
        raise ValueError("_local_check_states: device_id is required — refusing to "
                         "query check_lanes without a device to scope to")
    if not _table_exists(conn, "checks"):
        return {}
    rows = conn.execute(
        """SELECT c.id AS check_id, r.state
             FROM checks c
             JOIN check_lanes l ON l.check_id = c.id
                                AND l.device_id = ? AND l.binding_desc = ?
             LEFT JOIN check_results r
                    ON r.check_lane_id = l.id
                   AND r.seq = (SELECT MAX(seq) FROM check_results
                                 WHERE check_lane_id = l.id)
            WHERE c.insight_id = ? AND c.retired_at IS NULL""",
        (device_id, binding_desc, insight_id),
    ).fetchall()
    return {r["check_id"]: r["state"] for r in rows}


def try_promote_candidate(conn, insight_id: int, device_id: str,
                          binding_desc: str = "local") -> dict:
    """Clear sync_status once the candidate has earned local truth here.

    `device_id` is REQUIRED (no default — see `_local_check_states`'s
    docstring for why an optional one was a doctrine-inversion footgun).
    Every call site must say explicitly whose evidence this is.

    `binding_desc` defaults to the pre-THE-LOOP-item-2 literal "local" so
    every existing caller (tests included) keeps reading the same lane it
    always has. Deliberately NOT auto-resolved from the candidate's project
    here (THE-LOOP §8 item 2 build note): the write path
    (`checks_store.lane_for` via `engine_daemon._lane_binding_for_spec`)
    keys a check's real per-checkout lane off THAT CHECK'S OWN
    `spec.project` — the exact root its own read touches — not off the
    insight's `project` label, and one insight's live checks can carry
    different (or no) `spec.project` each. There is no single honest
    binding_desc for "this insight" to resolve automatically, and resolving
    off the insight's label instead was tried and rejected: it reaches
    `project_roots.resolve_root`, whose device-local override file can map
    an unrelated project slug to a REAL directory elsewhere on this
    machine, so an insight merely LABELLED with a project some check never
    actually reads would still mint (and write) a lane token into that
    real directory — a live, observed side effect, not a hypothetical one.
    A caller that genuinely knows the one lane a specific check's evidence
    landed in (e.g. reading a single check's own binding straight from its
    `check_lanes` row) may still pass it explicitly here; nothing production
    does that automatically today.

    THE-LOOP has no verdict (§3: "crag never concludes"), so the bar this
    device can honestly apply is narrower than a pass/fail one: EVERY live
    check attached to this insight has been asked here at least once (a
    REPLY-outcome result exists in this device's local lane — the target is
    reachable and answered something), and NONE of them is currently 'gone'
    or 'not_on_this_machine' (a target this device could not even find or
    reach). This is NOT "the answer matches" — there is no reference answer
    to match against, because a result never travels as truth (§10). It is
    "this device could actually ask the question and get a real answer."

    An insight that arrives with NO live checks at all can never
    self-promote. That is the design, not a gap: a story with no check is
    not something a second machine can verify, so it stays
    visible-but-unproven until someone authors a check here.

    Never raises. Returns {promoted: bool, reason, ...counts}."""
    row = conn.execute(
        "SELECT sync_status FROM insights WHERE id = ?", (insight_id,)
    ).fetchone()
    if not row or row["sync_status"] != CANDIDATE:
        return {"promoted": False, "reason": "not a candidate"}
    if not _table_exists(conn, "checks"):
        return {"promoted": False, "reason": "checks table missing"}

    live = conn.execute(
        "SELECT id FROM checks WHERE insight_id = ? AND retired_at IS NULL",
        (insight_id,),
    ).fetchall()
    if not live:
        return {"promoted": False, "reason": "no live checks to verify"}

    states = _local_check_states(conn, insight_id, device_id, binding_desc)
    counts = {"reached": 0, "unreached": 0, "gone": 0, "not_on_this_machine": 0}
    for c in live:
        state = states.get(c["id"])
        if state is None:
            counts["unreached"] += 1
        elif state in ("gone", "not_on_this_machine"):
            counts[state] += 1
        else:
            counts["reached"] += 1

    if counts["unreached"] or counts["gone"] or counts["not_on_this_machine"]:
        return {"promoted": False, "reason": "not fully reached here", **counts}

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
    return {"promoted": True, "reason": "reached locally", **counts}


def candidate_state(conn, insight_id: int, device_id: str,
                    binding_desc: str = "local") -> str:
    """`device_id` is REQUIRED (no default — see `_local_check_states`'s
    docstring). `binding_desc` defaults to "local" for the same reason
    `try_promote_candidate`'s does — see that docstring; a caller that wants
    the real per-checkout vantage resolves one via
    `lane_identity.standing_binding_for_project` and passes it explicitly.

    What a synced candidate reports to a surface:
      'unreachable-here' — at least one live check is gone/not_on_this_machine
                            on this device.
      'unverified-here'   — no live checks yet, or at least one has never
                            been asked on this device.
      'reached-here'      — every live check has answered something here
                            (the promotion bar; try_promote_candidate will
                            clear sync_status the next time it runs).
      'active'            — already promoted (sync_status is NULL)."""
    row = conn.execute(
        "SELECT sync_status FROM insights WHERE id = ?", (insight_id,)
    ).fetchone()
    if not row or row["sync_status"] != CANDIDATE:
        return "active"
    if not _table_exists(conn, "checks"):
        return "unverified-here"
    live = conn.execute(
        "SELECT id FROM checks WHERE insight_id = ? AND retired_at IS NULL",
        (insight_id,),
    ).fetchall()
    if not live:
        return "unverified-here"
    states = _local_check_states(conn, insight_id, device_id, binding_desc)
    seen = [states.get(c["id"]) for c in live]
    if any(s in ("gone", "not_on_this_machine") for s in seen):
        return "unreachable-here"
    if any(s is None for s in seen):
        return "unverified-here"
    return "reached-here"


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
