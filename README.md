<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/logo-dark.svg">
    <img src="./assets/logo.svg" width="300" alt="crag">
  </picture>
</p>

<h2 align="center">The memory layer for AI agents.<br>It never loses a value, and it says what replaced it.</h2>

<p align="center">
  <a href="https://github.com/WhitehatD/crag/actions/workflows/test.yml"><img src="https://github.com/WhitehatD/crag/actions/workflows/test.yml/badge.svg" alt="Test"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-Apache_2.0-blue.svg" alt="Apache 2.0"></a>
  <img src="https://img.shields.io/badge/runs-100%25_on_your_machine-22D3EE.svg" alt="Runs locally">
</p>

**crag gives every AI agent you use one long-term memory**: your projects,
decisions, conventions, servers, where things live, what broke last
time and how it was fixed. It carries across sessions, across projects and
across agents. What Claude Code learned on Monday, Codex knows on Tuesday.

**And it keeps the history of every fact.** Notes are dated and never
overwritten. When an agent learns that something changed, it says which
earlier note the new one replaces, and crag delivers the new note with the
old value quoted underneath, dated. An agent never acts on a stale value
without seeing what replaced it.

## The idea

Most memory systems store extracted facts and let a model inside the store
decide which one wins. That model guesses, and a wrong guess is invisible.

crag decides nothing from words. Two things are evidence, and nothing else:

1. **What an agent declares.** The agent that wrote a note has the session
   around it: the prompt, the notes it was shown, the files it read. When it
   saves, it states how the note relates to the notes it was shown:
   `replaces`, `builds_on`, `see` or `unrelated`. crag stores exactly that.
   Any agent can declare a relation on an existing note later, when it reads
   two notes and sees how they relate.
2. **What git says.** A note declares the files it is about. At delivery crag
   says what happened to each since the note was saved: changed in N commits,
   renamed, deleted.

Everything crag delivers is a dated fact, never a verdict:

```text
#20 crag, 2026-11-05: "the coffee ratio is now one tablespoon per 8 oz ..."
  replaces #10 (2026-11-01), which said: "one tablespoon per 6 oz of water"
  git since saved: src/recipe.md changed since, in 3 commits, the latest a41f2c9 (...)
```

| | Memory tools today | crag |
|---|---|---|
| Remembers across sessions and projects | yes | yes |
| Shared by every agent you use | rarely | yes |
| Old values after an update | overwritten or hidden | **kept, dated, quoted under the new one** |
| Who decides that a note replaced another | a model inside the store | **the agent that read both** |
| Says what happened to a file a note is about | no | **yes, from git** |
| Your data | often a cloud service | **one file on your machine** |

## It runs itself

You install crag once. From then on:

- **Your agents remember on their own.** When they learn something worth
  keeping, they save it with its relations and files.
- **crag shows up when it matters.** When your prompt touches a topic, the
  relevant notes arrive with their history under them.
- **A new session is told where the last one in its folder stopped**,
  however that one ended.
- **Nothing is lost.** Every prompt and tool result is recorded in the folder
  it happened in and never edited.

## Install

One line. It installs crag, runs it in the background (and at every login),
and connects every AI agent on your machine.

```bash
curl -fsSL https://raw.githubusercontent.com/WhitehatD/crag/master/install.sh | sh   # macOS, Linux
irm https://raw.githubusercontent.com/WhitehatD/crag/master/install.ps1 | iex        # Windows
npm install -g @whitehatd/crag                                                       # anywhere with Node
```

Then just work. `crag status` shows what your memory holds and what relations
your agents declared.

**Works with** Claude Code, Codex, Cursor, GitHub Copilot, Gemini CLI, Grok
Build, and any agent that speaks MCP. **Private by design**: one program and
one file on your machine. No account, no cloud, no telemetry.

<details>
<summary><b>For developers</b></summary>

<br>

**Two tools your agent gets (MCP):**

- `recall(query?, source_id?, project?, limit?)` searches every project's
  notes and everything sessions saw, nearest folder first. `source_id` opens
  one note whole, with the notes its relations name.
- `save(story, refs, files, project?)` keeps a decision, a conclusion or a
  preference in plain prose. `refs` is `[{"note": 5872, "rel": "replaces"}]`,
  `rel` one of `replaces`, `builds_on`, `see`, `unrelated`, or `[]`. `files`
  are paths from the repository root, as `git status` shows them, or `[]`.
  Both are required, and a save is refused for a missing or malformed field,
  never for what the note says.
- `save(note: N, refs: [...])` declares relations on a note that already
  exists. A `replaces` marks the named note as replaced: it stays in the
  ledger and is delivered quoted under the new one.

**What it records on its own:** every prompt and tool result, in the folder
it happened in, never edited.

```text
crag init | uninstall          set up or remove crag on this machine
crag status                    what the memory holds and what agents declared
crag connect <agent>           print the config for one agent
crag daemon | mcp | hook       what the harness attachments run
```

Built in Rust: one binary, one SQLite file, local semantic search. The gate
every change passes is in [`CONTRIBUTING.md`](./CONTRIBUTING.md).

</details>

---

<p align="center">Apache-2.0 · <a href="https://github.com/WhitehatD">Alexandru Cioc</a> · <a href="https://crag.sh">crag.sh</a></p>
