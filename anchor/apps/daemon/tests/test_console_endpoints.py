#!/usr/bin/env python3
"""Console static-mount fail-soft test, plus a regression guard that the
claim-layer browser endpoints (/claims, /claims/{id}, /claims/contradictions,
/api/objects/claim/{id}) stay deleted. The console's dedicated Claims list
page is gone — Browser.tsx renders claim lineage inline via
/query/insights/{id} (db/claim_layer.py), which is unrelated to these routes.

Standalone (no pytest — mirrors test_ws3a_endpoints.py / test_disposition_engine.py).
Builds a THROWAWAY temp DB from schema.sql + every migration (no dependency on
any live DB / live daemon), swaps daemon.DB_PATH, and drives the FastAPI app
via TestClient (no lifespan => no model/loops).

Exit codes: 0 = all pass, 1 = any failure.

Run:
  python apps/daemon/tests/test_console_endpoints.py
"""
from __future__ import annotations

import importlib.util
import os
import re
import sqlite3
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
DB_DIR = REPO_ROOT / "db"
SCHEMA = DB_DIR / "schema.sql"
MIGRATIONS_DIR = DB_DIR / "migrations"
DAEMON_PY = REPO_ROOT / "apps" / "daemon" / "engine_daemon.py"

FAILURES: list[str] = []
PASSES: list[str] = []


def check(name: str, cond: bool, detail: str = ""):
    if cond:
        PASSES.append(name)
        print(f"  [v] {name}")
    else:
        FAILURES.append(f"{name}: {detail}")
        print(f"  [X] {name}  -- {detail}")


_TOLERATE = ("duplicate column name", "already exists", "no such table")


def _apply_migration(conn: sqlite3.Connection, path: Path) -> None:
    """Apply an additive migration file, tolerating the re-run errors the
    daemon's own migrator tolerates (duplicate column / already exists).

    Split on ';' but re-join any chunk that opened a trigger BEGIN..END block so
    trigger bodies (migrations 003/005) execute as one statement. All tables
    they touch already exist from schema.sql, so those are effectively no-ops."""
    raw = path.read_text(encoding="utf-8")
    # Strip inline "-- ..." comments to end-of-line (migrations never carry "--"
    # inside a string literal) so a ';' hidden in a trailing column comment does
    # not truncate a CREATE statement mid-body.
    no_comments = "\n".join(
        re.sub(r"--.*$", "", ln) for ln in raw.splitlines()
    )
    # Some migrations wrap themselves in "BEGIN;"/"COMMIT;" (+ a foreign_keys
    # toggle) for their own transactional atomicity — NOT a trigger's
    # BEGIN..END body. Match ONLY the semicolon-terminated form here: a
    # trigger's bare "BEGIN" carries NO semicolon on its own line
    # (`CREATE TRIGGER ... BEGIN\n ... \nEND;`), which the depth-tracker below
    # MUST still see to correctly buffer that trigger's internal semicolons as
    # one statement. Stripping on the bare form (no `;`) breaks that —
    # Python's sqlite3 already manages an implicit transaction per statement
    # here, so only the exact top-level self-transaction spelling needs
    # removing.
    no_comments = "\n".join(
        ln for ln in no_comments.splitlines()
        if ln.strip().upper() not in ("BEGIN;", "COMMIT;")
        and not ln.strip().upper().startswith("PRAGMA FOREIGN_KEYS")
    )
    chunks = no_comments.split(";")
    stmts: list[str] = []
    buf = ""
    depth = 0
    for chunk in chunks:
        buf = buf + chunk if buf else chunk
        # Track BEGIN/END nesting so a trigger body isn't cut at its inner ';'.
        depth += len(re.findall(r"\bBEGIN\b", chunk, re.I))
        depth -= len(re.findall(r"\bEND\b", chunk, re.I))
        if depth > 0:
            buf += ";"
            continue
        stmts.append(buf)
        buf = ""
    if buf.strip():
        stmts.append(buf)
    for stmt in stmts:
        s = stmt.strip()
        if not s:
            continue
        try:
            conn.execute(s)
        except sqlite3.OperationalError as exc:
            if any(t in str(exc).lower() for t in _TOLERATE):
                continue
            raise


def build_temp_db() -> str:
    fd, path = tempfile.mkstemp(suffix=".db", prefix="console-test-")
    os.close(fd)
    conn = sqlite3.connect(path)
    # schema.sql carries trigger BEGIN..END blocks — executescript parses those
    # correctly (a naive ';' split would truncate them).
    conn.executescript(SCHEMA.read_text(encoding="utf-8"))
    conn.commit()
    for mig in sorted(MIGRATIONS_DIR.glob("*.sql")):
        _apply_migration(conn, mig)
        conn.commit()
    conn.close()
    print(f"temp DB: {path}")
    return path


def load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, str(path))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


TEMP_DB = build_temp_db()
daemon = load_module("engine_daemon_consoletest", DAEMON_PY)
daemon.DB_PATH = Path(TEMP_DB)

from fastapi.testclient import TestClient  # noqa: E402
client = TestClient(daemon.app)  # no lifespan => no model/loops

# ---------------------------------------------------------------------------
print("\n== claim-layer browser endpoints stay deleted ==")
# Route removed, not silently swallowed by a still-live dynamic segment —
# a leftover dynamic route matching these paths would 422 on int-parse
# (e.g. "contradictions" as {claim_id}), not 404.
for path in ("/claims", "/claims/1", "/claims/contradictions", "/api/objects/claim/1"):
    r = client.get(path)
    check(f"{path}: route removed", r.status_code == 404, f"status={r.status_code} body={r.text[:160]}")

# ---------------------------------------------------------------------------
print("\n== /console static-mount fail-soft ==")
# In this test the console has NOT been built (no apps/console/dist), so the
# mount registers the JSON build-hint route rather than a StaticFiles handler.
dist = REPO_ROOT / "apps" / "console" / "dist" / "index.html"
if dist.is_file():
    r = client.get("/console/")
    check("/console served (dist present)", r.status_code == 200, str(r.status_code))
else:
    r = client.get("/console")
    d = r.json()
    check("/console fail-soft: 503 + build hint",
          r.status_code == 503 and d.get("error") == "console not built"
          and "npm run build" in d.get("hint", ""), f"{r.status_code} {r.text[:160]}")

# ---------------------------------------------------------------------------
print(f"\n{len(PASSES)} passed, {len(FAILURES)} failed")
if FAILURES:
    for f in FAILURES:
        print(f"FAIL: {f}")
    sys.exit(1)
print("ALL PASS")
sys.exit(0)
