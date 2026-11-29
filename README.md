<a href="https://crag.sh"><img src="./assets/banner.png" alt="crag. Your AI agents forget. crag doesn't. One memory for Claude Code, Codex, Gemini CLI, Copilot, Cursor and Grok. 2 in 5 real prompts arrive with the note the agent goes on to need. 0 LLM calls to remember; Zep made 27,000. 180 times faster to load than Zep. 6 agents share one memory."></a>

<p align="center">
  <a href="#install"><b>Install</b></a> ·
  <a href="./bench"><b>Benchmarks</b></a> ·
  <a href="#how-it-works"><b>How it works</b></a> ·
  <a href="https://crag.sh"><b>crag.sh</b></a>
</p>

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/WhitehatD/crag/master/install.sh | sh   # macOS, Linux
irm https://raw.githubusercontent.com/WhitehatD/crag/master/install.ps1 | iex        # Windows
```

crag finds the agents on your machine, connects to each and runs in the
background. Then just work. One binary, one SQLite file, on your machine:
no account, no cloud, no telemetry.

## Benchmarks

<img src="./assets/results.png" alt="Finds the note your agent needs. 233 real agent prompts, each replayed against the memory as it stood just before it. Needed note among the 20 returned: crag 41.3%, ai-memory 33.0%, vector search 24.3%, Zep 22.6%, Mem0 21.5%.">

<img src="./assets/compare.png" alt="More found, nothing spent. Same 4,543 notes, same 233 prompts. crag: 41.3% in top 20, 23.2% in top 3, 0 LLM calls, 2 minutes to load, no notes sent to a model. ai-memory: 33.0%, 17.6%, 0 calls, 29 seconds. Mem0: 21.5% in top 20, 12 to 18.5% in top 3 over two runs, about 4,500 calls, about 1 hour, every note sent. Zep: 22.6%, 8.2%, about 27,000 calls, about 6 hours, every note sent.">

Every number comes from a script in [`bench/`](./bench), and the replay runs on
your own sessions too.

## How it works

<img src="./assets/how.png" alt="No second model deciding what you meant. 1: the agent names what a note is about. 2: the newest note on a subject is its current value, the old one stays underneath. 3: with your next prompt, in any agent, crag hands over what you are working on before it asks.">

<img src="./assets/works.png" alt="One memory, every agent. Claude Code, Codex and Gemini CLI get notes with every prompt, when a file is opened, and save and recall. GitHub Copilot and Grok Build get notes when a file is opened, and save and recall. Cursor gets save and recall.">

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
