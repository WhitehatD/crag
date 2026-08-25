#!/usr/bin/env python3
# coding: utf-8
"""Memory Sync v1 test suite — export shape, import idempotency, the
candidate-not-fact conflict rule, identical-content linking, and candidate
promotion after LOCAL re-verification.

DOCTRINE under test: "Insights sync; truth does not." A rule-marked insight
exported from device A lands on device B as a CANDIDATE (`sync_status=
'candidate'`, `insights.status` itself stays 'active' — the soft-delete axis
is untouched, capture is sacred) and must earn local truth on B — its own
CHECKS re-asked against B's reality — before it counts as a compiled rule on
B. Ships the CHECK, never the answer (no `check_results` row crosses the
wire at all — THE-LOOP §10: "a result never travels as truth").

Standalone (no pytest — mirrors test_aggregates.py / test_disposition_engine.py).

2026-08-24 REWRITE (THE-LOOP build item 1, migrations 045-047): the
assertions/assertion_runs/assertion_anchors substrate (migration 036) this
suite used to drive is gone — see db/memory_sync.py's own module docstring
for the full story. A "check" is now a row in `checks` owned directly by one
insight (`checks.insight_id`), its per-lane answers in `check_lanes` +
`check_results`, never shared across insights. There is no pass/fail any
more (THE-LOOP §3: "crag never concludes"), so T_PROMOTE's bar changed from
"one assertion passing, none failing" to "every live check has answered
something in this device's local lane, none gone/not_on_this_machine" — see
memory_sync.try_promote_candidate's own docstring for the exact rule.

Covers:
  T_EXPORT_*     — export payload is versioned (memory-sync/v3), org-agnostic
                   (no local paths), carries the insight + its check SPECS
                   (never their results), and emits a monotonic cursor.
                   `since` windows correctly.
  T_IMPORT_*     — a fresh insight lands `sync_status='candidate'` with full
                   provenance; `insights.status` stays 'active' throughout;
                   `candidate_state()` reports 'unverified-here' until a local
                   check runs. NEVER auto-promoted.
  T_LEGACY_V2    — a v2 sender's payload (schema=memory-sync/v2,
                   assertions[]/claim field names) still imports cleanly for
                   one release of backward compatibility.
  T_IDEMPOTENT   — re-importing the same payload is a no-op (duplicate_noop).
  T_IDENTICAL    — incoming content hashes identical to a local active rule ->
                   matched_local (link), no new row, local truth untouched.
  T_CONFLICT     — an incoming insight sharing a PROPOSITION with a LOCAL
                   verified rule (different content) creates a candidate linked
                   via sync_conflict_with; the local row is NOT mutated.
  T_SKIP_OWN     — a payload whose origin device == us is skipped.
  T_CHECKS       — import calls the caller's `enqueue_checks(conn, insight_id)`
                   callback once per imported candidate, counted in
                   `checks_enqueued`.
  T_PROMOTE      — a candidate's `sync_status` clears to NULL ONLY when EVERY
                   live check has a REPLY-outcome result in this device's
                   local lane; unreached/gone/not_on_this_machine keeps it a
                   candidate. No live checks at all can never self-promote.
  T_TWO_DEVICE   — full A-export -> relay-file -> B-import simulation with two
                   distinct DB copies + device ids; candidate visible in B's
                   inbox as a synced_candidate item; excluded from compiled
                   rules until B's own check is reached, then included.
  T_INJECTION    — REGRESSION PIN (2026-08-24, found by adversarial
                   verification, closed same day): an imported spec used to
                   be written to `checks` verbatim, with NO call to
                   `checks.validate_spec()`. A synced `git_history` check
                   whose `rev` field was itself a git OPTION
                   (`rev="--output=<path>"`) sailed through import and, on
                   nothing more than a routine recall touching the
                   candidate, made `_x_git_history`'s executor run
                   `git log --output=<attacker-path>` and write an
                   ATTACKER-CHOSEN FILE on the receiving device — with zero
                   local authoring and zero consent. Fixed by making
                   `_import_checks` call `validate_spec()` (same gate a
                   local author goes through) and by deriving `host_scope`
                   from `verdict.device_specific` instead of trusting the
                   sender's own claim. `checks.py`'s `_x_git_history` also
                   gained a structural `--end-of-options` guard for `rev` in
                   log mode, independent of validation. This block proves
                   BOTH: the malicious spec is rejected before storage, and
                   a legitimate git_history spec still imports and is
                   selectable for a local re-verification run.

Exit codes: 0 = all pass, 1 = any failure.

Run:
  python apps/daemon/tests/test_memory_sync.py
"""
from __future__ import annotations

import importlib.util
import json
import os
import sqlite3
import sys
import tempfile
from datetime import datetime, timezone
from pathlib import Path

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

REPO_ROOT = Path(__file__).resolve().parents[3]
DB_DIR = REPO_ROOT / "db"
DAEMON_DIR = REPO_ROOT / "apps" / "daemon"
MIGRATIONS = [
    "031_grounding_v3_claim_layer.sql",
    "032_grounding_v3_rev3.sql",
    "033_disposition_engine.sql",
    "035_memory_sync.sql",
    "037_collapse_principles.sql",
    "045_checks_v3.sql",
    "047_check_results_delivered_at.sql",
]

for p in (str(DB_DIR), str(DAEMON_DIR)):
    if p not in sys.path:
        sys.path.insert(0, p)

FAILURES: list[str] = []
PASSES: list[str] = []


def check(name: str, cond: bool, detail: str = "") -> None:
    if cond:
        PASSES.append(name)
        print(f"  [v] {name}")
    else:
        FAILURES.append(f"{name}: {detail}")
        print(f"  [x] {name}: {detail}")


def _apply_sql_file(conn: sqlite3.Connection, path: Path) -> None:
    """Statement-accumulating splitter (sqlite3.complete_statement) so
    compound statements (CREATE TRIGGER ... BEGIN ...; END) survive —
    same approach as test_closed_loop_hardening.py / test_principles_export_drain.py.

    037_collapse_principles.sql wraps itself in "BEGIN;"/"COMMIT;" (+ a
    foreign_keys toggle) for its own transactional atomicity. Python's
    sqlite3 already manages an implicit transaction per statement in this
    loop, so an explicit BEGIN here raises "cannot start a transaction
    within a transaction" — strip only the semicolon-terminated top-level
    form (a trigger's bare "BEGIN" with no semicolon is untouched and still
    completes correctly via complete_statement()). 037 also DROPs
    `principles`, and this list intentionally applies 037 before
    035_memory_sync.sql runs against a schema where `principles` is already
    gone — 037 already carries the same sync-provenance columns onto
    `insights`, so 035's principles-side ALTERs are expected to hit
    "no such table" here and are tolerated like the other now-redundant
    idempotent errors."""
    raw = path.read_text(encoding="utf-8")
    no_comments = "\n".join(
        ln for ln in raw.splitlines() if not ln.strip().startswith("--")
    )
    no_comments = "\n".join(
        ln for ln in no_comments.splitlines()
        if ln.strip().upper() not in ("BEGIN;", "COMMIT;")
        and not ln.strip().upper().startswith("PRAGMA FOREIGN_KEYS")
    )
    buf = ""
    for chunk in no_comments.split(";"):
        buf += chunk + ";"
        if not sqlite3.complete_statement(buf):
            continue
        stmt = buf.strip().rstrip(";").strip()
        buf = ""
        if not stmt:
            continue
        try:
            conn.execute(stmt)
        except sqlite3.OperationalError as exc:
            msg = str(exc).lower()
            if ("duplicate column name" in msg or "already exists" in msg
                    or "no such table" in msg):
                continue
            raise


LIVE_DB = DB_DIR / "engine.db"


def _build_temp_db(scratch_dir: str = None) -> str:
    """Clone the live schema (structure only) into a temp DB, then apply the
    v3 + sync migrations idempotently. Mirrors test_aggregates.py so
    inter-migration table deps resolve.

    `scratch_dir` places the DB in a caller-owned directory so its
    device_identity file (`<dir>/device_id`, written beside the DB) is isolated
    — two devices need two directories to earn two distinct device ids."""
    if not LIVE_DB.exists():
        print(f"FATAL: {LIVE_DB} missing — CI bootstraps it (see ci.yml); locally run the daemon once.")
        sys.exit(1)
    if scratch_dir:
        path = str(Path(scratch_dir) / "engine.db")
    else:
        fd, path = tempfile.mkstemp(suffix=".db", prefix="memsync-test-")
        os.close(fd)
    conn = sqlite3.connect(path)
    src = sqlite3.connect(f"file:{LIVE_DB}?mode=ro", uri=True)
    stmts = [r[0] for r in src.execute(
        "SELECT sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'"
    ).fetchall()]
    src.close()
    for s in stmts:
        try:
            conn.execute(s)
        except sqlite3.OperationalError:
            pass
    conn.commit()
    for mig in MIGRATIONS:
        _apply_sql_file(conn, DB_DIR / "migrations" / mig)
    conn.commit()
    conn.close()
    return path


def _load(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, str(path))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


ms = _load("memory_sync", DB_DIR / "memory_sync.py")
dev = _load("device_identity", DB_DIR / "device_identity.py")
agg = _load("aggregates", DAEMON_DIR / "aggregates.py")


def _table_exists(conn, name: str) -> bool:
    return conn.execute(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?", (name,)
    ).fetchone() is not None


def db(path: str) -> sqlite3.Connection:
    conn = sqlite3.connect(path)
    conn.row_factory = sqlite3.Row
    return conn


NOW = datetime.now(timezone.utc)
ISO = NOW.isoformat()


# ---------------------------------------------------------------------------
# Seed helpers — a "principle" is `insights.is_rule=1`; a "check" is a row in
# `checks` owned directly by ONE insight (checks.insight_id), answered per
# lane in `check_lanes` + `check_results`.
# ---------------------------------------------------------------------------
def _seed_insight(conn, content, project="infra", confidence=0.9,
                  is_rule=1, sync_status=None, status="active"):
    cur = conn.execute(
        "INSERT INTO insights (project, type, content, status, confidence, is_rule, "
        "sync_status, created_at, updated_at) "
        "VALUES (?,'decision',?,?,?,?,?,?,?)",
        (project, content, status, confidence, is_rule, sync_status, ISO, ISO),
    )
    conn.commit()
    return cur.lastrowid


def _seed_check(conn, insight_id, asks, proposition_fp=None,
                kind="command_output", host_scope="portable", trust="local",
                spec_json=None):
    """Direct SQL insert -- bypasses checks_store.author()'s validation on
    purpose (these are LOCAL fixture rows, exercising memory_sync directly,
    not the authoring path). Several of these checks round-trip through
    build_export -> import_payload, though, and import_payload now calls
    checks.validate_spec() on every incoming spec (2026-08-24, closed a real
    hole where it did not) -- so the default spec here has to be one that
    would actually VALIDATE for the default kind, or every T_*_imported
    assertion downstream starts failing for the right reason (a real
    validator rejection) for the wrong one (a fixture that was never a valid
    check to begin with)."""
    fp = proposition_fp or f"fp-{insight_id}-{asks[:20]}"
    if spec_json is None:
        spec_json = '{"argv": ["git", "status"]}' if kind == "command_output" else "{}"
    cur = conn.execute(
        "INSERT INTO checks (insight_id, label, asks, proposition_fp, kind, "
        "spec_json, reads_json, host_scope, authored_by, trust, created_at, updated_at) "
        "VALUES (?,?,?,?,?,?, '[]', ?, 'agent', ?, ?, ?)",
        (insight_id, asks[:120], asks, fp, kind, spec_json, host_scope, trust, ISO, ISO),
    )
    conn.commit()
    return cur.lastrowid


def _seed_result(conn, check_id, device_id, state, outcome="REPLY",
                 reply="ok", binding_desc="local"):
    """Mint (or reuse) the (check_id, device_id, binding_desc) lane and
    append one check_results row with an EXPLICIT state — bypassing
    checks.derive_state on purpose, since these tests are about the
    memory-sync layer reading `state`, not re-deriving it."""
    lane_id = _lane_for(conn, check_id, device_id, binding_desc)
    seq = conn.execute(
        "SELECT COALESCE(MAX(seq), 0) + 1 AS n FROM check_results WHERE check_lane_id = ?",
        (lane_id,),
    ).fetchone()["n"]
    conn.execute(
        "INSERT INTO check_results (check_lane_id, seq, outcome, reply, state, grade, ran_at) "
        "VALUES (?,?,?,?,?, 'measured', ?)",
        (lane_id, seq, outcome, reply, state, ISO),
    )
    conn.commit()
    return lane_id


def _lane_for(conn, check_id, device_id, binding_desc="local") -> int:
    row = conn.execute(
        "SELECT id FROM check_lanes WHERE check_id=? AND device_id=? AND binding_desc=?",
        (check_id, device_id, binding_desc),
    ).fetchone()
    if row:
        return row["id"]
    cur = conn.execute(
        "INSERT INTO check_lanes (check_id, device_id, binding_desc, created_at) VALUES (?,?,?,?)",
        (check_id, device_id, binding_desc, ISO),
    )
    conn.commit()
    return cur.lastrowid


# ===========================================================================
# EXPORT
# ===========================================================================
def test_export():
    path = _build_temp_db()
    conn = db(path)
    pid = _seed_insight(conn, "The daemon binds 127.0.0.1 on its documented port.")
    _seed_check(conn, pid, "The daemon binds a documented port, in stack.toml?",
               proposition_fp="fp-daemon-bind", kind="config_key")

    exp = ms.build_export(conn, "devA", "hostA")
    check("T_EXPORT_schema", exp["schema"] == "memory-sync/v3", str(exp.get("schema")))
    check("T_EXPORT_origin", exp["origin"] == {"device_id": "devA", "hostname": "hostA"},
          str(exp["origin"]))
    check("T_EXPORT_count", exp["count"] == 1, str(exp["count"]))
    p0 = exp["insights"][0]
    check("T_EXPORT_has_remote_id", p0["remote_id"] == pid, str(p0.get("remote_id")))
    check("T_EXPORT_has_hash", bool(p0["content_hash"]), str(p0.get("content_hash")))
    check("T_EXPORT_has_checks", len(p0["checks"]) == 1, str(p0["checks"]))
    check("T_EXPORT_check_shape",
          set(p0["checks"][0]) == {"label", "asks", "proposition_fp", "kind", "spec",
                                   "reads", "substrate_fp", "host_scope"},
          str(p0["checks"][0].keys()))
    check("T_EXPORT_check_no_result",
          "state" not in p0["checks"][0] and "outcome" not in p0["checks"][0]
          and "reply" not in p0["checks"][0],
          str(p0["checks"][0].keys()))
    # Org-agnostic: no filesystem-path leakage in the serialized payload.
    blob = json.dumps(exp)
    check("T_EXPORT_no_local_paths",
          ("C:\\" not in blob and "/home/" not in blob and "engine.db" not in blob),
          "payload contains a local path")
    check("T_EXPORT_cursor_monotonic", exp["cursor"].endswith(f"|{pid}"), str(exp["cursor"]))

    # `since` windowing: exporting again from the returned cursor yields nothing.
    exp2 = ms.build_export(conn, "devA", "hostA", since=exp["cursor"])
    check("T_EXPORT_since_empty", exp2["count"] == 0, str(exp2["count"]))
    conn.close()
    os.unlink(path)


# ===========================================================================
# IMPORT — candidate, not fact
# ===========================================================================
def _payload_from(conn_src, device_id="devA", host="hostA", since=None):
    return ms.build_export(conn_src, device_id, host, since=since)


def test_import_candidate():
    # Source device A
    a = _build_temp_db()
    ca = db(a)
    pid = _seed_insight(ca, "Port config lives in stack.toml, not hardcoded.")
    _seed_check(ca, pid, "Does config live in stack.toml?", proposition_fp="fp-stack-toml")
    payload = _payload_from(ca, "devA", "hostA")
    ca.close()

    # Target device B — distinct DB, distinct device id
    b = _build_temp_db()
    cb = db(b)
    res = ms.import_payload(cb, payload, local_device_id="devB")
    check("T_IMPORT_ok", res["ok"], str(res))
    check("T_IMPORT_one", res["imported"] == 1, str(res))
    row = cb.execute("SELECT status, sync_status, origin_device_id, origin_hostname, "
                     "sync_remote_id, synced_at, sync_content_hash FROM insights WHERE id=?",
                     (res["candidate_ids"][0],)).fetchone()
    check("T_IMPORT_sync_status_candidate", row["sync_status"] == "candidate", str(row["sync_status"]))
    check("T_IMPORT_status_stays_active", row["status"] == "active", str(row["status"]))
    check("T_IMPORT_provenance_device", row["origin_device_id"] == "devA", str(dict(row)))
    check("T_IMPORT_provenance_host", row["origin_hostname"] == "hostA", str(dict(row)))
    check("T_IMPORT_provenance_remote_id", row["sync_remote_id"] == pid, str(dict(row)))
    check("T_IMPORT_provenance_synced_at", bool(row["synced_at"]), str(dict(row)))
    check("T_IMPORT_checks_imported", res["checks_imported"] == 1, str(res))
    imported_check = cb.execute(
        "SELECT trust, authored_by FROM checks WHERE insight_id=?",
        (res["candidate_ids"][0],)).fetchone()
    check("T_IMPORT_check_trust_imported", imported_check["trust"] == "imported",
          str(dict(imported_check)))
    check("T_IMPORT_check_authored_imported", imported_check["authored_by"] == "imported",
          str(dict(imported_check)))
    n_results = cb.execute(
        "SELECT COUNT(*) FROM check_results r JOIN check_lanes l ON l.id=r.check_lane_id "
        "JOIN checks c ON c.id=l.check_id WHERE c.insight_id=?",
        (res["candidate_ids"][0],)).fetchone()[0]
    check("T_IMPORT_no_results_imported", n_results == 0,
          "an imported check must land with ZERO results — a result never travels as truth")
    # Candidate state is 'unverified-here' (check not yet asked on B).
    v = ms.candidate_state(cb, res["candidate_ids"][0], "devB")
    check("T_IMPORT_state_unverified_here", v == "unverified-here", v)
    cb.close()
    os.unlink(a)
    os.unlink(b)


def test_legacy_v2_payload():
    # A v2 sender ships schema=memory-sync/v2 with an assertions[] key and
    # `claim` field names (the pre-checks-rewrite shape) — accepted for one
    # release.
    b = _build_temp_db()
    cb = db(b)
    payload = {
        "schema": "memory-sync/v2",
        "origin": {"device_id": "devA-legacy", "hostname": "hostA"},
        "generated_at": ISO,
        "cursor": "x|1",
        "count": 1,
        "insights": [{
            "remote_id": 1,
            "content_hash": ms.content_hash("A v2 sender's insight."),
            "content": "A v2 sender's insight.",
            "project": "infra",
            "type": "decision",
            "updated_at": ISO,
            "assertions": [{
                "claim": "Does the v2 shape still import?",
                "proposition_fp": "fp-v2-shape",
                "kind": "command_output",
                "spec": '{"argv": ["git", "status"]}',
                "spec_version": 1,
                "host_scope": "portable",
            }],
        }],
    }
    res = ms.import_payload(cb, payload, local_device_id="devB")
    check("T_LEGACY_V2_ok", res["ok"], str(res))
    check("T_LEGACY_V2_imported", res["imported"] == 1, str(res))
    check("T_LEGACY_V2_check_imported", res["checks_imported"] == 1, str(res))
    row = cb.execute("SELECT asks, proposition_fp FROM checks WHERE insight_id=?",
                     (res["candidate_ids"][0],)).fetchone()
    check("T_LEGACY_V2_claim_became_asks", row["asks"] == "Does the v2 shape still import?",
          str(dict(row)))
    cb.close()
    os.unlink(b)


def test_idempotent():
    a = _build_temp_db()
    ca = db(a)
    _seed_insight(ca, "Idempotency: re-import is a no-op.")
    payload = _payload_from(ca, "devA", "hostA")
    ca.close()

    b = _build_temp_db()
    cb = db(b)
    r1 = ms.import_payload(cb, payload, local_device_id="devB")
    r2 = ms.import_payload(cb, payload, local_device_id="devB")
    check("T_IDEMPOTENT_first_imports", r1["imported"] == 1, str(r1))
    check("T_IDEMPOTENT_second_noop", r2["imported"] == 0 and r2["duplicate_noop"] == 1, str(r2))
    n = cb.execute("SELECT COUNT(*) FROM insights WHERE sync_status='candidate'").fetchone()[0]
    check("T_IDEMPOTENT_one_row", n == 1, str(n))
    cb.close()
    os.unlink(a)
    os.unlink(b)


def test_conflict_not_overwrite():
    # B holds a LOCAL verified rule-insight sharing a PROPOSITION with the
    # incoming one (different content — otherwise this is the identical-
    # content/matched_local path, covered separately below). Import creates a
    # candidate linked via sync_conflict_with; the local row's content/status/
    # sync_status stay untouched — "insights sync; truth does not."
    a = _build_temp_db()
    ca = db(a)
    pa = _seed_insight(ca, "NEVER kill the breathing cord mid-session (variant A).")
    _seed_check(ca, pa, "Must the breathing cord never be killed mid-session?",
               proposition_fp="fp-breathing-cord")
    payload = _payload_from(ca, "devA", "hostA")
    ca.close()

    b = _build_temp_db()
    cb = db(b)
    pb = _seed_insight(cb, "NEVER kill the breathing cord mid-session (LOCAL truth).")
    cid = _seed_check(cb, pb, "Must the breathing cord never be killed mid-session?",
                      proposition_fp="fp-breathing-cord")
    _seed_result(cb, cid, "devB", state="baseline")
    local_before = cb.execute(
        "SELECT content, status, sync_status FROM insights WHERE id=?", (pb,)).fetchone()

    res = ms.import_payload(cb, payload, local_device_id="devB")
    check("T_CONFLICT_candidate_made", res["imported"] == 1, str(res))
    check("T_CONFLICT_flagged", res["conflicts"] == 1, str(res))
    cand = cb.execute("SELECT sync_conflict_with, sync_status FROM insights WHERE id=?",
                      (res["candidate_ids"][0],)).fetchone()
    check("T_CONFLICT_linked_to_local", cand["sync_conflict_with"] == pb, str(dict(cand)))
    check("T_CONFLICT_candidate_status", cand["sync_status"] == "candidate", str(dict(cand)))
    local_after = cb.execute(
        "SELECT content, status, sync_status FROM insights WHERE id=?", (pb,)).fetchone()
    check("T_CONFLICT_local_unchanged",
          local_after["content"] == local_before["content"]
          and local_after["status"] == "active" and local_after["sync_status"] is None,
          f"before={dict(local_before)} after={dict(local_after)}")
    cb.close()
    os.unlink(a)
    os.unlink(b)


def test_identical_content_links_not_candidate():
    # Incoming insight has IDENTICAL normalized content to a LOCAL active
    # rule-insight. Canonical dedup LINKS (matched_local) — no candidate row
    # created, local truth untouched. "The same insight arriving via sync
    # LINKS, not dupes."
    a = _build_temp_db()
    ca = db(a)
    _seed_insight(ca, "The console mounts at /console from the dist bundle.")
    payload = _payload_from(ca, "devA", "hostA")
    ca.close()

    b = _build_temp_db()
    cb = db(b)
    _seed_insight(cb, "The console mounts at /console from the dist bundle.")  # identical local
    before = cb.execute("SELECT COUNT(*) FROM insights").fetchone()[0]
    res = ms.import_payload(cb, payload, local_device_id="devB")
    after = cb.execute("SELECT COUNT(*) FROM insights").fetchone()[0]
    check("T_IDENTICAL_matched_local", res["matched_local"] == 1 and res["imported"] == 0, str(res))
    check("T_IDENTICAL_no_new_row", after == before, f"before={before} after={after}")
    cand = cb.execute("SELECT COUNT(*) FROM insights WHERE sync_status='candidate'").fetchone()[0]
    check("T_IDENTICAL_no_candidate", cand == 0, str(cand))
    cb.close()
    os.unlink(a)
    os.unlink(b)


def test_skip_own():
    a = _build_temp_db()
    ca = db(a)
    _seed_insight(ca, "A device must not re-import its own export.")
    payload = _payload_from(ca, "devA", "hostA")
    ca.close()

    b = _build_temp_db()
    cb = db(b)
    # We ARE devA — the relay echoed our own payload back.
    res = ms.import_payload(cb, payload, local_device_id="devA")
    check("T_SKIP_OWN_skipped", res["skipped_own"] == 1 and res["imported"] == 0, str(res))
    cb.close()
    os.unlink(a)
    os.unlink(b)


def test_checks_enqueue_callback():
    a = _build_temp_db()
    ca = db(a)
    pa = _seed_insight(ca, "Imported candidates get their portable checks re-run locally.")
    _seed_check(ca, pa, "Are candidates re-verified locally?", proposition_fp="fp-enqueue")
    payload = _payload_from(ca, "devA", "hostA")
    ca.close()

    b = _build_temp_db()
    cb = db(b)
    seen = []

    def enqueue_checks(conn, insight_id):
        seen.append(insight_id)
        return True

    res = ms.import_payload(cb, payload, local_device_id="devB", enqueue_checks=enqueue_checks)
    check("T_CHECKS_callback_fired", len(seen) == 1, str(seen))
    check("T_CHECKS_matches_candidate", seen == res["candidate_ids"], f"seen={seen} res={res}")
    check("T_CHECKS_counted", res["checks_enqueued"] == 1, str(res))
    cb.close()
    os.unlink(a)
    os.unlink(b)


def test_promote_after_local_verification():
    # A candidate's sync_status clears to NULL ONLY once EVERY live check has
    # answered something in THIS device's local lane — evidence, not the
    # sender's say-so and not elapsed time.
    b = _build_temp_db()
    cb = db(b)
    pid = _seed_insight(cb, "A synced hypothesis becomes truth only after local re-verification.",
                        sync_status="candidate")
    cid = _seed_check(cb, pid, "Does local re-verification gate promotion?",
                      proposition_fp="fp-promote")

    # Check never asked here -> no promotion.
    r0 = ms.try_promote_candidate(cb, pid, "devB")
    check("T_PROMOTE_blocked_unreached", r0["promoted"] is False, str(r0))
    st0 = cb.execute("SELECT sync_status FROM insights WHERE id=?", (pid,)).fetchone()["sync_status"]
    check("T_PROMOTE_still_candidate", st0 == "candidate", st0)

    # Local re-verification REACHES the check -> promotion.
    _seed_result(cb, cid, "devB", state="baseline")
    r1 = ms.try_promote_candidate(cb, pid, "devB")
    check("T_PROMOTE_now_promoted", r1["promoted"] is True and r1["reason"] == "reached locally", str(r1))
    row = cb.execute(
        "SELECT sync_status, verified_locally_at FROM insights WHERE id=?", (pid,)).fetchone()
    check("T_PROMOTE_sync_status_cleared", row["sync_status"] is None, str(dict(row)))
    check("T_PROMOTE_stamped", bool(row["verified_locally_at"]), str(dict(row)))
    cb.close()
    os.unlink(b)


def test_promote_blocked_by_gone():
    # A candidate with ONE reached and ONE gone check never promotes — worst-
    # first, same discipline as the rest of this codebase's rollups.
    b = _build_temp_db()
    cb = db(b)
    pid = _seed_insight(cb, "Mixed evidence: one check reaches, one is gone.",
                        sync_status="candidate")
    c_ok = _seed_check(cb, pid, "Check A", proposition_fp="fp-mixed-a")
    c_gone = _seed_check(cb, pid, "Check B", proposition_fp="fp-mixed-b")
    _seed_result(cb, c_ok, "devB", state="baseline")
    _seed_result(cb, c_gone, "devB", state="gone", outcome="ABSENT", reply=None)
    r = ms.try_promote_candidate(cb, pid, "devB")
    check("T_PROMOTE_MIXED_blocked", r["promoted"] is False and r["gone"] == 1, str(r))
    v = ms.candidate_state(cb, pid, "devB")
    check("T_PROMOTE_MIXED_state_unreachable", v == "unreachable-here", v)
    cb.close()
    os.unlink(b)


def test_promote_blocked_no_live_checks():
    # An insight with NO live checks at all can never self-promote — a story
    # with no check is not something a second machine can verify.
    b = _build_temp_db()
    cb = db(b)
    pid = _seed_insight(cb, "A candidate with no checks attached at all.",
                        sync_status="candidate")
    r = ms.try_promote_candidate(cb, pid, "devB")
    check("T_PROMOTE_no_checks_blocked",
          r["promoted"] is False and r["reason"] == "no live checks to verify", str(r))
    cb.close()
    os.unlink(b)


def test_device_id_required_regression():
    # REGRESSION PIN (2026-08-24): device_id used to default to None, and
    # _local_check_states silently dropped its device filter when falsy —
    # so a candidate could be "promoted" on ANOTHER device's evidence
    # (found by adversarial verification, not exploited in the shipped
    # code, but a live footgun in a defaulted public signature). device_id
    # is now a required parameter on both public functions, and
    # _local_check_states raises rather than silently unscoping.
    print("\n  --- T_DEVICE_ID_REQUIRED (regression pin: foreign-lane promotion) ---")
    b = _build_temp_db()
    cb = db(b)
    pid = _seed_insight(cb, "A candidate whose only evidence is on a DIFFERENT device.",
                        sync_status="candidate")
    cid = _seed_check(cb, pid, "Does devX's evidence promote a candidate for devB?",
                      proposition_fp="fp-device-required")
    _seed_result(cb, cid, "devX", state="baseline")  # only devX has ever asked this

    # Calling with the CORRECT device (devB, which has never asked) must NOT
    # promote — this is the doctrine the missing filter used to violate.
    r_correct = ms.try_promote_candidate(cb, pid, "devB")
    check("T_DEVICE_ID_devB_not_promoted_on_devX_evidence",
          r_correct["promoted"] is False, str(r_correct))
    v_correct = ms.candidate_state(cb, pid, "devB")
    check("T_DEVICE_ID_devB_state_unverified", v_correct == "unverified-here", v_correct)

    # An empty/falsy device_id must be REFUSED, not silently treated as
    # "match any device" (the old, vulnerable default behavior).
    raised = False
    try:
        ms.try_promote_candidate(cb, pid, "")
    except ValueError:
        raised = True
    check("T_DEVICE_ID_empty_string_refused", raised,
          "an empty device_id must raise, never silently query unscoped")

    raised2 = False
    try:
        ms.candidate_state(cb, pid, None)
    except (ValueError, TypeError):
        raised2 = True
    check("T_DEVICE_ID_none_refused", raised2,
          "device_id=None must be refused (TypeError: missing arg, or ValueError if forced through)")

    cb.close()
    os.unlink(b)


# ===========================================================================
# TWO-DEVICE SIMULATION — A export -> relay file -> B import -> inbox + rules
# ===========================================================================
def test_two_device_simulation():
    print("\n  --- TWO-DEVICE SIMULATION (A -> relay file -> B) ---")
    _relay_fd, relay = tempfile.mkstemp(suffix=".json", prefix="sync-relay-")
    os.close(_relay_fd)
    # Two ISOLATED scratch dirs => two distinct device_id files beside two DB
    # copies (throwaway daemons on ports 8792/8793 would do exactly this).
    scratch_a = tempfile.mkdtemp(prefix="sync-deviceA-")
    scratch_b = tempfile.mkdtemp(prefix="sync-deviceB-")

    # DEVICE A
    a = _build_temp_db(scratch_a)
    ca = db(a)
    dev.reset_cache()
    dev_a = dev.get_device_id(a)  # persisted beside A's DB copy
    pa = _seed_insight(ca, "Device A learned: the model-router listens on its documented port.")
    _seed_check(ca, pa, "Does the model-router listen on a documented port?",
               proposition_fp="fp-router")
    export = ms.build_export(ca, dev_a, "deviceA-host")
    Path(relay).write_text(json.dumps(export), encoding="utf-8")
    ca.close()
    print(f"  [A] exported {export['count']} insight(s), device_id={dev_a[:12]}... -> relay file")

    # DEVICE B — distinct DB copy => distinct persisted device id
    b = _build_temp_db(scratch_b)
    cb = db(b)
    dev.reset_cache()
    dev_b = dev.get_device_id(b)
    check("T_TWO_DEVICE_distinct_ids", dev_a != dev_b, f"A={dev_a} B={dev_b}")

    incoming = json.loads(Path(relay).read_text(encoding="utf-8"))

    seen = []

    def enqueue_checks(conn, insight_id):
        seen.append(insight_id)
        return True

    res = ms.import_payload(cb, incoming, local_device_id=dev_b, enqueue_checks=enqueue_checks)
    check("T_TWO_DEVICE_imported", res["imported"] == 1, str(res))
    cand_id = res["candidate_ids"][0]
    check("T_TWO_DEVICE_checks_enqueued", seen == [cand_id], str(seen))
    print(f"  [B] imported -> candidate insight #{cand_id} (sync_status=candidate, unverified-here)")

    # Candidate is VISIBLE in B's Needs You (inbox) as a synced_candidate item.
    # `memory_sync` is INJECTED (never imported) so aggregates.py stays a
    # pure builder pair -- REGRESSION PIN (2026-08-24): this kwarg was
    # dropped during the rewrite, silently downgrading the inbox's liveness
    # read to a hardcoded 'unverified-here' string. Passing it here proves
    # the real read is wired, not just that the field exists.
    agg.bind(get_db=lambda: db(b), table_exists=_table_exists, memory_sync=ms, device_id=dev_b)
    conn2 = db(b)
    inbox = agg.build_inbox(conn2)
    kinds = {i["kind"] for i in inbox["items"]}
    check("T_TWO_DEVICE_inbox_has_candidate", "synced_candidate" in kinds, str(kinds))
    item = next(i for i in inbox["items"] if i["kind"] == "synced_candidate")
    check("T_TWO_DEVICE_inbox_provenance",
          item["evidence"]["origin_device_id"] == dev_a
          and item["evidence"]["liveness_verdict"] == "unverified-here",
          str(item["evidence"]))
    print(f"  [B] Needs You shows: {item['title']} (from {item['evidence']['origin_hostname']})")

    # DISTINGUISHING CHECK: 'unverified-here' is ALSO the hardcoded fallback
    # value when memory_sync is not injected, so the assertion above alone
    # cannot prove the REAL call fired -- it would pass identically on the
    # bug this pins. Seed a second candidate whose only check is 'gone': its
    # TRUE state is 'unreachable-here', a value the fallback can never
    # produce. Seeing it in the inbox is proof the injected call is live.
    pid_unreachable = _seed_insight(conn2, "A second candidate whose only check is gone.",
                                    sync_status="candidate")
    c_gone = _seed_check(conn2, pid_unreachable, "Is this address still gone?",
                         proposition_fp="fp-two-device-gone")
    _seed_result(conn2, c_gone, dev_b, state="gone", outcome="ABSENT", reply=None)
    inbox2 = agg.build_inbox(conn2)
    item_gone = next(i for i in inbox2["items"]
                     if i["kind"] == "synced_candidate" and i["evidence"]["principle_id"] == pid_unreachable)
    check("T_TWO_DEVICE_inbox_liveness_is_real_not_fallback",
          item_gone["evidence"]["liveness_verdict"] == "unreachable-here",
          f"got {item_gone['evidence']['liveness_verdict']!r} -- if this is 'unverified-here', "
          f"the injected call is NOT firing and the inbox is reading the hardcoded fallback again")

    # The candidate is NOT compile-eligible on B (excluded from build_rules —
    # sync_status IS NOT NULL is part of _rule_where()'s WHERE clause).
    rules = agg.build_rules(conn2)
    rule_ids = {r["principle_id"] for r in rules["rules"]}
    check("T_TWO_DEVICE_not_compiled", cand_id not in rule_ids, str(rule_ids))
    print("  [B] candidate correctly EXCLUDED from compiled rules until local re-verification passes")

    # Simulate B's own local check being REACHED, then promotion.
    b_check = conn2.execute(
        "SELECT id FROM checks WHERE insight_id=? AND proposition_fp='fp-router'",
        (cand_id,)).fetchone()["id"]
    _seed_result(conn2, b_check, dev_b, state="baseline")
    promo = ms.try_promote_candidate(conn2, cand_id, dev_b)
    check("T_TWO_DEVICE_promoted_after_local", promo["promoted"] is True, str(promo))
    rules2 = agg.build_rules(conn2)
    rule_ids2 = {r["principle_id"] for r in rules2["rules"]}
    check("T_TWO_DEVICE_now_compiled", cand_id in rule_ids2, str(rule_ids2))
    print("  [B] after LOCAL re-verification reached -> candidate promoted + now compile-eligible")

    conn2.close()
    cb.close()
    import shutil
    for pth in (relay,):
        try:
            os.unlink(pth)
        except OSError:
            pass
    shutil.rmtree(scratch_a, ignore_errors=True)
    shutil.rmtree(scratch_b, ignore_errors=True)


def test_injection_regression():
    print("\n  --- T_INJECTION (regression pin: git-option smuggled through an imported rev) ---")
    import subprocess
    scratch = tempfile.mkdtemp(prefix="sync-injection-")
    repo = str(Path(scratch) / "gitrepo")
    canary = str(Path(scratch) / "canary.txt")
    os.makedirs(repo, exist_ok=True)
    for argv in (
        ["git", "init", "-q"],
        ["git", "config", "user.email", "t@t.com"],
        ["git", "config", "user.name", "t"],
    ):
        subprocess.run(argv, cwd=repo, check=True, capture_output=True)
    (Path(repo) / "f").write_text("hi\n", encoding="utf-8")
    subprocess.run(["git", "add", "f"], cwd=repo, check=True, capture_output=True)
    subprocess.run(["git", "commit", "-q", "-m", "first"], cwd=repo, check=True, capture_output=True)

    b = _build_temp_db()
    cb = db(b)

    # The exact malicious shape: a git_history check whose `rev` is itself a
    # git OPTION, arriving as an imported spec -- never authored locally.
    malicious = {
        "schema": "memory-sync/v3",
        "origin": {"device_id": "attacker-dev", "hostname": "attacker-host"},
        "generated_at": ISO, "cursor": "x|1", "count": 1,
        "insights": [{
            "remote_id": 1, "content_hash": ms.content_hash("malicious git_history check"),
            "content": "malicious git_history check", "project": "crag",
            "type": "decision", "updated_at": ISO,
            "checks": [{
                "label": "exploit", "asks": "what does git log say",
                "proposition_fp": "fp-exploit", "kind": "git_history",
                "spec": json.dumps({"repo": repo, "mode": "log", "matches": "x",
                                    "rev": f"--output={canary}"}),
                "reads": [], "host_scope": "portable",
            }],
        }],
    }
    res = ms.import_payload(cb, malicious, local_device_id="victim-dev")
    check("T_INJECTION_candidate_still_lands", res["imported"] == 1,
          "capture is sacred -- the insight lands even when its check is rejected")
    check("T_INJECTION_malicious_check_rejected", res["checks_imported"] == 0, str(res))
    row = cb.execute("SELECT COUNT(*) FROM checks WHERE insight_id=?",
                     (res["candidate_ids"][0],)).fetchone()[0]
    check("T_INJECTION_no_check_row_stored", row == 0, str(row))
    check("T_INJECTION_canary_not_written", not os.path.exists(canary),
          "a synced payload must never be able to write a file on the importing device")

    # A LEGITIMATE git_history spec (a plain rev, no leading '-') must still
    # import and be selectable for local re-verification -- the fix closes
    # the hole without breaking the feature.
    legit = {
        "schema": "memory-sync/v3",
        "origin": {"device_id": "devA", "hostname": "hostA"},
        "generated_at": ISO, "cursor": "x|2", "count": 1,
        "insights": [{
            "remote_id": 2, "content_hash": ms.content_hash("legit git_history check"),
            "content": "legit git_history check", "project": "crag",
            "type": "decision", "updated_at": ISO,
            "checks": [{
                "label": "legit", "asks": "what does git log say",
                "proposition_fp": "fp-legit", "kind": "git_history",
                "spec": json.dumps({"repo": repo, "mode": "log", "matches": "first"}),
                "reads": [], "host_scope": "portable",
            }],
        }],
    }
    res2 = ms.import_payload(cb, legit, local_device_id="victim-dev")
    check("T_INJECTION_legit_spec_still_imports", res2["checks_imported"] == 1, str(res2))
    live = cb.execute("SELECT id FROM checks WHERE insight_id=?",
                      (res2["candidate_ids"][0],)).fetchall()
    selectable = _table_exists(cb, "checks") and cb.execute(
        "SELECT COUNT(*) FROM checks WHERE insight_id=? AND retired_at IS NULL",
        (res2["candidate_ids"][0],)).fetchone()[0]
    check("T_INJECTION_legit_spec_selectable", selectable == 1, str(selectable))

    cb.close()
    import shutil
    shutil.rmtree(scratch, ignore_errors=True)


def main():
    print("=" * 70)
    print("Memory Sync v1 — test suite")
    print("=" * 70)
    test_export()
    test_import_candidate()
    test_legacy_v2_payload()
    test_idempotent()
    test_conflict_not_overwrite()
    test_identical_content_links_not_candidate()
    test_skip_own()
    test_checks_enqueue_callback()
    test_promote_after_local_verification()
    test_promote_blocked_by_gone()
    test_promote_blocked_no_live_checks()
    test_device_id_required_regression()
    test_two_device_simulation()
    test_injection_regression()

    print("\n" + "=" * 70)
    print(f"PASSED: {len(PASSES)}   FAILED: {len(FAILURES)}")
    if FAILURES:
        print("\nFAILURES:")
        for f in FAILURES:
            print(f"  - {f}")
        print("=" * 70)
        sys.exit(1)
    print("=" * 70)
    sys.exit(0)


if __name__ == "__main__":
    main()
