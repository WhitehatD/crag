# crag

**Memory that has to keep proving itself.**

An `AGENTS.md` line says *"the app's configuration lives in
`config/app.toml`"*. crag turns it into a question, *does `config/app.toml`
exist?*, asks it, and writes the answer back into the file, beside the
line, where the agent reads it next session:

```markdown
<!-- crag:status -->
crag · 12 rules · 11 hold · 1 stale · 0 violated · 0 unproven · 0 unanswered · checked 2026-10-01T21:21 · HEAD 86d3bf2

STALE: no longer true. Fix the file.
  1 gone, likely a1b2c3d "move config under etc/"
     lines 14: do not rely on these
<!-- crag:end -->
```

A note an agent saves mid-session is checked the same way: *"retry logic
moved to `src/net/retry.rs`"* carries the check *does `src/net/retry.rs`
exist?*, and the check is read again every time the note is handed back. A
fact that has gone stale is caught before it reaches the model, not after.

The agent does all of it, through five calls:

| call | what it does |
|---|---|
| `save` | Write a note with checks beside it, or, with a `source_id`, add checks to a note that exists. Every new check is read at once; any that does not hold is named in the reply, with the call that fixes it, to be fixed on the spot. |
| `recall` | Ask what is known, answered in plain text. Each note is what it stands as (`VERIFIED`, `PARTLY VERIFIED`, `OUT OF DATE`, `UNVERIFIED`, `HISTORICAL`) and its statements, each with what crag saw of it just now in one sentence, and a check id only where the agent is expected to act; its local checks are read again right then, so a stale answer never rides along unverified. With a `source_id`, one note whole; with a `check_id`, one check read again, with its last readings. |
| `propose` | Turn an instruction file into checks: list its sections, then answer one section with a verdict for every statement, saying how much of each statement its checks read. crag reconciles, corroborates each rule against the commit it was written in, and writes the status block. |
| `report` | Answer a `judged` check, a question only the agent can answer, with what came back and whether it holds. |
| `retire` | Stop asking a question. History stays, in full. |

```bash
curl -fsSL https://raw.githubusercontent.com/WhitehatD/crag/master/install.sh | sh   # macOS / Linux
irm https://raw.githubusercontent.com/WhitehatD/crag/master/install.ps1 | iex        # Windows
```

[![npm version](https://img.shields.io/npm/v/%40whitehatd%2Fcrag?color=%23e8bb3a&label=npm&logo=npm)](https://www.npmjs.com/package/@whitehatd/crag)
[![Test](https://github.com/WhitehatD/crag/actions/workflows/test.yml/badge.svg)](https://github.com/WhitehatD/crag/actions/workflows/test.yml)
[![License: Apache 2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](./LICENSE)
[![Zero dependencies](https://img.shields.io/badge/runtime%20deps-0-brightgreen)](./crates/crag/Cargo.toml)

---

## What a check can ask

Eight kinds: `path`, `file_contains` (one file, or every file under a
directory matching a `glob`), `config_key`, `git_history`, `port`, `http`,
`session` (a rule about what the agent did, read from the tool log) and
`judged` (a question only the agent can answer: crag records the answer,
and never runs the `command` it may name).

Every reading is `found`, `missing` or `unreachable`, and every check says
one of these about its claim:

| word | means | who acts |
|---|---|---|
| `holds` | the claim is true | no one |
| `stale` | the thing is gone, or there without what the claim says | fix the line or the note |
| `violated` | a prohibition is broken, or a session broke a rule | fix the code |
| `unproven` | crag has never seen this check hold: it may misread its line | fix or retire the check |
| `unanswered` | a `judged` check nobody has answered | the agent, with `report` |
| `due` | a `judged` answer that held, but what it reads changed since, or it is older than its `every_days` | the agent, with `report` again |
| `not_here` | this machine cannot look | no one |

The same words are in the hook, the status block, and every reply. What an
agent reads them as: `VERIFIED`, `PARTLY VERIFIED` (holds through a check
that covers part of its statement), `OUT OF DATE` (stale or violated),
`DUE AGAIN`, `UNPROVEN`, `UNANSWERED`, `NOT HERE`. The design, every rule and every table: [`docs/THE-LOOP.md`](./docs/THE-LOOP.md).
The same, drawn for a person: [`docs/ARCHITECTURE.md`](./docs/ARCHITECTURE.md).

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/WhitehatD/crag/master/install.sh | sh   # macOS / Linux
irm https://raw.githubusercontent.com/WhitehatD/crag/master/install.ps1 | iex        # Windows
npx @whitehatd/crag                                                                  # same asset, via a download shim
cargo binstall --git https://github.com/WhitehatD/crag crag                          # no crates.io yet
cargo install --git https://github.com/WhitehatD/crag crag                           # build from source
```

Every channel fetches the same signed release asset and verifies its
checksum; none of them contain product logic of their own, see
[`install.sh`](./install.sh) / [`install.ps1`](./install.ps1) /
[`npm/`](./npm) if you want to read exactly what runs before you pipe it to
a shell.

Then, from inside a git repository:

```bash
crag daemon --db ~/.crag/engine.db   # the one process that records answers; keep it running
crag init                            # the ledger, every harness's hooks (Claude Code, Codex,
                                     # Cursor), and the MCP bridge. Idempotent.
```

`crag init` registers the MCP bridge only against a daemon that answers the
five calls, so start the daemon first.

## Commands

```
crag init      [--db <path>]             attach crag to this machine
crag uninstall                           detach it; the ledger is untouched
crag daemon    --db <path>               the one process that records answers, on 127.0.0.1
crag mcp       [--url <daemon-url>]      stdio MCP bridge, five tools
crag hook      <prompt|post-tool> [--url <daemon-url>]  what a harness runs when a prompt is submitted and after a tool
crag check     [--root <dir>] [--json]   answer .crag/checks.json for CI; exit 1 on a broken trusted rule
crag status    [--db <path>]             the ledger, the daemon, coverage and hook timings, read-only
crag --version                           this binary's version
```

Everything else goes through the agent, over the five MCP calls.

## How it is built

One Cargo workspace, two crates: `crag-core` (the ledger, the readers, the
verdicts; a library, never published on its own) and `crag` (the binary:
daemon, hooks, MCP bridge, CLI). One SQLite ledger, written by one daemon.
`recall` ranks by words and, with the local embedding model, by meaning.
Hooks for Claude Code, Codex and Cursor: see
[`docs/harnesses.md`](./docs/harnesses.md); the bridge:
[`docs/mcp.md`](./docs/mcp.md).

## Contributing

Issues and PRs at [github.com/WhitehatD/crag](https://github.com/WhitehatD/crag).
See [`CONTRIBUTING.md`](./CONTRIBUTING.md) for the gate every commit passes.

---

Apache-2.0: [Alexandru Cioc (WhitehatD)](https://github.com/WhitehatD)
