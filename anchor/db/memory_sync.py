# coding: utf-8
"""Memory Sync v1 — cross-device principle sync with LOCAL re-verification.

DOCTRINE: "Insights and principles sync; truth does not." A principle learned
on device A relays through the user's crag-cloud org and lands on device B as a
CANDIDATE (status 'candidate', liveness verdict 'unverified-here', full
provenance). It must pass device B's OWN grounding — its claims' falsifiers
re-run against B's local reality — before it becomes compile-eligible on B or
rides B's Gate requests. Device-specific claims naturally fail elsewhere and
stay device-local. Naive sync replicates lies across environments; crag
replicates hypotheses and re-verifies per environment.

This module is a PURE builder pair (mirroring aggregates.py): every function
takes an open sqlite3.Connection and returns plain dicts. The daemon owns HTTP
concerns; this module owns the export/import data logic so it is trivially
unit-tested without a running daemon.

PAYLOAD CONTRACT (versioned): schema = "memory-sync/v1". See
docs/memory-sync-v1.md for the full spec. The payload is ORG-AGNOSTIC and
carries NO local filesystem paths — only principle text, atomic claims (text +
canonical_key + predicate_class + primary entity), and per-row provenance.
"""
from __future__ import annotations

import hashlib
import logging
import re
from datetime import datetime, timezone
from typing import Optional

logger = logging.getLogger("crag-anchor")

SYNC_SCHEMA = "memory-sync/v1"

# Liveness verdict for a principle that arrived via sync and has NOT yet been
# re-grounded on THIS device. Distinct from the claim-rollup verdicts
# (fresh/aging/unverified/revalidating/stale/axiomatic) so a synced candidate
# is never mistaken for a locally-unverified-but-native row.
UNVERIFIED_HERE = "unverified-here"


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


# ---------------------------------------------------------------------------
# Content hashing — the import idempotency + conflict-detection key.
# Mirrors claim_layer.normalize_claim_text (lowercase, strip punctuation,
# collapse whitespace) so "the same assertion" hashes the same across devices.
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
# Cursor = monotonic "<updated_at>|<id>" over principles. A device pulls
# everything changed since its last-seen cursor. We export ONLY locally-active
# principles (status='active'): a device never re-exports candidates it itself
# imported (they carry origin_device_id != this device and are not 'active'
# until locally verified — and once verified-and-active, exporting them is
# correct: they've earned local truth here and can seed a THIRD device).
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


def _make_cursor(updated_at: Optional[str], pid: int) -> str:
    return f"{updated_at or ''}|{pid}"


def _principle_claims(conn, principle_id: int) -> list:
    """The atomic claims backing a principle, in the org-agnostic export shape.
    NO local paths: claim text + canonical_key + predicate_class + primary
    entity (the falsifier B re-derives locally is entity-driven)."""
    if not _table_exists(conn, "principle_claims") or not _table_exists(conn, "claims"):
        return []
    rows = conn.execute(
        """SELECT c.id, c.canonical_key, c.text, c.predicate_class,
                  c.primary_entity, c.primary_entity_type, pc.role
           FROM principle_claims pc JOIN claims c ON c.id = pc.claim_id
           WHERE pc.principle_id = ? AND c.status = 'active'
           ORDER BY c.id""",
        (principle_id,),
    ).fetchall()
    out = []
    for r in rows:
        d = dict(r)
        out.append({
            "canonical_key": d["canonical_key"],
            "text": d["text"],
            "predicate_class": d["predicate_class"],
            "primary_entity": d["primary_entity"],
            "primary_entity_type": d["primary_entity_type"],
            "role": d["role"],
        })
    return out


def build_export(conn, device_id: str, hostname: str,
                 since: Optional[str] = None, limit: int = 500) -> dict:
    """Export principles + their atomic claims changed since `since`.

    Returns a versioned, org-agnostic payload:
      {schema, origin:{device_id, hostname}, generated_at, cursor,
       principles:[{remote_id, content_hash, content, project, confidence,
                    tags, updated_at, claims:[...]}]}

    `cursor` is the monotonic high-water mark the caller stores and passes back
    next time. Only status='active' principles are exported — a device shares
    what it holds as local truth, never its own unverified candidates."""
    cur_ts, cur_id = _parse_cursor(since)

    if not _table_exists(conn, "principles"):
        return _empty_export(device_id, hostname, since)

    # Monotonic (updated_at, id) window. COALESCE updated_at→created_at so a row
    # that never got an updated_at still sorts stably. String comparison on ISO
    # timestamps is correct (canonical ISO-T, principle #121 — no datetime('now')
    # mixing here; both sides are the same ISO text).
    rows = conn.execute(
        """SELECT id, content, project, confidence, tags,
                  COALESCE(updated_at, created_at) AS uat
           FROM principles
           WHERE status = 'active'
             AND superseded_by IS NULL
             AND ( COALESCE(updated_at, created_at) > ?
                   OR ( COALESCE(updated_at, created_at) = ? AND id > ? ) )
           ORDER BY COALESCE(updated_at, created_at), id
           LIMIT ?""",
        (cur_ts, cur_ts, cur_id, max(1, min(limit, 1000))),
    ).fetchall()

    principles = []
    high_ts, high_id = cur_ts, cur_id
    for r in rows:
        d = dict(r)
        principles.append({
            "remote_id": d["id"],
            "content_hash": content_hash(d["content"]),
            "content": d["content"],
            "project": d["project"],
            "confidence": d["confidence"],
            "tags": d["tags"],
            "updated_at": d["uat"],
            "claims": _principle_claims(conn, d["id"]),
        })
        high_ts, high_id = d["uat"], d["id"]

    return {
        "schema": SYNC_SCHEMA,
        "origin": {"device_id": device_id, "hostname": hostname},
        "generated_at": _now_iso(),
        "cursor": _make_cursor(high_ts, high_id),
        "count": len(principles),
        "principles": principles,
    }


def _empty_export(device_id: str, hostname: str, since: Optional[str]) -> dict:
    return {
        "schema": SYNC_SCHEMA,
        "origin": {"device_id": device_id, "hostname": hostname},
        "generated_at": _now_iso(),
        "cursor": since or _make_cursor("", 0),
        "count": 0,
        "principles": [],
    }


# ===========================================================================
# IMPORT — POST /sync/import
# ===========================================================================
#
# Accepts a build_export() payload from ANOTHER device. Rules (doctrine):
#   (a) canonical-claim matching -> LINK, don't insert dupes;
#   (b) new principles land status='candidate', verdict 'unverified-here',
#       provenance columns set;
#   (c) NEVER mutate a local row that has local verification history —
#       conflicts create candidates linked to the local row;
#   (d) idempotent — re-importing the same payload is a no-op (dedup by
#       origin_device_id + remote_id + content_hash).
# ---------------------------------------------------------------------------

def import_payload(conn, payload: dict, local_device_id: str,
                   enqueue_grounding=None) -> dict:
    """Import a sync payload from another device. Returns a summary dict:
    {ok, imported, linked_existing, skipped_own, duplicate_noop, conflicts,
     grounding_enqueued, candidate_ids}.

    `enqueue_grounding(conn, "principle", pid)` is an optional callback the
    daemon passes so imported candidates enter the LOCAL grounding queue; when
    None (pure unit test) the candidate is still created and the summary counts
    what WOULD be enqueued so the wiring is testable without the worker pool."""
    summary = {
        "ok": True, "imported": 0, "linked_existing": 0, "skipped_own": 0,
        "duplicate_noop": 0, "matched_local": 0, "conflicts": 0,
        "grounding_enqueued": 0, "candidate_ids": [],
    }
    if not isinstance(payload, dict) or payload.get("schema") != SYNC_SCHEMA:
        return {"ok": False, "error": f"unsupported schema {payload.get('schema')!r} "
                                      f"(expected {SYNC_SCHEMA})"}
    if not _table_exists(conn, "principles"):
        return {"ok": False, "error": "principles table missing (run crag-anchor-cli migrate)"}
    if not _sync_columns_present(conn):
        return {"ok": False, "error": "sync columns missing (run migration 035)"}

    origin = payload.get("origin") or {}
    origin_device = origin.get("device_id")
    origin_host = origin.get("hostname")
    now = _now_iso()

    for p in payload.get("principles", []):
        try:
            _import_one(conn, p, origin_device, origin_host, local_device_id,
                        now, enqueue_grounding, summary)
        except Exception as exc:
            logger.warning("memory_sync: import of remote principle %s failed (skipped): %s",
                           p.get("remote_id"), exc)
            continue

    try:
        conn.commit()
    except Exception:
        pass
    return summary


def _import_one(conn, p, origin_device, origin_host, local_device_id,
                now, enqueue_grounding, summary) -> None:
    remote_id = p.get("remote_id")
    content = p.get("content") or ""
    chash = p.get("content_hash") or content_hash(content)

    # (skip own) A device never imports a principle it itself exported — the
    # origin device equals us. Guards against a relay accidentally echoing our
    # own payload back.
    if origin_device and origin_device == local_device_id:
        summary["skipped_own"] += 1
        return

    # (d) Idempotency: same (origin_device, remote_id, content_hash) already
    # present -> no-op. This is the re-import guard.
    if origin_device is not None and remote_id is not None:
        dup = conn.execute(
            "SELECT id FROM principles WHERE origin_device_id = ? AND sync_remote_id = ? "
            "AND sync_content_hash = ? LIMIT 1",
            (origin_device, remote_id, chash),
        ).fetchone()
        if dup:
            summary["duplicate_noop"] += 1
            return

    # (a)/(c) Conflict + canonical detection: does a LOCAL principle already
    # assert this? Two signals, cheapest first:
    #   1. exact content hash against a locally-active principle -> the SAME
    #      assertion is already local truth here. LINK, don't duplicate:
    #      no candidate row is created (matched_local no-op); the local row is
    #      of course never mutated.
    #   2. a shared canonical CLAIM (the payload's claims already exist
    #      locally) but DIFFERENT text -> overlapping/conflicting assertion;
    #      a candidate IS created, linked via sync_conflict_with.
    local_match_id = _find_local_active_by_hash(conn, chash, content)
    if local_match_id is not None:
        summary["matched_local"] += 1
        return
    conflict_id = _find_local_by_shared_claim(conn, p.get("claims") or [])

    # Insert the candidate. NEVER 'active': it must earn local truth via
    # grounding. Provenance fully recorded.
    cur = conn.execute(
        """INSERT INTO principles
               (project, content, source_insights, confidence, tags,
                status, origin_device_id, origin_hostname, synced_at,
                sync_remote_id, sync_content_hash, sync_conflict_with,
                created_at, updated_at)
           VALUES (?, ?, NULL, ?, ?, 'candidate', ?, ?, ?, ?, ?, ?, ?, ?)""",
        (p.get("project"), content, p.get("confidence"), p.get("tags"),
         origin_device, origin_host, now, remote_id, chash, conflict_id,
         now, now),
    )
    candidate_id = cur.lastrowid
    summary["imported"] += 1
    summary["candidate_ids"].append(candidate_id)
    if conflict_id is not None:
        summary["conflicts"] += 1

    # (a) Re-materialize the payload's claims through the LOCAL canonical
    # dedup + link them to the candidate. Claims that already exist locally
    # LINK (linked_existing++); genuinely new claims INSERT as local claims
    # that grounding will falsify against THIS device's reality.
    linked = _import_claims(conn, candidate_id, p.get("claims") or [], now, summary)

    # (grounding) The candidate enters the LOCAL grounding queue so B's
    # falsifiers run its claims. Only after they pass does the resolve sweep
    # flip status 'candidate' -> 'active'.
    if enqueue_grounding is not None:
        try:
            if enqueue_grounding(conn, "principle", candidate_id):
                summary["grounding_enqueued"] += 1
        except Exception as exc:
            logger.debug("memory_sync: grounding enqueue failed for candidate %s: %s",
                         candidate_id, exc)
    else:
        # Pure unit-test path: count what WOULD be enqueued (a candidate with
        # at least one claim is grounding-eligible).
        if linked or (p.get("claims")):
            summary["grounding_enqueued"] += 1


def _import_claims(conn, candidate_id, claims, now, summary) -> int:
    """Link a candidate's claims into the local claim pool via canonical dedup.
    Reuses the SAME canonical-key matching the local save path uses (exact
    canonical_key + primary_entity), so an assertion already known locally
    LINKS rather than duplicating. Returns count of claims linked to an
    already-existing local claim."""
    if not _table_exists(conn, "claims") or not _table_exists(conn, "principle_claims"):
        return 0
    linked_existing = 0
    for c in claims:
        ckey = c.get("canonical_key")
        text = c.get("text") or ""
        if not ckey:
            ckey = hashlib.sha1(normalize_text(text).encode("utf-8")).hexdigest()
        prim = c.get("primary_entity")
        # Canonical dedup: exact key + same primary entity against an ACTIVE
        # local claim (the deterministic leg of find_canonical_match; the
        # embedding leg needs the local model and is exercised on the live
        # save path — here the exact-key match is the cross-device linker).
        row = conn.execute(
            "SELECT id FROM claims WHERE canonical_key = ? "
            "AND COALESCE(primary_entity,'') = ? AND status='active' LIMIT 1",
            (ckey, prim or ""),
        ).fetchone()
        if row:
            claim_id = row["id"]
            linked_existing += 1
        else:
            # New-to-this-device claim: insert as an active-but-unverified local
            # claim (grounding_due=0, last_verdict NULL -> verdict 'unverified')
            # so B's grounding picks it up and falsifies it locally.
            cur = conn.execute(
                """INSERT INTO claims
                       (canonical_key, text, predicate_class, status,
                        primary_entity, primary_entity_type, grounding_due,
                        created_at, updated_at)
                   VALUES (?, ?, ?, 'active', ?, ?, 0, ?, ?)""",
                (ckey, text, c.get("predicate_class"), prim,
                 c.get("primary_entity_type"), now, now),
            )
            claim_id = cur.lastrowid
        # Link claim -> candidate principle (idempotent).
        conn.execute(
            "INSERT OR IGNORE INTO principle_claims "
            "(principle_id, claim_id, role, weight, created_at) VALUES (?, ?, ?, 1.0, ?)",
            (candidate_id, claim_id, c.get("role") or "supporting", now),
        )
    summary["linked_existing"] += linked_existing
    return linked_existing


def _find_local_active_by_hash(conn, chash, content) -> Optional[int]:
    """A locally-active principle whose normalized content hashes identically —
    i.e. the SAME assertion is already local truth here. We compute the hash of
    each active local principle's content and compare (small corpus; no stored
    hash column on native rows). Returns its id or None."""
    rows = conn.execute(
        "SELECT id, content FROM principles WHERE status='active' AND superseded_by IS NULL"
    ).fetchall()
    for r in rows:
        if content_hash(r["content"]) == chash:
            return r["id"]
    return None


def _find_local_by_shared_claim(conn, claims) -> Optional[int]:
    """A locally-active principle that shares a canonical claim with the
    incoming payload (overlapping-but-not-identical assertion). Returns the
    first such local principle id, or None. This is the 'candidate linked to
    the local row' conflict signal (doctrine rule c)."""
    if not claims or not _table_exists(conn, "principle_claims") or not _table_exists(conn, "claims"):
        return None
    keys = [c.get("canonical_key") for c in claims if c.get("canonical_key")]
    if not keys:
        return None
    placeholders = ",".join("?" * len(keys))
    row = conn.execute(
        f"""SELECT p.id FROM principles p
            JOIN principle_claims pc ON pc.principle_id = p.id
            JOIN claims c ON c.id = pc.claim_id
            WHERE p.status='active' AND p.superseded_by IS NULL
              AND c.status='active' AND c.canonical_key IN ({placeholders})
            LIMIT 1""",
        keys,
    ).fetchone()
    return row["id"] if row else None


# ===========================================================================
# PROMOTION — candidate -> active after LOCAL grounding passes
# ===========================================================================

def try_promote_candidate(conn, principle_id: int, claim_rollup=None) -> dict:
    """After grounding runs a candidate's claims, flip 'candidate' -> 'active'
    IFF its claim rollup verdict is compile-worthy locally ('fresh'). Otherwise
    it stays a candidate (device-local-rejected — visible in Needs You). Never
    raises. Returns {promoted: bool, verdict}.

    This is the operational form of 'truth does not sync': the principle text
    crossed devices, but it only becomes local truth here once THIS device's
    falsifiers passed."""
    row = conn.execute(
        "SELECT status FROM principles WHERE id = ?", (principle_id,)
    ).fetchone()
    if not row or row["status"] != "candidate":
        return {"promoted": False, "verdict": None}

    verdict = "unverified"
    if claim_rollup is not None:
        try:
            verdict = claim_rollup(conn, "principle", principle_id).get("verdict") or "unverified"
        except Exception:
            verdict = "unverified"

    if verdict == "fresh":
        now = _now_iso()
        conn.execute(
            "UPDATE principles SET status='active', verified_locally_at=?, updated_at=? WHERE id=?",
            (now, now, principle_id),
        )
        try:
            conn.commit()
        except Exception:
            pass
        return {"promoted": True, "verdict": verdict}
    return {"promoted": False, "verdict": verdict}


def candidate_verdict(conn, principle_id: int, claim_rollup=None) -> str:
    """The liveness verdict a synced candidate reports. A candidate whose claims
    have not run yet is 'unverified-here'; once its rollup is available we
    surface that rollup verdict (so a locally-failing candidate reads 'stale',
    a passing one 'fresh' — right up until promotion flips it to active)."""
    row = conn.execute("SELECT status FROM principles WHERE id=?", (principle_id,)).fetchone()
    if not row or row["status"] != "candidate":
        return "active"
    if claim_rollup is None:
        return UNVERIFIED_HERE
    try:
        roll = claim_rollup(conn, "principle", principle_id)
    except Exception:
        return UNVERIFIED_HERE
    v = roll.get("verdict")
    # No claims run yet -> unverified rollup -> report the sync-specific verdict.
    if not v or v == "unverified":
        return UNVERIFIED_HERE
    return v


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


_SYNC_COLS = ("status", "origin_device_id", "sync_remote_id", "sync_content_hash")


def _sync_columns_present(conn) -> bool:
    try:
        cols = {r[1] for r in conn.execute("PRAGMA table_info(principles)").fetchall()}
        return all(c in cols for c in _SYNC_COLS)
    except Exception:
        return False
