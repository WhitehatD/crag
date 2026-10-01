# crag

**Memory that has to keep proving itself.**

An agent learns something true and writes it down. Weeks later the code has
changed and the memory hasn't — and it's still retrieved, still believed,
still acted on. crag attaches an executable check to every fact an agent
saves — *does this file still say that, does this config key still hold
this value, does this commit still exist* — and asks the check again every
time the fact is about to be handed back. What's gone stale gets caught
before it reaches the model, not after.

```bash
curl -fsSL https://raw.githubusercontent.com/WhitehatD/crag/master/install.sh | sh   # macOS / Linux
irm https://raw.githubusercontent.com/WhitehatD/crag/master/install.ps1 | iex        # Windows
```

[![npm version](https://img.shields.io/npm/v/%40whitehatd%2Fcrag?color=%23e8bb3a&label=npm&logo=npm)](https://www.npmjs.com/package/@whitehatd/crag)
[![Test](https://github.com/WhitehatD/crag/actions/workflows/test.yml/badge.svg)](https://github.com/WhitehatD/crag/actions/workflows/test.yml)
[![License: Apache 2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](./LICENSE)
[![Zero dependencies](https://img.shields.io/badge/runtime%20deps-0-brightgreen)](./crates/crag/Cargo.toml)

---

## What it is

One static binary. One daemon. Five calls — nothing else is load-bearing.

| Call | What it does |
|---|---|
| `save` | Write a note: a story, and optionally checks alongside it. Or, with a `source_id`, add checks to a note that already exists. A rejected check costs only itself; the note still saves. |
| `recall` | Ask what's known. Every hit's local checks are asked again, right then — a stale answer never rides along unverified. Or, with a `check_id`, one check's full story. |
| `propose` | The instruction files of a project and the checks their lines state: list the files and their sections, then answer a section line by line. crag reconciles, corroborates, and writes the verdict back into the file. |
| `report` | Hand back a reply obtained for a check the agent had to answer itself (a command's output, a judgment call). |
| `retire` | Declare a question isn't worth asking again. History stays, in full, forever. |

A check names something a check can actually verify: `file_contains`,
`config_key`, `git_history`, `port`, `http`. crag reads the ones it can read
itself, the moment a note carrying them is delivered — no fixed schedule, no
TTL. Kinds only an agent can judge (`command_output`, a subjective call)
wait for `report` instead of being guessed at.

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/WhitehatD/crag/master/install.sh | sh   # macOS / Linux
irm https://raw.githubusercontent.com/WhitehatD/crag/master/install.ps1 | iex        # Windows
npx @whitehatd/crag                                                                  # same asset, via a download shim
cargo binstall --git https://github.com/WhitehatD/crag crag                          # no crates.io yet
cargo install --git https://github.com/WhitehatD/crag crag                           # build from source
```

Every channel fetches the same signed release asset and verifies its
checksum; none of them contain product logic of their own — see
[`install.sh`](./install.sh) / [`install.ps1`](./install.ps1) /
[`npm/`](./npm) if you want to read exactly what runs before you pipe it to
a shell.

Then:

```bash
crag init      # detects the harness (Claude Code / Codex CLI / Cursor by
               # config shape), starts the daemon, registers hooks + the
               # MCP bridge, self-tests the chain end to end. Idempotent.
```

## What ships today

- **The daemon** (`crag daemon`) — one SQLite ledger, one write mutex taken
  only for the indivisible insert (not for the read that precedes it), five
  HTTP routes plus `/health` and a harness-internal `/reconcile`.
- **The MCP bridge** (`crag mcp`) — the five calls above, stdio, nothing
  more. See [`docs/mcp.md`](./docs/mcp.md).
- **Hooks** for Claude Code, Codex CLI, and Cursor — session-start,
  prompt-submit, post-tool, session-end — declared once per product and
  reported against what's actually observed firing, not just what was
  installed. See [`docs/harnesses.md`](./docs/harnesses.md).
- **The git trigger** — a check backed by a file gets asked again the
  moment `git` says that file moved, not on a poll.
- **Lane history that survives a rename.** A check's question is answered
  in the same continuous history even if the label describing *where it's
  being asked from* changes underneath it — the exact bug class that once
  silently split answers into two disconnected timelines is now a repair
  command (`crag repair`) and a standing invariant, not a recurring
  incident.

## What isn't built yet

`recall` is full-text search only (SQLite FTS5) — no embeddings, no cosine
ranking. The governance compiler that generates `AGENTS.md` from CI and
stack detection, and the request-time enforcement gateway, both existed in
a prior JS/Python generation of this product and have not been rebuilt on
the Rust engine. If you're looking for either, you're early — track
[`docs/THE-LOOP.md`](./docs/THE-LOOP.md), which is the authoritative design
doc for where this is going, not just where it's been.

## Commands

```
crag init                          attach crag to this machine
crag uninstall                     detach it
crag daemon    --db <path>         run the engine (usually via crag init)
crag mcp       [--url <daemon>]    stdio MCP bridge, 5 tools
crag hook <session-start|prompt|post-tool|session-end>
crag standing  [--cwd <path>]      what crag knows about the checkout you're in
crag harness   [--json]            what each harness declares, vs. what's observed firing
crag inbox     --db <path>         what needs a human — no writes, no asks
crag parity    --db <path>         ask every readable check, for diffing implementations
crag refresh   --db <path>         re-ask readable checks on demand
crag repair    --db <path>         fix relative-path checks / rejoin split lane histories
crag identity  --repo <path>       what changed in a repo since a commit
crag reconcile --db <path>         harness-internal: ask what git woke, advance the watermark
crag fingerprint --db <path>       the substrate fingerprint a check was authored against
```

## Architecture

One Cargo workspace, two crates: `crag-core` (the ledger, the readers, the
lane/state machinery — a library, never published independently) and `crag`
(the binary: daemon, hooks, MCP bridge, CLI). No JS, no Python, no second
implementation wearing the same name.

## Contributing

Issues and PRs at [github.com/WhitehatD/crag](https://github.com/WhitehatD/crag).
`cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D
warnings` both have to pass clean — CI runs the same two commands on every
push, across Windows, Linux, and macOS.

---

Apache-2.0 — [Alexandru Cioc (WhitehatD)](https://github.com/WhitehatD)
