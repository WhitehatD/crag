<p align="center">
  <img src="./assets/logo-mark-dark.svg" width="72" alt="crag">
</p>

<h1 align="center">crag</h1>

<p align="center"><b>Your AI agents forget. crag doesn't.</b></p>

<p align="center">
One memory shared by every coding agent on your machine: Claude Code, Codex, Cursor,<br>
Gemini CLI, Copilot, Kiro, Devin, Qwen Code, Factory Droid and Grok.<br>
Open a new session, say "continue", and the agent already knows where you left off.
</p>

<p align="center">
  <a href="https://crag.sh">Website</a> &nbsp;·&nbsp;
  <a href="#install">Install</a> &nbsp;·&nbsp;
  <a href="#results">Results</a> &nbsp;·&nbsp;
  <a href="./bench">Run the tests yourself</a>
</p>

<br>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/results-dark.svg">
    <img src="./assets/results-light.svg" width="760" alt="Blind test on 165 real coding sessions, graded 1 to 5: crag 2.81, agentmemory 2.39, ai-memory 2.19, Mem0 2.07, no memory 2.04.">
  </picture>
</p>

<p align="center"><sub>165 real coding sessions, each picked up again with the same agent and a different memory. A grader that could not see which memory was which scored each opening reply from 1 to 5. <a href="#results">Method and every variant.</a></sub></p>

## Install

```bash
curl -fsSL https://crag.sh/install.sh | sh     # macOS, Linux
irm https://crag.sh/install.ps1 | iex          # Windows
```

crag finds the agents on your machine, connects each one and runs in the
background. Then just work. `crag uninstall` removes it and leaves your memory
file where it is.

## What it does

- **Picks up where you left off.** crag keeps what every session saw and said.
  The first prompt of a new session gets where the last one stopped: your last
  words, what the agent was doing, and the notes that matter. No saving needed.
- **Every agent shares it.** A note Claude Code saves is there for Codex,
  Cursor and the rest, in every project, with the nearest project first.
- **It arrives before the agent asks.** crag runs in each agent's own hooks and
  puts what matters next to your prompt, and next to a file when the agent
  opens one another session changed.
- **The newest note wins.** An agent names what a note is about, such as
  `deploy.port`. Save a new note on the same subject and every agent gets the
  new value, with the old one shown under it, dated.
- **No LLM inside, nothing leaves your machine.** One binary, one SQLite file,
  local search by words and meaning. Remembering costs nothing per note.

## Works with

| | Notes with your prompt | Notes when a file opens | Save and recall |
|---|:---:|:---:|:---:|
| Claude Code | ✓ | ✓ | ✓ |
| Codex | ✓ | ✓ | ✓ |
| Gemini CLI | ✓ | ✓ | ✓ |
| Kiro | ✓ | ✓ | ✓ |
| Devin (Windsurf) | ✓ | ✓ | ✓ |
| Qwen Code | ✓ | ✓ | ✓ |
| Factory Droid | ✓ | ✓ | ✓ |
| GitHub Copilot | | ✓ | ✓ |
| Grok Build | | ✓ | ✓ |
| Cursor | | | ✓ |

## Results

### Real sessions, blind

One developer's real sessions from October 1 to December 1, 2026: the first
prompt of every session (82) and every prompt after a break of two hours or more
(83), 165 in all. For each, the same model (Claude Haiku 5.5) wrote its opening reply five
times, each with a different memory of the earlier work, cut to the same length:

- **crag**: what crag's prompt hook delivered, on the memory as it stood just
  before that prompt
- **agentmemory**, **ai-memory**, **Mem0**: each one's own search over the
  same notes, saved before the prompt
- **none**: no memory

A grader (Claude Sonnet 5.5) saw the five replies shuffled and unlabelled, and
scored each from 1 to 5 against what really happened next in that session.

| Grading | Sessions | crag | agentmemory | ai-memory | Mem0 | none |
|---|---:|---:|---:|---:|---:|---:|
| Sonnet, against the real next reply and message | 165 | **2.81** | 2.39 | 2.19 | 2.07 | 2.04 |
| Sonnet, against the next message only | 165 | **2.97** | 2.70 | 2.40 | 2.44 | 2.13 |
| Same as the first row, replies reshuffled | 82 | **3.06** | 2.50 | 2.35 | 2.09 | 2.01 |
| Haiku as the grader | 82 | **2.67** | 2.28 | 2.26 | 2.10 | 1.99 |

crag came first under every grading. Session by session in the first row, it
beat no memory 96 times and lost 25 (on the sessions that needed memory: 93 to
14), Mem0 89 to 27, ai-memory 81 to 38 and agentmemory 74 to 45 (sign test
p = 0.01).

What to discount: these are one developer's sessions, and that developer used
crag, so the real next reply was written with crag's memory. The second row
takes that reply away: crag still leads every rival, but its lead over
agentmemory falls to about a quarter of a point (95% interval +0.03 to +0.51)
and is no longer clear session by session. The last two rows were run on the
first 82 sessions. Mem0's memories were built from the notes up to November 28,
so for the latest sessions it lacked the newest notes.

### Standard tests

| | crag | For comparison |
|---|---:|---|
| LoCoMo, answer accuracy | 84.3% | the whole conversation pasted in: 84.5% |
| Replay of 233 real prompts, needed note among the 20 returned | 55.7% | agentmemory 35.6%, ai-memory 33.0%, Zep 22.6%, Mem0 21.5% |
| STALE (outdated facts, false premises), 59 scenarios | 61% | plain search over the same notes: 55% |

Answers by Claude Haiku 5.5. Every script, and how each rival was set up, is in
[`bench/`](./bench).

### Run it on your own sessions

The blind test runs on your own Claude Code history: see
[`bench/ab`](./bench/ab). Your transcripts stay on your machine; only the
answering and grading calls go to the model you choose.

<details>
<summary><b>For developers</b></summary>

<br>

**The two tools an agent gets:**

- `save(story, headline, subject, files?, refs?, project?)` keeps one note.
  `headline` is one line saying what it decides; `subject` is a short stable
  key, and the newest note on a subject is its current value. `files` are
  paths from the repository root; crag says later what git did to each.
  `refs` declares that a note replaces or builds on another. A save is refused
  only for a missing or malformed field.
- `recall(query?, source_id?, project?, limit?)` searches every project's
  notes and everything sessions saw, nearest folder first. `source_id` opens
  one note whole.

```text
crag init | uninstall          set up or remove crag on this machine
crag status                    what the memory holds
crag connect <agent>           print the config for one agent
crag index                     embed every note now, at idle priority
crag daemon | mcp | hook       what the agent attachments run
```

Rust, one binary, local semantic search with bge-small. Release binaries are
signed (Sigstore) and carry build attestations. The gate every change passes is
in [`CONTRIBUTING.md`](./CONTRIBUTING.md); the layout is in
[`AGENTS.md`](./AGENTS.md); what crag keeps and how it is protected is in
[`SECURITY.md`](./SECURITY.md).

</details>

---

<p align="center"><a href="./LICENSE">FSL-1.1-ALv2</a>: free to use, change and share, not to resell; each version becomes Apache 2.0 after two years.<br>Built by <a href="https://github.com/WhitehatD">Alexandru Cioc</a> · <a href="https://crag.sh">crag.sh</a></p>
