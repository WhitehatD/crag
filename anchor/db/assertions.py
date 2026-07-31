# coding: utf-8
"""The save contract -- authoring, persistence, proposals, notices.

THE LOOP v2 step 1. An insight is a story plus the checks that actually exist.
This module owns everything about those checks EXCEPT running them (that is
db/checks.py) : validating a spec at authoring time, stamping the proposition
identity, persisting rows and their receipts, proposing the checks an
under-asserted save is missing, and handing back state changes for delivery.

THREE INVARIANTS, each paid for
-------------------------------

1. CAPTURE IS SACRED. A save is NEVER blocked by its assertions. A malformed,
   non-portable or unrunnable spec is rejected on its own -- the insight still
   lands, and the rejection comes back as a typed re-author proposal. Losing a
   memory because its check was badly written is strictly worse than storing a
   memory with no check.

2. THE PROPOSITION IS IMMUTABLE; THE EVIDENCE SPEC IS VERSIONED. `claim` and
   `proposition_fp` are written once and never updated. Re-anchoring rewrites
   `spec_json`, bumps `spec_version`, and records the substitution -- with the
   grounds on which the new evidence ENTAILS THE ORIGINAL PROPOSITION -- in
   assertion_anchors. Anything that changes what is being asserted is a new
   assertion superseding the old one, never an edit. Without this, a model
   repairing a broken check can quietly swap "the flag defaults off" for "a
   flag exists", and the weaker claim inherits the stronger one's history.

3. NOTHING COMPUTES INSIDE A WRITE TRANSACTION. Authoring validates and
   inserts; execution happens afterwards, off the write path, and comes back
   as a short second write. The predecessor of this layer held the single
   write lock for 3m21s per save.

House style: pure-ish functions taking an open sqlite3.Connection. Never open,
close, or hold a transaction across a boundary the caller does not own.
Timestamps come from lifecycle._utcnow_iso(), never datetime('now').
sqlite3.Row uses bracket access, never .get().
"""
from __future__ import annotations

import hashlib
import json
import logging
import os
import re
import sqlite3
import sys
import tomllib
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any, Optional

logger = logging.getLogger("crag-anchor")

_THIS_DIR = Path(__file__).resolve().parent
if str(_THIS_DIR) not in sys.path:
    sys.path.insert(0, str(_THIS_DIR))

import checks  # noqa: E402
from lifecycle import _utcnow_iso  # noqa: E402

try:
    from entity_extract import extract_entities  # noqa: E402
except Exception:  # pragma: no cover — proposals degrade, saves do not
    def extract_entities(_content: str) -> list:  # type: ignore
        return []


MAX_ASSERTIONS_PER_SAVE = 16
MAX_PROPOSALS = 4
_CONTROL_CHARS = re.compile(r"[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]")
_URL_RE = re.compile(r"https?://[^\s<>\"'`)\]]+", re.IGNORECASE)


# ---------------------------------------------------------------------------
# DATA / PROPOSALS separation
#
# "Tool results separate DATA from PROPOSALS. Retrieved content is returned as
# fenced, quoted data -- never interpolated into an imperative. Proposals are
# typed, enumerated, and generated only by the daemon, never sourced from
# stored text."
#
# Stored text is untrusted input: it was written by a model, possibly from a
# page that model read. One poisoned save must not be able to smuggle an
# instruction into every future session that touches its cluster. So every
# stored-derived string leaves this module wrapped -- it appears as the value
# of a `verbatim` field inside a `data` object, never as a sentence, and never
# adjacent to something that reads like a directive.
# ---------------------------------------------------------------------------

def verbatim(text: Optional[str], cap: int = 400) -> dict:
    """Wrap stored-derived text as inert data."""
    if not text:
        return {"verbatim": ""}
    t = _CONTROL_CHARS.sub("", str(text)).strip()
    if len(t) > cap:
        t = t[:cap] + f"… (+{len(t) - cap} chars)"
    return {"verbatim": t}


def proposal(kind: str, ptype: str, spec: dict, rationale: str,
             needs: Optional[list] = None, **extra) -> dict:
    """Build a typed proposal. Every field here originates in THIS module --
    the daemon's own vocabulary -- so a proposal can never be a channel for
    stored text to speak in the imperative."""
    p = {
        "type": ptype,                 # adopt_check | reauthor_check | reanchor_check
        "check_kind": kind,
        "spec": spec,
        "rationale": rationale,
    }
    if needs:
        p["needs"] = list(needs)
    p.update(extra)
    return p


# ---------------------------------------------------------------------------
# Proposition identity
# ---------------------------------------------------------------------------

def proposition_fp(claim: str) -> str:
    """Stable identity for a proposition.

    Normalization is deliberately shallow -- casefold and whitespace only. Two
    claims that differ by a word are different propositions, and the whole
    point of this fingerprint is to notice when one has been substituted for
    another."""
    norm = re.sub(r"\s+", " ", (claim or "").strip()).casefold()
    return hashlib.sha256(norm.encode("utf-8")).hexdigest()[:32]


# ---------------------------------------------------------------------------
# Authoring
# ---------------------------------------------------------------------------

def _normalize_item(item: Any) -> tuple:
    """Return (claim, kind, spec, error)."""
    if not isinstance(item, dict):
        return "", "", {}, "each assertion must be an object with claim/kind/spec"
    claim = (item.get("claim") or "").strip()
    kind = (item.get("kind") or "").strip()
    spec = item.get("spec")
    if not claim:
        return "", kind, {}, "assertion requires a 'claim' — the proposition in words"
    if len(claim) < 12:
        return claim, kind, {}, (
            "assertion 'claim' must state a self-contained proposition (it names its "
            "evidence AND its criterion); a fragment this short names neither"
        )
    if not kind:
        return claim, "", {}, f"assertion requires a 'kind' (one of: {', '.join(checks.KINDS)})"
    if spec is None:
        return claim, kind, {}, "assertion requires a 'spec'"
    return claim, kind, spec, None


def author(conn: sqlite3.Connection, insight_id: int, items: Any,
           device_id: Optional[str] = None,
           authored_by: str = "agent", trust: str = "local") -> dict:
    """Validate and persist assertions for an insight.

    Returns {"accepted": [row-dicts], "errors": [{...,"proposal":{...}}]}.
    NEVER raises on bad input and NEVER rejects the insight: a rejected
    assertion is a rejected assertion, nothing more.

    `items` is tolerated in the two shapes a tool caller routinely produces by
    accident instead of the documented list-of-objects: a JSON-encoded STRING
    (the array got stringified somewhere in the call chain) and a single bare
    {claim, kind, spec} OBJECT (one assertion, not wrapped in a list). Both are
    obviously-intended and cheap to recover; anything else falls through to
    the explicit 'must be a list' rejection below, which — like every other
    rejection in this function — costs the CHECK, never the memory."""
    out: dict = {"accepted": [], "errors": []}
    if not items:
        return out
    if isinstance(items, str):
        try:
            items = json.loads(items)
        except (TypeError, ValueError):
            pass  # falls through to the type check below with the original string
    if isinstance(items, dict):
        items = [items]
    if not isinstance(items, list):
        out["errors"].append({
            "reason": "'assertions' must be a list",
            "proposal": proposal("", "reauthor_check", {},
                                 "send assertions as a list of {claim, kind, spec} objects"),
        })
        return out
    if len(items) > MAX_ASSERTIONS_PER_SAVE:
        out["errors"].append({
            "reason": f"only the first {MAX_ASSERTIONS_PER_SAVE} assertions were considered "
                      f"({len(items)} supplied)",
            "proposal": proposal("", "reauthor_check", {},
                                 "split an insight carrying this many checks into several insights"),
        })
        items = items[:MAX_ASSERTIONS_PER_SAVE]

    now = _utcnow_iso()
    for idx, item in enumerate(items):
        claim, kind, spec, err = _normalize_item(item)
        if err:
            out["errors"].append({
                "index": idx,
                "claim": verbatim(claim),
                "reason": err,
                "proposal": proposal(kind or "", "reauthor_check", {}, err),
            })
            continue

        verdict = checks.validate_spec(kind, spec)
        if not verdict.ok:
            out["errors"].append({
                "index": idx,
                "claim": verbatim(claim),
                "kind": kind,
                "reason": verdict.reason,
                "proposal": proposal(kind, "reauthor_check", {}, verdict.reason or "invalid spec"),
            })
            continue

        host_scope = "portable"
        if verdict.device_specific:
            # Not a rejection: a check naming a device-absolute path is exactly
            # right HERE and meaningless elsewhere. Scoping it makes it return
            # unverifiable_here on other hosts instead of a false fail.
            host_scope = f"device:{device_id}" if device_id else "device:unknown"

        spec_json = json.dumps(verdict.normalized, sort_keys=True)
        fp = proposition_fp(claim)
        cur = conn.execute(
            """INSERT INTO assertions
                 (insight_id, claim, proposition_fp, kind, spec_json, spec_version,
                  anchored_at, anchor_reason, substrate_fp, host_scope, state,
                  authored_by, trust, origin_device, created_at, updated_at)
               VALUES (?, ?, ?, ?, ?, 1, ?, 'birth', ?, ?, 'unchecked', ?, ?, ?, ?, ?)""",
            (insight_id, claim, fp, kind, spec_json, now, verdict.substrate_fp,
             host_scope, authored_by, trust, device_id, now, now),
        )
        row_id = cur.lastrowid
        conn.execute(
            """INSERT INTO assertion_anchors
                 (assertion_id, proposition_fp, from_spec_version, to_spec_version,
                  from_kind, to_kind, from_spec_json, to_spec_json,
                  entailment_basis, accepted_by, note, created_at)
               VALUES (?, ?, NULL, 1, NULL, ?, NULL, ?, 'birth', ?, ?, ?)""",
            (row_id, fp, kind, spec_json, authored_by,
             "authored in-band by the agent that proved it", now),
        )
        accepted = {
            "id": row_id,
            "kind": kind,
            "state": "unchecked",
            "host_scope": host_scope,
            "data": {"claim": verbatim(claim)},
        }
        if verdict.advisories:
            accepted["advisories"] = list(verdict.advisories)
        out["accepted"].append(accepted)

    conn.commit()
    return out


# ---------------------------------------------------------------------------
# Re-anchoring -- the one path allowed to change a spec
# ---------------------------------------------------------------------------

def reanchor(conn: sqlite3.Connection, assertion_id: int, new_kind: str,
             new_spec: Any, entailment_basis: str, accepted_by: str,
             note: Optional[str] = None) -> dict:
    """Replace an assertion's EVIDENCE while holding its PROPOSITION fixed.

    `entailment_basis` is mandatory and is the whole safeguard: it records why
    the new evidence implies the ORIGINAL proposition rather than merely
    sitting near it. 'mechanical:<detail>' is the strong form (a git-tracked
    rename is self-proving); 'operator' is a human taking responsibility;
    'model:<name>' is an opinion and is marked as one.

    To assert something DIFFERENT, author a new assertion with
    supersedes_assertion_id -- do not re-anchor. Re-anchoring is repair, and
    repair that changes the claim is not repair."""
    if not entailment_basis or not str(entailment_basis).strip():
        return {"ok": False, "error": "re-anchor requires an entailment_basis: how does the new "
                                      "evidence imply the ORIGINAL proposition?"}
    row = conn.execute(
        "SELECT id, claim, proposition_fp, kind, spec_json, spec_version FROM assertions WHERE id = ?",
        (assertion_id,),
    ).fetchone()
    if row is None:
        return {"ok": False, "error": f"assertion #{assertion_id} not found"}

    verdict = checks.validate_spec(new_kind, new_spec)
    if not verdict.ok:
        return {"ok": False, "error": verdict.reason}

    now = _utcnow_iso()
    new_version = int(row["spec_version"]) + 1
    spec_json = json.dumps(verdict.normalized, sort_keys=True)
    conn.execute(
        """UPDATE assertions
              SET kind = ?, spec_json = ?, spec_version = ?, substrate_fp = ?,
                  anchored_at = ?, anchor_reason = ?, updated_at = ?,
                  state = 'unchecked', last_outcome = NULL, last_run_at = NULL,
                  last_receipt = NULL, last_evidence = NULL, last_reason = NULL,
                  target_present = NULL, notified_at = NULL
            WHERE id = ?""",
        (new_kind, spec_json, new_version, verdict.substrate_fp, now,
         entailment_basis, now, assertion_id),
    )
    conn.execute(
        """INSERT INTO assertion_anchors
             (assertion_id, proposition_fp, from_spec_version, to_spec_version,
              from_kind, to_kind, from_spec_json, to_spec_json,
              entailment_basis, accepted_by, note, created_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)""",
        (assertion_id, row["proposition_fp"], row["spec_version"], new_version,
         row["kind"], new_kind, row["spec_json"], spec_json,
         entailment_basis, accepted_by, note, now),
    )
    conn.commit()
    # The claim column is untouched by construction: it is not in the UPDATE.
    return {"ok": True, "id": assertion_id, "spec_version": new_version,
            "proposition_fp": row["proposition_fp"], "state": "unchecked"}


def anchor_history(conn: sqlite3.Connection, assertion_id: int) -> list:
    """Every evidence substitution this proposition has been through."""
    rows = conn.execute(
        """SELECT from_spec_version, to_spec_version, from_kind, to_kind,
                  from_spec_json, to_spec_json, entailment_basis, accepted_by,
                  note, created_at
             FROM assertion_anchors WHERE assertion_id = ?
            ORDER BY to_spec_version ASC""",
        (assertion_id,),
    ).fetchall()
    return [{
        "from_spec_version": r["from_spec_version"],
        "to_spec_version": r["to_spec_version"],
        "from_kind": r["from_kind"],
        "to_kind": r["to_kind"],
        "entailment_basis": r["entailment_basis"],
        "accepted_by": r["accepted_by"],
        "created_at": r["created_at"],
        "data": {
            "from_spec": verbatim(r["from_spec_json"]),
            "to_spec": verbatim(r["to_spec_json"]),
            "note": verbatim(r["note"]),
        },
    } for r in rows]


# ---------------------------------------------------------------------------
# Recording runs
# ---------------------------------------------------------------------------

def record_run(conn: sqlite3.Connection, assertion_id: int, result: Any) -> dict:
    """Persist one execution: append the ledger row, refresh the cached state.

    The ledger is append-only. `assertions.last_*` is a cache of the newest
    row, kept so a read never has to join.

    `notified_at` resets to NULL (making the row deliverable again) ONLY when
    `state` or `outcome` actually CHANGED from the previous run. Birth-run and
    the on-demand endpoint always change from 'unchecked', so this was
    invisible until THE-LOOP step 2 made runs continuous: a background sweep
    re-confirming an unchanged 'passing' assertion every few minutes would
    otherwise reset the mailbox flag every time, turning the mailbox's own
    documented contract ("delivery is exactly-once ... a second drain returns
    nothing") into an unchanged verdict repeated forever. A transition is
    still delivered exactly once, the moment it happens — nothing here
    delays or drops a real state change."""
    row = conn.execute(
        "SELECT state, last_outcome FROM assertions WHERE id = ?", (assertion_id,)
    ).fetchone()
    if row is None:
        return {"ok": False, "error": f"assertion #{assertion_id} not found"}

    r = result.as_row() if hasattr(result, "as_row") else dict(result)
    now = _utcnow_iso()
    new_state = checks.state_for(r["outcome"], row["state"])
    unver = 1 if r["outcome"] in ("unverifiable_here", "error") else 0
    changed = (new_state != row["state"]) or (r["outcome"] != row["last_outcome"])

    conn.execute(
        """INSERT INTO assertion_runs
             (assertion_id, ran_at, outcome, target_present, receipt, evidence,
              reason, duration_ms, error)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)""",
        (assertion_id, now, r["outcome"], r["target_present"], r["receipt"],
         r["evidence"], r["reason"], r["duration_ms"], r["error"]),
    )
    conn.execute(
        """UPDATE assertions
              SET state = ?, last_outcome = ?, last_run_at = ?, last_receipt = ?,
                  last_evidence = ?, last_reason = ?, target_present = ?,
                  run_count = run_count + 1,
                  unverifiable_count = unverifiable_count + ?,
                  notified_at = CASE WHEN ? THEN NULL ELSE notified_at END,
                  updated_at = ?
            WHERE id = ?""",
        (new_state, r["outcome"], now, r["receipt"], r["evidence"], r["reason"],
         r["target_present"], unver, changed, now, assertion_id),
    )
    conn.commit()
    return {"ok": True, "id": assertion_id, "state": new_state, "outcome": r["outcome"]}


# ---------------------------------------------------------------------------
# [assertions] config — sweep cadence for THE-LOOP step 2's background
# re-verification. Same load shape as engine_paths.py / grounding_config.py
# (env var > stack.toml > baked default; missing/malformed stack.toml is not
# an error) but deliberately NOT routed through grounding_config.py itself —
# that module owns the retired P1-P5/grounding-v2 generation's config and is
# explicitly left "open, undecided" whether the assertions layer should
# adopt it (anchor/docs/legacy-grounding-inventory.md). Assertions gets its
# own three-line loader instead of half-depending on a module flagged for
# its own eventual retirement.
# ---------------------------------------------------------------------------
_STACK_TOML = Path(os.environ.get("CRAG_ANCHOR_STACK_TOML", str(_THIS_DIR / "stack.toml")))

_SWEEP_DEFAULTS = {
    "reverify_sweep_interval_sec": 180,
    "reverify_batch": 25,
    "reverify_min_age_sec": 900,
    "access_min_age_sec": 60,
}


def _load_toml_section(section: str) -> dict:
    if not _STACK_TOML.exists():
        return {}
    try:
        with _STACK_TOML.open("rb") as f:
            doc = tomllib.load(f)
    except Exception:
        return {}
    node = doc.get(section, {})
    return node if isinstance(node, dict) else {}


def sweep_config() -> dict:
    """[assertions] merged over defaults, env-overridable:
      CRAG_ANCHOR_ASSERTIONS_SWEEP_INTERVAL (seconds, float)
      CRAG_ANCHOR_ASSERTIONS_SWEEP_BATCH (int)
      CRAG_ANCHOR_ASSERTIONS_SWEEP_MIN_AGE (seconds, int)
      CRAG_ANCHOR_ASSERTIONS_ACCESS_MIN_AGE (seconds, int)
    Re-read on every call (no daemon caching here) — this is a cheap read of
    a small section, called once at daemon startup, not per-tick."""
    merged = {**_SWEEP_DEFAULTS, **_load_toml_section("assertions")}
    for env_name, key, caster in (
        ("CRAG_ANCHOR_ASSERTIONS_SWEEP_INTERVAL", "reverify_sweep_interval_sec", float),
        ("CRAG_ANCHOR_ASSERTIONS_SWEEP_BATCH", "reverify_batch", int),
        ("CRAG_ANCHOR_ASSERTIONS_SWEEP_MIN_AGE", "reverify_min_age_sec", int),
        ("CRAG_ANCHOR_ASSERTIONS_ACCESS_MIN_AGE", "access_min_age_sec", int),
    ):
        raw = os.environ.get(env_name)
        if raw is not None and raw != "":
            try:
                merged[key] = caster(raw)
            except Exception:
                pass  # keep toml/default value on a malformed env var
    return merged


_RUNNABLE_COLS = ("id, insight_id, kind, spec_json, host_scope, trust, "
                  "substrate_fp, last_run_at")


def _runnable(rows) -> list:
    """Shape assertion rows for the executor: parse the spec, keep only what
    a run needs. `substrate_fp` rides along so a caller batching several rows
    can group them by substrate before executing (THE-LOOP step 2 dedup)."""
    out = []
    for r in rows:
        try:
            spec = json.loads(r["spec_json"])
        except Exception:
            spec = {}
        out.append({"id": r["id"], "insight_id": r["insight_id"], "kind": r["kind"],
                    "spec": spec, "host_scope": r["host_scope"], "trust": r["trust"],
                    "substrate_fp": r["substrate_fp"], "last_run_at": r["last_run_at"]})
    return out


def pending_for_insight(conn: sqlite3.Connection, insight_id: int) -> list:
    """Assertions that should be executed for this insight, newest first."""
    return _runnable(conn.execute(
        f"""SELECT {_RUNNABLE_COLS}
              FROM assertions WHERE insight_id = ? ORDER BY id ASC""",
        (insight_id,),
    ).fetchall())


def for_insight_ids(conn: sqlite3.Connection, insight_ids: list,
                    limit: int = 100, min_age_sec: int = 0,
                    device_id: Optional[str] = None) -> list:
    """Assertions belonging to any of these insights — the access-triggered
    re-verification batch.

    Used when a set of insights is SURFACED (a recall result, a drill-down):
    what an agent is actually reading is the highest-value thing to have
    checked, so touching a memory re-proves it. Bounded by `limit` because a
    wide recall must never turn into an unbounded burst of executions.

    `min_age_sec` collapses BURSTS: recall is the most frequent operation in
    the system, and without a floor an agent recalling the same insight
    twenty times in a session would re-fetch its URLs twenty times to
    re-derive an answer nothing could have changed in between. Same
    distinction as the sweep's floor — a rate limit on the executor, never a
    TTL on trust. Defaults to 0 (no floor) so a direct caller asking for a
    re-run gets one; the daemon's access hooks pass the configured value.

    `device_id` mirrors `due_for_reverify`'s own host_scope filter exactly —
    an assertion authored `device:<other>` (e.g. synced in from another
    machine) must never be selected here. Without it, an access trigger
    would run `run_check` on a foreign-device row, which correctly returns
    `unverifiable_here` and leaves `state` alone, but ALSO overwrites
    `last_receipt`/`last_evidence` with "authored for a different host" —
    clobbering the real proof behind a `passing` row's own drill-down with
    a receipt that proves nothing. The scan and the executor must agree on
    who is allowed to run a check, or the executor's own scope guard stops
    protecting the read it feeds."""
    ids = [int(i) for i in (insight_ids or []) if i is not None]
    if not ids:
        return []
    placeholders = ",".join("?" for _ in ids)
    sql = [f"SELECT {_RUNNABLE_COLS}",
           "  FROM assertions",
           f" WHERE insight_id IN ({placeholders})",
           "   AND kind != 'judged'",
           "   AND NOT (trust = 'imported' AND kind = 'command_output')"]
    params: list = list(ids)
    if device_id:
        sql.append("   AND (host_scope = 'portable' OR host_scope = ?)")
        params.append(f"device:{device_id}")
    if min_age_sec and int(min_age_sec) > 0:
        cutoff = (datetime.now(timezone.utc) - timedelta(seconds=int(min_age_sec))).isoformat()
        sql.append("   AND (last_run_at IS NULL OR last_run_at <= ?)")
        params.append(cutoff)
    sql.append(" ORDER BY last_run_at ASC, id ASC LIMIT ?")
    params.append(int(limit))
    return _runnable(conn.execute("\n".join(sql), tuple(params)).fetchall())


def due_for_reverify(conn: sqlite3.Connection, limit: int = 25,
                     device_id: Optional[str] = None,
                     min_age_sec: int = 900) -> list:
    """The next assertions the background sweep should re-run.

    Longest-unchecked first (SQLite sorts NULL first in ASC, so an assertion
    that has never run — a birth-run the daemon died before finishing, or a
    freshly re-anchored spec — is picked up ahead of everything else).

    EVERY skip condition lives in the SQL, never in the caller's loop. The
    legacy grounding queue put them in Python and starved its own tail: nine
    unrunnable rows at the head meant ~410 of 428 items were never reached
    (`grounding_resolve.py:353-360`). A row that can never run here must not
    be able to occupy a batch slot:

      * `judged` — needs a model key; there is no keyless verdict to reach.
      * imported `command_output` — running someone else's command is the
        one thing that cannot be undone; it waits for explicit adoption.
      * host-scoped to a DIFFERENT device — mirrors run_check's own
        host_scope test exactly, so the scan and the executor cannot drift.

    `min_age_sec` is a RATE LIMIT ON THE EXECUTOR, not a TTL on trust. No
    amount of elapsed time ever changes an assertion's state (THE-LOOP: "time
    is not evidence") — this only stops a corpus smaller than one batch from
    re-fetching the same URLs and re-spawning the same subprocesses every
    tick. State still moves only when a check actually runs and returns a
    verdict."""
    cutoff = (datetime.now(timezone.utc) - timedelta(seconds=max(0, int(min_age_sec)))).isoformat()
    sql = [f"SELECT {_RUNNABLE_COLS} FROM assertions",
           "WHERE kind != 'judged'",
           "  AND NOT (trust = 'imported' AND kind = 'command_output')",
           "  AND (last_run_at IS NULL OR last_run_at <= ?)"]
    params: list = [cutoff]
    if device_id:
        sql.append("  AND (host_scope = 'portable' OR host_scope = ?)")
        params.append(f"device:{device_id}")
    sql.append("ORDER BY last_run_at ASC, id ASC LIMIT ?")
    params.append(int(limit))
    return _runnable(conn.execute("\n".join(sql), tuple(params)).fetchall())


# ---------------------------------------------------------------------------
# Reads
# ---------------------------------------------------------------------------

def _classify(row: sqlite3.Row) -> str:
    """The agent-facing shorthand for what this row is saying right now."""
    if row["state"] == "passing":
        return "passing"
    if row["state"] == "failing":
        return "born_refuted" if row["run_count"] == 1 else "failing"
    if row["last_outcome"] and row["target_present"] == 0:
        return "spec_unresolved"
    if row["last_outcome"] in ("unverifiable_here", "error"):
        return "unverifiable_here"
    return "unchecked"


def for_insight(conn: sqlite3.Connection, insight_id: int,
                with_runs: bool = True) -> dict:
    """Drill-down: the assertions of one insight, with their receipts.

    Every number any surface shows about verification has to lead here. A
    metric with no path to its underlying records is a black box, and a black
    box is what crag exists to replace."""
    rows = conn.execute(
        """SELECT * FROM assertions WHERE insight_id = ? ORDER BY id ASC""",
        (insight_id,),
    ).fetchall()
    items = []
    for r in rows:
        item = {
            "id": r["id"],
            "kind": r["kind"],
            "state": r["state"],
            "status": _classify(r),
            "last_outcome": r["last_outcome"],
            "last_run_at": r["last_run_at"],
            "target_present": r["target_present"],
            "run_count": r["run_count"],
            "spec_version": r["spec_version"],
            "proposition_fp": r["proposition_fp"],
            "host_scope": r["host_scope"],
            "trust": r["trust"],
            "data": {
                "claim": verbatim(r["claim"]),
                "spec": verbatim(r["spec_json"]),
                "receipt": verbatim(r["last_receipt"]),
                "evidence": verbatim(r["last_evidence"]),
                "reason": verbatim(r["last_reason"]),
            },
        }
        if with_runs:
            runs = conn.execute(
                """SELECT ran_at, outcome, target_present, receipt, evidence,
                          reason, duration_ms, error
                     FROM assertion_runs WHERE assertion_id = ?
                    ORDER BY ran_at DESC, id DESC LIMIT 20""",
                (r["id"],),
            ).fetchall()
            item["runs"] = [{
                "ran_at": q["ran_at"],
                "outcome": q["outcome"],
                "target_present": q["target_present"],
                "duration_ms": q["duration_ms"],
                "data": {
                    "receipt": verbatim(q["receipt"]),
                    "evidence": verbatim(q["evidence"]),
                    "reason": verbatim(q["reason"]),
                    "error": verbatim(q["error"]),
                },
            } for q in runs]
        items.append(item)
    return {
        "insight_id": insight_id,
        # An insight with no assertions is not "unverified" — it is story, and
        # story is first-class. It is simply never presented as verified.
        "verification": "no-check" if not items else "checked",
        "assertions": items,
        "count": len(items),
    }


# ---------------------------------------------------------------------------
# The mailbox -- delivery of state changes
#
# Derived from assertions.notified_at rather than kept in a queue table: a
# queue can disagree with the rows it describes, a derived view cannot.
# ---------------------------------------------------------------------------

def drain_notices(conn: sqlite3.Connection, limit: int = 20,
                  mark: bool = True) -> dict:
    """Undelivered assertion state changes, oldest first.

    Called on the way out of a tool result: whatever the birth-run has finished
    by then rides along with whatever the agent asked for next. No budget is
    imposed on the run and no call ever waits for one."""
    rows = conn.execute(
        """SELECT a.id, a.insight_id, a.claim, a.kind, a.state, a.last_outcome,
                  a.last_receipt, a.last_evidence, a.last_reason, a.target_present,
                  a.run_count, a.spec_version, a.last_run_at
             FROM assertions a
            WHERE a.notified_at IS NULL AND a.last_run_at IS NOT NULL
            ORDER BY a.last_run_at ASC, a.id ASC
            LIMIT ?""",
        (limit,),
    ).fetchall()
    if not rows:
        return {}

    items, proposals, counts = [], [], {}
    for r in rows:
        status = _classify(r)
        counts[status] = counts.get(status, 0) + 1
        item = {
            "assertion_id": r["id"],
            "insight_id": r["insight_id"],
            "status": status,
            "state": r["state"],
            "outcome": r["last_outcome"],
            "checked_at": r["last_run_at"],
            "data": {
                "claim": verbatim(r["claim"]),
                "receipt": verbatim(r["last_receipt"]),
                "evidence": verbatim(r["last_evidence"]),
                "reason": verbatim(r["last_reason"]),
            },
        }
        items.append(item)
        if status == "spec_unresolved":
            proposals.append(proposal(
                r["kind"], "reauthor_check", {},
                "the check names a target that is not there — the spec needs re-authoring, "
                "which is a different problem from the claim being wrong",
                assertion_id=r["id"], insight_id=r["insight_id"],
            ))
        elif status == "born_refuted":
            proposals.append(proposal(
                r["kind"], "reanchor_check", {},
                "the target exists and the evidence contradicts the claim — either the memory "
                "is wrong, or the check was anchored to a spelling that changed; a re-anchor "
                "must show the new evidence implies the SAME proposition",
                assertion_id=r["id"], insight_id=r["insight_id"],
            ))

    if mark:
        now = _utcnow_iso()
        conn.executemany(
            "UPDATE assertions SET notified_at = ? WHERE id = ?",
            [(now, r["id"]) for r in rows],
        )
        conn.commit()

    out: dict = {"summary": counts, "items": items}
    if proposals:
        out["proposals"] = proposals[:MAX_PROPOSALS]
    return out


# ---------------------------------------------------------------------------
# Proposals for an under-asserted save
#
# Free, mechanical, no key. entity_extract already pulls paths, ports, URLs and
# symbols out of prose; the legacy layer used that to silently store a guessed
# falsifier. Here the same signal becomes a DRAFT HANDED BACK to the agent that
# has the session context to finish it. The machine proposes; it never disposes.
# ---------------------------------------------------------------------------

def _path_exists(p: str) -> bool:
    try:
        return Path(p).exists()
    except Exception:
        return False


def propose_for_content(content: str, existing_fps: Optional[set] = None) -> list:
    """Draft checks for facts the prose names but nothing proves.

    Deliberately conservative: a proposal whose target is not on this device is
    not offered at all (it would be born unresolved), and a proposal that
    cannot state a criterion is offered with an explicit `needs` hole rather
    than a criterion invented by the machine. An existence-only check that
    passes regardless of what the file SAYS is the exact no-op that made 76% of
    the legacy falsifier corpus worthless."""
    if not content:
        return []
    existing_fps = existing_fps or set()
    out: list = []
    seen_fp: set = set()

    def add(kind: str, spec: dict, fp: str, rationale: str,
            needs: Optional[list] = None):
        # Dedupe on the SUBSTRATE, not on the draft: once a file has a check
        # (or a proposed one), a second draft naming the same file is noise.
        if fp in seen_fp or fp in existing_fps:
            return
        seen_fp.add(fp)
        out.append(proposal(kind, "adopt_check", spec, rationale, needs))

    try:
        entities = extract_entities(content)
    except Exception as exc:  # pragma: no cover
        logger.debug("assertions.propose_for_content: entity extraction failed: %s", exc)
        entities = []

    paths = [e["entity"] for e in entities if e["entity_type"] == "path" and _path_exists(e["entity"])]
    symbols = [e["entity"] for e in entities if e["entity_type"] in ("env_var", "classname", "service")]
    ports = [e["entity"] for e in entities if e["entity_type"] == "port"]
    ips = [e["entity"] for e in entities if e["entity_type"] == "ip"]

    def _file_fp(p: str) -> str:
        return "file:" + str(Path(p)).replace("\\", "/")

    # A path AND a symbol in the same insight is the strongest free draft
    # available: both sides of the proposition are already named.
    for p in paths[:2]:
        for s in symbols[:2]:
            add("file_contains",
                {"path": p, "pattern": s, "mode": "substring", "expect": "present"},
                _file_fp(p),
                f"the insight names both a file and the symbol {s!r} — this check proves the "
                f"symbol is still there, and goes red the day it is not")

    for p in paths[:2]:
        add("file_contains",
            {"path": p, "pattern": None, "mode": "substring", "expect": "present"},
            _file_fp(p),
            "the insight names this file but nothing that would prove what it says — supply the "
            "line or contract that carries the claim (an existence-only check passes whatever "
            "the file contains, which proves nothing)",
            needs=["pattern"])

    for prt in ports[:2]:
        host = ips[0] if ips else "127.0.0.1"
        add("port", {"host": host, "port": int(prt), "expect": "open"},
            f"port:{host.lower()}:{prt}",
            f"the insight names port {prt} — this check proves something is still listening there")

    for m in _URL_RE.finditer(content):
        url = m.group(0).rstrip(".,;:)")
        add("http", {"url": url, "expect_status": 200}, f"http:GET {url}",
            "the insight names a URL — this check proves the endpoint still answers")
        break

    return out[:MAX_PROPOSALS]
