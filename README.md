<p align="center">
  <img src="./assets/logo-mark-dark.svg" width="72" alt="crag">
</p>

<h1 align="center">crag</h1>

<p align="center"><b>Your AI agents forget. crag doesn't.</b></p>

<p align="center">
One shared memory for Claude Code, Codex, Gemini CLI, Copilot, Cursor and Grok.<br>
The right note reaches your agent before it asks, with no LLM inside.
</p>

<p align="center">
  <a href="https://crag.sh">Website</a> &nbsp;·&nbsp;
  <a href="#install">Install</a> &nbsp;·&nbsp;
  <a href="https://crag.sh/compare">Benchmarks</a>
</p>

<br>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/results-dark.svg">
    <img src="./assets/results-light.svg" width="760" alt="How often each memory had the note the agent went on to need, among the 20 it returned, on 233 real agent prompts: crag 41.3% with no LLM, ai-memory 33.0% with no LLM, vector search 24.3% with no LLM, Zep 22.6% with 27,000 LLM calls, Mem0 21.5% with 4,500 LLM calls.">
  </picture>
</p>

<p align="center"><sub>How often each memory had the note the agent went on to need, among the 20 it returned, on 233 real agent prompts. <a href="./bench">Method and scripts.</a></sub></p>

## Install

```bash
curl -fsSL https://crag.sh/install.sh | sh     # macOS, Linux
irm https://crag.sh/install.ps1 | iex          # Windows
```

crag finds the agents on your machine, connects each one, and runs in the
background. Then just work.

## How it works

- **Save it once, every agent knows.** When an agent saves a note it names what
  the note is about, such as `flat.boiler` or `deploy.port`. Every other agent
  on your machine can read it.
- **The newest note wins.** Save a new note on the same subject and every agent
  gets the new value. The old one stays on record with its date, never served as
  current.
- **It arrives before the agent asks.** crag runs inside each agent's own
  hooks and puts the notes that matter in front of it with your prompt.
- **No LLM inside, nothing leaves your machine.** One binary and one SQLite
  file. Nothing guesses what your notes mean, and nothing is sent anywhere.

## What it does in each agent

| | Notes with your prompt | Notes when a file opens | Save and recall |
|---|:---:|:---:|:---:|
| Claude Code | ✓ | ✓ | ✓ |
| Codex | ✓ | ✓ | ✓ |
| Gemini CLI | ✓ | ✓ | ✓ |
| GitHub Copilot | | ✓ | ✓ |
| Grok Build | | ✓ | ✓ |
| Cursor | | | ✓ |

## Benchmarks

| | Found in top 20 | Found in top 3 | LLM calls to load the notes |
|---|---:|---:|---:|
| **crag** | **41.3%** | **23.2%** | **none** |
| ai-memory | 33.0% | 17.6% | none |
| Vector search | 24.3% | 15.9% | none |
| Zep | 22.6% | 8.2% | ~27,000 |
| Mem0 | 21.5% | 12.0% | ~4,500 |

Each of 233 real prompts was replayed against every memory as it stood just
before that prompt, so no memory could see the future. A memory scores when the
note the agent then opened was among what it returned. Same notes and same
embedding model for all; Mem0 and Zep used Claude Haiku to read their notes.
Every script is in [`bench/`](./bench), and the replay runs on your own
sessions too.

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
