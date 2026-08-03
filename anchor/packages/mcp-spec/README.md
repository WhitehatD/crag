# packages/mcp-spec — OpenMCP descriptor for crag Anchor

## Purpose

`openmcp.json` declares the MCP tools that the crag Anchor MCP server exposes
(`apps/mcp/mcp-server.py`). External MCPs that want to declare crag Anchor
compatibility reference this descriptor.

> **The descriptor is a generated artifact, and that is enforced.** The live
> `apps/mcp/mcp-server.py` `tools/list` handler is the authoritative surface
> (**23 tools**). `generate.py` spawns the server, reads its real `tools/list`
> response, and renders this file; `apps/mcp/tests/test_openmcp_spec_sync.py`
> re-runs that render in CI and fails if the committed bytes differ. A tool
> added, removed, renamed, re-described, or re-schema'd without a regeneration
> cannot merge.

## Tools (23 on the live MCP server)

| Tool | When to use |
|---|---|
| `recall` | Any error; before non-trivial implementation; "do you remember" questions |
| `recall_principle` | BEFORE risky operations touching services / deploys |
| `recall_by_entity` | Before touching a port, service, file, or any tracked entity |
| `list_principles` | Bulk-load a project's principles (keep limit <= 20) |
| `principles_export` | Export compile-eligible principles for the governance back-edge |
| `save_insight` | Root cause confirmed; non-obvious gotcha; corrective feedback (tags are suggested server-side when omitted) |
| `add_token_record` | Session end: log token cost + recall hit/miss counters |
| `get` | Fetch insights **or** principles by explicit ID (bulk, no search) |
| `verify` | Confirm/contradict an insight **or** principle after acting on it |
| `update` | Patch an insight **or** principle in place (confidence = principle-only) |
| `supersede` | Retire an insight **or** principle in favour of a winner (same kind) |
| `arena` | Adjudicate contradicting ID groups (1..N pairs; dry_run first) |
| `clear_suspect` | Clear FALSE-POSITIVE contradiction flags (1..N pairs) |
| `audit` | Review queues: `contradictions`, `grounding`, or `drift` (pattern required for drift) |
| `grounding` | Grounded-memory triage: `audit` -> `check` -> `clear`, plus `jobs` / `history` / `stats` |
| `promote_insight` | 1 ID = promote to principle; 2+ IDs + content = distill |
| `session_diary` | Append/read cross-session diary entries per project |
| `project_context` | Get/set structured project context (branch, status, backlog) |
| `events` | Pending-events queue: list/add/claim/complete/bulk_expire |
| `cost_report` | Token/cost ledger report: totals, per-project breakdown, trend |
| `brief` | One-call coordinator pre-flight: principles + events + grounding + ledger nudge |
| `session_start` | Deterministic session-start context bundle (harness SessionStart hook) |
| `session_end` | Deterministic session-end marker + payoff numbers (SessionEnd hook) |

### Not MCP tools — HTTP only

Eight capabilities were **demoted out of the MCP surface on 2026-07-18** because
every tool schema taxes every session's context. They are still fully supported;
they are reached over the daemon's HTTP API (or the CLI/console on top of it),
not as MCP tools: `recall_stats`, `recent_insights`, `health_check`
(`GET /fail_mode_check`), `graph` (`/graph/siblings`, `/graph/neighbors`,
`/graph/impact`), `engine_guide` (`GET /guide`, `GET /llms.txt`),
`disposition_list`, `staging_triage`, `disposition_resolve` (the inbox surface).

`suggest_tags` was folded into `save_insight` on 2026-07-27 — omit `tags` and
the server suggests them from semantically similar insights. Its
`/suggest_tags` HTTP endpoint remains.

These still appear in `db/capabilities.py` `TOOLS_MANIFEST` (flagged
`"mcp": False`), which is the daemon's FULL self-describing surface and is
therefore a **superset** of this descriptor, not a mirror.

## Updating

When `apps/mcp/mcp-server.py` adds, removes, or changes a tool:

1. Regenerate the descriptor:
   ```bash
   python packages/mcp-spec/generate.py
   ```
2. Update the table above (it is prose, not generated — the gate does not
   read it).
3. Update `apps/mcp/tests/test_mcp_smoke.py` (`EXPECTED_TOOLS` asserts the
   surface EXACTLY — extra or missing tools fail CI) and, if the tool is also
   described in `db/capabilities.py`, keep the `"mcp"` flag honest
   (`db/tests/test_capabilities_manifest_sync.py` gates that pairing).
4. Commit together.

Three gates now cover this artifact, each catching a different drift class:

| Gate | Catches |
|---|---|
| `apps/mcp/tests/test_openmcp_spec_sync.py` | descriptor ≠ live server (names, order, schemas, bytes) |
| `apps/mcp/tests/test_mcp_smoke.py` | server ≠ the intended surface (a tool silently added/dropped) |
| `db/tests/test_capabilities_manifest_sync.py` | capabilities manifest ≠ server (the `/guide` count lying) |

All three run in the monorepo `.github/workflows/test.yml` anchor job (the
nested `anchor/.github/workflows/ci.yml` was invisible to GitHub Actions —
deleted 2026-08-03; its checks were migrated into the root workflow), which
executes every `apps/mcp/tests/test_*.py` and `db/tests/test_*.py`.
