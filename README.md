<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/logo-dark.svg">
    <img src="./assets/logo.svg" width="340" alt="crag">
  </picture>
</p>

<h3 align="center">Memory for AI agents that checks itself against the real world before every use.</h3>

<p align="center">
  Hooks for Claude Code · Codex · Cursor · Copilot CLI · Gemini CLI · Grok Build, and any agent that speaks MCP
</p>

<p align="center">
  <a href="https://github.com/WhitehatD/crag/actions/workflows/test.yml"><img src="https://github.com/WhitehatD/crag/actions/workflows/test.yml/badge.svg" alt="Test"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-Apache_2.0-blue.svg" alt="Apache 2.0"></a>
  <img src="https://img.shields.io/badge/runs-100%25_on_your_machine-brightgreen.svg" alt="Runs locally">
</p>

---

## The problem

Your agent remembers things: in `AGENTS.md`, in `CLAUDE.md`, in its memory
tool. *"Config is in `config/app.toml`." "The API runs on port 8080."
"The staging site is at staging.example.com." "Never write to the
production database."*

Then the world changes: a file moves, a server is migrated, a site goes
down, a rule is broken. Nobody updates the memory. The agent reads the old
sentence, believes it, and acts on something that is no longer true. Every
memory tool works like this: it stores text and hands it back.

## What crag does

crag attaches a **check** to every claim, and re-runs the check before the
claim reaches your agent.

| | Without crag | With crag |
|---|---|---|
| **The agent reads** | "Config is in `config/app.toml`." | **CHANGED:** "Config is in `config/app.toml`." That file is gone: commit `a41f2c9` moved it to `etc/app.toml`. |
| **What happens** | It edits a file that doesn't exist, or recreates it | It uses the right file and fixes the memory |
| **You find out** | When something breaks | Right away: the agent sees it in the same turn |

If a claim names something a machine can look at, crag checks it. A check
reads, and never runs anything:

- **files anywhere on the machine**: one exists, or contains a line
- **settings**: a key in a JSON, TOML, YAML, INI or `.env` file has a value
- **history**: a commit is in a repository
- **services**: a port is open, a URL answers with what it should
- **behaviour**: a rule about what the agent did, read from its tool log
- **judgement**: a question only the agent can answer ("is this still the
  plan?"), asked again when what it depends on changes

A claim nothing can look at (a preference, an opinion, a past event) is
kept as context and marked unchecked, never presented as verified.

Every claim then comes back with one of five labels: **HOLDS**, **CHANGED**,
**VIOLATED**, **ANSWER** (only the agent can tell) or **UNKNOWN**, together
with what crag actually saw.

## It runs itself

You don't operate crag. Your agent does:

1. **The agent saves** a note, with checks on the things it names.
2. **crag re-checks** them whenever they're about to matter: when your prompt
   is about that note, or the moment the agent touches a file a check reads.
3. **The agent sees** the claim next to what crag just saw. If they differ,
   it fixes the thing or the memory right there.

Your instruction files get the same treatment. crag checks every line of
`AGENTS.md` and writes the result into the file itself:

```markdown
<!-- crag:status -->
crag · 15 rules · 15 hold · 0 changed · 0 violated · checked 2026-10-23T21:20 · HEAD 22b5163
<!-- crag:end -->
```

In CI, `crag check` fails a pull request that breaks a rule your
instruction files state.

## How often memory goes stale

`crag bench` replays a repository's git history and finds every time an
instruction file kept pointing at a file that had been deleted or moved.
Across **59 popular public repositories** (77,135 commits):

- **25 times** an instruction file pointed at a path that no longer existed.
- When someone eventually noticed, the broken line had sat there for a
  **median of 14 days**. One in ten went unnoticed for over two months.
- **18 still point at a missing path** at the latest commit (some may be on purpose, so they aren't counted as confirmed).
- crag names every confirmed case **at the commit that broke it**.

Try it on your own repositories: `crag bench path/to/repo`.

## At scale

On the author's machine, crag manages **3,915 notes** with **2,899 live
checks** across 25 projects: code, servers, websites, research and a job
search. 443 of those checks read files outside any repository, 236 check a
live server or site. It re-checks them in **~60 ms** after a tool
call. It's one Rust binary and one local SQLite file. There's no cloud
service, no API key and no telemetry.

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/WhitehatD/crag/master/install.sh | sh   # macOS / Linux
irm https://raw.githubusercontent.com/WhitehatD/crag/master/install.ps1 | iex        # Windows
```

Then, once:

```bash
crag daemon --db ~/.crag/engine.db   # keep it running (it's the memory)
crag init                            # wires up every agent it finds on this machine
```

Start a session in your agent. That's all. `crag status` shows what it's
doing.

<details>
<summary><b>The five tools your agent gets</b></summary>

| tool | what it does |
|---|---|
| `save` | Write a note with checks. Each check runs at once; one that fails is named with its fix. |
| `recall` | Search memory. Every result comes back re-checked, with what crag saw just now. |
| `propose` | Turn an instruction file into checks, one per statement. |
| `report` | Answer a question only the agent can answer (`judged` checks). |
| `retire` | Stop checking something. Its history stays. |

</details>

<details>
<summary><b>The five labels</b></summary>

| label | means |
|---|---|
| `HOLDS` | what the claim names is there, as it says |
| `CHANGED` | it's no longer as it says; what's there now is shown |
| `VIOLATED` | what the claim forbids is there, or a session broke the rule |
| `ANSWER` | only the agent can tell, and the answer is missing or due again |
| `UNKNOWN` | crag can't tell from here, and says why |

crag reports what it saw. It never decides that a claim is false.

</details>

<details>
<summary><b>Commands</b></summary>

```text
crag init                     attach crag to this machine (safe to re-run)
crag uninstall                detach it; the memory is kept
crag daemon --db <path>       the memory process, on 127.0.0.1 only
crag status                   what crag holds and how it's doing
crag pending                  every claim that needs action
crag check [--root <dir>]     check the repository's rules, for CI
crag scan  [--root <dir>]     check what the instruction files name, no agent needed
crag bench <repo>...          replay history for stale instructions
crag connect <harness>        print the config for one agent, to paste by hand
```

</details>

<details>
<summary><b>How it's built</b></summary>

One Cargo workspace with two crates: `crag-core` (the ledger, the readers and
the labels) and `crag` (one binary: the memory process, the MCP bridge, the
hooks and the CLI). One SQLite file, written only by the memory process, on
`127.0.0.1`. Search ranks by words, and by meaning with a local embedding
model. The gate every commit passes is in [`CONTRIBUTING.md`](./CONTRIBUTING.md).

</details>

---

<p align="center">Apache-2.0 · <a href="https://github.com/WhitehatD">Alexandru Cioc</a> · <a href="https://crag.sh">crag.sh</a></p>
