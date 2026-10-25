<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/logo-dark.svg">
    <img src="./assets/logo.svg" width="300" alt="crag">
  </picture>
</p>

<h2 align="center">The memory layer for AI agents.<br>It remembers everything, and proves it before your agent acts.</h2>

<p align="center">
  <a href="https://github.com/WhitehatD/crag/actions/workflows/test.yml"><img src="https://github.com/WhitehatD/crag/actions/workflows/test.yml/badge.svg" alt="Test"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-Apache_2.0-blue.svg" alt="Apache 2.0"></a>
  <img src="https://img.shields.io/badge/runs-100%25_on_your_machine-22D3EE.svg" alt="Runs locally">
</p>

<p align="center">
  <img src="./assets/hero.svg" width="900" alt="crag sits between every AI agent you use and the real world: one shared memory, every fact checked against files, configs, git, servers, websites and the agent's own actions">
</p>

**crag gives every AI agent you use one long-term memory**: your projects,
decisions, conventions, servers, where things live, what broke last
time and how it was fixed. It carries across sessions, across projects and
across agents. What Claude Code learned on Monday, Codex knows on Tuesday.

**And unlike any other memory, it checks itself.** Each fact is stored with a
check against the real world. Every time the fact is about to be used, crag
re-runs that check, in milliseconds, and tells the agent whether it still
holds, what changed, and what is there now. An agent with crag never acts on
a memory that has silently gone wrong.

<p align="center">
  <img src="./assets/delivery.svg" width="900" alt="Before the agent answers, crag hands it three remembered facts, each checked moments ago: a file that moved and where to, a port that still answers, and a rule the previous session broke">
</p>

## Why this changes what agents can do

Agents forget everything between sessions, so we give them memory. But
memory rots. Files move, servers migrate, rules get broken, plans change.
A memory that cannot tell true from stale is a liability: the more an agent
remembers, the more confidently it acts on things that are no longer so.

crag removes that trade-off. **Memory becomes something an agent can trust,
so it can finally rely on a lot of it.**

| | Memory tools today | crag |
|---|---|---|
| Remembers across sessions and projects | ✓ | ✓ |
| Shared by every agent you use | rarely | ✓ |
| Knows when a fact is no longer true | ✗ | **✓ re-checked before every use** |
| Says what changed, and where it went | ✗ | **✓ down to the commit** |
| Catches broken rules | ✗ | **✓ from what the agent actually did** |
| Repairs itself | ✗ | **✓ the agent fixes its memory in the same turn** |
| Your data | often a cloud service | **one file on your machine** |

## It runs itself

You install crag once. From then on:

- **Your agents remember on their own.** When they learn something worth
  keeping, they save it, with checks on what it names.
- **crag shows up when it matters.** When your prompt touches a topic, the
  relevant memories arrive already checked. When the agent opens a file a
  memory is about, the memory speaks up.
- **The memory keeps itself honest.** Whatever changed is fixed by the agent
  that noticed, and every other agent gets the corrected version.
- **Your instruction files check themselves.** Every line of `AGENTS.md` or
  `CLAUDE.md` is verified, the result is written into the file, and in CI
  `crag check` fails a pull request that breaks one.

## What it can verify

Anything a fact names that a computer can look at: a file and what it
contains, a setting in any config format, a commit in git history, a port, a
URL and what it serves, and what the agent itself ran. Questions only an agent
can answer ("is this still the plan?") are asked again when what they depend
on changes. Preferences and history are kept and marked as unverified, never
passed off as fact.

## The evidence

**In daily use.** On its author's machine, crag holds **3,915 memories with
2,899 live checks** across 25 projects (apps, infrastructure, websites,
research), shared by Claude Code and Codex. It re-checks what an
agent touches in about **60 ms**.

**Across open source.** `crag bench` replays a repository's entire git history
and finds every moment its agent instructions started pointing at something
that no longer existed. Across **59 popular projects and 77,135 commits**, it
found 25. Once noticed, they had misled every agent for a **median of two
weeks**, and over two months one time in ten. crag catches each one at the
commit that causes it. Run it on your own projects: `crag bench path/to/repo`.

## Install

One line. It installs crag, runs it in the background (and at every login),
and connects every AI agent on your machine.

```bash
curl -fsSL https://raw.githubusercontent.com/WhitehatD/crag/master/install.sh | sh   # macOS, Linux
irm https://raw.githubusercontent.com/WhitehatD/crag/master/install.ps1 | iex        # Windows
npm install -g @whitehatd/crag                                                       # anywhere with Node
```

Then just work. `crag status` shows what your memory holds and how it's doing.

**Works with** Claude Code, Codex, Cursor, GitHub Copilot, Gemini CLI, Grok
Build, and any agent that speaks MCP. **Private by design**: one program and
one file on your machine. No account, no cloud, no telemetry.

<details>
<summary><b>For developers</b></summary>

<br>

**Five tools your agent gets (MCP):** `save` a memory with checks ·
`recall` memories, re-checked · `propose` checks for an instruction file ·
`report` an answer only the agent can give · `retire` a check.

**Five verdicts:** `HOLDS` still true · `CHANGED` no longer as remembered,
with what is there now · `VIOLATED` a rule was broken · `ANSWER` the agent
must answer · `UNKNOWN` can't be checked from here, with the reason.

```text
crag init | uninstall          set up or remove crag on this machine
crag status | pending          what the memory holds, and what needs action
crag check | scan              verify a repository's instruction files (CI or by hand)
crag bench <repo>...           replay history for stale instructions
crag connect <agent>           print the config for one agent
```

Built in Rust: one binary, one SQLite file, local semantic search. The gate
every change passes is in [`CONTRIBUTING.md`](./CONTRIBUTING.md).

</details>

---

<p align="center">Apache-2.0 · <a href="https://github.com/WhitehatD">Alexandru Cioc</a> · <a href="https://crag.sh">crag.sh</a></p>
