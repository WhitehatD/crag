#!/usr/bin/env python3
# coding: utf-8
"""openmcp.json <-> live MCP server drift gate.

Standalone (no pytest — mirrors test_mcp_smoke.py / test_capabilities_manifest_sync.py).

Origin (2026-07-30 publication audit): packages/mcp-spec/README.md promised the
descriptor was regenerated from the live `tools/list` surface and kept exactly
matched, but nothing enforced it and nothing generated it. The committed file
carried 30 tools — the pre-2026-07-18 surface, seven of which no longer exist
as MCP tools — and its own `description` field claimed a third number (26).
Three mutually inconsistent counts, none of them right, because the artifact
was hand-maintained while being labelled generated.

This test is the falsifier. It re-runs the SAME generation the checked-in file
came from (packages/mcp-spec/generate.py, which spawns mcp-server.py and reads
its real tools/list response) and byte-compares the result against the file on
disk. Any tool added, removed, renamed, re-described, or re-schema'd without a
regeneration fails here.

Tests:
  T_TOOL_NAMES     — descriptor's tool-name set == the live server's set.
  T_TOOL_ORDER     — descriptor preserves the server's registration order
                     (order is part of the generated artifact; a reorder
                     without regeneration is still drift).
  T_SCHEMAS_MATCH  — every tool's description + inputSchema match the live
                     server exactly (a silently-edited schema is the drift
                     class a name-only check misses).
  T_BYTE_IDENTICAL — the whole file is byte-identical to a fresh render, so
                     the header count/description can't drift either.

Exit codes: 0 = all pass, 1 = any failure. Fix a failure by running:
    python packages/mcp-spec/generate.py

Run:
  python apps/mcp/tests/test_openmcp_spec_sync.py
"""
from __future__ import annotations

import importlib.util
import json
import sys
from pathlib import Path

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

REPO_ROOT = Path(__file__).resolve().parents[3]
SPEC_DIR = REPO_ROOT / "packages" / "mcp-spec"
DESCRIPTOR = SPEC_DIR / "openmcp.json"
GENERATOR = SPEC_DIR / "generate.py"

FAILURES: list[str] = []
PASSES: list[str] = []


def check(name: str, cond: bool, detail: str = "") -> None:
    if cond:
        PASSES.append(name)
        print(f"  [v] {name}")
    else:
        FAILURES.append(f"{name}: {detail}")
        print(f"  [x] {name}: {detail}")


def _load_generator():
    spec = importlib.util.spec_from_file_location("mcp_spec_generate", GENERATOR)
    mod = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(mod)
    return mod


def main() -> int:
    print("== openmcp.json spec-sync gate ==")
    if not DESCRIPTOR.exists():
        print(f"FAIL: descriptor missing at {DESCRIPTOR}", file=sys.stderr)
        return 1
    if not GENERATOR.exists():
        print(f"FAIL: generator missing at {GENERATOR}", file=sys.stderr)
        return 1

    gen = _load_generator()
    try:
        live = gen.live_tools()
    except Exception as exc:  # server failed to start / timed out
        print(f"FAIL: could not list live MCP tools: {exc}", file=sys.stderr)
        return 1

    committed = json.loads(DESCRIPTOR.read_text(encoding="utf-8"))
    committed_tools = committed.get("tools", [])

    live_names = [t["name"] for t in live]
    committed_names = [t["name"] for t in committed_tools]

    missing = sorted(set(live_names) - set(committed_names))
    extra = sorted(set(committed_names) - set(live_names))
    check(
        "T_TOOL_NAMES",
        not missing and not extra,
        f"missing from descriptor: {missing}; not on server: {extra}",
    )

    check(
        "T_TOOL_ORDER",
        live_names == committed_names,
        f"live={live_names} descriptor={committed_names}",
    )

    schema_diffs = []
    committed_by_name = {t["name"]: t for t in committed_tools}
    for t in live:
        c = committed_by_name.get(t["name"])
        if c is None:
            continue
        if c.get("description") != t["description"]:
            schema_diffs.append(f"{t['name']}: description differs")
        if c.get("inputSchema") != t["inputSchema"]:
            schema_diffs.append(f"{t['name']}: inputSchema differs")
    check("T_SCHEMAS_MATCH", not schema_diffs, "; ".join(schema_diffs[:6]))

    fresh = gen.render(gen.build_descriptor(live))
    on_disk = DESCRIPTOR.read_text(encoding="utf-8")
    check(
        "T_BYTE_IDENTICAL",
        fresh == on_disk,
        "descriptor is stale — run: python packages/mcp-spec/generate.py",
    )

    print()
    print("=" * 60)
    print(f"Results: {len(PASSES)}/{len(PASSES) + len(FAILURES)} passed, {len(FAILURES)} failed")
    if FAILURES:
        for f in FAILURES:
            print(f"  FAIL {f}")
        print("Fix: python packages/mcp-spec/generate.py")
        return 1
    print(f"openmcp.json is in sync with the live MCP surface ({len(live)} tools).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
