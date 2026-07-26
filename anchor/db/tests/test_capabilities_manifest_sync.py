#!/usr/bin/env python3
# coding: utf-8
"""capabilities.py <-> mcp-server.py drift check.

Standalone (no pytest — mirrors test_write_gate.py).

Origin (2026-07-27): GET /guide reported mcp_tool_count=32 while
apps/mcp/mcp-server.py actually registered 24 Tool() objects — 8 entries in
TOOLS_MANIFEST were demoted to HTTP-only on 2026-07-18 but never flagged, so
render_guide() kept counting them. capabilities.py's own docstring claims
"mcp-server.py imports _TOOLS_MANIFEST" but it never did; the two lists were
hand-maintained independently and drifted apart silently for 9 days before an
audit caught it via a live probe, not by reading either file in isolation.

This test is the falsifier: it parses mcp-server.py's actual `Tool(name=...)`
registrations by regex (no import — mcp-server.py pulls in the full daemon
stack) and asserts they are EXACTLY the TOOLS_MANIFEST entries not flagged
"mcp": False. Either list drifting from the other fails CI, not just /guide.

Tests:
  T_COUNT_MATCHES_SERVER  — mcp_tool_count == the number of Tool() literals
                             in mcp-server.py.
  T_NAMES_MATCH_EXACTLY   — the manifest's mcp-flagged name set is IDENTICAL
                             to mcp-server.py's registered name set (catches
                             a same-COUNT-but-different-NAMES drift too).
  T_HTTP_ONLY_ARE_EXCLUDED— every "mcp": False entry is absent from
                             mcp-server.py (a demoted tool that's secretly
                             still registered is its own kind of drift).

Exit codes: 0 = all pass, 1 = any failure.

Run:
  python db/tests/test_capabilities_manifest_sync.py
"""
from __future__ import annotations

import re
import sys
from pathlib import Path

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

DB_DIR = Path(__file__).resolve().parents[1]
REPO_ROOT = DB_DIR.parent
MCP_SERVER_PATH = REPO_ROOT / "apps" / "mcp" / "mcp-server.py"

if str(DB_DIR) not in sys.path:
    sys.path.insert(0, str(DB_DIR))

import capabilities  # noqa: E402

FAILURES: list[str] = []
PASSES: list[str] = []


def check(name: str, cond: bool, detail: str = "") -> None:
    if cond:
        PASSES.append(name)
        print(f"  [v] {name}")
    else:
        FAILURES.append(f"{name}: {detail}")
        print(f"  [x] {name}: {detail}")


def _registered_server_tool_names() -> set[str]:
    """Parse mcp-server.py's Tool(name="...") literals without importing it
    (mcp-server.py pulls in the whole daemon stack — too heavy for a unit
    test, and not the point: we're checking the SOURCE TEXT stays in sync)."""
    text = MCP_SERVER_PATH.read_text(encoding="utf-8", errors="replace")
    return set(re.findall(r'Tool\(\s*name="([a-z_]+)"', text))


def run_T_MANIFEST_SYNC():
    server_names = _registered_server_tool_names()
    manifest_mcp_names = {
        t["name"] for t in capabilities.TOOLS_MANIFEST if t.get("mcp", True)
    }
    manifest_http_only_names = {
        t["name"] for t in capabilities.TOOLS_MANIFEST if not t.get("mcp", True)
    }
    guide = capabilities.render_guide()

    check(
        "T_COUNT_MATCHES_SERVER",
        guide["mcp_tool_count"] == len(server_names),
        f"guide reports {guide['mcp_tool_count']}, "
        f"mcp-server.py registers {len(server_names)}",
    )
    check(
        "T_NAMES_MATCH_EXACTLY",
        manifest_mcp_names == server_names,
        f"manifest-only: {sorted(manifest_mcp_names - server_names)}, "
        f"server-only: {sorted(server_names - manifest_mcp_names)}",
    )
    check(
        "T_HTTP_ONLY_ARE_EXCLUDED",
        not (manifest_http_only_names & server_names),
        f"flagged mcp=False but still registered in mcp-server.py: "
        f"{sorted(manifest_http_only_names & server_names)}",
    )


def main():
    run_T_MANIFEST_SYNC()

    total = len(PASSES) + len(FAILURES)
    print(f"\n{'=' * 60}")
    print(f"Results: {len(PASSES)}/{total} passed, {len(FAILURES)} failed")
    if FAILURES:
        print("\nFailed:")
        for f in FAILURES:
            print(f"  - {f}")
        sys.exit(1)
    else:
        print("All tests passed.")
        sys.exit(0)


if __name__ == "__main__":
    main()
