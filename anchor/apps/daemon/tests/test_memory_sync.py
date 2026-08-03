#!/usr/bin/env python3
# coding: utf-8
"""Memory Sync v1 test suite — export shape, import idempotency, the
candidate-not-fact conflict rule, identical-content linking, and candidate
promotion after LOCAL re-verification.

DOCTRINE under test: "Insights sync; truth does not." A rule-marked insight
exported from device A lands on device B as a CANDIDATE (`sync_status=
'candidate'`, `insights.status` itself stays 'active' — the soft-delete axis is
untouched, capture is sacred) and must earn local truth on B — its own
ASSERTIONS re-run against B's reality — before it counts as a compiled rule on
B. Ships the CHECK, never the answer (no `state`/`last_outcome`/`last_run_at`
crosses the wire).

Standalone (no pytest — mirrors test_aggregates.py / test_disposition_engine.py).

2026-08-03 REWRITE (migration 037): this suite used to drive a separate
`principles`/`claims`/`principle_claims` pool (canonical_key/predicate_class
claim matching, `claim_layer.claim_rollup` verdicts). That whole substrate is
gone — see db/memory_sync.py's own module docstring for the full story. A
"principle" is now `insights.is_rule=1`; a "claim" is now a row in `assertions`
owned directly by one insight (`assertions.insight_id`), never shared across
insights. The old T_CANONICAL case (the same claim already known locally,
under DIFFERENT principle text, silently LINKS into a shared claim pool) has NO
equivalent left to test: assertions are not pooled, so there is nothing to dedupe
into. What remains are the two real dedupe paths the new code actually
implements — content-hash match (`test_identical_content_links_not_candidate`)
and shared-proposition conflict (`test_conflict_not_overwrite`) — both covered
below.

Covers:
  T_EXPORT_*     — export payload is versioned (memory-sync/v2), org-agnostic
                   (no local paths), carries the insight + its assertion SPECS
                   (never their verdicts), and emits a monotonic cursor.
                   `since` windows correctly.
  T_IMPORT_*     — a fresh insight lands `sync_status='candidate'` with full
                   provenance; `insights.status` stays 'active' throughout;
                   `candidate_state()` reports 'unverified-here' until a local
                   check runs. NEVER auto-promoted.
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
  T_PROMOTE      — a candidate's `sync_status` clears to NULL ONLY when at
                   least one of ITS OWN assertions is `passing` here and none
                   is `failing`; unchecked/failing keeps it a candidate.
  T_TWO_DEVICE   — full A-export -> relay-file -> B-import simulation with two
                   distinct DB copies + device ids; candidate visible in B's
                   inbox as a synced_candidate item; excluded from compiled
                   rules until B's own assertion passes, then included.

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
    "036_assertions.sql",
    "037_collapse_principles.sql",
    "035_memory_sync.sql",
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

    2026-08-03 (migration 037): 037_collapse_principles.sql wraps itself in
    "BEGIN;"/"COMMIT;" (+ a foreign_keys toggle) for its own transactional
    atomicity. Python's sqlite3 already manages an implicit transaction per
    statement in this loop, so an explicit BEGIN here raises "cannot start a
    transaction within a transaction" — strip only the semicolon-terminated
    top-level form (a trigger's bare "BEGIN" with no semicolon is untouched
    and still completes correctly via complete_statement()). 037 also DROPs
    `principles`, and this list intentionally applies 037 before the older
    035_memory_sync.sql (which still ALTERs `principles`) — 037 already
    carries the same sync-provenance columns onto `insights`, so 035's
    principles-side ALTERs are expected to hit "no such table" here and are
    tolerated like the other now-redundant idempotent errors."""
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
# Seed helpers — a "principle" is now `insights.is_rule=1`; a "claim" is now a
# row in `assertions` owned directly by ONE insight (assertions.insight_id).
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


def _seed_assertion(conn, insight_id, claim, proposition_fp=None, state="unchecked",
                    kind="command_output", host_scope="portable"):
    fp = proposition_fp or f"fp-{insight_id}-{claim[:20]}"
    conn.execute(
        "INSERT INTO assertions (insight_id, claim, proposition_fp, kind, spec_json, "
        "host_scope, state, authored_by, trust, created_at, updated_at) "
        "VALUES (?,?,?,?, '{}', ?, ?, 'agent', 'local', ?, ?)",
        (insight_id, claim, fp, kind, host_scope, state, ISO, ISO),
    )
    conn.commit()
    return fp


# ===========================================================================
# EXPORT
# ===========================================================================
def test_export():
    path = _build_temp_db()
    conn = db(path)
    pid = _seed_insight(conn, "The daemon binds 127.0.0.1 on its documented port.")
    fp = _seed_assertion(conn, pid, "The daemon binds a documented port.",
                         proposition_fp="fp-daemon-bind")

    exp = ms.build_export(conn, "devA", "hostA")
    check("T_EXPORT_schema", exp["schema"] == "memory-sync/v2", str(exp.get("schema")))
    check("T_EXPORT_origin", exp["origin"] == {"device_id": "devA", "hostname": "hostA"},
          str(exp["origin"]))
    check("T_EXPORT_count", exp["count"] == 1, str(exp["count"]))
    p0 = exp["insights"][0]
    check("T_EXPORT_has_remote_id", p0["remote_id"] == pid, str(p0.get("remote_id")))
    check("T_EXPORT_has_hash", bool(p0["content_hash"]), str(p0.get("content_hash")))
    check("T_EXPORT_has_assertions", len(p0["assertions"]) == 1, str(p0["assertions"]))
    check("T_EXPORT_assertion_shape",
          set(p0["assertions"][0]) == {"claim", "proposition_fp", "kind", "spec",
                                       "spec_version", "substrate_fp", "host_scope"},
          str(p0["assertions"][0].keys()))
    check("T_EXPORT_assertion_no_verdict",
          "state" not in p0["assertions"][0] and "last_outcome" not in p0["assertions"][0]
          and "last_run_at" not in p0["assertions"][0],
          str(p0["assertions"][0].keys()))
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
    _seed_assertion(ca, pid, "Config lives in stack.toml.", proposition_fp="fp-stack-toml")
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
    check("T_IMPORT_assertions_imported", res["assertions_imported"] == 1, str(res))
    imported_assertion = cb.execute(
        "SELECT state, trust, authored_by FROM assertions WHERE insight_id=?",
        (res["candidate_ids"][0],)).fetchone()
    check("T_IMPORT_assertion_unchecked", imported_assertion["state"] == "unchecked",
          str(dict(imported_assertion)))
    check("T_IMPORT_assertion_trust_imported", imported_assertion["trust"] == "imported",
          str(dict(imported_assertion)))
    # Candidate verdict is 'unverified-here' (assertion not yet run on B).
    v = ms.candidate_state(cb, res["candidate_ids"][0])
    check("T_IMPORT_verdict_unverified_here", v == "unverified-here", v)
    cb.close()
    os.unlink(a)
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
    _seed_assertion(ca, pa, "The breathing cord must not be killed mid-session.",
                    proposition_fp="fp-breathing-cord")
    payload = _payload_from(ca, "devA", "hostA")
    ca.close()

    b = _build_temp_db()
    cb = db(b)
    pb = _seed_insight(cb, "NEVER kill the breathing cord mid-session (LOCAL truth).")
    _seed_assertion(cb, pb, "The breathing cord must not be killed mid-session.",
                    proposition_fp="fp-breathing-cord", state="passing")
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
    # created, local truth untouched. "The same assertion arriving via sync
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
    _seed_assertion(ca, pa, "Candidates are re-verified locally.", proposition_fp="fp-enqueue")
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


def test_promote_after_local_grounding():
    # A candidate's sync_status clears to NULL ONLY once one of ITS OWN
    # assertions is 'passing' here and none is 'failing' — evidence, not the
    # sender's say-so and not elapsed time.
    b = _build_temp_db()
    cb = db(b)
    pid = _seed_insight(cb, "A synced hypothesis becomes truth only after local re-verification.",
                        sync_status="candidate")
    fp = _seed_assertion(cb, pid, "Local re-verification gates promotion.",
                         proposition_fp="fp-promote", state="unchecked")

    # Assertion still unchecked -> no promotion.
    r0 = ms.try_promote_candidate(cb, pid)
    check("T_PROMOTE_blocked_unverified", r0["promoted"] is False, str(r0))
    st0 = cb.execute("SELECT sync_status FROM insights WHERE id=?", (pid,)).fetchone()["sync_status"]
    check("T_PROMOTE_still_candidate", st0 == "candidate", st0)

    # Local re-verification PASSES the assertion -> promotion.
    cb.execute("UPDATE assertions SET state='passing' WHERE insight_id=?", (pid,))
    cb.commit()
    r1 = ms.try_promote_candidate(cb, pid)
    check("T_PROMOTE_now_promoted", r1["promoted"] is True and r1["reason"] == "passed locally", str(r1))
    row = cb.execute(
        "SELECT sync_status, verified_locally_at FROM insights WHERE id=?", (pid,)).fetchone()
    check("T_PROMOTE_sync_status_cleared", row["sync_status"] is None, str(dict(row)))
    check("T_PROMOTE_stamped", bool(row["verified_locally_at"]), str(dict(row)))
    cb.close()
    os.unlink(b)


def test_promote_blocked_by_failing():
    # A candidate with ONE passing and ONE failing assertion never promotes —
    # failing wins over passing (worst-first), same discipline as the rest of
    # THE-LOOP v2.
    b = _build_temp_db()
    cb = db(b)
    pid = _seed_insight(cb, "Mixed evidence: one check passes, one fails.",
                        sync_status="candidate")
    _seed_assertion(cb, pid, "Check A", proposition_fp="fp-mixed-a", state="passing")
    _seed_assertion(cb, pid, "Check B", proposition_fp="fp-mixed-b", state="failing")
    r = ms.try_promote_candidate(cb, pid)
    check("T_PROMOTE_MIXED_blocked", r["promoted"] is False and r["reason"] == "failing here", str(r))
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
    _seed_assertion(ca, pa, "The model-router listens on a documented port.",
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
    agg.bind(get_db=lambda: db(b), table_exists=_table_exists,
             memory_sync=ms, device_id=dev_b)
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

    # The candidate is NOT compile-eligible on B (excluded from build_rules —
    # sync_status IS NOT NULL is part of _rule_where()'s WHERE clause).
    rules = agg.build_rules(conn2)
    rule_ids = {r["principle_id"] for r in rules["rules"]}
    check("T_TWO_DEVICE_not_compiled", cand_id not in rule_ids, str(rule_ids))
    print("  [B] candidate correctly EXCLUDED from compiled rules until local re-verification passes")

    # Simulate B's own local check PASSING the assertion, then promotion.
    conn2.execute(
        "UPDATE assertions SET state='passing' WHERE insight_id=? AND proposition_fp='fp-router'",
        (cand_id,))
    conn2.commit()
    promo = ms.try_promote_candidate(conn2, cand_id)
    check("T_TWO_DEVICE_promoted_after_local", promo["promoted"] is True, str(promo))
    rules2 = agg.build_rules(conn2)
    rule_ids2 = {r["principle_id"] for r in rules2["rules"]}
    check("T_TWO_DEVICE_now_compiled", cand_id in rule_ids2, str(rule_ids2))
    print("  [B] after LOCAL re-verification passed -> candidate promoted + now compile-eligible")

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


def main():
    print("=" * 70)
    print("Memory Sync v1 — test suite")
    print("=" * 70)
    test_export()
    test_import_candidate()
    test_idempotent()
    test_conflict_not_overwrite()
    test_identical_content_links_not_candidate()
    test_skip_own()
    test_checks_enqueue_callback()
    test_promote_after_local_grounding()
    test_promote_blocked_by_failing()
    test_two_device_simulation()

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
