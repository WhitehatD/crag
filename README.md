<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/logo-mark-dark.svg">
    <img src="./assets/logo-mark.svg" width="160" alt="the crag crab">
  </picture>
</p>

<h1 align="center">crag</h1>

<h3 align="center">Memory for coding agents that arrives before they ask.<br>The newest value always wins, and the old one is never lost.</h3>

<p align="center">
  <a href="https://github.com/WhitehatD/crag/actions/workflows/test.yml"><img src="https://github.com/WhitehatD/crag/actions/workflows/test.yml/badge.svg" alt="Test"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-FSL--1.1--ALv2-blue.svg" alt="FSL-1.1-ALv2"></a>
  <img src="https://img.shields.io/badge/LLM_calls_in_the_memory-0-22D3EE.svg" alt="No LLM calls">
  <img src="https://img.shields.io/badge/runs-100%25_on_your_machine-22D3EE.svg" alt="Runs locally">
</p>

**crag gives Claude Code, Codex, Copilot, Cursor and Gemini CLI one shared
long-term memory**: your decisions, conventions, servers, what broke last time
and how it was fixed. What Claude Code decided on Monday, Codex knows on
Tuesday, without being asked.

- **The newest value wins.** Every note names its subject (`deploy.port`,
  `api.auth-scheme`). When a value changes, the agent saves a new note on the
  same subject; any search that finds the old one gets the new one, with the
  old quoted under it, dated.
- **It delivers before you ask.** In Claude Code, Codex and Gemini CLI a
  prompt brings the notes it needs, and a file the agent opens brings the
  note another session saved after editing it. Cursor, Copilot and Grok
  Build use the same memory through `recall`.
- **No model inside the memory.** crag never asks an LLM what a note means or
  which one is current. Saving is instant and free.
- **One binary, one SQLite file, on your machine.** No account, no cloud, no
  telemetry.

```text
#20 api, 2026-11-29: deploy port is 9240 since the proxy move
  subject deploy.port: current, shown for #12, which it follows
  earlier on this subject: #12 (2026-11-20), which said: "the API listens on 9131"
  git since saved: deploy/compose.yml changed since, in 2 commits, the latest a41f2c9
```

## Measured

On 233 real prompts from the author's own agent sessions, each replayed
against the memory as it stood just before it, was the note the agent then
needed among the 3 delivered?

| | needed note in top 3 | LLM calls per note saved |
|---|---|---|
| **crag** | **23.2%** | **0** |
| Mem0 2.2.1 | 18.5% | 1 |
| ai-memory 3.6.5 | 17.6% | 0 |
| vector search (bge-small) | 15.9% | 0 |
| BM25 | 12.0% | 0 |
| Zep (Graphiti 0.32) | 8.2% | 6 |

Prompt by prompt, crag found the needed note where the other did not: 44 to 9
against Zep (sign test p < 0.001), 26 to 13 against ai-memory (p = 0.05),
32 to 21 against Mem0 (p = 0.17).

On [STALE](https://github.com/icedreamc/STALE), a public benchmark of facts
that change, crag scored 61% against 55% for plain search over the same
notes, and 34 against 24 on questions that assume the old value.

Every number comes from a script in [`bench/`](./bench), and the replay runs
on your own ledger.

| | Mem0, Zep, Letta | crag |
|---|---|---|
| Delivered into the session without the agent asking | no | **yes, at the prompt and when a file is opened** |
| Which value is current | a model decides on every write | **the newest note on its subject** |
| Old values | overwritten or invalidated | **kept, dated, shown under the new one** |
| Cost per note saved | one or more LLM calls | **none** |
| What happened to a file since | no | **from git** |
| Runs on | a vector or graph database, often a service | **one SQLite file** |

## Install

One line. It installs crag, runs it in the background (and at every login),
and connects every coding agent it finds.

```bash
curl -fsSL https://raw.githubusercontent.com/WhitehatD/crag/master/install.sh | sh   # macOS, Linux
irm https://raw.githubusercontent.com/WhitehatD/crag/master/install.ps1 | iex        # Windows
npm install -g @whitehatd/crag                                                       # anywhere with Node
```

Then just work. `crag status` shows what the memory holds.

**Works with** Claude Code, Codex, Cursor, GitHub Copilot, Gemini CLI, Grok
Build, and any agent that speaks MCP. `crag init` also keeps a short section
in each agent's own instruction file, between crag's markers, so the agent
knows how to use its memory.

## How it works

Your agents get two tools, and crag listens to every session through the
agent's own hooks.

| when | what crag does |
|---|---|
| the agent saves | keeps the note, its headline and subject; records the files the session just edited |
| you send a prompt | searches with the prompt, the agent's last reply and what the session was working on; delivers up to 3 notes |
| the agent opens a file | delivers the note another session saved after editing that file, one at a time |
| a turn ends | records the agent's reply, so the next "yes, do it" is searched with what it answers |
| always | records every prompt and tool result, by folder, never edited |

Nothing is read into a note's words. What crag says under a note is what an
agent declared, what git did to a file, or the time it was saved.

<details>
<summary><b>For developers</b></summary>

<br>

**The two MCP tools:**

- `recall(query?, source_id?, project?, limit?)` searches every project's
  notes and everything sessions saw, nearest folder first. `source_id` opens
  one note whole.
- `save(story, headline, subject, files?, refs?, project?)` keeps one note.
  `headline` is one line saying what it decides; `subject` is a short stable
  key, and the newest note on a subject is its current value. `files` are
  paths from the repository root. `refs` (`replaces`, `builds_on`, `see`)
  links it to a note on another subject. A save is refused only for a missing
  or malformed field, never for what it says.
- `save(note: N, refs: [...])` declares relations on a note that exists.

```text
crag init | uninstall          set up or remove crag on this machine
crag status                    what the memory holds
crag connect <agent>           print the config for one agent
crag index                     embed every note now, at idle priority
crag daemon | mcp | hook       what the harness attachments run
```

Built in Rust: one binary, one SQLite file, local semantic search with
bge-small. The gate every change passes is in
[`CONTRIBUTING.md`](./CONTRIBUTING.md); the layout is in
[`AGENTS.md`](./AGENTS.md).

</details>

---

<p align="center"><a href="./LICENSE">FSL-1.1-ALv2</a> (free to use, not to resell; Apache 2.0 after two years) · <a href="https://github.com/WhitehatD">Alexandru Cioc</a> · <a href="https://crag.sh">crag.sh</a></p>
