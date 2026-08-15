#!/usr/bin/env python3
# coding: utf-8
"""capabilities.ENDPOINTS_MANIFEST <-> live FastAPI route table drift check.

Standalone (no pytest — mirrors test_console_endpoints.py / test_ws3a_endpoints.py).

Origin (2026-08-15): db/tests/test_capabilities_manifest_sync.py validates the
manifest's TOOLS list against apps/mcp/mcp-server.py, but NOTHING validated
ENDPOINTS_MANIFEST against the app's actual routes. ENDPOINTS_MANIFEST is what
/guide and /llms.txt advertise as the external HTTP contract, so a route deleted
(or renamed, or re-parameterized) without touching capabilities.py left the
daemon advertising an endpoint that 404s — silently, until a caller tried it.
A dead-endpoint sweep deleted 23 routes across several commits before anyone
checked the manifest.

Direction matters, and only ONE direction is an error:

  manifest -> route   HARD FAILURE. An advertised path with no live route is a
                      broken promise to every consumer of /guide and /llms.txt.

  route -> manifest   NOT an error. The manifest is deliberately a SUBSET:
                      internal/ops/console routes (/subscribe, /overview,
                      /disposition/*, /docs, the /console mount, …) are live but
                      intentionally unadvertised. Unadvertised routes are only
                      printed, for eyeballs, never failed on.

Tests:
  T_ADVERTISED_PATHS_ARE_LIVE   — every manifest path resolves to a real route
                                  (path params normalized to a generic marker,
                                  so this fails only on a genuinely absent
                                  route, not on a parameter-name difference).
  T_ADVERTISED_METHODS_MATCH    — the advertised HTTP method is one the live
                                  route actually accepts (GET advertised for a
                                  POST-only route is just as broken as a 404).
  T_PATH_TEMPLATES_MATCH_EXACTLY— the manifest's path string equals the route's
                                  path template VERBATIM, parameter names
                                  included ({id} vs {insight_id} is documented
                                  drift: /guide's readers template URLs off
                                  these names).

Exit codes: 0 = all pass, 1 = any failure.

Run:
  python apps/daemon/tests/test_endpoint_manifest_sync.py
"""
from __future__ import annotations

import importlib.util
import re
import sys
from pathlib import Path

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

REPO_ROOT = Path(__file__).resolve().parents[3]
DB_DIR = REPO_ROOT / "db"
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


def load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, str(path))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


def collect_routes(routes, prefix: str = "") -> dict[str, set[str]]:
    """path template -> set of accepted methods, walking the whole tree.

    Three shapes live in app.routes:
      * APIRoute/Route      — has .path (+ .methods)
      * Mount (e.g. /console) — has .path and nested .routes; methods is None,
                              recorded as the wildcard "*"
      * fastapi.routing._IncludedRouter (FastAPI >= 0.140) — the wrapper
                              include_router() leaves behind; the real routes
                              hang off .original_router, so the mounted routers
                              (aggregates.py's /overview, /inbox, /rules,
                              /projects, /systems, /lineage/*, /console/modules;
                              session_lifecycle.py's /session/start|end) are
                              only visible after unwrapping it. /lifecycle/*
                              routes are direct @app registrations and are
                              visible either way — this unwrap doesn't affect
                              them.
    """
    out: dict[str, set[str]] = {}

    def add(path: str, methods) -> None:
        out.setdefault(path, set()).update(methods or {"*"})

    for r in routes:
        inner = getattr(r, "original_router", None)
        if inner is not None:
            for p, m in collect_routes(inner.routes, prefix + getattr(inner, "prefix", "")).items():
                add(p, m)
            continue
        path = getattr(r, "path", None)
        if path is None:  # pragma: no cover — unknown route shape
            print(f"  (!) unhandled route object: {type(r)}")
            continue
        add(prefix + path, getattr(r, "methods", None))
        sub = getattr(r, "routes", None)
        if sub:
            for p, m in collect_routes(sub, prefix + path).items():
                add(p, m)
    return out


def normalize(path: str) -> str:
    """{insight_id} -> {} so param NAMES don't decide whether a route exists."""
    return re.sub(r"\{[^}]*\}", "{}", path)


if str(DB_DIR) not in sys.path:
    sys.path.insert(0, str(DB_DIR))

daemon = load_module("engine_daemon_manifesttest", DAEMON_PY)
import capabilities  # noqa: E402  (daemon import puts db/ on sys.path too)

ROUTES = collect_routes(daemon.app.routes)
BY_NORMALIZED: dict[str, list[str]] = {}
for _p in ROUTES:
    BY_NORMALIZED.setdefault(normalize(_p), []).append(_p)

MANIFEST = capabilities.ENDPOINTS_MANIFEST
print(f"live routes: {len(ROUTES)}   advertised endpoints: {len(MANIFEST)}")

# ---------------------------------------------------------------------------
print("\n== every advertised path is live ==")
missing = [e["path"] for e in MANIFEST if normalize(e["path"]) not in BY_NORMALIZED]
check(
    "T_ADVERTISED_PATHS_ARE_LIVE",
    not missing,
    f"advertised in capabilities.ENDPOINTS_MANIFEST but no route serves them: {missing}",
)

# ---------------------------------------------------------------------------
print("\n== every advertised method is accepted by its route ==")
bad_methods = []
for e in MANIFEST:
    live = BY_NORMALIZED.get(normalize(e["path"]))
    if not live:
        continue  # already reported above
    accepted = set()
    for p in live:
        accepted |= ROUTES[p]
    if "*" not in accepted and e["method"].upper() not in accepted:
        bad_methods.append(f"{e['method']} {e['path']} (route accepts {sorted(accepted)})")
check(
    "T_ADVERTISED_METHODS_MATCH",
    not bad_methods,
    f"method drift: {bad_methods}",
)

# ---------------------------------------------------------------------------
print("\n== advertised path templates match the route verbatim ==")
param_drift = []
for e in MANIFEST:
    live = BY_NORMALIZED.get(normalize(e["path"]))
    if not live:
        continue  # already reported above
    if e["path"] not in live:
        param_drift.append(f"manifest {e['path']} != route {live}")
check(
    "T_PATH_TEMPLATES_MATCH_EXACTLY",
    not param_drift,
    f"parameter-name drift between manifest and routes: {param_drift}",
)

# ---------------------------------------------------------------------------
# Informational ONLY — the manifest is a deliberate subset (internal routes are
# not advertised), so this list is never a failure.
advertised = {normalize(e["path"]) for e in MANIFEST}
unadvertised = sorted(p for p in ROUTES if normalize(p) not in advertised)
print(f"\n(i) {len(unadvertised)} live-but-unadvertised routes (by design, not a failure):")
print("    " + ", ".join(unadvertised))

# ---------------------------------------------------------------------------
print(f"\n{len(PASSES)} passed, {len(FAILURES)} failed")
if FAILURES:
    for f in FAILURES:
        print(f"FAIL: {f}")
    sys.exit(1)
print("ALL PASS")
sys.exit(0)
