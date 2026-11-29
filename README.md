<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/logo-mark-dark.svg">
    <img src="./assets/logo-mark.svg" width="120" alt="the crag crab">
  </picture>
</p>

<h1 align="center">crag</h1>

<h3 align="center">Your AI agents forget. crag doesn't.</h3>

<p align="center">
  <a href="https://github.com/WhitehatD/crag/actions/workflows/test.yml"><img src="https://github.com/WhitehatD/crag/actions/workflows/test.yml/badge.svg" alt="Test"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-FSL--1.1--ALv2-blue.svg" alt="FSL-1.1-ALv2"></a>
  <img src="https://img.shields.io/badge/LLM_calls_in_the_memory-0-22D3EE.svg" alt="No LLM calls">
</p>

<br>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/stats-dark.svg">
    <img src="./assets/stats-light.svg" width="680" alt="2 in 5 prompts already had the note the agent needed. 0 LLM calls to remember; Zep made 27,000. 180 times faster to load than Zep. 6 agents share one memory.">
  </picture>
</p>

crag is one memory for Claude Code, Codex, Gemini CLI, Copilot, Cursor and
Grok. It puts what your agent needs in front of it before it asks, and it
finds more than any memory we measured, without an LLM inside.

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/WhitehatD/crag/master/install.sh | sh   # macOS, Linux
irm https://raw.githubusercontent.com/WhitehatD/crag/master/install.ps1 | iex        # Windows
npm install -g @whitehatd/crag                                                       # anywhere with Node
```

crag finds the agents on your machine, connects to each, and runs in the
background. Then just work.

## Finds more

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/chart-dark.svg">
    <img src="./assets/chart-light.svg" width="640" alt="The note your agent needs, found among the 20 notes each memory returns: crag 41.3%, ai-memory 33.0%, vector search 24.3%, Zep 22.6%">
  </picture>
</p>

We replayed 233 real prompts from months of agent work, each against the
memory as it stood just before it, and asked every system the same thing: was
the note the agent went on to need among what you returned? crag had it for
41% of prompts, the best rival for 33%. Counting only the top 3, crag still
leads: 23% to Mem0's 18.5% and Zep's 8%.

## Costs a fraction

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/cost-dark.svg">
    <img src="./assets/cost-light.svg" width="640" alt="Results against time to load the same 4,543 notes: crag 41.3% in 2 minutes with no LLM calls; ai-memory 33.0% in 29 seconds with no LLM calls; Zep 22.6% in 6 hours with about 27,000 LLM calls">
  </picture>
</p>

The systems that put an LLM in charge of memory pay for it on every note and
still find less. Zep spent 6 hours and about 27,000 model calls building a
knowledge graph from the same 4,543 notes; crag loaded them in 2 minutes and
spends nothing to remember.

## Why it works

The leading memories ask a second model to decide what your notes mean: which
facts to extract, which to merge, which one is now true. That model guesses,
costs money on every write, and quietly rewrites what you said.

crag asks the agent you already run. When it saves a note, the agent names
what the note is about (`deploy.port`, `housing.deposit`), and the newest note
on a subject is its current value, with the old one kept underneath. crag
itself decides nothing from your words, so it cannot get them wrong, and
nothing is ever deleted.

Then it delivers instead of waiting to be asked. crag runs inside each agent's
own hooks: with every prompt it searches with what you are doing (your words,
the agent's last reply, the files in play) and hands over three notes in full,
the next ones as a line each. When the agent opens a file, the note another
session left about it arrives too.

What you settled in Claude Code on Monday, Codex knows on Tuesday. Code,
research, a job search, a landlord dispute: whatever you work on with an
agent.

## Yours

One binary, one SQLite file, on your machine. No account, no cloud, no
telemetry. The only download is the small embedding model, once.

## Works with

| | notes at your prompt | notes when a file is opened | `save` and `recall` |
|---|:---:|:---:|:---:|
| Claude Code | ✓ | ✓ | ✓ |
| Codex | ✓ | ✓ | ✓ |
| Gemini CLI | ✓ | ✓ | ✓ |
| GitHub Copilot | | ✓ | ✓ |
| Grok Build | | ✓ | ✓ |
| Cursor | | | ✓ |

Every number above comes from a script in [`bench/`](./bench), and the
replay runs on your own sessions too.

<details>
<summary><b>For developers</b></summary>

<br>

**The two MCP tools:**

- `save(story, headline, subject, files?, refs?, project?)` keeps one note.
  `headline` is one line saying what it decides; `subject` is a short stable
  key, and the newest note on a subject is its current value. `files` are
  paths from the repository root; crag says later what git did to each.
  A save is refused only for a missing or malformed field.
- `recall(query?, source_id?, project?, limit?)` searches every project's
  notes and everything sessions saw, nearest folder first. `source_id` opens
  one note whole.

```text
crag init | uninstall          set up or remove crag on this machine
crag status                    what the memory holds
crag connect <agent>           print the config for one agent
crag index                     embed every note now, at idle priority
crag daemon | mcp | hook       what the harness attachments run
```

Rust, one binary, local semantic search with bge-small. The gate every change
passes is in [`CONTRIBUTING.md`](./CONTRIBUTING.md); the layout is in
[`AGENTS.md`](./AGENTS.md); what crag keeps and how it is protected is in
[`SECURITY.md`](./SECURITY.md).

</details>

---

<p align="center"><a href="./LICENSE">FSL-1.1-ALv2</a>: free to use, change and share, not to resell; each version becomes Apache 2.0 after two years.<br>Built by <a href="https://github.com/WhitehatD">Alexandru Cioc</a> · <a href="https://crag.sh">crag.sh</a></p>
