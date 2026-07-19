#!/usr/bin/env python3
# coding: utf-8
"""Memory Sync v1 test suite — export shape, import idempotency, the
candidate-not-fact conflict rule, canonical linking, grounding-queue entry, and
candidate promotion after LOCAL grounding.

DOCTRINE under test: "Insights and principles sync; truth does not." A principle
exported from device A lands on device B as a CANDIDATE ('unverified-here') and
must pass B's OWN grounding before becoming active/compile-eligible on B.

Standalone (no pytest — mirrors test_aggregates.py / test_disposition_engine.py).

Covers:
  T_EXPORT_*     — export payload is versioned, org-agnostic (no local paths),
                   carries principle + atomic claims, and emits a monotonic
                   cursor. `since` windows correctly.
  T_IMPORT_*     — a fresh principle lands status='candidate' with full
                   provenance and verdict 'unverified-here'; NEVER 'active'.
  T_IDEMPOTENT   — re-importing the same payload is a no-op (duplicate_noop).
  T_CANONICAL    — a claim already known locally LINKS (linked_existing) rather
                   than duplicating in the claim pool.
  T_CONFLICT     — an incoming principle overlapping a LOCAL verified one
                   creates a candidate linked via sync_conflict_with; the local
                   row is NOT mutated.
  T_SKIP_OWN     — a payload whose origin device == us is skipped.
  T_GROUNDING    — import enqueues the candidate for local grounding (callback
                   fired) so B's falsifiers run.
  T_PROMOTE      — a candidate flips 'candidate' -> 'active' ONLY when its claim
                   rollup verdict is 'fresh'; a stale rollup keeps it a candidate.
  T_TWO_DEVICE   — full A-export -> relay-file -> B-import simulation with two
                   distinct DB copies + device ids; candidate visible in B's
                   inbox with a synced_candidate item; grounding-queue row proven.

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
    raw = path.read_text(encoding="utf-8")
    no_comments = "\n".join(
        ln for ln in raw.splitlines() if not ln.strip().startswith("--")
    )
    for chunk in no_comments.split(";"):
        stmt = chunk.strip()
        if not stmt:
            continue
        try:
            conn.execute(stmt)
        except sqlite3.OperationalError as exc:
            msg = str(exc).lower()
            if "duplicate column name" in msg or "already exists" in msg:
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


claim_layer = _load("claim_layer", DB_DIR / "claim_layer.py")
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
# Seed helpers
# ---------------------------------------------------------------------------
def _seed_principle(conn, content, project="infra", confidence=0.9, status="active"):
    cur = conn.execute(
        "INSERT INTO principles (project, content, confidence, status, created_at, updated_at) "
        "VALUES (?,?,?,?,?,?)",
        (project, content, confidence, status, ISO, ISO),
    )
    conn.commit()
    return cur.lastrowid


def _seed_claim(conn, ckey, text, primary_entity=None, predicate="P1", verdict=None):
    cur = conn.execute(
        "INSERT INTO claims (canonical_key, text, predicate_class, status, "
        "primary_entity, last_verdict, grounded_at, grounding_due, created_at, updated_at) "
        "VALUES (?,?,?,'active',?,?,?,?,?,?)",
        (ckey, text, predicate, primary_entity,
         verdict, ISO if verdict == "pass" else None,
         1 if verdict == "fail" else 0, ISO, ISO),
    )
    conn.commit()
    return cur.lastrowid


def _link_claim(conn, pid, cid, role="core"):
    conn.execute(
        "INSERT OR IGNORE INTO principle_claims (principle_id, claim_id, role, weight, created_at) "
        "VALUES (?,?,?,1.0,?)", (pid, cid, role, ISO))
    conn.commit()


# ===========================================================================
# EXPORT
# ===========================================================================
def test_export():
    path = _build_temp_db()
    conn = db(path)
    pid = _seed_principle(conn, "The daemon binds 127.0.0.1 on its documented port.")
    cid = _seed_claim(conn, "ck-daemon-bind", "The daemon binds a documented port.",
                      primary_entity="daemon")
    _link_claim(conn, pid, cid)

    exp = ms.build_export(conn, "devA", "hostA")
    check("T_EXPORT_schema", exp["schema"] == "memory-sync/v1", str(exp.get("schema")))
    check("T_EXPORT_origin", exp["origin"] == {"device_id": "devA", "hostname": "hostA"},
          str(exp["origin"]))
    check("T_EXPORT_count", exp["count"] == 1, str(exp["count"]))
    p0 = exp["principles"][0]
    check("T_EXPORT_has_remote_id", p0["remote_id"] == pid, str(p0.get("remote_id")))
    check("T_EXPORT_has_hash", bool(p0["content_hash"]), str(p0.get("content_hash")))
    check("T_EXPORT_has_claims", len(p0["claims"]) == 1, str(p0["claims"]))
    check("T_EXPORT_claim_shape",
          set(p0["claims"][0]) == {"canonical_key", "text", "predicate_class",
                                   "primary_entity", "primary_entity_type", "role"},
          str(p0["claims"][0].keys()))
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
    pid = _seed_principle(ca, "Port config lives in stack.toml, not hardcoded.")
    cid = _seed_claim(ca, "ck-stack-toml", "Config lives in stack.toml.", primary_entity="stack.toml")
    _link_claim(ca, pid, cid)
    payload = _payload_from(ca, "devA", "hostA")
    ca.close()

    # Target device B — distinct DB, distinct device id
    b = _build_temp_db()
    cb = db(b)
    res = ms.import_payload(cb, payload, local_device_id="devB")
    check("T_IMPORT_ok", res["ok"], str(res))
    check("T_IMPORT_one", res["imported"] == 1, str(res))
    row = cb.execute("SELECT status, origin_device_id, origin_hostname, sync_remote_id, "
                     "synced_at, sync_content_hash FROM principles WHERE id=?",
                     (res["candidate_ids"][0],)).fetchone()
    check("T_IMPORT_status_candidate", row["status"] == "candidate", str(row["status"]))
    check("T_IMPORT_never_active", row["status"] != "active", str(row["status"]))
    check("T_IMPORT_provenance_device", row["origin_device_id"] == "devA", str(dict(row)))
    check("T_IMPORT_provenance_host", row["origin_hostname"] == "hostA", str(dict(row)))
    check("T_IMPORT_provenance_remote_id", row["sync_remote_id"] == pid, str(dict(row)))
    check("T_IMPORT_provenance_synced_at", bool(row["synced_at"]), str(dict(row)))
    # Candidate verdict is 'unverified-here' (claims not yet run on B).
    v = ms.candidate_verdict(cb, res["candidate_ids"][0], claim_rollup=claim_layer.claim_rollup)
    check("T_IMPORT_verdict_unverified_here", v == "unverified-here", v)
    cb.close()
    os.unlink(a)
    os.unlink(b)


def test_idempotent():
    a = _build_temp_db()
    ca = db(a)
    _seed_principle(ca, "Idempotency: re-import is a no-op.")
    payload = _payload_from(ca, "devA", "hostA")
    ca.close()

    b = _build_temp_db()
    cb = db(b)
    r1 = ms.import_payload(cb, payload, local_device_id="devB")
    r2 = ms.import_payload(cb, payload, local_device_id="devB")
    check("T_IDEMPOTENT_first_imports", r1["imported"] == 1, str(r1))
    check("T_IDEMPOTENT_second_noop", r2["imported"] == 0 and r2["duplicate_noop"] == 1, str(r2))
    n = cb.execute("SELECT COUNT(*) FROM principles WHERE status='candidate'").fetchone()[0]
    check("T_IDEMPOTENT_one_row", n == 1, str(n))
    cb.close()
    os.unlink(a)
    os.unlink(b)


def test_canonical_linking():
    # A exports a principle whose claim already exists LOCALLY on B (same
    # canonical_key + primary_entity). Import must LINK, not duplicate.
    a = _build_temp_db()
    ca = db(a)
    pa = _seed_principle(ca, "The watchdog restarts a dead service.")
    cida = _seed_claim(ca, "ck-watchdog", "The watchdog restarts a dead service.",
                       primary_entity="watchdog")
    _link_claim(ca, pa, cida)
    payload = _payload_from(ca, "devA", "hostA")
    ca.close()

    b = _build_temp_db()
    cb = db(b)
    # Pre-seed the SAME claim locally on B (a native claim).
    _seed_claim(cb, "ck-watchdog", "The watchdog restarts a dead service.",
                primary_entity="watchdog")
    before = cb.execute("SELECT COUNT(*) FROM claims").fetchone()[0]
    res = ms.import_payload(cb, payload, local_device_id="devB")
    after = cb.execute("SELECT COUNT(*) FROM claims").fetchone()[0]
    check("T_CANONICAL_linked", res["linked_existing"] == 1, str(res))
    check("T_CANONICAL_no_dupe_claim", after == before, f"before={before} after={after}")
    cb.close()
    os.unlink(a)
    os.unlink(b)


def test_conflict_not_overwrite():
    # B holds a LOCAL verified principle sharing a canonical claim with the
    # incoming one. Import creates a candidate linked via sync_conflict_with;
    # the local row's status/content stay untouched.
    a = _build_temp_db()
    ca = db(a)
    pa = _seed_principle(ca, "NEVER kill the breathing cord mid-session (variant A).")
    cida = _seed_claim(ca, "ck-breathing-cord", "The breathing cord must not be killed mid-session.",
                       primary_entity="breathing-cord")
    _link_claim(ca, pa, cida)
    payload = _payload_from(ca, "devA", "hostA")
    ca.close()

    b = _build_temp_db()
    cb = db(b)
    pb = _seed_principle(cb, "NEVER kill the breathing cord mid-session (LOCAL truth).")
    cidb = _seed_claim(cb, "ck-breathing-cord", "The breathing cord must not be killed mid-session.",
                       primary_entity="breathing-cord", verdict="pass")
    _link_claim(cb, pb, cidb)
    local_before = cb.execute("SELECT content, status FROM principles WHERE id=?", (pb,)).fetchone()

    res = ms.import_payload(cb, payload, local_device_id="devB")
    check("T_CONFLICT_candidate_made", res["imported"] == 1, str(res))
    check("T_CONFLICT_flagged", res["conflicts"] == 1, str(res))
    cand = cb.execute("SELECT sync_conflict_with, status FROM principles WHERE id=?",
                      (res["candidate_ids"][0],)).fetchone()
    check("T_CONFLICT_linked_to_local", cand["sync_conflict_with"] == pb, str(dict(cand)))
    check("T_CONFLICT_candidate_status", cand["status"] == "candidate", str(dict(cand)))
    local_after = cb.execute("SELECT content, status FROM principles WHERE id=?", (pb,)).fetchone()
    check("T_CONFLICT_local_unchanged",
          local_after["content"] == local_before["content"] and local_after["status"] == "active",
          f"before={dict(local_before)} after={dict(local_after)}")
    cb.close()
    os.unlink(a)
    os.unlink(b)


def test_identical_content_links_not_candidate():
    # Incoming principle has IDENTICAL normalized content to a LOCAL active one.
    # Canonical dedup LINKS (matched_local) — no candidate row created, local
    # truth untouched. "The same assertion arriving via sync LINKS, not dupes."
    a = _build_temp_db()
    ca = db(a)
    _seed_principle(ca, "The console mounts at /console from the dist bundle.")
    payload = _payload_from(ca, "devA", "hostA")
    ca.close()

    b = _build_temp_db()
    cb = db(b)
    _seed_principle(cb, "The console mounts at /console from the dist bundle.")  # identical local
    before = cb.execute("SELECT COUNT(*) FROM principles").fetchone()[0]
    res = ms.import_payload(cb, payload, local_device_id="devB")
    after = cb.execute("SELECT COUNT(*) FROM principles").fetchone()[0]
    check("T_IDENTICAL_matched_local", res["matched_local"] == 1 and res["imported"] == 0, str(res))
    check("T_IDENTICAL_no_new_row", after == before, f"before={before} after={after}")
    cand = cb.execute("SELECT COUNT(*) FROM principles WHERE status='candidate'").fetchone()[0]
    check("T_IDENTICAL_no_candidate", cand == 0, str(cand))
    cb.close()
    os.unlink(a)
    os.unlink(b)


def test_skip_own():
    a = _build_temp_db()
    ca = db(a)
    _seed_principle(ca, "A device must not re-import its own export.")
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


def test_grounding_enqueue_callback():
    a = _build_temp_db()
    ca = db(a)
    pa = _seed_principle(ca, "Imported candidates enter the local grounding queue.")
    cida = _seed_claim(ca, "ck-enqueue", "Candidates are grounded locally.", primary_entity="queue")
    _link_claim(ca, pa, cida)
    payload = _payload_from(ca, "devA", "hostA")
    ca.close()

    b = _build_temp_db()
    cb = db(b)
    seen = []

    def enqueue(conn, kind, pid):
        seen.append((kind, pid))
        # Mirror the real enqueue_job into grounding_jobs so the row is provable.
        conn.execute(
            "INSERT OR IGNORE INTO grounding_jobs "
            "(claim_kind, claim_id, job_type, status, attempts, priority, enqueued_at) "
            "VALUES (?, ?, 'author', 'pending', 0, 2, ?)", (kind, pid, ISO))
        return True

    res = ms.import_payload(cb, payload, local_device_id="devB", enqueue_grounding=enqueue)
    check("T_GROUNDING_callback_fired", len(seen) == 1 and seen[0][0] == "principle", str(seen))
    check("T_GROUNDING_counted", res["grounding_enqueued"] == 1, str(res))
    job = cb.execute(
        "SELECT status, job_type FROM grounding_jobs WHERE claim_kind='principle' AND claim_id=?",
        (res["candidate_ids"][0],)).fetchone()
    check("T_GROUNDING_job_row", job is not None and job["status"] == "pending", str(job and dict(job)))
    cb.close()
    os.unlink(a)
    os.unlink(b)


def test_promote_after_local_grounding():
    # A candidate flips to 'active' ONLY when its claim rollup is 'fresh'.
    b = _build_temp_db()
    cb = db(b)
    # Create a candidate with one CORE claim; initially unverified.
    pid = _seed_principle(cb, "A synced hypothesis becomes truth only after local grounding.",
                          status="candidate")
    cid = _seed_claim(cb, "ck-promote", "Local grounding gates promotion.", primary_entity="grounding")
    _link_claim(cb, pid, cid, role="core")

    # Rollup is 'unverified' (claim never run) -> no promotion.
    r0 = ms.try_promote_candidate(cb, pid, claim_rollup=claim_layer.claim_rollup)
    check("T_PROMOTE_blocked_unverified", r0["promoted"] is False, str(r0))
    st0 = cb.execute("SELECT status FROM principles WHERE id=?", (pid,)).fetchone()["status"]
    check("T_PROMOTE_still_candidate", st0 == "candidate", st0)

    # Local grounding PASSES the claim -> rollup 'fresh' -> promotion.
    cb.execute("UPDATE claims SET last_verdict='pass', grounded_at=?, grounding_due=0 WHERE id=?",
               (ISO, cid))
    cb.commit()
    r1 = ms.try_promote_candidate(cb, pid, claim_rollup=claim_layer.claim_rollup)
    check("T_PROMOTE_now_promoted", r1["promoted"] is True and r1["verdict"] == "fresh", str(r1))
    row = cb.execute("SELECT status, verified_locally_at FROM principles WHERE id=?", (pid,)).fetchone()
    check("T_PROMOTE_status_active", row["status"] == "active", str(dict(row)))
    check("T_PROMOTE_stamped", bool(row["verified_locally_at"]), str(dict(row)))
    cb.close()
    os.unlink(b)


# ===========================================================================
# TWO-DEVICE SIMULATION — A export -> relay file -> B import -> inbox + queue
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
    pa = _seed_principle(ca, "Device A learned: the model-router listens on its documented port.")
    cida = _seed_claim(ca, "ck-router", "The model-router listens on a documented port.",
                       primary_entity="model-router")
    _link_claim(ca, pa, cida)
    export = ms.build_export(ca, dev_a, "deviceA-host")
    Path(relay).write_text(json.dumps(export), encoding="utf-8")
    ca.close()
    print(f"  [A] exported {export['count']} principle(s), device_id={dev_a[:12]}... -> relay file")

    # DEVICE B — distinct DB copy => distinct persisted device id
    b = _build_temp_db(scratch_b)
    cb = db(b)
    dev.reset_cache()
    dev_b = dev.get_device_id(b)
    check("T_TWO_DEVICE_distinct_ids", dev_a != dev_b, f"A={dev_a} B={dev_b}")

    incoming = json.loads(Path(relay).read_text(encoding="utf-8"))

    def enqueue(conn, kind, pid):
        conn.execute(
            "INSERT OR IGNORE INTO grounding_jobs "
            "(claim_kind, claim_id, job_type, status, attempts, priority, enqueued_at) "
            "VALUES (?, ?, 'author', 'pending', 0, 2, ?)", (kind, pid, ISO))
        return True

    res = ms.import_payload(cb, incoming, local_device_id=dev_b, enqueue_grounding=enqueue)
    check("T_TWO_DEVICE_imported", res["imported"] == 1, str(res))
    cand_id = res["candidate_ids"][0]
    print(f"  [B] imported -> candidate principle #{cand_id} (status=candidate, unverified-here)")

    # Candidate is VISIBLE in B's Needs You (inbox) as a synced_candidate item.
    agg.bind(get_db=lambda: db(b), table_exists=_table_exists,
             claim_layer=claim_layer, device_id=dev_b)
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

    # Grounding-queue row proven.
    job = conn2.execute(
        "SELECT status FROM grounding_jobs WHERE claim_kind='principle' AND claim_id=?",
        (cand_id,)).fetchone()
    check("T_TWO_DEVICE_grounding_queued", job is not None and job["status"] == "pending",
          str(job and dict(job)))
    print(f"  [B] grounding_jobs row: principle#{cand_id} status={job['status']}")

    # The candidate is NOT compile-eligible on B (excluded from build_rules).
    rules = agg.build_rules(conn2)
    rule_ids = {r["principle_id"] for r in rules["rules"]}
    check("T_TWO_DEVICE_not_compiled", cand_id not in rule_ids, str(rule_ids))
    print("  [B] candidate correctly EXCLUDED from compiled rules until local grounding passes")

    # Simulate B's local grounding PASSING the claim, then the promotion sweep.
    conn2.execute("UPDATE claims SET last_verdict='pass', grounded_at=?, grounding_due=0 "
                  "WHERE canonical_key='ck-router'", (ISO,))
    conn2.commit()
    promo = ms.try_promote_candidate(conn2, cand_id, claim_rollup=claim_layer.claim_rollup)
    check("T_TWO_DEVICE_promoted_after_local", promo["promoted"] is True, str(promo))
    rules2 = agg.build_rules(conn2)
    rule_ids2 = {r["principle_id"] for r in rules2["rules"]}
    check("T_TWO_DEVICE_now_compiled", cand_id in rule_ids2, str(rule_ids2))
    print("  [B] after LOCAL grounding passed -> candidate promoted to active + now compile-eligible")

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
    test_canonical_linking()
    test_conflict_not_overwrite()
    test_identical_content_links_not_candidate()
    test_skip_own()
    test_grounding_enqueue_callback()
    test_promote_after_local_grounding()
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
