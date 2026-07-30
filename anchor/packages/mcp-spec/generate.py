#!/usr/bin/env python3
# coding: utf-8
"""Regenerate openmcp.json from the LIVE MCP server surface.

The descriptor is a generated artifact; the authoritative surface is whatever
`apps/mcp/mcp-server.py` actually returns from `tools/list`. This script spawns
the server as a subprocess (same JSON-RPC handshake the smoke test uses — no
daemon required, tools/list needs no HTTP connection) and dumps the response
into `openmcp.json` verbatim: name, description, inputSchema, in server order.

Run it whenever the tool surface changes:

    python packages/mcp-spec/generate.py

The drift gate (`apps/mcp/tests/test_openmcp_spec_sync.py`) performs the same
live listing and fails CI when the committed descriptor no longer matches, so
a surface change cannot merge without a matching regeneration.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import threading
from pathlib import Path

SPEC_DIR = Path(__file__).resolve().parent
REPO_ROOT = SPEC_DIR.parents[1]
MCP_SERVER = REPO_ROOT / "apps" / "mcp" / "mcp-server.py"
DESCRIPTOR = SPEC_DIR / "openmcp.json"


def live_tools(timeout: float = 30.0) -> list[dict]:
    """Spawn mcp-server.py, run initialize + tools/list, return the tool list."""
    env = {**os.environ, "CRAG_ANCHOR_MCP_SMOKE": "1"}
    env.setdefault("CRAG_ANCHOR_DB_PATH", str(REPO_ROOT / "db" / "engine.db"))

    proc = subprocess.Popen(
        [sys.executable, str(MCP_SERVER)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=env,
    )
    results: list[dict] = []
    done = threading.Event()

    def _reader(stdout) -> None:
        for raw in stdout:
            line = raw.strip()
            if not line:
                continue
            try:
                obj = json.loads(line)
            except json.JSONDecodeError:
                continue
            if obj.get("id") == 2:
                results.append(obj)
                done.set()
                return
        done.set()

    threading.Thread(target=_reader, args=(proc.stdout,), daemon=True).start()
    try:
        def send(payload: dict) -> None:
            proc.stdin.write((json.dumps(payload) + "\n").encode())
            proc.stdin.flush()

        send({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2024-11-05", "capabilities": {},
            "clientInfo": {"name": "openmcp-generate", "version": "0.0.1"}}})
        done.wait(timeout=0.2)  # brief pause for initialize to land
        done.clear()
        send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        send({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
        if not done.wait(timeout=timeout):
            raise RuntimeError("tools/list timed out")
        proc.stdin.close()
    finally:
        try:
            proc.kill()
        except OSError:
            pass
    if not results:
        raise RuntimeError("no tools/list response from mcp-server.py")
    resp = results[0]
    if "error" in resp:
        raise RuntimeError(f"tools/list error: {resp['error']}")
    tools = resp["result"]["tools"]
    out = []
    for t in tools:
        out.append({
            "name": t["name"],
            "description": t.get("description", ""),
            "inputSchema": t.get("inputSchema", {}),
        })
    return out


def build_descriptor(tools: list[dict]) -> dict:
    return {
        "$schema": "https://openmcp.ai/schema/v1/descriptor.json",
        "name": "crag-anchor",
        "version": "0.4.0",
        "description": (
            f"crag Anchor cross-session memory — {len(tools)} MCP tools "
            "(generated from the live mcp-server.py tools/list response; "
            "regenerate with packages/mcp-spec/generate.py)."
        ),
        "transport": "stdio",
        "tools": tools,
    }


def render(descriptor: dict) -> str:
    return json.dumps(descriptor, indent=2, ensure_ascii=False) + "\n"


def main() -> int:
    tools = live_tools()
    text = render(build_descriptor(tools))
    DESCRIPTOR.write_text(text, encoding="utf-8", newline="\n")
    print(f"wrote {DESCRIPTOR} ({len(tools)} tools)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
