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
    <source media="(prefers-color-scheme: dark)" srcset="./assets/chart-dark.svg">
    <img src="./assets/chart-light.svg" width="640" alt="The note your agent needs, found among the 20 notes each memory returns: crag 41.3%, ai-memory 33.0%, vector search 24.3%, Zep 22.6%">
  </picture>
</p>

<br>

crag is one memory for Claude Code, Codex, Copilot, Cursor and Gemini CLI. It
puts what your agent needs in front of it before it asks, and it beats every
memory system we measured it against, without an LLM inside.

- **It beats the field.** On 233 real agent prompts, the note the agent went on
  to need was among crag's 20 for 41% of them, against 33% for the best rival.
  Counting only the top 3, crag still leads: 23% to Mem0's 18.5% and Zep's 8%.
- **The newest value wins.** Change a decision and every agent sees the new
  one, with the old one kept underneath. Nothing goes stale silently.
- **It costs nothing to remember.** No LLM extracts or decides. crag loaded
  4,543 notes in 2 minutes; Zep took 6 hours and 27,000 LLM calls.
- **One memory, every agent.** What you settled in Claude Code on Monday,
  Codex knows on Tuesday. Code, research, a job search, a landlord dispute:
  whatever you work on with an agent.

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/WhitehatD/crag/master/install.sh | sh   # macOS, Linux
irm https://raw.githubusercontent.com/WhitehatD/crag/master/install.ps1 | iex        # Windows
npm install -g @whitehatd/crag                                                       # anywhere with Node
```

crag finds the agents on your machine, connects to each, and runs in the
background. Then just work.

## How it works

**Agents name what a note is about.** `deploy.port`, `auth.session-ttl`,
`housing.deposit`. The newest note on a subject is its current value, so a
search that lands on an old one gets the new one, old value quoted under it.
No model decides what is true.

**It searches with what you are doing.** "Yes, do it" says nothing on its own.
crag searches with your prompt, the agent's last reply and the files the
session touched, so "it" resolves.

**It delivers instead of waiting to be asked.** crag runs inside each agent's
own hooks: notes arrive with your prompt, and when the agent opens a file, the
note another session left about it arrives too. Three in full, the next ones
as one line each, so more reaches the agent for little more text.

**It stays yours.** One binary, one SQLite file, on your machine. No account,
no cloud, no telemetry.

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
