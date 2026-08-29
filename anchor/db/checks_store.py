# coding: utf-8
"""The save contract -- authoring, persistence, proposals, delivery.

docs/THE-LOOP.md (frozen at 1de6dc0). A note is a story plus the checks that
actually exist (§3, "the unit"). This module owns everything about those
checks EXCEPT reading them (that is db/checks.py): validating a spec at
authoring time, stamping a check's identity, minting/binding lanes,
sequencing appended results, proposing the checks an under-asserted save is
missing, and draining the `different` mailbox (§5's only surfaced state).

THREE INVARIANTS, each paid for
--------------------------------

1. CAPTURE IS SACRED. A save is NEVER blocked by its checks. A malformed,
   non-portable or unrunnable spec is rejected on its own -- the insight
   still lands, and the rejection comes back as a typed re-author proposal.
   Losing a memory because its check was badly written is strictly worse
   than storing a memory with no check.

2. `asks` IS IMMUTABLE; `proposition_fp` is stamped once and never
   recomputed. A check that needs to ask something DIFFERENT is a NEW check,
   linked to the old one by `replaces` (§8) -- never an edit in place.
   THE-LOOP's frozen design has no in-place evidence-repair call: the five
   calls are save / attach / recall / report / retire, full stop. There is
   no `reanchor` here -- repair is `replaces`, a new check with its own
   identity, starting at baseline in every lane on purpose (§8: "a new
   question has no history behind it").

3. NOTHING COMPUTES INSIDE A WRITE TRANSACTION. Authoring validates and
   inserts; reading happens afterwards, off the write path, and comes back
   as a short second write (`record_result`). The predecessor of this layer
   held the single write lock for 3m21s per save.

House style: pure-ish functions taking an open sqlite3.Connection. Never open,
close, or hold a transaction across a boundary the caller does not own.
Timestamps come from lifecycle._utcnow_iso(), never datetime('now').
sqlite3.Row uses bracket access, never .get().
"""
from __future__ import annotations

import hashlib
import json
import logging
import re
import sqlite3
import sys
from pathlib import Path
from typing import Any, Optional

logger = logging.getLogger("crag-anchor")

_THIS_DIR = Path(__file__).resolve().parent
if str(_THIS_DIR) not in sys.path:
    sys.path.insert(0, str(_THIS_DIR))

import checks  # noqa: E402
import repo_identity  # noqa: E402
from datetime import datetime, timezone  # noqa: E402


def _utcnow_iso() -> str:
    """Canonical TEXT timestamp: offset-aware UTC ISO-8601 ('T' separator).
    NEVER SQLite datetime('now') in write statements — its space-separated
    naive format sorts before ISO-T lexically and corrupts same-day
    comparisons/orderings. (Was imported from db/lifecycle.py, deleted
    2026-08-26 along with the age-based decay loop it otherwise housed —
    this one function moved local rather than orphaning three importers.)"""
    return datetime.now(timezone.utc).isoformat()

try:
    from entity_extract import extract_entities  # noqa: E402
except Exception:  # pragma: no cover — proposals degrade, saves do not
    def extract_entities(_content: str) -> list:  # type: ignore
        return []


MAX_CHECKS_PER_SAVE = 16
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
        "type": ptype,                 # adopt_check | reauthor_check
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
# The declared read surface (THE-LOOP §5/§8)
# ---------------------------------------------------------------------------

def _derive_reads(kind: str, spec: dict) -> Optional[list]:
    """The read surface for the five kinds crag can read itself -- derived
    from the normalized spec, exactly what the reader in db/checks.py will
    open (§8: "derived from asks where crag can read it itself"). Returns
    None for command_output/judged: crag cannot ask either of those (§4), so
    there is nothing here to derive a surface FROM -- it must be declared."""
    if kind == "file_contains":
        return [spec["path"]]
    if kind == "config_key":
        return [spec["path"]]
    if kind == "port":
        return [f"{spec['host']}:{spec['port']}"]
    if kind == "http":
        return [spec["url"]]
    if kind == "git_history":
        reads = [spec["repo"]] if spec.get("repo") else [f"project:{spec['project']}"]
        if spec.get("path"):
            reads.append(spec["path"])
        return reads
    return None  # command_output, judged


_LOOPBACK_RE = re.compile(r"^(127\.\d{1,3}\.\d{1,3}\.\d{1,3}|::1|localhost)$", re.IGNORECASE)


def reads_are_local(kind: str, spec: dict) -> bool:
    """THE-LOOP §5's mechanical local/remote split -- deciding WHEN an
    already-selected check may refresh, never WHETHER (that is relevance,
    §5's earlier section) and never WHAT it renders (a remote check still
    renders, dated, between its cadence's moments).

    "A local read touches only this machine -- a file, git, a loopback
    socket -- and refreshes on every delivery. A read that crosses to
    another host... is remote, whatever it costs" (§5). Mechanically:
    file_contains / config_key / git_history / command_output touch only
    this device by construction (a local file, a local git binding, a local
    subprocess) and are always local. port / http are local ONLY when they
    address loopback (127.0.0.1, ::1, localhost); any other host crosses to
    another machine and pays the remote cadence -- session start and an
    explicit `recall`, never a bare per-turn re-ask, per §5's three honest
    costs (someone else's latency, someone else's rate limit, someone
    else's audit log). `judged` has no reader of its own (§4) -- its
    declared `reads` decide its cadence once judgment checks are wired
    in (a later build item, §13 item 8); classified remote here so an
    unimplemented cadence never silently claims the free one."""
    if kind in ("file_contains", "config_key", "git_history", "command_output"):
        return True
    if kind == "port":
        return bool(_LOOPBACK_RE.match(str(spec.get("host", ""))))
    if kind == "http":
        m = re.match(r"^https?://([^/:\s]+)", str(spec.get("url", "")), re.IGNORECASE)
        host = m.group(1) if m else ""
        return bool(_LOOPBACK_RE.match(host))
    return False  # judged (and anything unrecognised): conservative, remote-cadence


# ---------------------------------------------------------------------------
# Authoring
# ---------------------------------------------------------------------------

def _normalize_item(item: Any) -> tuple:
    """Return (claim, kind, spec, error). `claim` accepts either key a caller
    might send -- `claim` (the historical name) or `asks` (§8's name for the
    same field, "the question, in the form its kind takes") -- so a caller
    written against either vocabulary lands the same way."""
    if not isinstance(item, dict):
        return "", "", {}, "each check must be an object with claim/asks, kind, spec"
    claim = (item.get("claim") or item.get("asks") or "").strip()
    kind = (item.get("kind") or "").strip()
    spec = item.get("spec")
    if not claim:
        return "", kind, {}, "check requires 'claim' (or 'asks') — the question in words"
    if len(claim) < 12:
        return claim, kind, {}, (
            "check 'claim'/'asks' must state a self-contained question (it names its "
            "evidence AND its criterion); a fragment this short names neither"
        )
    if not kind:
        return claim, "", {}, f"check requires a 'kind' (one of: {', '.join(checks.KINDS)})"
    if spec is None:
        return claim, kind, {}, "check requires a 'spec'"
    return claim, kind, spec, None


def author(conn: sqlite3.Connection, insight_id: int, items: Any,
           device_id: Optional[str] = None,
           authored_by: str = "agent", trust: str = "local") -> dict:
    """Validate and persist checks for an insight.

    Returns {"accepted": [row-dicts], "errors": [{...,"proposal":{...}}]}.
    NEVER raises on bad input and NEVER rejects the insight: a rejected
    check is a rejected check, nothing more.

    `items` is tolerated in the two shapes a tool caller routinely produces by
    accident instead of the documented list-of-objects: a JSON-encoded STRING
    (the array got stringified somewhere in the call chain) and a single bare
    {claim, kind, spec} OBJECT (one check, not wrapped in a list). Both are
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
            "reason": "'checks' must be a list",
            "proposal": proposal("", "reauthor_check", {},
                                 "send checks as a list of {claim, kind, spec} objects"),
        })
        return out
    if len(items) > MAX_CHECKS_PER_SAVE:
        out["errors"].append({
            "reason": f"only the first {MAX_CHECKS_PER_SAVE} checks were considered "
                      f"({len(items)} supplied)",
            "proposal": proposal("", "reauthor_check", {},
                                 "split an insight carrying this many checks into several insights"),
        })
        items = items[:MAX_CHECKS_PER_SAVE]

    # A project-slug resolver for validate_spec's optional decomposed-path
    # attempt (db/repo_identity.py) -- same local-import-and-degrade shape
    # as lane_identity.standing_binding_for_project, so a project_roots
    # failure here costs only the decomposed form, never the save.
    try:
        import project_roots

        def _resolve_root(project: str):
            return project_roots.resolve_root(conn, project)
    except Exception:
        _resolve_root = None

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

        verdict = checks.validate_spec(kind, spec, _resolve_root)
        if not verdict.ok:
            out["errors"].append({
                "index": idx,
                "claim": verbatim(claim),
                "kind": kind,
                "reason": verdict.reason,
                "proposal": proposal(kind, "reauthor_check", {}, verdict.reason or "invalid spec"),
            })
            continue

        # §5's read-surface gate has nothing to compare against for the two
        # kinds crag cannot answer itself -- `reads` MUST be declared, never
        # guessed. This costs the CHECK, not the insight (capture is sacred).
        reads = _derive_reads(kind, verdict.normalized)
        if reads is None:
            declared = item.get("reads") if isinstance(item, dict) else None
            declared = [str(x).strip() for x in (declared or []) if str(x).strip()]
            if not declared:
                out["errors"].append({
                    "index": idx,
                    "claim": verbatim(claim),
                    "kind": kind,
                    "reason": f"'{kind}' checks must declare 'reads' explicitly — crag cannot "
                              "read this kind itself, so there is nothing to derive a read "
                              "surface from (THE-LOOP §5's gate needs it)",
                    "proposal": proposal(kind, "reauthor_check", {},
                                         "add 'reads': [\"<path or address this depends on>\", ...]"),
                })
                continue
            reads = declared

        host_scope = "portable"
        if verdict.device_specific:
            # Not a rejection: a check naming a device-absolute path is exactly
            # right HERE and meaningless elsewhere. Scoping it makes it return
            # not_on_this_machine on other hosts instead of a false claim.
            host_scope = f"device:{device_id}" if device_id else "device:unknown"

        label = ((item.get("label") or "").strip() if isinstance(item, dict) else "") or claim[:120]
        spec_json = json.dumps(verdict.normalized, sort_keys=True)
        reads_json = json.dumps(reads)
        fp = proposition_fp(claim)
        cur = conn.execute(
            """INSERT INTO checks
                 (insight_id, label, asks, proposition_fp, kind, spec_json, reads_json,
                  substrate_fp, host_scope, authored_by, trust, created_at, updated_at)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)""",
            (insight_id, label, claim, fp, kind, spec_json, reads_json,
             verdict.substrate_fp, host_scope, authored_by, trust, now, now),
        )
        row_id = cur.lastrowid
        accepted = {
            "id": row_id,
            "kind": kind,
            "label": label,
            "reads": reads,
            "host_scope": host_scope,
            "data": {"asks": verbatim(claim)},
        }
        if verdict.advisories:
            accepted["advisories"] = list(verdict.advisories)
        out["accepted"].append(accepted)

    conn.commit()
    return out


# ---------------------------------------------------------------------------
# attach / retire -- THE-LOOP §8's five calls are save / attach / recall /
# report / retire, full stop. `save` (save_insight's inline `assertions=`)
# and `report` (record_result, below) already existed as real callables;
# `recall` lives in db/recall.py. `attach` and `retire` did not exist as
# standalone operations anywhere in this codebase until this pair -- a check
# could only ever be authored at the SAME moment its insight was first
# saved, and `retired_at` was queried everywhere (`WHERE retired_at IS
# NULL`) but nothing ever wrote to it, so a check could never actually be
# retired.
#
# `retire` is also its own standalone call -- the frozen spec (e401712)
# gives it a reason independent of `replaces`: "a question can stop
# mattering with NOTHING to replace it (legacy daemon removed for good);
# without it the check stays eligible forever rediscovering GONE." So
# retire_check() below is called two ways: directly (a check just stops
# mattering, nothing replaces it), and internally by attach() when
# `replaces_check_id` is given (a check is replaced BY something). The
# spec is explicit that the second case is ONE call, not two composed by
# hand -- "replaces = retire + attach + lineage link as one call" -- so
# attach() performs both writes itself rather than leaving retirement as a
# second step a caller could forget.
# ---------------------------------------------------------------------------

def attach(conn: sqlite3.Connection, insight_id: int, item: dict,
           device_id: Optional[str] = None, authored_by: str = "agent",
           trust: str = "local", replaces_check_id: Optional[int] = None) -> dict:
    """Attach ONE check to an insight that already exists (any time after
    its save, not only at save time). Reuses `author`'s validation and
    insertion for the single item — same rejection contract (capture is
    sacred; a bad spec costs the check, never the insight) — and adds the
    one thing `author` does not do, because at save time it is always true
    by construction: confirm `insight_id` actually exists before writing a
    check that would otherwise dangle from nothing.

    `replaces_check_id`, if given, performs THE-LOOP §8's `replaces` as ONE
    call — "retire + attach + lineage link as one call" — not two calls a
    caller must remember to make together. (An earlier version of this
    function deliberately split retirement out as a second, separate call;
    that was wrong — the frozen spec (docs/THE-LOOP.md, e401712) states
    `replaces` explicitly as a single operation, and this was corrected on
    reread rather than left as a design choice.) The old check is retired
    via `retire_check` internally, in the SAME call, so a caller can never
    attach a replacement and forget to retire what it replaces. `replaces`
    LINKS LINEAGE, NEVER CONTINUES A COMPARISON — the new check's every
    lane starts at baseline; two checks asking near-identical questions
    (`daemon.port` → `server.port`, both answering "8786") must never be
    treated as `same`, because that would be crag asserting two different
    questions are one question.

    Returns `author`'s single-item shape: `{"accepted":[...]}` (0 or 1
    entries, with `retired` added to the accepted item when a replacement
    happened) or `{"errors":[...]}`. An unknown `insight_id` is reported the
    same way — a typed error, not an exception — matching the module's
    never-raise-on-bad-input contract throughout.
    """
    row = conn.execute("SELECT id FROM insights WHERE id = ?", (insight_id,)).fetchone()
    if not row:
        return {"accepted": [], "errors": [{
            "reason": f"insight {insight_id} does not exist — nothing to attach a check to",
            "proposal": proposal("", "reauthor_check", {},
                                 "attach requires an existing insight_id; save the note first"),
        }]}

    if replaces_check_id is not None:
        target = conn.execute(
            "SELECT id, insight_id FROM checks WHERE id = ? AND retired_at IS NULL",
            (replaces_check_id,),
        ).fetchone()
        if not target:
            return {"accepted": [], "errors": [{
                "reason": f"replaces_check_id {replaces_check_id} does not exist or is already retired",
                "proposal": proposal("", "reauthor_check", {},
                                     "attach without replaces_check_id, or name a live check"),
            }]}
        if target["insight_id"] != insight_id:
            return {"accepted": [], "errors": [{
                "reason": f"replaces_check_id {replaces_check_id} belongs to insight "
                          f"{target['insight_id']}, not {insight_id} — a replacement stays on "
                          "the same note it repairs",
                "proposal": proposal("", "reauthor_check", {}, "attach to the owning insight instead"),
            }]}

    result = author(conn, insight_id, [item], device_id=device_id,
                    authored_by=authored_by, trust=trust)

    if replaces_check_id is not None and result["accepted"]:
        new_id = result["accepted"][0]["id"]
        now = _utcnow_iso()
        conn.execute(
            "UPDATE checks SET replaces_check_id = ?, updated_at = ? WHERE id = ?",
            (replaces_check_id, now, new_id),
        )
        conn.commit()
        result["accepted"][0]["replaces_check_id"] = replaces_check_id
        # `replaces` is retire + attach + lineage link as ONE call (§8) — the
        # old check is retired here, inline, not left as a second call the
        # caller must remember to make.
        result["accepted"][0]["retired"] = retire_check(conn, replaces_check_id)

    return result


def retire_check(conn: sqlite3.Connection, check_id: int,
                 reason: Optional[str] = None) -> dict:
    """Retire a check: stop offering it on delivery, keep its history
    forever (§8: "History is never deleted — retiring stops future offers,
    nothing else"). NOT a delete — every check_lanes/check_results row it
    ever produced stays exactly where it is and stays readable via
    `for_insight`; only `pending_for_insight`/`for_insight_ids` (delivery
    and refresh) filter on `retired_at IS NULL` and so stop selecting it.

    A check can be retired on its own (its question stopped mattering, no
    replacement) or as half of a `replaces` repair (see `attach`'s
    `replaces_check_id` for the other half). Idempotent in effect — retiring
    an already-retired check reports `already_retired: True` rather than
    re-stamping `retired_at`, so the original retirement timestamp is
    preserved as the historical fact it is.
    """
    row = conn.execute(
        "SELECT id, retired_at FROM checks WHERE id = ?", (check_id,)
    ).fetchone()
    if not row:
        return {"ok": False, "check_id": check_id, "reason": f"check {check_id} does not exist"}
    if row["retired_at"] is not None:
        return {"ok": True, "check_id": check_id, "already_retired": True,
                "retired_at": row["retired_at"]}

    now = _utcnow_iso()
    conn.execute(
        "UPDATE checks SET retired_at = ?, updated_at = ? WHERE id = ?",
        (now, now, check_id),
    )
    conn.commit()
    return {"ok": True, "check_id": check_id, "retired_at": now,
            "reason": (reason or "").strip() or None}


# ---------------------------------------------------------------------------
# Lanes -- opaque identity for one vantage on one check (THE-LOOP §3/§8)
# ---------------------------------------------------------------------------

def lane_for(conn: sqlite3.Connection, check_id: int, device_id: str,
             binding_desc: Optional[str] = None) -> int:
    """Get-or-mint the lane row for (check_id, device_id, binding_desc),
    returning its id. Lane identity is OPAQUE and minted once, here -- never
    re-derived from names elsewhere (§8: "lane identity is opaque... crag
    never decides that two places are the same place").

    `binding_desc` defaults to the literal string "default" rather than NULL:
    SQLite's UNIQUE constraint treats every NULL as distinct, so two get-or-
    mint calls racing on a NULL binding_desc could each insert a fresh lane
    instead of sharing one -- a non-NULL default keeps the UNIQUE(check_id,
    device_id, binding_desc) index actually unique for the common case of one
    vantage per device."""
    binding_desc = (binding_desc or "").strip() or "default"
    row = conn.execute(
        "SELECT id FROM check_lanes WHERE check_id = ? AND device_id = ? AND binding_desc = ?",
        (check_id, device_id, binding_desc),
    ).fetchone()
    if row:
        return row["id"]
    now = _utcnow_iso()
    cur = conn.execute(
        "INSERT INTO check_lanes (check_id, device_id, binding_desc, created_at) "
        "VALUES (?, ?, ?, ?)",
        (check_id, device_id, binding_desc, now),
    )
    conn.commit()
    return cur.lastrowid


# ---------------------------------------------------------------------------
# Recording results -- APPEND-ONLY (THE-LOOP §8: "results are sequenced
# per lane"). Never an UPDATE: a result is measured once and kept forever.
# ---------------------------------------------------------------------------

def record_result(conn: sqlite3.Connection, check_id: int, lane_id: int,
                   result: Any, grade: str, receipt: Optional[dict] = None,
                   world: Optional[dict] = None, session: Optional[dict] = None) -> dict:
    """Append one result to one lane and return its derived state.

    `result` is a checks.CheckResult (or its .as_row() dict) from
    checks.run_check(). The STATE is derived here, from `result` and the
    lane's own previous row (checks.derive_state -- §5's six-state tree),
    never supplied by the caller: a state is a view over the ledger, not an
    input to it.

    `receipt`/`world`/`session` are the machine's OWN provenance -- extra
    receipt detail (e.g. a future harness-witnessed tool-call id), the repo
    snapshot, and the session/harness/answering-model triplet. The AGENT
    never supplies any of this (§8: "report takes no world, and no lane...
    content may be testimony, provenance never is") -- every call site in
    this codebase is crag's own executor or the daemon wiring it, not a bare
    agent-supplied string."""
    r = result.as_row() if hasattr(result, "as_row") else dict(result)
    prev = conn.execute(
        "SELECT outcome, reply FROM check_results WHERE check_lane_id = ? "
        "ORDER BY seq DESC LIMIT 1",
        (lane_id,),
    ).fetchone()
    state = checks.derive_state(r["outcome"], r.get("reply"), prev)
    seq = conn.execute(
        "SELECT COALESCE(MAX(seq), 0) + 1 AS n FROM check_results WHERE check_lane_id = ?",
        (lane_id,),
    ).fetchone()["n"]

    receipt_payload = {"read": r.get("receipt", ""), "reason": r.get("reason") or ""}
    if r.get("error"):
        receipt_payload["error"] = r["error"]
    if receipt:
        receipt_payload.update(receipt)

    world = world or {}
    session = session or {}
    now = _utcnow_iso()
    # `locations` rides in its OWN column, never folded into `reply` -- see
    # checks.py's CheckResult.locations / _line_match_reply. Proof of place,
    # stored beside proof of content, never compared: `derive_state` above
    # was given `r.get("reply")` only -- `state` is already decided by the
    # time this row is built, with no way for a location to have reached it.
    locations_json = json.dumps(r["locations"], sort_keys=True) if r.get("locations") else None
    conn.execute(
        """INSERT INTO check_results
             (check_lane_id, seq, outcome, reply, state, grade, receipt_json,
              world_commit, world_dirty, session_id, harness, answering_model,
              ran_at, duration_ms, locations_json)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)""",
        (lane_id, seq, r["outcome"], r.get("reply"), state, grade,
         json.dumps(receipt_payload, sort_keys=True),
         world.get("commit"), (1 if world.get("dirty") else 0) if "dirty" in world else None,
         session.get("session_id"), session.get("harness"), session.get("answering_model"),
         now, r.get("duration_ms"), locations_json),
    )
    conn.commit()
    return {"ok": True, "check_id": check_id, "lane_id": lane_id, "seq": seq,
            "state": state, "outcome": r["outcome"]}


# ---------------------------------------------------------------------------
# Reads
# ---------------------------------------------------------------------------

_RUNNABLE_COLS = ("id, insight_id, kind, spec_json, reads_json, host_scope, "
                  "trust, substrate_fp")


def _runnable(rows) -> list:
    """Shape check rows for the reader: parse the spec/reads, keep only what
    a run needs. `substrate_fp` rides along so a caller batching several rows
    can group them by substrate before executing (shared substrate_cache)."""
    out = []
    for r in rows:
        try:
            spec = json.loads(r["spec_json"])
        except Exception:
            spec = {}
        try:
            reads = json.loads(r["reads_json"]) if r["reads_json"] else []
        except Exception:
            reads = []
        out.append({"id": r["id"], "insight_id": r["insight_id"], "kind": r["kind"],
                    "spec": spec, "reads": reads, "host_scope": r["host_scope"],
                    "trust": r["trust"], "substrate_fp": r["substrate_fp"],
                    "local": reads_are_local(r["kind"], spec)})
    return out


def needs_the_agent_for_insight_ids(conn: sqlite3.Connection, insight_ids: list,
                                    limit: int = 20) -> list:
    """THE-LOOP §5's third non-observation state: a check whose kind crag
    structurally cannot answer itself -- `judged` needs a model key (§4);
    `command_output` crag never executes, imported or locally authored,
    structurally, not a trust policy (checks.run_check() refuses every one
    the same way).

    `pending_for_insight`/`for_insight_ids` above deliberately EXCLUDE this
    exact population from the refresh batch (`kind NOT IN ('judged',
    'command_output')`) -- correct, since crag cannot run them. But nothing
    else in the codebase surfaces this population anywhere: an agent
    recalling an insight that carries a live `judged`/`command_output`
    check would never learn the check exists at all, silently losing the
    boundary "needs the agent" is supposed to name (found 2026-08-28,
    rereading the frozen spec's six states against the live delivery path
    after the same reread caught attach/replaces non-atomicity).

    Returns one row per live (not retired) check of this kind across the
    given insights -- id/insight_id/label/kind/claim, enough for a caller
    to say "N checks need you" and let the agent decide whether to run
    them. Never runs anything itself; this is a read of what exists, not
    an attempt to answer.

    `limit` caps the result (default 20, matching the "bounded nag, never a
    growing backlog" discipline the rest of this delivery surface holds to
    -- for_insight_ids caps at 100 for the same reason). Found unbounded by
    verification: one insight carrying 26 judged checks produced 26 lines
    in every prompt that recalled it. This is a notice, not an inbox."""
    ids = [int(i) for i in (insight_ids or []) if i is not None]
    if not ids:
        return []
    placeholders = ",".join("?" for _ in ids)
    rows = conn.execute(
        f"""SELECT id, insight_id, label, kind, asks FROM checks
             WHERE insight_id IN ({placeholders})
               AND retired_at IS NULL
               AND kind IN ('judged', 'command_output')
             ORDER BY id ASC
             LIMIT ?""",
        tuple(ids) + (max(1, int(limit)),),
    ).fetchall()
    return [{"id": r["id"], "insight_id": r["insight_id"], "label": r["label"],
             "kind": r["kind"], "claim": r["asks"]} for r in rows]


def latest_for_insight_ids(conn: sqlite3.Connection, insight_ids: list,
                           device_id: Optional[str] = None, limit: int = 60) -> dict:
    """Batched, one-reply-per-check view for prompt-time delivery -- THE-LOOP
    §5's "a story is never rendered apart from its checks' latest replies",
    on the path that fires every turn.

    `for_insight` (below) is the drill-down for ONE insight: every lane,
    every check, recent history. This is deliberately smaller -- a caller
    juggling several just-surfaced insights at once, that needs exactly one
    reply per check, not a lane breakdown. Same underlying rows, same
    reply/previous_reply/locations/previous_locations shape `drain_notices`
    already uses; this reuses that shape rather than inventing a second one.

    Lane choice per check: `device_id`'s own lane when it has one (the
    vantage this call is actually standing in); otherwise the most recently
    answered lane, so a portable check answered only elsewhere still shows
    something, dated, rather than nothing.

    A LIVE CHECK WITH NO RESULT IN ANY LANE STILL EARNS ITS INSIGHT A KEY IN
    THE RETURNED DICT -- with an empty list. This is deliberate, and callers
    must not treat "key present, list empty" the same as "key absent": the
    key's presence answers "does this insight have live checks at all"
    (needed to tell "no evidence exists" apart from "evidence exists but
    isn't ready to show yet" -- an insight can genuinely have checks that
    have simply never been asked). An insight with ZERO live checks gets no
    key at all -- that is the "pure story, nothing to verify" case, a
    different thing again.

    Returns {insight_id: [item, ...]}, live checks only, capped at `limit`
    checks total across every insight passed in -- the same burst guard
    `for_insight_ids`/`needs_the_agent_for_insight_ids` apply, so a wide
    recall can never turn into an unbounded read here either."""
    ids = [int(i) for i in (insight_ids or []) if i is not None]
    if not ids:
        return {}
    placeholders = ",".join("?" for _ in ids)
    check_rows = conn.execute(
        f"""SELECT id, insight_id, label, kind, asks FROM checks
             WHERE insight_id IN ({placeholders})
               AND retired_at IS NULL
             ORDER BY id ASC
             LIMIT ?""",
        tuple(ids) + (max(1, int(limit)),),
    ).fetchall()

    out: dict = {}
    for c in check_rows:
        out.setdefault(c["insight_id"], [])
        lanes = conn.execute(
            "SELECT id, device_id FROM check_lanes WHERE check_id = ? ORDER BY id ASC",
            (c["id"],),
        ).fetchall()
        if not lanes:
            continue
        chosen = next((l for l in lanes if device_id and l["device_id"] == device_id), None)
        if chosen is None:
            best_ran_at = None
            for l in lanes:
                r = conn.execute(
                    "SELECT ran_at FROM check_results WHERE check_lane_id = ? "
                    "ORDER BY seq DESC LIMIT 1", (l["id"],),
                ).fetchone()
                if r and (best_ran_at is None or r["ran_at"] > best_ran_at):
                    chosen, best_ran_at = l, r["ran_at"]
        if chosen is None:
            continue
        latest = conn.execute(
            """SELECT seq, state, reply, locations_json, ran_at
                 FROM check_results WHERE check_lane_id = ?
                ORDER BY seq DESC LIMIT 1""",
            (chosen["id"],),
        ).fetchone()
        if not latest:
            continue
        prev = conn.execute(
            """SELECT reply, locations_json FROM check_results
                WHERE check_lane_id = ? AND seq < ?
               ORDER BY seq DESC LIMIT 1""",
            (chosen["id"], latest["seq"]),
        ).fetchone()
        item = {
            "id": c["id"], "insight_id": c["insight_id"], "label": c["label"],
            "kind": c["kind"], "state": latest["state"], "ran_at": latest["ran_at"],
            "data": {
                "asks": verbatim(c["asks"]),
                "reply": verbatim(latest["reply"]),
                "locations": (json.loads(latest["locations_json"])
                              if latest["locations_json"] else None),
                "previous_reply": verbatim(prev["reply"]) if prev else None,
                "previous_locations": (json.loads(prev["locations_json"])
                                       if prev and prev["locations_json"] else None),
            },
        }
        out.setdefault(c["insight_id"], []).append(item)
    return out


def pending_for_insight(conn: sqlite3.Connection, insight_id: int) -> list:
    """Live checks of one insight that crag can read itself, newest first —
    the birth-run's batch. `judged` is excluded (needs a model key, §4);
    `command_output` is excluded ENTIRELY, imported or locally authored —
    crag never executes a command a note supplied, structurally (§4/§11),
    not just an imported one (checks.run_check() refuses every
    command_output the same way regardless of trust; excluding it from the
    batch here means birth-run never even attempts it, rather than
    attempting and recording a silent not_on_this_machine)."""
    return _runnable(conn.execute(
        f"""SELECT {_RUNNABLE_COLS}
              FROM checks WHERE insight_id = ? AND retired_at IS NULL
                          AND kind NOT IN ('judged', 'command_output')
             ORDER BY id ASC""",
        (insight_id,),
    ).fetchall())


def for_insight_ids(conn: sqlite3.Connection, insight_ids: list,
                    limit: int = 100, device_id: Optional[str] = None,
                    include_remote: bool = False) -> list:
    """The access-triggered refresh selection: live, crag-readable checks of
    whichever insights were just surfaced (a recall hit, a drill-down).

    §5's refresh-on-delivery invariant: every check whose declared reads are
    ALL local refreshes unconditionally here -- NO age floor, on purpose.
    "Never handed to you stale" is a promise about EVERY delivery, not a
    rate-limited approximation of one; the old min_age_sec burst-collapse
    belonged to a design that treated re-reading as expensive verification
    work. Reading a file is not expensive.

    A check with any REMOTE declared read is included only when the caller
    passes `include_remote=True`. THE-LOOP names exactly two remote-cadence
    moments: session start and an explicit `recall` (§5) -- so `/recall`
    passes True, and a plain drill-down (GET /checks?insight_id=) passes
    False, leaving a remote check exactly as it was, carrying its age rather
    than pretending to have just asked again (§5's "three honest costs":
    someone else's latency, someone else's rate limit, someone else's audit
    log)."""
    ids = [int(i) for i in (insight_ids or []) if i is not None]
    if not ids:
        return []
    placeholders = ",".join("?" for _ in ids)
    sql = [f"SELECT {_RUNNABLE_COLS}",
           "  FROM checks",
           f" WHERE insight_id IN ({placeholders})",
           "   AND retired_at IS NULL",
           "   AND kind NOT IN ('judged', 'command_output')"]
    params: list = list(ids)
    if device_id:
        sql.append("   AND (host_scope = 'portable' OR host_scope = ?)")
        params.append(f"device:{device_id}")
    sql.append(" ORDER BY id ASC LIMIT ?")
    params.append(int(limit))
    rows = _runnable(conn.execute("\n".join(sql), tuple(params)).fetchall())
    if include_remote:
        return rows
    return [r for r in rows if r["local"]]


# ---------------------------------------------------------------------------
# The git trigger's selection (THE-LOOP §5, build item 4 -- db/change_feed.py
# supplies WHAT MOVED; this answers WHICH CHECKS CARE). "git names what
# moved... crag then considers only the checks that involve it, never the
# whole ledger" -- unlike for_insight_ids/pending_for_insight above (scoped
# to one insight's checks, because an access trigger touches a note),
# this is scoped by PATH across every insight, because git names files, not
# notes. Both lookups below are substrate_fp-indexed (idx_checks_substrate),
# never a scan of every live check.
# ---------------------------------------------------------------------------

def _norm_fp_path(p: str) -> str:
    """Forward-slash normalization, nothing else -- deliberately mirrors
    checks._norm_path byte for byte (kept as a small local copy rather than
    reaching into that module's private helper, so this file's own contract
    does not silently drift if checks.py's ever changes shape). substrate_fp
    was stamped with EXACTLY that normalization at authoring time, so a path
    built here has to go through the identical transform to ever compare
    equal to one."""
    try:
        return str(Path(p)).replace("\\", "/")
    except Exception:
        return p


def _resolve_read_entry(entry: str, root: Path) -> str:
    """One check's declared read-surface entry, resolved against `root`
    exactly the way checks.py's own `_resolve_path` resolves it AT READ TIME
    (absolute stays as-is; relative resolves against the project root) -- so
    a check authored with a relative path and a changed-file path git
    reports (also repo-relative, see db/change_feed.py) compare on the same
    footing regardless of how the check happened to be authored."""
    if not entry:
        return ""
    try:
        p = Path(entry)
        resolved = p if p.is_absolute() else (root / entry)
        return _norm_fp_path(str(resolved))
    except Exception:
        return ""


def for_changed_paths(conn: sqlite3.Connection, repo_root: Any, project: Optional[str],
                      changed_paths: list, device_id: Optional[str] = None,
                      limit: int = 100) -> list:
    """Live, crag-readable checks whose declared read surface names one of
    `changed_paths` (repo-root-relative, git's own native form -- see
    db/change_feed.changed_since) inside `repo_root`.

    Two substrate_fp-indexed lookups, never a scan of every live check:

      1. file_contains / config_key -- substrate_fp IS the read surface for
         these two kinds. A check authored since db/repo_identity.py landed
         carries the DECOMPOSED form ("file:<anchor>:<relative>"), which
         this repo's own anchor plus each changed path (already
         repo-relative) reproduces exactly -- an exact match, not a guess,
         and it needs no project guard: two different repositories compute
         different anchors by construction, so a same-named relative file
         in each can never collide here. A check authored before that, or
         on a file outside any git repository, still carries the FUSED
         form ("file:<path-as-authored>"), tried in both the absolute form
         (each changed path resolved against `repo_root`) and the bare
         repo-relative form git already reports -- kept ONLY when that
         check's own declared `project` is THIS exact project, since the
         fused form carries no project qualifier of its own and two
         unrelated repos can otherwise share a relative path like
         "README.md". The decomposed form is tried first; a check only
         falls through to the fused-form guard when its own substrate_fp
         predates decomposition.

      2. git_history -- substrate_fp is REPO-level ("git:<anchor>",
         "git:<repo>", or "git:project:<slug>"), never path-level:
         `_derive_reads` appends an optional narrowing `path` to `reads`,
         not to the substrate fingerprint. So this lookup first narrows to
         the live git_history checks ABOUT THIS REPO (still index-backed,
         still bounded, just not path-selective yet), then tests each
         one's own declared `reads[1:]` (`reads[0]` is always the
         repo/project reference itself, never a bare path -- see
         `_derive_reads`) against `changed_paths` in Python. DELIBERATE
         SCOPE NOTE: a git_history check with NO `path` narrowing has
         nothing in `reads[1:]` to test and is therefore never selected
         here just because *some* file in its repo moved -- deciding that
         would mean deciding whether a NEW COMMIT landed (a `git
         log`-mode check's actual dependency), a different question this
         build item does not answer. Such a check is unaffected: it keeps
         refreshing exactly as it always has, on access to its own insight
         via for_insight_ids/pending_for_insight above. Picked
         deliberately conservative, per THE-LOOP's own guidance for an
         unsettled design point -- report less, state only what can be
         proven, never a manufactured match.

    `device_id` applies the SAME host_scope filter for_insight_ids does
    (a check authored `device:X` never selects on a different device)."""
    if not changed_paths:
        return []
    try:
        root = Path(repo_root)
    except Exception:
        return []

    changed_abs: set = set()
    changed_rel: set = set()
    for rel in changed_paths:
        rel_n = _norm_fp_path(rel)
        if not rel_n:
            continue
        changed_rel.add(rel_n)
        try:
            changed_abs.add(_norm_fp_path(str(root / rel)))
        except Exception:
            pass
    if not changed_abs and not changed_rel:
        return []

    try:
        anchor = repo_identity.anchor_for(root)
    except Exception:
        anchor = None

    scope_sql = ""
    scope_params: list = []
    if device_id:
        scope_sql = " AND (host_scope = 'portable' OR host_scope = ?)"
        scope_params = [f"device:{device_id}"]

    lim = max(1, int(limit))
    out: list = []
    seen_ids: set = set()

    # -- 1. file_contains / config_key, substrate_fp indexed ---------------
    fp_fused = {f"file:{p}" for p in (changed_abs | changed_rel)}
    fp_decomposed = {f"file:{anchor}:{rel}" for rel in changed_rel} if anchor else set()
    fp_candidates = fp_fused | fp_decomposed
    if fp_candidates:
        placeholders = ",".join("?" for _ in fp_candidates)
        rows = conn.execute(
            f"SELECT {_RUNNABLE_COLS} FROM checks "
            f"WHERE retired_at IS NULL AND kind IN ('file_contains','config_key') "
            f"AND substrate_fp IN ({placeholders}){scope_sql} "
            f"ORDER BY id ASC LIMIT ?",
            tuple(fp_candidates) + tuple(scope_params) + (lim,),
        ).fetchall()
        for row in _runnable(rows):
            fp = row["substrate_fp"] or ""
            if fp in fp_decomposed:
                pass  # exact (anchor, relative) match -- the repository
                      # already told two projects apart, nothing to guess
            else:
                # OLD fused form -- the permanent fallback for a check
                # authored before decomposition, or on a file outside any
                # git repository.
                path_field = fp[len("file:"):] if fp.startswith("file:") else ""
                if path_field in changed_abs:
                    pass  # absolute form: self-describing, no project check needed
                elif path_field in changed_rel:
                    # A bare relative form can only be trusted within the
                    # SAME project it was authored for -- see docstring above.
                    if not project or row["spec"].get("project") != project:
                        continue
                else:
                    continue
            if row["id"] not in seen_ids:
                seen_ids.add(row["id"])
                out.append(row)

    # -- 2. git_history, narrowed to THIS repo, then path-tested in Python -
    git_fps = {f"git:{_norm_fp_path(str(root))}"}
    if project:
        git_fps.add(f"git:project:{project}")
    if anchor:
        git_fps.add(f"git:{anchor}")
    placeholders2 = ",".join("?" for _ in git_fps)
    rows2 = conn.execute(
        f"SELECT {_RUNNABLE_COLS} FROM checks "
        f"WHERE retired_at IS NULL AND kind = 'git_history' "
        f"AND substrate_fp IN ({placeholders2}){scope_sql} "
        f"ORDER BY id ASC LIMIT ?",
        tuple(git_fps) + tuple(scope_params) + (lim,),
    ).fetchall()
    for row in _runnable(rows2):
        narrowing = (row["reads"] or [])[1:]  # reads[0] is the repo/project reference
        if any(_resolve_read_entry(e, root) in changed_abs for e in narrowing):
            if row["id"] not in seen_ids:
                seen_ids.add(row["id"])
                out.append(row)

    return out[:lim]


def for_insight(conn: sqlite3.Connection, insight_id: int,
                with_history: bool = True) -> dict:
    """Drill-down: one insight's live checks, each with its latest result per
    lane plus recent history. Speaks coverage, never passing/failing (§3:
    crag never concludes) — an insight with no checks is "no-check", not
    "unverified"; story is first-class and simply never presented as
    confirmed."""
    rows = conn.execute(
        "SELECT * FROM checks WHERE insight_id = ? AND retired_at IS NULL ORDER BY id ASC",
        (insight_id,),
    ).fetchall()
    items = []
    for r in rows:
        try:
            reads = json.loads(r["reads_json"]) if r["reads_json"] else []
        except Exception:
            reads = []
        lanes = conn.execute(
            "SELECT id, device_id, binding_desc, created_at FROM check_lanes "
            "WHERE check_id = ? ORDER BY id ASC",
            (r["id"],),
        ).fetchall()
        lane_items = []
        for lane in lanes:
            latest = conn.execute(
                """SELECT seq, outcome, reply, state, grade, ran_at, duration_ms
                     FROM check_results WHERE check_lane_id = ?
                    ORDER BY seq DESC LIMIT 1""",
                (lane["id"],),
            ).fetchone()
            lane_item: dict = {
                "lane_id": lane["id"], "device_id": lane["device_id"],
                "binding_desc": lane["binding_desc"], "latest": None,
            }
            if latest:
                lane_item["latest"] = {
                    "seq": latest["seq"], "outcome": latest["outcome"],
                    "state": latest["state"], "grade": latest["grade"],
                    "ran_at": latest["ran_at"], "duration_ms": latest["duration_ms"],
                    "data": {"reply": verbatim(latest["reply"])},
                }
                if with_history:
                    hist = conn.execute(
                        """SELECT seq, outcome, state, grade, ran_at, reply
                             FROM check_results WHERE check_lane_id = ?
                            ORDER BY seq DESC LIMIT 20""",
                        (lane["id"],),
                    ).fetchall()
                    lane_item["history"] = [{
                        "seq": h["seq"], "outcome": h["outcome"], "state": h["state"],
                        "grade": h["grade"], "ran_at": h["ran_at"],
                        "data": {"reply": verbatim(h["reply"])},
                    } for h in hist]
            lane_items.append(lane_item)
        items.append({
            "id": r["id"], "label": r["label"], "kind": r["kind"],
            "reads": reads, "host_scope": r["host_scope"], "trust": r["trust"],
            "proposition_fp": r["proposition_fp"],
            "data": {"asks": verbatim(r["asks"]), "spec": verbatim(r["spec_json"])},
            "lanes": lane_items,
        })
    return {
        "insight_id": insight_id,
        # An insight with no checks is not "unverified" — it is story, and
        # story is first-class. It is simply never presented as confirmed.
        "coverage": "no-check" if not items else "checked",
        "checks": items,
        "count": len(items),
    }


# ---------------------------------------------------------------------------
# The mailbox -- delivery of `different` results, and ONLY `different` (§5's
# states table: baseline/same/gone/not_on_this_machine are silent — "this is
# the promise being kept"). `delivered_at` lives on check_results itself
# (migration 047) rather than a queue table: a queue can disagree with the
# rows it describes, a derived view cannot.
# ---------------------------------------------------------------------------

def drain_notices(conn: sqlite3.Connection, limit: int = 20,
                  mark: bool = True, device_id: Optional[str] = None,
                  binding_desc: Optional[str] = None) -> dict:
    """Undelivered `different` results, oldest first, scoped to the STANDING
    lane when the caller names one (THE-LOOP §8 build item 2).

    §8: "Delivery renders from the lane you are standing in... Your own
    other lanes are refreshed first where this machine can reach them; a
    teammate's lane renders as recorded, labelled as theirs and dated,
    because their vantage was never yours to refresh." A `different` result
    recorded in a lane this drain does not own -- a teammate's device (via
    team-ledger replication, §10) most concretely -- is a real and valuable
    signal, never wrong to have happened, but it was not observed from here:
    this drain must not silently mark it delivered on that lane's behalf,
    and must not hand it to an agent standing somewhere else as if it were
    local.

    `device_id` / `binding_desc` name the standing lane the caller is
    draining on behalf of:
      - both omitted (the pre-item-2 default) -- unscoped, across every
        lane. Back-compatible with every caller that predates a standing-
        lane concept (existing tests, and any surface not yet threaded
        through).
      - `device_id` only -- scoped to THIS device's own lanes (every
        worktree/clone/connection on it), excluding every OTHER device's.
        This is what the daemon's own `/notices` mailbox passes: THE-LOOP
        treats a device's own other lanes as reachable and deliverable
        together ("this machine can reach them"), so a device-wide poll
        does not need to pick one worktree over another -- it just must
        never silently drain a device it is not.
      - both -- scoped to exactly the one (device_id, binding_desc) lane,
        the precise vantage THE-LOOP's "delivery renders from the lane you
        are standing in" describes. No production caller passes both yet
        (nothing today carries a per-request project/worktree context this
        deep); this is the shape a future project-scoped notices call would
        use.
    A result excluded by this scope is left exactly as it was:
    `delivered_at` stays NULL, so a later drain scoped to ITS lane still
    finds it, and a cross-lane reader (aggregates.py's rollup, §1 of this
    build) still sees it as `different` — it is simply never mailed to a
    caller standing somewhere else.

    Called on the way out of a tool result: whatever a birth-run or an
    access-triggered refresh has finished by then rides along with whatever
    the agent asked for next. No budget is imposed on a read and no call
    ever waits for one."""
    where = ["cr.delivered_at IS NULL", "cr.state = 'different'"]
    params: list = []
    if device_id:
        where.append("cl.device_id = ?")
        params.append(device_id)
        if binding_desc:
            where.append("cl.binding_desc = ?")
            params.append(binding_desc)
    rows = conn.execute(
        f"""SELECT cr.id, cr.check_lane_id, cr.seq, cr.reply, cr.state, cr.grade,
                  cr.ran_at, cr.locations_json, cl.check_id, cl.device_id, cl.binding_desc,
                  c.insight_id, c.label, c.kind, c.asks
             FROM check_results cr
             JOIN check_lanes cl ON cl.id = cr.check_lane_id
             JOIN checks c ON c.id = cl.check_id
            WHERE {' AND '.join(where)}
            ORDER BY cr.ran_at ASC, cr.id ASC
            LIMIT ?""",
        (*params, limit),
    ).fetchall()
    if not rows:
        return {}

    items = []
    for r in rows:
        prev = conn.execute(
            """SELECT reply, locations_json FROM check_results
                WHERE check_lane_id = ? AND seq < ?
                ORDER BY seq DESC LIMIT 1""",
            (r["check_lane_id"], r["seq"]),
        ).fetchone()
        # `locations` rides beside `reply`/`previous_reply`, never inside
        # either -- proof of place is a receipt on the proof of content, and
        # the agent deciding what a diff means (Rule 1) is better served
        # knowing WHERE to look than not, as long as it can never be
        # mistaken for part of what changed. Absent for outcomes/kinds that
        # never had a location (config_key, port, http; git_history's log
        # mode) -- None there, exactly as stored.
        locations = json.loads(r["locations_json"]) if r["locations_json"] else None
        prev_locations = (json.loads(prev["locations_json"])
                          if prev and prev["locations_json"] else None)
        items.append({
            "check_id": r["check_id"],
            "insight_id": r["insight_id"],
            "lane_id": r["check_lane_id"],
            "lane": {"device_id": r["device_id"], "binding_desc": r["binding_desc"]},
            "label": r["label"],
            "kind": r["kind"],
            "state": r["state"],
            "grade": r["grade"],
            "ran_at": r["ran_at"],
            "data": {
                "asks": verbatim(r["asks"]),
                "reply": verbatim(r["reply"]),
                "locations": locations,
                "previous_reply": verbatim(prev["reply"] if prev else None),
                "previous_locations": prev_locations,
            },
        })

    if mark:
        now = _utcnow_iso()
        conn.executemany(
            "UPDATE check_results SET delivered_at = ? WHERE id = ?",
            [(now, r["id"]) for r in rows],
        )
        conn.commit()

    return {"summary": {"different": len(items)}, "items": items}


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
    not offered at all (it would come back not_on_this_machine), and a
    proposal that cannot state a criterion is offered with an explicit `needs`
    hole rather than a criterion invented by the machine. An existence-only
    check that proves nothing about what the file SAYS is the exact no-op that
    made 76% of the legacy corpus worthless (§3) -- and there is no `expect`
    field to draft any more anyway: a check records what came back, never a
    declared expectation (§3, "results, not verdicts")."""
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
        logger.debug("checks_store.propose_for_content: entity extraction failed: %s", exc)
        entities = []

    paths = [e["entity"] for e in entities if e["entity_type"] == "path" and _path_exists(e["entity"])]
    symbols = [e["entity"] for e in entities if e["entity_type"] in ("env_var", "classname", "service")]
    ports = [e["entity"] for e in entities if e["entity_type"] == "port"]
    ips = [e["entity"] for e in entities if e["entity_type"] == "ip"]

    def _file_fp(p: str) -> str:
        return "file:" + str(Path(p)).replace("\\", "/")

    # A path AND a symbol in the same insight is the strongest free draft
    # available: both sides of the question are already named.
    for p in paths[:2]:
        for s in symbols[:2]:
            add("file_contains",
                {"path": p, "pattern": s, "mode": "substring"},
                _file_fp(p),
                f"the insight names both a file and the symbol {s!r} — this check records "
                f"whether the symbol is still there, and surfaces `different` the day it moves")

    for p in paths[:2]:
        add("file_contains",
            {"path": p, "pattern": None, "mode": "substring"},
            _file_fp(p),
            "the insight names this file but nothing that would prove what it says — supply the "
            "line or contract that carries the claim (an existence-only check reads whatever the "
            "file contains, which observes nothing specific)",
            needs=["pattern"])

    for prt in ports[:2]:
        host = ips[0] if ips else "127.0.0.1"
        add("port", {"host": host, "port": int(prt)},
            f"port:{host.lower()}:{prt}",
            f"the insight names port {prt} — this check records whether something is still "
            f"listening there")

    for m in _URL_RE.finditer(content):
        url = m.group(0).rstrip(".,;:)")
        add("http", {"url": url}, f"http:GET {url}",
            "the insight names a URL — this check records what the endpoint answers")
        break

    return out[:MAX_PROPOSALS]
