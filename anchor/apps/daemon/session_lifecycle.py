"""Deterministic session lifecycle — the P0 market wedge (design law 1-2).

"Invisible in, receipt out." A session's context-load and end-capture are
HTTP METHODS invoked by deterministic harness hooks (SessionStart / SessionEnd
command shims → the `crag` CLI → these routes), never a skill the agent must
remember. The invariant: capture and context-load must not depend on the agent
choosing to call something. Prompts suggest; hooks enforce.

Two endpoints, both thin and fast:

  GET  /session/start?project=  → ONE composed context payload the harness
       injects at session start: overview (reused from aggregates), the top
       few true-t2-ish inbox items ("needs you"), a stale-rules count, and the
       newest session diary row. REUSES aggregates.build_overview /
       build_inbox — no duplicated queries.

  POST /session/end  {project?, session_id?, summary?} → records a session-end
       marker in the `sessions` diary table (if its schema fits; else no-op)
       and returns the payoff numbers (captured/verified/promoted today, reused
       from aggregates._today_activity). FAST (<300 ms): no LLM, no embedding.

Design invariants (mirror aggregates.py EXACTLY):
- Pure builders take an open sqlite connection and return plain dicts.
- FAIL-SOFT: a missing table or unmigrated DB yields empty/degraded data, never
  a 500. The end-capture path in particular is fail-open — a hook must never
  break the user's session.
- NO NEW VERDICT LOGIC: everything verification-related is reused from
  aggregates (THE-LOOP v2's assertions model). One source of truth.

The daemon owns HTTP concerns (executor offload); this module owns the data.
`router` is mounted by engine_daemon.py right after the aggregates router.
"""
from __future__ import annotations

import asyncio
import contextlib
import logging
from datetime import datetime, timezone
from typing import Optional

from fastapi import APIRouter
from pydantic import BaseModel

logger = logging.getLogger("crag-anchor")

# Injected at import-mount time by engine_daemon.py via bind(). We also lean on
# the already-bound aggregates module (bound one line earlier in the daemon) so
# there is exactly one definition of overview / inbox / today-activity.
_get_db = None
_table_exists = None
_aggregates = None

# THE-LOOP §5/§13 item 4 -- the git change feed's daemon wiring. All optional:
# a caller that binds only the four params above (an older wiring, or a test
# harness exercising just overview/inbox/end-capture) simply never gets a
# change_feed block -- build_session_start degrades to the pre-item-4 payload
# shape rather than raising. See _reconcile_git_changes below.
_checks = None
_checks_store = None
_change_feed = None
_lane_identity = None
_project_roots = None
_exec_context_fn = None      # Callable[[conn], checks.ExecContext]
_device_id_fn = None         # Callable[[], Optional[str]]
_lane_binding_fn = None      # Callable[[ExecContext, spec: dict], str] -- see
                              # engine_daemon.py's _lane_binding_for_spec; reused
                              # as-is so a check refreshed HERE lands in the
                              # exact same lane its every other refresh path uses.
_claim_check_id_fn = None    # Callable[[int], ContextManager[bool]] -- see
                              # engine_daemon.py's _claim_check_id: the SAME
                              # in-flight guard _run_and_record_batch uses,
                              # reused so this loop cannot race a concurrent
                              # batch refresh (or another concurrent call to
                              # THIS reconciliation) for the same check id.
                              # Optional like the rest of this family: unbound
                              # means unclaimed, single-caller-only semantics
                              # -- correct for a test harness, not for the
                              # live daemon (see engine_daemon.py wiring).


def bind(*, get_db, table_exists, aggregates,
         checks=None, checks_store=None, change_feed=None,
         lane_identity=None, project_roots=None,
         exec_context=None, device_id=None, lane_binding_for_spec=None,
         claim_check_id=None) -> None:
    """Wire the daemon's DB accessors + the bound aggregates module in.

    Called once at startup, AFTER aggregates.bind(), so build_overview /
    build_inbox / _today_activity are ready to reuse.

    The eight `checks`/`change_feed`-family kwargs are the git trigger's
    dependencies (THE-LOOP §13 item 4) -- optional, so binding without them
    (an older engine_daemon.py wiring, or a test harness) still works exactly
    as it did before this build item, minus the change_feed block."""
    global _get_db, _table_exists, _aggregates
    global _checks, _checks_store, _change_feed, _lane_identity, _project_roots
    global _exec_context_fn, _device_id_fn, _lane_binding_fn, _claim_check_id_fn
    _get_db = get_db
    _table_exists = table_exists
    _aggregates = aggregates
    _checks = checks
    _checks_store = checks_store
    _change_feed = change_feed
    _lane_identity = lane_identity
    _project_roots = project_roots
    _exec_context_fn = exec_context
    _device_id_fn = device_id
    _lane_binding_fn = lane_binding_for_spec
    _claim_check_id_fn = claim_check_id


router = APIRouter()


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


# ----------------------------------------------------------------------------
# Pure builders — take a connection, return a dict. Unit-tested in isolation.
# ----------------------------------------------------------------------------

def build_session_start(conn, project: Optional[str] = None) -> dict:
    """The context payload injected at session start. ONE composed round-trip:
      - overview: the full cockpit aggregate (counts, assertion verification,
        red-list size, today's activity)
      - needs_you_top: the first 3 true-t2-ish inbox items (human-decision
        surface), each self-describing (title + why) so the harness can render
        them as plain markdown
      - rules_stale_count: how many compiled rules have drifted evidence
      - last_session: the newest diary row, if the sessions table is present
    Reuses aggregates.build_overview / build_inbox — never re-queries."""
    overview = _aggregates.build_overview(conn, project)
    inbox = _aggregates.build_inbox(conn, project, limit=50)
    items = inbox.get("items", [])

    # "true-t2-ish": the items that genuinely await a human. A red (failing)
    # assertion ranks first — THE-LOOP v2's red list is the thing that blocks
    # trust in the loop itself — then human-required dispositions, then
    # everything else.
    def _rank(i: dict) -> int:
        k = i.get("kind")
        if k == "red_assertion":
            return 0
        if k == "t2_disposition":
            return 1
        if k == "t1_disposition":
            return 2
        return 3

    ranked = sorted(items, key=_rank)
    needs_you_top = [
        {"id": i.get("id"), "kind": i.get("kind"), "title": i.get("title"),
         "why": i.get("why")}
        for i in ranked[:3]
    ]

    rules_stale_count = sum(
        1 for i in items if i.get("kind") == "stale_rule"
    )

    return {
        "overview": overview,
        "needs_you_top": needs_you_top,
        "needs_you_total": inbox.get("total", 0),
        "rules_stale_count": rules_stale_count,
        "last_session": _last_session(conn, project),
        "change_feed": _reconcile_git_changes(conn, project),
        "generated_at": _now_iso(),
    }


# THE-LOOP §5's git trigger + §13 build order item 4 -- "git names what moved
# since crag last looked... crag then considers only the checks that involve
# it, never the whole ledger" / "git says what MIGHT have changed; asking
# again says what DID." Session-start delivery is the ONE place this fires
# (Rule 2: nothing runs between sessions, no watcher, no timer -- the
# watermark in db/change_feed.py advances ONLY as a side effect of THIS call).
_EMPTY_CHANGE_FEED = {"files_moved": 0, "checks_asked": 0, "same": 0, "different": 0, "items": []}


def _reconcile_git_changes(conn, project: Optional[str]) -> dict:
    """git's half ("what moved") plus a re-ask of exactly the checks that
    might care ("what did") -- see db/change_feed.py's module docstring for
    the full split. Never raises; degrades to `_EMPTY_CHANGE_FEED` (never a
    partially-filled or misleading payload) whenever this call cannot
    honestly answer:

      - the git-feed dependencies were never bound (an older wiring, or a
        test harness exercising only overview/inbox) -- there is nothing
        wrong with that caller, this feature simply is not part of its
        contract;
      - no `project` was given, or the project has no root resolvable on
        THIS device (§5's reachability-before-existence: "a repo you do not
        have can never make a claim false here", and equally, a repo
        nobody asked about produces no feed -- silently, never an error);
      - the resolved root is not a git repository, or git is not installed
        here (db/change_feed.changed_since already degrades to this the
        same way; this function does not re-detect it separately).

    The lane the watermark is keyed by (`lane_identity.lane_binding(root)`,
    THE-LOOP §8 build item 2) is a DIFFERENT axis from the lane each
    refreshed CHECK is recorded under (`_lane_binding_fn`, keyed off that
    check's own declared `project`, defaulting to the "local" fallback every
    other refresh path already uses) -- the watermark names "this checkout",
    a check's own lane names "this vantage on that one question". Reusing
    `_lane_binding_fn` here (rather than inventing a new binding scheme) is
    what keeps a check refreshed by this path landing in the SAME lane its
    normal access-triggered refresh already writes into, so the same/
    different comparison stays continuous regardless of which trigger fired
    it."""
    if not (_change_feed and _checks and _checks_store and _lane_identity
            and _project_roots and _exec_context_fn and _device_id_fn and _lane_binding_fn):
        return dict(_EMPTY_CHANGE_FEED)
    if not project:
        return dict(_EMPTY_CHANGE_FEED)

    try:
        root = _project_roots.resolve_root(conn, project)
    except Exception as exc:
        logger.debug("change feed: resolve_root(%s) failed: %s", project, exc)
        root = None
    if root is None:
        return dict(_EMPTY_CHANGE_FEED)

    lane_id = _lane_identity.lane_binding(root)
    watermark = _change_feed.get_watermark(conn, lane_id)
    since = watermark["commit"] if watermark else None
    changed, head = _change_feed.changed_since(root, since)
    if head is None:
        # Not a reachable git repo on this device right now (or git itself is
        # missing) -- no feed, silently, same as an unresolvable project root
        # above. Nothing to advance the watermark to, either.
        return dict(_EMPTY_CHANGE_FEED)

    # The watermark advances on every reconciliation that observed a real
    # HEAD, whether or not anything happened to intersect a check this time.
    # Skipping the write on a quiet session would leave the NEXT session
    # diffing against a commit from two sessions ago instead of one --
    # silently growing the comparison window instead of naming it, the exact
    # kind of "nothing runs between sessions, so THIS is the only chance"
    # gap Rule 2 exists to close.
    _change_feed.set_watermark(conn, lane_id, head, repo_path=str(root))

    if not changed:
        return dict(_EMPTY_CHANGE_FEED)

    try:
        rows = _checks_store.for_changed_paths(conn, root, project, changed,
                                               device_id=_device_id_fn())
    except Exception as exc:
        logger.warning("change feed: for_changed_paths failed: %s", exc)
        return {**_EMPTY_CHANGE_FEED, "files_moved": len(changed)}
    if not rows:
        return {**_EMPTY_CHANGE_FEED, "files_moved": len(changed)}

    ctx = _exec_context_fn(conn)
    device_id = _device_id_fn() or "unknown"
    same = different = asked = 0
    items: list = []
    for row in rows:
        # Same in-flight claim `_run_and_record_batch` uses for a batch
        # refresh (engine_daemon.py's `_claim_check_id`) -- WITHOUT it, this
        # loop and a concurrent one (another `/session/start`, or an
        # unrelated access-triggered refresh) can both select the same check
        # at the same instant and both try to record a result, racing
        # `record_result`'s `(check_lane_id, seq)` sequencing. Found live
        # (2026-08-29): 8 concurrent session-starts for one project produced
        # a UNIQUE-constraint failure on the loser, silently under-reporting
        # that request's tally by exactly the checks two requests both
        # grabbed. Unbound (`_claim_check_id_fn is None`, an older wiring or
        # a test harness) falls back to "always claimed" -- correct for a
        # single-caller context, not a guarantee for the live daemon.
        claim = (_claim_check_id_fn(row["id"]) if _claim_check_id_fn
                else contextlib.nullcontext(True))
        with claim as claimed:
            if not claimed:
                continue
            try:
                res = _checks.run_check(row["kind"], row["spec"], ctx,
                                        row["host_scope"], row["trust"])
                binding = _lane_binding_fn(ctx, row["spec"])
                lane_row_id = _checks_store.lane_for(conn, row["id"], device_id, binding)
                recorded = _checks_store.record_result(conn, row["id"], lane_row_id, res,
                                                        grade="measured")
            except Exception as exc:
                logger.warning("change feed: check #%s failed: %s", row.get("id"), exc)
                continue
            asked += 1
            state = recorded.get("state")
            if state == "same":
                same += 1
            elif state == "different":
                different += 1
                items.append({
                    "check_id": row["id"], "insight_id": row.get("insight_id"),
                    "kind": row["kind"], "reply": res.reply,
                })
            # baseline/gone/not_on_this_machine stay silent here too (THE-LOOP
            # §5's states table) -- this tally counts only the two occasions
            # the delivery line names: "N same · M different".

    # `asked`, not `len(rows)`: a row this loop lost the claim race on, or
    # whose read genuinely failed, was never asked BY THIS CALL -- exactly
    # `_run_and_record_batch`'s own "skipped rows are not counted" contract
    # (see its docstring), kept consistent here for the same reason.
    return {"files_moved": len(changed), "checks_asked": asked,
            "same": same, "different": different, "items": items}


def _last_session(conn, project: Optional[str]) -> Optional[dict]:
    """Newest row of the `sessions` diary table (if present). Fail-soft: absent
    table → None. We select a compact, stable subset the harness can render."""
    if not _table_exists(conn, "sessions"):
        return None
    where = ""
    params: list = []
    if project:
        where = "WHERE project = ?"
        params.append(project)
    row = conn.execute(
        "SELECT id, project, date, accomplished, next_steps, problems, created_at "
        f"FROM sessions {where} ORDER BY COALESCE(created_at, date) DESC, id DESC LIMIT 1",
        params,
    ).fetchone()
    if not row:
        return None
    d = dict(row)
    return {
        "id": d.get("id"),
        "project": d.get("project"),
        "date": d.get("date"),
        "accomplished": d.get("accomplished"),
        "next_steps": d.get("next_steps"),
        "problems": d.get("problems"),
        "created_at": d.get("created_at"),
    }


def build_session_end(conn, project: Optional[str] = None,
                      session_id: Optional[str] = None,
                      summary: Optional[str] = None) -> dict:
    """Record a session-end marker (best-effort) and return the payoff numbers.

    The marker is a lightweight row in the `sessions` diary table so `crag why`
    / the console Sessions surface can show that a session closed. If the table
    is absent or its schema doesn't fit, we skip the INSERT (no-op) but STILL
    return the payoff — the receipt is the point, persistence is a bonus.

    FAST + fail-open: no LLM, no embedding, and any INSERT error is swallowed
    (recorded=False) rather than propagated. A hook must never break a session.
    """
    today = _aggregates._today_activity(conn, project)
    recorded = _record_end_marker(conn, project, session_id, summary)
    return {
        "recorded": recorded,
        "captured_today": today.get("captured", 0),
        "verified_today": today.get("verified", 0),
        "promoted_today": today.get("promoted", 0),
        "generated_at": _now_iso(),
    }


def _record_end_marker(conn, project: Optional[str], session_id: Optional[str],
                       summary: Optional[str]) -> bool:
    """UPSERT the ONE canonical session row, keyed by session_uuid.

    The sessions table historically fragmented (88% NULL-uuid rows, up to 13
    rows/day) because every writer blind-INSERTed. The rule now:
    - session_id present → UPSERT: enrich the existing uuid row (fill
      `accomplished` only if empty — never clobber a richer diary entry),
      else create it. ONE row per real session, whoever writes first.
    - no session_id but an explicit summary → deliberate manual record: INSERT
      (legacy diary behavior, uuid-less by user intent).
    - neither → DO NOT WRITE. A blind "session ended" marker is fragmentation
      noise; the payoff numbers still return.

    Returns True only when a row was written/updated. Fail-open on any error.
    """
    if not _table_exists(conn, "sessions"):
        return False
    if not session_id and not summary:
        return False
    proj = project or "unknown"
    day = datetime.now(timezone.utc).strftime("%Y-%m-%d")
    try:
        if session_id:
            row = conn.execute(
                "SELECT id, accomplished FROM sessions WHERE session_uuid = ?",
                (session_id,),
            ).fetchone()
            if row is not None:
                if summary and not row["accomplished"]:
                    conn.execute(
                        "UPDATE sessions SET accomplished = ?, "
                        "auto_captured_at = ? WHERE id = ?",
                        (summary, _now_iso(), row["id"]),
                    )
                else:
                    conn.execute(
                        "UPDATE sessions SET auto_captured_at = ? WHERE id = ?",
                        (_now_iso(), row["id"]),
                    )
                conn.commit()
                return True
        conn.execute(
            "INSERT INTO sessions (project, date, accomplished, session_uuid, "
            "auto_captured_at, created_at) VALUES (?,?,?,?,?,?)",
            (proj, day, summary or "session-end (auto-captured by hook)",
             session_id, _now_iso(), _now_iso()),
        )
        conn.commit()
        return True
    except Exception:
        # Fail-open: schema mismatch on an older DB, locked WAL, etc. The
        # receipt (payoff numbers) is what the user sees — persistence is a
        # non-blocking bonus.
        try:
            conn.rollback()
        except Exception:
            pass
        return False


# ----------------------------------------------------------------------------
# HTTP surface — thin async wrappers. DB work offloaded to a thread; the conn is
# opened INSIDE the executor (sqlite check_same_thread), matching aggregates.py.
# ----------------------------------------------------------------------------

async def _run(fn, *args):
    def _work():
        conn = _get_db()
        try:
            return fn(conn, *args)
        finally:
            conn.close()

    return await asyncio.get_event_loop().run_in_executor(None, _work)


@router.get("/session/start")
async def session_start(project: Optional[str] = None):
    return {"ok": True, **await _run(build_session_start, project)}


class SessionEndBody(BaseModel):
    project: Optional[str] = None
    session_id: Optional[str] = None
    summary: Optional[str] = None


@router.post("/session/end")
async def session_end(body: Optional[SessionEndBody] = None):
    b = body or SessionEndBody()
    return {"ok": True, **await _run(
        lambda c: build_session_end(c, b.project, b.session_id, b.summary))}
