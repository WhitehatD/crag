# crag Gate

**The rule rides the request.**

> 🚦 **Part of [crag](../README.md) — the enforcement plane of the loop.** crag is
> one tool that captures agent lessons → verifies them → compiles the proven ones
> into rules → **enforces them on every model request** (that's Gate) → learns from
> violations. Standalone and monorepo layout: [`../README.md`](../README.md).

crag Gate is a universal, provider-neutral LLM gateway. Point any agentic
harness at it with a one-line baseURL change and it:

1. **Injects your compiled governance rules into every request** — stable,
   prompt-cache-friendly, versioned. The model cannot skip rules that ride the
   request itself.
2. **Enforces spend caps at the transport layer** — daily tokens, daily USD,
   per-request max. Refusals are launch-blocking, not advisory.
3. **Denies dangerous tool calls by policy** — name + parameter regex, with a
   well-formed rewrite so agents don't retry forever.
4. **Captures failures and telemetry** as a versioned event stream.

Zero runtime dependencies. Node.js ≥ 20. Anthropic Messages and
OpenAI-compatible Chat Completions endpoints.

---

## The crag ecosystem

crag Gate is the third sovereign piece of the crag ecosystem:

- **crag** — the governance compiler CLI (`@whitehatd/crag`). One
  `governance.md` compiled to CI, hooks, and every agent's rules file.
- **crag Anchor** — the memory/claims engine. Captures failures, verifies
  claims against reality, distills principles.
- **crag Gate** — *this*. The universal gateway that enforces compiled rules on
  every request, regardless of harness.

**Sovereignty rule:** each piece is standalone-valuable and depends on the
others only through **versioned contracts**, never code imports. crag Gate has
no import dependency on crag or crag Anchor. Its seam to the rest of the
ecosystem is the `gate-events/v1` event schema (below).

---

## Quickstart

crag Gate is **not published to npm yet** — run it from a monorepo checkout.
There is nothing to install (zero runtime dependencies, Node builtins only):

```bash
git clone https://github.com/WhitehatD/crag && cd crag
node gate/bin/crag-gate.js init      # writes crag-gate.json
node gate/bin/crag-gate.js start     # listens on :8790
```

The `@whitehatd/crag-gate` package is **planned, not released**; until it
ships, read every `npx @whitehatd/crag-gate <cmd>` below as
`node gate/bin/crag-gate.js <cmd>`.

Then point your harness's base URL at `http://localhost:8790`:

- Anthropic SDK: `ANTHROPIC_BASE_URL=http://localhost:8790`
- OpenAI SDK: `OPENAI_BASE_URL=http://localhost:8790/v1`

Your API keys flow through untouched — crag Gate never sees or stores them
beyond forwarding. Bring your own key.

Check today's spend and the active rules version any time:

```bash
npx @whitehatd/crag-gate status
```

---

## Why request-side injection is universal

Every surveyed agentic harness accepts a custom base URL, which makes
request-side rule injection deterministic and universal — the model obeys rules
that are part of the request it is answering, not a file it must remember to
read.

| Harness / framework | baseURL knob |
|---|---|
| Anthropic SDK | `ANTHROPIC_BASE_URL` |
| OpenAI SDK | `OPENAI_BASE_URL` / `baseURL` |
| OpenAI Agents SDK | `set_default_openai_client(AsyncOpenAI(base_url=...))` |
| LangGraph / LangChain | `base_url` on the model constructor |
| CrewAI | `base_url` in the LLM config |
| Microsoft Agent Framework | client `endpoint` |
| Letta | provider `base_url` |
| ElizaOS | model provider `baseURL` |
| Pydantic AI | `OpenAIModel(base_url=...)` |
| smolagents | `api_base` on the model |
| Mastra | provider `baseURL` |
| Vercel AI SDK | `createOpenAI({ baseURL })` |
| n8n | credentials base URL field |
| Generic OpenAI-compatible | `OPENAI_BASE_URL` |

> **OpenAI Agents SDK note:** it defaults to the `/responses` API, which crag
> Gate v1 does **not** proxy yet. Call `set_default_openai_api("chat_completions")`
> so requests hit `/v1/chat/completions`.

---

## Cache safety (read this if you care about token cost)

Prompt caching only helps if the cached prefix is **byte-stable**. crag Gate is
built around this:

- The rules block is injected as the **first** system block/message.
- It carries its **own** `cache_control: {type: "ephemeral"}` breakpoint
  (Anthropic), and benefits from OpenAI automatic prefix caching by having the
  same shape.
- The block is **byte-for-byte identical** across requests — same rules file
  bytes produce the same block. **No timestamps, no per-request data ever go
  inside it.**
- Per-request metadata (your actual prompt, tools, etc.) lands **after** the
  cache boundary.
- The `x-crag-gate-rules: <sha256-12>` response header is the version stamp.

This means the rules prefix is cached once and reused across every request in a
session — you pay full price for the rules exactly once.

---

## Spend caps

Config `caps`:

| Field | Meaning |
|---|---|
| `dailyTokens` | Refuse once today's total input+output tokens reach this. |
| `dailyUSD` | Refuse once today's estimated cost reaches this. |
| `perRequestMaxTokens` | Refuse a request whose declared `max_tokens` exceeds this, before forwarding. |
| `prices` | Per-model `{in, out}` USD-per-1M-token overrides, merged over the built-in table. |

Counters are day-keyed (UTC) and persisted atomically to
`<stateDir>/spend.json`. When a cap is exceeded the request is refused **before
forwarding**, with a well-formed provider-shaped 429:

- Anthropic: `{"type":"error","error":{"type":"rate_limit_error","message":"crag Gate spend cap exceeded: ..."}}`
- OpenAI: `{"error":{"message":"...","type":"insufficient_quota","code":"crag_gate_spend_cap"}}`

---

## Tool deny policy

Config `toolPolicy.deny` is a list of rules:

```json
{
  "toolPolicy": {
    "deny": [
      { "toolName": "delete_file" },
      { "toolName": "/^bash|shell$/", "paramPattern": "rm -rf|mkfs|:\\(\\)\\{" }
    ],
    "forceNonStreaming": true
  }
}
```

- `toolName` — exact string, or a `/regex/flags` when wrapped in slashes.
- `paramPattern` — optional regex tested against `JSON.stringify(toolInput)`.

When a **non-streaming** response contains a denied `tool_use` (Anthropic) /
`tool_call` (OpenAI), crag Gate **rewrites** it into a well-formed assistant
message ("crag Gate blocked tool call `<name>`: `<rule>`") and sets the stop
reason to a normal completion — so the agent reads a clean refusal instead of
retrying forever.

### Streaming + deny

Tool-call inspection requires the full response, so it is **non-streaming
only**. When a client sends `stream: true` **and** deny rules exist **and**
`forceNonStreaming` is true (default), crag Gate:

1. Strips `stream` and forwards a non-streaming request upstream.
2. Inspects/rewrites tool calls on the complete JSON.
3. **Synthesizes** a minimal valid SSE stream back to the client (it did ask
   for a stream) — `message_start → content_block_* → message_delta →
   message_stop` for Anthropic, `data: {chunk}` … `data: [DONE]` for OpenAI.

The client stays none the wiser: it sent a stream request and got a parseable
stream back. Text-delta streaming with no deny rules passes through untouched.

---

## Event schema — `gate-events/v1`

crag Gate appends one JSON object per line to `<stateDir>/events.jsonl`, and
(optionally) POSTs each to `capture.webhookUrl` fire-and-forget. This is the
versioned contract seam to crag Anchor.

```jsonc
{
  "ts": "2026-07-18T12:00:00.000Z",  // ISO-8601 UTC
  "schema": "gate-events/v1",
  "kind": "request | blocked_tool | cap_refusal | usage",
  "model": "claude-3-5-sonnet | gpt-4o | null",
  "route": "/v1/messages | /v1/chat/completions | null",
  "rulesVersion": "<sha256-12> | null",
  "detail": { }                        // kind-specific payload
}
```

| `kind` | `detail` |
|---|---|
| `request` | `{ stream: bool }` (or `{ malformed: true }`) |
| `blocked_tool` | `{ name, rule }` |
| `cap_refusal` | `{ reason, detail }` |
| `usage` | `{ in, out, streamed? }` |

Telemetry never blocks the proxy path — webhook failures and file errors are
swallowed silently.

---

## Configuration reference

`crag-gate.json` (in cwd, or `--config <path>`):

```json
{
  "port": 8790,
  "stateDir": ".crag-gate",
  "rulesFile": "AGENTS.md",
  "anthropic": { "baseUrl": "https://api.anthropic.com" },
  "openai": { "baseUrl": "https://api.openai.com" },
  "caps": {
    "dailyTokens": null,
    "dailyUSD": null,
    "perRequestMaxTokens": null,
    "prices": {}
  },
  "toolPolicy": {
    "deny": [],
    "forceNonStreaming": true
  },
  "capture": {
    "webhookUrl": null
  }
}
```

`rulesFile` is watched (with debounce) — edit it and the next request picks up
the new version, no restart needed.

---

## v1 limits (honest roadmap)

- **Tool deny is non-streaming only.** A streaming request with deny rules is
  transparently downgraded and re-streamed (see above). True streaming tool
  validation (buffer `tool_use` blocks, validate on block-stop) is v2.
- **`/responses` is deferred.** v1 proxies `/v1/messages` and
  `/v1/chat/completions` only. (OpenAI Agents SDK users: switch to
  `chat_completions`, see above.)
- **MCP / local-tool blind spot.** A gateway sees the model's tool-call
  *proposal*. Tools dispatched **outside** the LLM round-trip — MCP servers,
  local function dispatch inside the harness — are invisible to any gateway.
  For those, pair crag Gate with the harness's **native hooks** (a v2 adapter
  tier). The gateway is the universal floor; native hooks are the per-harness
  ceiling.
- **Streaming usage is best-effort.** For passed-through streams, usage is
  tallied from `usage` fields present in the SSE events; if absent, it counts
  as zero and is logged.

---

## Sovereignty note

crag Gate ships **no default provider and endorses none**. It is
provider-neutral: you configure one base URL and key per provider, and your key
flows through untouched. crag Gate has no code dependency on crag or crag
Anchor — it integrates only through the `gate-events/v1` contract. Run it
standalone as a spend-capping, rule-injecting guardrail for any OpenAI- or
Anthropic-compatible stack.

---

## License

Apache-2.0.
