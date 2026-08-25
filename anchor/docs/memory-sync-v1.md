# Memory Sync v1 — cross-device relay contract

Schema name: **`memory-sync/v3`** (the `payload.schema` field every envelope
carries; see `db/memory_sync.py::SYNC_SCHEMA`). `memory-sync/v2` is accepted
on import for one release; `v1` is retired.

> Doctrine: **insights sync; truth does not.** A rule-marked insight learned
> on device A relays through the user's crag-cloud org and lands on device B
> as a **candidate** (`sync_status='candidate'`, `candidate_state()` reports
> `unverified-here`, full provenance). It must pass device B's OWN
> verification — its own THE-LOOP checks re-asked against B's local reality
> (`db/memory_sync.py`'s `candidate_state`/`try_promote_candidate`, reading
> `checks`/`check_lanes`/`check_results` directly; see `aggregates.py`'s
> `_inbox_synced_candidates`) — before it becomes compile-eligible on B or
> rides B's Gate requests. THE-LOOP has no pass/fail (`docs/THE-LOOP.md` §3:
> "crag never concludes"), so the bar is narrower than a verdict: every live
> check attached to the candidate has answered something on B (not
> `gone`/`not_on_this_machine`). Device-specific checks (hardware, local
> services, paths) naturally come back `not_on_this_machine` elsewhere and
> stay device-local — correct by construction. Verified-local content is
> NEVER overwritten by sync: an incoming conflicting check arrives as a
> candidate linked to the local row (`sync_conflict_with`), never as fact.
> Naive memory sync (mem0/Letta-class systems) replicates *state* — which
> replicates lies across environments. crag replicates *hypotheses* and
> re-verifies each one, per environment, before it counts as truth there.

This document specifies the wire contract between the two engine endpoints
(`GET /sync/export`, `POST /sync/import`) and the crag-cloud relay
(`POST /api/memory/sync-push`, `GET /api/memory/sync-pull`) that sits between
two devices belonging to the same crag-cloud org. The engine and cloud sides
ship independently; this doc is the seam.

---

## 1. Payload envelope

Produced by `memory_sync.build_export()`, consumed by
`memory_sync.import_payload()` (both in `db/memory_sync.py`). Org-agnostic and
carries **no local filesystem paths** in the story — only insight content,
check specs, and per-row provenance. A check's `spec` MAY name a local path;
that is exactly why every check also carries `host_scope`.

```jsonc
{
  "schema": "memory-sync/v3",
  "origin": { "device_id": "<sha256(uuid4)[:32]>", "hostname": "<socket.gethostname()>" },
  "generated_at": "<ISO-8601 UTC, e.g. YYYY-MM-DDTHH:MM:SS+00:00>",
  "cursor": "<updated_at>|<id>",
  "count": 1,
  "insights": [
    {
      "remote_id": 123,                  // insight id ON THE ORIGIN DEVICE
      "content_hash": "<sha256 of normalize_text(content)>",
      "content": "The daemon binds 127.0.0.1 on its documented port.",
      "project": "infra",
      "type": "decision",
      "tags": "daemon,port,binding",
      "updated_at": "<ISO-8601 UTC>",
      "checks": [
        {
          "label": "the daemon's bind address",
          "asks": "what does daemon.bind say, in db/stack.toml?",
          "proposition_fp": "<sha256 of normalize_text(asks)>",
          "kind": "config_key",
          "spec": "{\"path\":\"db/stack.toml\",\"key\":\"daemon.bind\"}",
          "reads": "[\"db/stack.toml\"]",
          "substrate_fp": "file:db/stack.toml",
          "host_scope": "portable"
        }
      ]
    }
  ]
}
```

Field notes:

- **`schema`** — a literal version tag. `import_payload()` accepts
  `"memory-sync/v3"` (current) and `"memory-sync/v2"` (one release of
  backward compatibility — its `assertions[]` key and each item's `claim`
  field are read as aliases for `checks[]`/`asks`); anything else is
  rejected with `{"ok": false, "error": "unsupported schema ..."}`. Bumping
  the wire contract again means bumping this string, not overwriting the
  current importer branch.
- **`origin.device_id`** — stable, privacy-safe (sha256 of a random uuid4;
  never a hardware serial/MAC — `db/device_identity.py`). Persisted once,
  beside the DB, in a `device_id` file.
- **`content_hash`** — sha256 of `normalize_text(content)` (lowercase, strip
  punctuation, collapse whitespace). The import-time dedup key alongside
  `origin_device_id` + `remote_id`.
- **`checks[]`** — the checks backing an insight, in the exact org-agnostic
  shape `db/memory_sync.py`'s `_insight_checks()` emits: `label`, `asks`,
  `proposition_fp`, `kind`, `spec`, `reads`, `substrate_fp`, `host_scope`.
  Ships the CHECK, never its answer — no `check_results` row crosses the
  wire at all (THE-LOOP §10: "a result never travels as truth"). `host_scope`
  rides along so B knows a device-pinned check isn't for it. B asks the
  check itself against its own local reality (that's the point — hypotheses
  travel, truth verifies locally).
- **Export scope** — only rule-marked (`is_rule=1`), `status='active'`
  insights with `sync_status IS NULL` are exported. A device shares what it
  holds as local truth; it never re-exports a candidate it itself imported
  and hasn't yet promoted.

## 2. Cursor semantics — two independent hops

There are **two distinct cursors** in this pipeline; they must not be
conflated:

1. **Engine cursor** (`payload.cursor`, format `"<updated_at>|<id>"`) — a
   monotonic high-water mark over `insights(updated_at, id)` (rule-marked
   rows only) on the *exporting* device. `GET /sync/export?since=<cursor>`
   returns only insights strictly after that mark. The CLI persists this per
   remote (locally, per target) and passes it back on the next `crag sync
   push`.
2. **Relay cursor** (`?since=<row id>` on `GET /api/memory/sync-pull`,
   response field `next_since`) — a plain bigserial row-id watermark over
   `memory_sync_payloads`, scoped to *(org, pulling device)*. It has nothing
   to do with the engine cursor above; the cloud never inspects
   `payload.cursor` — payloads are opaque blobs to the relay. The CLI tracks
   this cursor per local device to avoid re-downloading already-seen pushes.

Re-querying either endpoint from the cursor it just returned yields an empty
result — both are idempotent windows, proven by
`apps/daemon/tests/test_memory_sync.py::test_export` (`T_EXPORT_since_empty`).

## 3. Two-device flow

```
 Device A                     crag-cloud (org relay)                Device B
 ─────────                    ──────────────────────                ─────────
 GET /sync/export?since=…  →  [CLI reads envelope]
                               POST /api/memory/sync-push
                                 { device_id, payload }        →     [row stored,
                                                                       org-scoped]
                                                                GET /api/memory/sync-pull
                                                                  ?device_id=B&since=…  ←
                               [returns rows pushed by OTHER
                                devices in this org, ascending
                                by row id, capped at 50]        →   [CLI forwards each
                                                                      payload to:]
                                                                     POST /sync/import
                                                                       (engine, local)
                                                                     → candidate rows,
                                                                       sync_status=
                                                                       'candidate',
                                                                       candidate_state()
                                                                       reports
                                                                       'unverified-here'
                                                                     → its checks are read
                                                                       on the next access
                                                                       that touches this
                                                                       insight (a recall,
                                                                       a drill-down) — no
                                                                       background sweep
                                                                       any more (THE-LOOP
                                                                       §5 deletes it by
                                                                       name)
                                                                     → B's own checks run
                                                                       against B's own
                                                                       reality, each
                                                                       result landing in
                                                                       B's OWN lane
                                                                     → try_promote_candidate:
                                                                       EVERY live check has
                                                                       answered something
                                                                       here (none 'gone' /
                                                                       'not_on_this_
                                                                       machine')
                                                                       → sync_status
                                                                       clears to NULL
                                                                       (LAW on B)
                                                                     → any check 'gone' or
                                                                       'not_on_this_
                                                                       machine', or one
                                                                       still never asked,
                                                                       stays a candidate,
                                                                       visible in B's
                                                                       Needs You
```

The relay is a passive store-and-forward: it never inspects, ranks, or
merges insights — every decision (dedup/link, conflict-flagging, candidacy,
promotion) happens inside `memory_sync.import_payload()` /
`try_promote_candidate()` on the *importing* device, against *that device's*
own local check results.

## 4. Cloud relay endpoints (crag-cloud)

- `POST /api/memory/sync-push` — body `{device_id, payload}`. Same
  auth/session model as `POST /api/memory/snapshot`: org-scoped, one row per
  push (`memory_sync_payloads`), 256 KB size cap.
- `GET /api/memory/sync-pull?device_id=<mine>&since=<row id>` — rows pushed by
  the org's *other* devices with `id > since`, ascending, capped at 50 rows.
  Response: `{payloads: [{id, device_id, pushed_at, payload}], next_since}`.

## 5. Size cap — no chunking (v1)

Both hops cap a single payload at **256 KB** (mirrors the existing
`/api/memory/snapshot` cap). A `GET /sync/export` page that would serialize
larger than this must be split by the caller using a smaller `limit` +
repeated `since`-cursor calls — **chunking within a single push/pull call is
explicitly out of scope for v1**. An oversized single push is rejected with
HTTP 413 and a clear error; the CLI is expected to page the engine export
(`limit` param, default 500 insights) rather than accumulate one giant
envelope.

## 6. Out of scope (v1)

- **Real-time sync** — no push notifications, no long-polling, no websocket.
  `crag sync push` / `crag sync pull` are explicit, user- or cron-triggered
  CLI actions.
- **Team sharing** — the relay is org-scoped, not user-scoped, but v1 assumes
  the org's devices belong to one person's multi-device setup. Multi-*user*
  team sync (Alice's principle landing as a candidate for Bob) is a distinct,
  unbuilt feature with its own trust questions (should Bob's device trust
  Alice's claims the same way it trusts Alice's device? — not answered here).
- **>2-device conflict resolution** — `sync_conflict_with` links a candidate
  to at most one local rule sharing a proposition (`proposition_fp`). With
  3+ devices cross-syncing divergent variants of the same check, conflict
  chains (candidate conflicts with a candidate that conflicts with local
  truth) are not modeled or tested. `test_memory_sync.py` only covers the
  2-device case (`test_two_device_simulation`).
- **Payload chunking** — see §5.
- **Deletion / retraction propagation** — a principle superseded or deleted on
  A does not currently un-sync a candidate already landed on B.

## 7. CLI verb contract (implemented — `crag sync push` / `crag sync pull`)

```
crag sync push   =  engine GET /sync/export?since=<local engine cursor>
                     -> cloud POST /api/memory/sync-push { device_id, payload }
                     -> persist the returned payload's cursor as the new
                        local "last exported" watermark

crag sync pull   =  cloud GET /api/memory/sync-pull?device_id=<mine>&since=<local relay cursor>
                     -> for each returned payload, engine POST /sync/import
                     -> persist response.next_since as the new local
                        "last pulled" relay watermark
```

Both watermarks (§2) are local CLI state — the engine and cloud each expose a
stateless windowed query; nothing server-side remembers "what device B has
already seen" beyond the relay's own row ids. Local state lives at
`.crag/sync-state.json` (`exportCursor` / `pullCursor`). Implementation:
`src/commands/sync.js` (`syncPushMemory` / `syncPullMemory`); tests:
`test/sync-memory.test.js`.

## 8. Reference implementation

- Engine: `db/memory_sync.py` (`build_export`, `import_payload`,
  `try_promote_candidate`, `candidate_state`), `db/device_identity.py`
  (`get_device_id`), `db/migrations/035_memory_sync.sql` (provenance +
  candidacy columns, now on `insights` — migration 037 collapsed the
  standalone `principles` table), `db/migrations/045_checks_v3.sql` /
  `046_drop_legacy_assertions_tables.sql` / `047_check_results_delivered_at.sql`
  (the checks/check_lanes/check_results substrate the checks[] payload and
  local re-verification both read/write), routes in
  `apps/daemon/engine_daemon.py` (`GET /sync/export`, `POST /sync/import`,
  default bind `127.0.0.1:8786`). Tests: `apps/daemon/tests/test_memory_sync.py`.
- Cloud relay: `src/api/memory.ts` (`POST /sync-push`, `GET /sync-pull`),
  migration `0009_memory_sync_payloads.sql`, in the `crag-cloud` repo,
  branch `feat/memory-sync`.
