<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/logo-dark.svg">
    <img src="./assets/logo.svg" width="320" alt="crag">
  </picture>
</p>

<h3 align="center">Your AI agent's memory, fact-checked before every use.</h3>

<p align="center">
  Works with Claude Code · Codex · Cursor · Copilot · Gemini CLI · any MCP agent
</p>

<p align="center">
  <a href="https://github.com/WhitehatD/crag/actions/workflows/test.yml"><img src="https://github.com/WhitehatD/crag/actions/workflows/test.yml/badge.svg" alt="Test"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-Apache_2.0-blue.svg" alt="Apache 2.0"></a>
  <img src="https://img.shields.io/badge/runs-100%25_on_your_machine-brightgreen.svg" alt="Runs locally">
</p>

<p align="center">
  <img src="./assets/demo-session.svg" width="860" alt="crag in a Claude Code session: a remembered file location has changed, crag shows where it moved, and Claude works in the right file and fixes its memory">
</p>

## AI agents remember things that stop being true

Your agent keeps notes: where the config lives, which port the API runs on,
the staging URL, the rules of the project. Then a file moves, a server is
migrated, a site goes down. The notes don't change. The agent trusts them
anyway, and confidently does the wrong thing.

**crag fixes that.** Every fact your agent remembers carries a small check.
Before the fact reaches the agent, crag runs the check. The agent sees what
is still true, what changed, and what is there now.

<p align="center">
  <img src="./assets/how-it-works.svg" width="860" alt="1. Your agent saves a fact with a check. 2. crag re-checks it whenever it is about to matter. 3. Your agent sees what is real and fixes the code and its memory.">
</p>

## What it means for you

- **No more stale instructions.** Your agent never acts on a file, port or
  URL that is no longer there without being told.
- **Memory that repairs itself.** When something changed, the agent updates
  its own notes in the same turn.
- **Rules that hold.** "Never touch production" is checked against what the
  agent actually did.
- **Nothing to operate.** You install it once. Your agent does the rest.
- **Private.** One small program and one file on your machine. No cloud, no
  account, no telemetry.

## What crag can check

Anything a fact names that a computer can look at:

| | example fact | what crag checks |
|---|---|---|
| 📄 Files | "Config is in `config/app.toml`" | the file exists, and holds what it should |
| ⚙️ Settings | "Debug is off in production" | the key's value in the config file |
| 🌐 Services | "The API runs on port 8443" | the port answers |
| 🔗 Websites | "Docs are at docs.example.com" | the page loads |
| 🕓 History | "The login fix shipped in a41f2c9" | the commit exists |
| 🛡️ Rules | "Never run `rm -rf`" | the agent's own actions |
| 💬 Judgement | "Is this still the plan?" | asks the agent again when things change |

Facts nothing can check (preferences, opinions, past events) are kept, and
clearly marked as unchecked.

## How often memory goes wrong

We replayed the full history of **59 popular open-source projects**
(77,135 commits) with `crag bench`:

- Their agent instruction files pointed at a **missing file or folder 25 times**.
- When someone finally noticed, it had been wrong for a **median of 2 weeks**,
  and for **over 2 months** one time in ten.
- crag flags each one **the moment it breaks**.

Run it on your own projects: `crag bench path/to/repo`.

## Install

```bash
# macOS / Linux
curl -fsSL https://raw.githubusercontent.com/WhitehatD/crag/master/install.sh | sh

# Windows
irm https://raw.githubusercontent.com/WhitehatD/crag/master/install.ps1 | iex
```

Then run once:

```bash
crag daemon --db ~/.crag/engine.db   # crag's memory, keep it running
crag init                            # connects every AI agent on this machine
```

Open your agent and work as usual. `crag status` shows what crag is doing.

## In real use

On the author's machine crag holds **3,915 notes** with **2,899 checks**
across 25 projects (apps, servers, websites, research), and re-checks them in
about **60 ms** after each step the agent takes.

<details>
<summary><b>For developers: tools, labels, commands</b></summary>

<br>

**The five tools your agent gets (MCP):** `save` a note with checks ·
`recall` notes, re-checked · `propose` checks for an instruction file such as
`AGENTS.md` · `report` an answer only the agent can give · `retire` a check.

**The five labels:** `HOLDS` still true · `CHANGED` no longer as remembered,
with what is there now · `VIOLATED` a rule was broken · `ANSWER` the agent
needs to answer · `UNKNOWN` crag can't tell from here, and says why.

**Instruction files check themselves.** crag checks every line of
`AGENTS.md` or `CLAUDE.md` and writes the result into the file. In CI,
`crag check` fails a pull request that breaks a rule.

```text
crag init | uninstall          connect or disconnect your agents
crag daemon --db <path>        crag's memory, on 127.0.0.1 only
crag status | pending          what crag holds, and what needs action
crag check | scan              check a repository's rules, for CI or by hand
crag bench <repo>...           replay history for stale instructions
```

**How it's built:** one Rust binary and one SQLite file. Search ranks by
words and by meaning with a local model. See [`CONTRIBUTING.md`](./CONTRIBUTING.md).

</details>

---

<p align="center">Apache-2.0 · <a href="https://github.com/WhitehatD">Alexandru Cioc</a> · <a href="https://crag.sh">crag.sh</a></p>
