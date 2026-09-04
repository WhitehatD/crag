# crag Anchor architecture

An honest, high-level map of the system. Everything here is derived from the
code in this repo; file paths are given so you can verify any claim.

> Historical note: comments in the code reference design revisions ("REV 6",
> "Phase 25", "WS2", insight/principle `#NNNN` ids). Those refer to the
> internal design history of the engine; the numbered documents themselves are
> not part of this repo. This file is the current authoritative overview.

---

## 1. Process topology

Three processes, one datastore:

```
agent session (Claude Code / Cursor)
   │ stdio (MCP protocol)
   ▼
apps/mcp/mcp-server.py        ← 22 MCP tools; a THIN HTTP client. No SQLite
   │ HTTP, localhost             fallback: if the daemon is down it returns a
   ▼                             loud structured error, never stale data.
apps/daemon/engine_daemon.py  ← FastAPI daemon, default bind 127.0.0.1:8786.
   │                             Holds the embedding model in RAM; owns ALL
   ▼                             DB writes and background loops.
db/engine.db                  ← SQLite in WAL mode. Single file, plus
                                 sidecar state DBs for capture + token events.
```

- **Console entry points** (`pyproject.toml [project.scripts]`): `crag-anchor`
  (daemon), `crag-anchor-mcp` (MCP server), `crag-anchor-cli` (operator
  lifecycle tooling: migrate / backfill / decay). The `crag_anchor/` package
  contains thin runpy shims that execute the single-file app scripts from the
  checkout.
- **Path/bind resolution** (`db/engine_paths.py`): every path and the daemon
  bind resolve as *env var → `db/stack.toml` → repo-relative default*. Env
  always wins; deleting `stack.toml` breaks nothing.
- **Migrations** (`db/migrations/*.sql`, applied by `crag-anchor-cli migrate`
  and auto-applied by the daemon on boot against an empty DB): numbered,
  append-only, idempotent (version-checked against `schema_version`).

## 2. Memory model

Two trust layers plus the verification substrate:

| Layer | Table | Trust semantics |
|---|---|---|
| **Insights** | `insights` | Raw memories (gotchas, patterns, decisions). Confidence starts ~0.5, moves with `verify` (+0.1 / -0.2), decays when unused. |
| **Principles** | is_rule=1 insights (migration 037 collapsed the standalone `principles` table) | Distilled, high-trust rules. Seeded at 0.9 by promotion; gentler verify deltas (+0.05 / -0.1). Loaded first at session pre-flight; they override conflicting raw insights. |
| **Assertions** | `assertions` + `assertion_runs` (append-only) + `assertion_anchors` (migration 036) | Executable checks authored **in-band by the agent that just proved them**, at save time — the real verification substrate (§4). No server-side decomposer. |
| **Claims** | `claims` + `insight_claims` | Read-only history. `_claim_verdict`/`claim_rollup` (`db/claim_layer.py`) serve the console's Claims view and the insight-detail drawer; nothing writes a new row. |

Auto-promotion: the daemon promotes an insight to a principle when confidence
≥ 0.85 with ≥ 3 verifies and a positive streak (see the lifecycle loops in
`engine_daemon.py`). Weekly decay lowers confidence of unrecalled insights.

**Entity graph** (`db/entity_extract.py`, `db/entity_normalize.py`, migration
027): every save extracts typed entities (port, ip, domain, path, service,
file, classname, env_var), normalizes them into canonical rows
(`entity_canonical`) with typed relations (`entity_relations`). The `graph`
MCP tool traverses it: `siblings` (claims sharing entities), `neighbors` (one
entity's relations), `impact` (1-hop blast radius of an entity change).

## 3. Recall path

`POST /recall` (daemon) → hybrid ranking: cosine similarity over
all-MiniLM-L6-v2 embeddings (via fastembed/onnxruntime, model cached in
`model-cache/`) + BM25 full-text + confidence weighting. Matching principles
ride along with insight hits.

Every assertion is one of four states, all mechanical, none derived from a
clock (`docs/THE-LOOP.md` "Truth semantics"): **passing** (ran, passed, shown
with when it last ran) / **failing** (ran, failed — bannered, never
delivered as true) / **unchecked** (has a check that has never run) /
**no-check** (story: recallable, never presented as verified). **No TTL,
ever** — an assertion's state changes only on a run, never on age alone.

**Access refreshes.** `POST /recall` and `GET /assertions` both enqueue
re-runs for the assertions belonging to the insights they touched
(`assertions.for_insight_ids` → `_run_and_record_batch`,
`apps/daemon/engine_daemon.py`), always async, never in the recall hot path.
A separate continuous sweep (`assertions.due_for_reverify`) picks up
everything else on a rolling basis, deduplicated by `substrate_fp` so N
assertions about one unchanged file cost one grep. Concurrent batches cannot
double-run the same assertion — an in-process claim-and-run guard
(`_INFLIGHT_ASSERTION_IDS` + lock) makes the first batch to claim a row own
it. Hot memories stay honest because using them re-tests them; memory nobody
touches costs nothing and the continuous sweep covers it anyway.

## 4. Assertion substrate (`db/assertions.py`, `db/checks.py`)

An insight is a narrative; verification runs on **assertions** — executable
checks authored **in-band by the agent that just proved them**, in the same
`save_insight` call, with no server-side decomposer and no classification
step (`docs/THE-LOOP.md` §"The unit: an assertion, not a note"). Migration
036 (`assertions` + append-only `assertion_runs` + `assertion_anchors`).

The only taxonomy axis is *who runs the check* — mechanical (the executor,
free, deterministic) vs judged (an LLM reading named, gathered evidence,
costs a key). Dispatch (`checks.KINDS`): `file_contains`, `config_key`,
`port`, `http`, `git_history`, `command_output` (mechanical) and `judged`.
Grammar is constrained by design — no free-form shell from the save path: the
five mechanical file/config/port/http/git kinds are parameterized templates,
never interpolated code; `command_output` is a read-only allowlist with a
required output assertion, never a bare exit-0.

**Birth-run.** The executor runs every authored assertion once, outside any
write transaction, immediately at save. A malformed spec bounces back with
the evidence attached — "you just saved something reality disagrees with" —
never blocking the save itself (capture is sacred).

Rollup: `/principles/export?compile_eligible=true` filters to principles
whose linked claim/assertion health is `passing` — a rule with no assertions
exports `claim_health='no-check'` and does not compile. That is the evidence
gate working as designed, not a bug (tested in
`apps/daemon/tests/test_principles_export_drain.py`).

Routing isolation (`assert_no_interactive_proxy`): background LLM roles must
never ride an interactive session's local proxy; they use the configured
provider directly (§6).

## 5. Write path & disposition

- **Write gate** (`db/write_gate.py`): every save passes hard gates — schema
  validation, a live-credential secret scan (AWS keys, PATs, private keys...)
  — then lifecycle resolution (new / update / supersede / noop against
  near-duplicates). Non-clean writes route to `insights_staging`, not the
  corpus.
- **Capture events** (`db/capture/`): a gate failure, a blocked hook or a red
  CI job is pushed to `POST /capture/event` by the thing that hit it, via the
  `emit_event.py` CLI (optional shared-secret token auth). Events land in
  staging — **capture never writes the corpus directly**. Nothing tails a
  transcript, runs on a timer, or asks a model what a session meant; the agent
  builds the ledger (THE-LOOP §14).
- **Disposition engine** (`db/disposition.py`, migrations 031–033): every
  staging row is a proposed state transition with a policy tier:
  - **T0 auto** — clean provenance, executes automatically, logged.
  - **T1 agent-delegable** — needs session capability `granted`.
  - **T2 human** — secret-flagged / high-impact; only `human_approved` may
    accept. An agent alone gets `requires_human`.
  A drain-SLA sweep ages every entry toward a terminal-or-safe outcome
  (T1/T2 default to `defer`, never blind auto-accept).
- **Conflict resolution**: conflicting claims are resolved only when a caller
  explicitly supplies a pair — `arena` adjudicates it with supersede
  provenance. There is no automatic contradiction detection or flagging.

## 6. LLM provider seam (`db/llm_client.py`, `db/llm_config.py`)

One provider abstraction, four backends, selected by config only:

| Provider | Auth | Use |
|---|---|---|
| `anthropic-oauth` (default) | local Claude Code OAuth token | zero-config local mode; bills the subscription, guarded by budgets |
| `anthropic-api` | `ANTHROPIC_API_KEY` | server/team mode, metered |
| `openai` | `OPENAI_API_KEY` | OpenAI-compatible endpoints |
| `ollama-local` | none | local models, zero marginal cost |

Per-role model selection (`[models]` in `db/stack.toml`), with `extract`
(`db/capture/extractor.py`, §5) as the only defined role. A role with no
entry falls back to the primary model. Fail-open: any client error returns
`None` and the caller degrades gracefully.

## 7. Observability & self-description

- `GET /health` — daemon health + model state.
- `GET /metrics` — Prometheus text (`crag_anchor_*` counters/gauges).
- `GET /guide`, `GET /llms.txt` — machine-readable surface docs
  (`db/capabilities.py`); also exposed as the `engine_guide` MCP tool and the
  `engine://guide` MCP resource.
- Token ledger (`token_ledger` table, `cost_report`/`add_token_record` tools):
  per-session token cost plus empirical memory-value counters (recall hits
  that changed the approach, repeated errors already covered by a saved
  insight, novel saves).

## 8. Overlay modules (`crag_anchor.modules`)

A private or superset deployment can extend the daemon with extra routes and
console modules WITHOUT forking or editing the engine. The public daemon
discovers overlay modules at startup (after the core routes mount) and mounts
each one fail-soft. This is the dependency-inversion seam. The reference shape:
an operator keeps a separate, private repo (or directory excluded by
`.gitignore`) holding an overlay module, puts that directory on `PYTHONPATH`,
and names the module in `CRAG_ANCHOR_MODULES` — the overlay rides whatever
install of the engine is active (an editable `pip install -e anchor` checkout
works fine) instead of maintaining a daemon fork. If a capability needs a seam
that doesn't exist, the seam is added to the public engine; an overlay that
patches around the seam has become a fork.

**Two discovery channels** (unioned; an overlay listed in both loads once):

| Channel | Source | Use |
|---|---|---|
| Entry points | group `crag_anchor.modules` in the overlay's `pyproject.toml` | pip-installed overlays |
| Env var | `CRAG_ANCHOR_MODULES` — comma-separated importable module names | dev/checkout overlays that are not pip-installed themselves |

**Module protocol** (all parts optional — match what your overlay needs; this is
the same shape the core `aggregates`/`session_lifecycle` modules already use, so
no new contract is invented):

- `bind(**kwargs)` — dependency injection, called once at load. The daemon
  passes, by keyword, whichever of `get_db`, `table_exists`, `aggregates`,
  `claim_layer` your signature declares (introspected; a `**kwargs` signature
  receives all of them). Omit `bind` entirely if you need no daemon internals.
- `register(aggregates)` — called with the `aggregates` module so the overlay
  can idempotently append its module dict to `aggregates.CORE_MODULES`, which is
  what `GET /console/modules` returns. This is how an overlay's nav module shows
  up in the console manifest alongside the core modules.
- `router` — an `APIRouter`; if present it is mounted via
  `app.include_router(router)`, adding the overlay's HTTP routes.

**Fail-soft contract:** discovery is per-module isolated. A module that raises
during load logs a single `ERROR` line (`overlay module '<name>' failed to load
— SKIPPED: <exc>`) and is skipped; the daemon still boots and sibling overlays
are unaffected. With no overlays present the behavior is byte-for-byte the core
engine (the manifest returns only the core modules).

## 9. Testing

Test suites are standalone scripts (no pytest dependency): each file under
`apps/daemon/tests/`, `apps/mcp/tests/`, `db/tests/` builds a temp DB from the
real migrations, exercises the target module directly, and exits 0/1. Run any
of them with plain `python <file>`. `scripts/test-timestamp-convention.py` is a
repo-wide gate: all TEXT timestamps must be written by Python UTC ISO-8601
(never SQLite `datetime('now')`) because mixing the two formats corrupts
lexical ordering.
