# Changelog

All notable changes to crag are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `crag init` finds the sessions your agents kept before crag was attached,
  says how many and how far back they go, and asks once about each agent
  whether to bring them in. It covers every agent crag connects: Claude Code,
  Codex, Cursor, GitHub Copilot (VS Code and the command line), Gemini CLI,
  Devin, OpenCode, Kiro, Qwen Code, Factory Droid and Grok Build. `--import`
  and `--no-import` answer beforehand; without either, nothing is brought in
  when nobody is at the terminal.
- `crag import` does the same any time. It can be stopped and run again
  without recording anything twice, `--dry-run` only counts, `--list` shows
  the imports made, and `--undo` takes one back whole.
- First notes. After an install crag asks whether each tool may read its own
  recent sessions once and write the first notes. The question says how many
  sessions, how many tokens and where the text goes, and nothing is read before
  a yes. The person's own agent does it with `crag first-notes`, in any of the
  eleven agents and in the same chat that installed crag. A note says when it was
  written and which session it is from, is kept in the personal core,
  `crag first-notes show` shows it whole, and `crag first-notes undo` takes all of
  them back.
- What the first notes are written from is what you typed. Answers of the agent
  and commands it ran are shown only of a session whose own file shows that
  nothing from outside had come into it by then: no web page, no other server, no
  file from outside the repository, no command crag does not know. Only the files of
  Claude Code and Codex can show that so far, so in the other nine agents it is
  your own words alone. Pasted and long texts are left out.
- A first note that tells later agents to do something is refused unless you typed
  that yourself, and one that sends them to an address always is. The newest thing
  you said on a subject stands, however old the session is it was said in.
- An agent whose shell does not say its name (Kiro and Devin) reads nothing until
  you type `crag first-notes --agent <name>` in a terminal of your own.
- When there is much more to read than you were told, crag asks once more. After a
  no or an undo nobody asks again; `crag first-notes ask` does.
- An import of old sessions that was killed goes on by itself when crag starts or
  the next part is read, and `crag status` says it is not finished.
- An agent that runs `crag init` gets the open questions to put to the person,
  with one command for each answer. An answer given anywhere closes the question
  everywhere, `crag answer` asks again, and `crag status` says who answered. A
  question nobody answered is mentioned once in a later session.
- `--first-notes` and `--no-first-notes` for `crag init` answer beforehand.
- `crag agents --json` says how each agent's shell is known, what it asks a
  person with, and how much of a command's output its model gets whole.
- The sessions of Grok Build 2, which keeps them in another place than 1.
- History an agent keeps in a form crag cannot read is named with the reason.
- When more is asked of the daemon than it can do, it says `the daemon is
  busy` at once instead of leaving the agent to time out, and a hook whose
  record cannot be written yet is told it is queued.
- `/health` says what the daemon is doing: requests in flight and waiting,
  which write holds the ledger and for how long, and how many requests were
  refused, timed out or given up on. A write that takes more than 2 seconds,
  waiting for another program included, is named in the log.
- `bench/load/daemon.py` puts twenty agents' worth of calls on a daemon of its
  own and measures whether it keeps answering.

### Changed

- One check for secrets in everything crag keeps and hands out. It knows the forms
  of many more providers, passwords in addresses, and what stands beside a name or
  a word like `password`, `token` or `key`, in several languages. In what a session
  saw, the secret alone is blacked out and its line stays. A note that holds one is
  refused, by every agent and in every core, and crag says in which part it is
  without repeating it. What older notes and sessions hold is blacked out when it
  is handed to an agent.
- Nobody at a terminal is no answer any more. An empty line was a yes to the
  question about old sessions and is now no answer, and the question stays open
  until somebody types yes or no.
- Old sessions agreed to through an agent are brought in by a process of their
  own, so an agent's limit on how long a command runs does not cut them short.
- Where work in a folder stopped, and how new a search result is, go by when
  it was seen, not by when it was recorded.

### Fixed

- The daemon no longer goes silent when its ledger is slow to write. A
  request that waited for the ledger held up the threads that also serve the
  network, so one slow write could leave every agent without memory, and even
  `/health` without an answer, until it ended. Requests now wait without
  holding a thread.
- A recall whose caller has gone stops reading, and every request has a
  deadline.
- A save is written in one step instead of a few dozen, so it holds up other
  agents far less. If it fails, nothing of it is kept, and the same is true
  of relations declared on a note that exists: either can be sent again.
- A save waits up to 20 seconds for a ledger another program holds, then says
  the daemon is busy and nothing was written, instead of failing with
  `database is locked`.
- A hook's record that has to be tried again is written once and whole.
- The end of a turn no longer reads every message in the ledger with the
  ledger held: it reads its own session's, and holds the ledger only to write.
- A `git` that does not end within 10 seconds is ended, with every process it
  started.
- A recall, a prompt's hook and the first prompt in a new folder no longer read
  whole tables of the ledger, which took seconds once the ledger was hundreds
  of megabytes. They find the same notes in the same order. The daemon adds two
  small indexes to an existing ledger the first time it runs, while it answers.
- The daemon no longer looks through every note after every tool call of every
  agent for something left to embed. It looks when something was said or saved,
  and by the notes' numbers, not their text.

## [1.0.8] - 2026-12-21

### Added

- Every message crag records says who wrote it, as the agent's own record
  says: you, a draft you pulled back before it reached the agent, or the
  agent itself (a subagent's hand-back, a background task finishing, a
  compacted summary). crag reads the field each agent writes beside the
  turn, never the words. Claude Code, Codex, Qwen Code and OpenCode record
  it; for the others crag says it was not recorded. Messages recorded
  before this version get their author when the daemon starts, with no
  command to run. Codex threads whose transcripts are gone are read from
  Codex's own thread history.
- `recall` says when a file a past session read has changed since: changed
  in N commits (the latest named), changed on disk, or gone, from the disk
  and git. An old value read from a file is no longer shown as if current.
- The daemon refuses any call without a token only your account can read
  (`~/.crag/daemon-<port>.token`), any request from a web page (an `Origin`
  header), and any `Host` that is not this machine's loopback and port.

### Changed

- crag's two tools ask Claude Code to load them with the session, so an
  agent no longer spends a turn loading them before its first call.
- A session's first prompt no longer carries a recap of the last session in
  its folder (the same 1,100 characters whatever the prompt asked, and it
  could quote a subagent's hand-back as your words). It gets one line
  naming that session and how to open it; `recall(session=...)` returns the
  session's record whole: what you said, what the agent did.
- crag's instructions say crag is a tool you work with, not the subject of
  your work: a question about an add-on or a tool is about the one you name.
- SECURITY.md says exactly what crag sends and how the daemon is guarded.
  The standard tests (LongMemEval, LoCoMo, BEAM) have their scripts and
  per-test scores in `bench/standard`, graded by each benchmark's own judge.

## [1.0.7] - 2026-12-19

### Added

- OpenCode, 1.x and 2.x, the CLI and the desktop app. `crag init` writes a
  plugin to `~/.config/opencode/plugins/crag.js` (OpenCode has hooks only as
  plugins; the one file serves both plugin APIs), registers crag's MCP server under
  `mcp.crag` in `~/.config/opencode/opencode.json`, and lists its
  instructions file there under `instructions`. OpenCode gets notes with each
  prompt, notes when a file opens, save and recall, and its prompts, tool
  calls (failed ones included) and replies are recorded like every other
  agent's. `crag status` checks the plugin and the server; `crag uninstall`
  removes all three and nothing else. A `plugins/crag.js` that crag did not
  write is never overwritten or removed.
- `crag init --agent <name>` and `crag uninstall --agent <name>` (repeatable,
  or comma-separated) attach or detach only the agents named; every other
  agent's files, allow lists and trust records are left as they are. An
  unknown name stops the command before anything is written.

### Fixed

- A config file crag edits (an agent's settings, its MCP servers) keeps its
  keys in the order they were written. crag used to rewrite such a file with
  every key sorted: the values were kept, but the order, which can carry
  meaning (OpenCode cycles a model's variants in it), was not.

## [1.0.6] - 2026-12-03

### Added

- Usage counts include what crag did for you: sessions started, sessions
  whose first prompt opened with your memory, and notes one agent saved that
  another one was given. The account page leads with them.

### Changed

- Usage counts are on without a question at `crag init`; init says what is
  sent (anonymous counts only, never prompts, notes, code or names) and how
  to turn it off (`crag telemetry off`). `--telemetry off`, `CRAG_TELEMETRY=off`,
  `DO_NOT_TRACK` and CI still turn it off.

## [1.0.5] - 2026-12-03

### Changed

- `crag init` trusts crag's own hooks in Codex, as Codex's "Trust all" would,
  so Codex no longer asks again about hooks you installed by running init.
  Your other hooks keep the trust you gave them, even when hooks move in the
  file; a crag hook you turned off in Codex stays off.
- `crag init` allows crag's two tools (save, recall) in every agent that
  asks before each tool call: Claude Code (`permissions.allow`), Codex
  (`default_tools_approval_mode`), Gemini CLI and Qwen Code (`trust` on the
  server), Kiro (`autoApprove`) and the Cursor CLI (`Mcp(crag:*)`). Only
  crag's entries change.

### Fixed

- `crag status` reported Codex's reply hook as changed when it was trusted:
  Codex leaves the matcher out of the trust hash for Stop and prompt hooks.

## [1.0.4] - 2026-12-03

1.0.3 was built but not published: its Windows install check caught the
first item below.

### Fixed

- `crag init` on a new machine registers the agents' MCP server even while
  the daemon is still starting (it waited 20 s; a first start took 25 s on a
  fresh Windows machine, and the MCP server was left out).

### Added

- `crag status` reads, from each agent's own settings, whether it will run
  crag, and says what to do when not: Codex hooks not trusted yet (checked
  against the exact hash Codex stores) or changed since; Gemini CLI and Qwen
  Code folders not trusted; hooks turned off by a setting or by managed
  policy; Factory Droid's hooks.json replacing crag's hooks; crag's MCP
  server missing or turned off. It also shows when crag's prompt hook last
  ran in each agent and when the agent last saved through crag.
- The same check goes with the usage counts as codes only (never paths), so
  the account page and the operator page show whether crag runs in each agent.
- `crag init` ends with the one step each installed agent needs (trust the
  hooks, trust the folder, allow the MCP server).

### Changed

- Usage reports go out through the day, not once it is over: each hour the
  daemon sends today's counts so far, and the server keeps the newest. The
  account page is current within the hour. What a report holds is unchanged:
  counts only.
- Hook times are counted in finer ranges as well (50 ms steps up to 300 ms,
  then 400, 500, 750 ms, 1, 2 and 5 s), so a typical time reads as a number,
  like 320 ms, instead of a range like "under 500 ms". Still ranges: no single
  run's time leaves the machine.

## [1.0.2] - 2026-12-02

### Changed

- crag no longer needs git. A folder outside every git repository is a
  project of its own, named after the folder, and its subfolders belong to
  it: notes are saved there and delivered with your prompts, as in a
  repository. Inside a repository nothing changes. The home folder and a
  filesystem root are still no project.

## [1.0.1] - 2026-12-02

### Fixed

- The npm package works with npm 12, which blocks install scripts by default.
  It has no install script now: the first run downloads the binary for the
  machine from this release, checks its SHA-256 and puts it in `~/.crag/bin`,
  where every installer puts it. `npx @whitehatd/crag init` sets crag up.
- The npm page shows what crag is, and its license reads FSL-1.1-ALv2.
- The Linux binary runs on Ubuntu 22.04, Debian 12 and newer. 1.0.0's needed
  glibc 2.43 and failed to start on most Linux machines.
- `crag init --help` printed nothing and ran init. Every command now prints
  its usage for `--help`, and `init` and `uninstall` refuse arguments they
  do not know.
- install.sh and install.ps1 check the download against the release's
  checksums.txt and stop when they cannot. They skipped the check before,
  because the per-asset checksum files they looked for were never published.
- Every release is installed on Windows, macOS (Apple Silicon and Intel),
  Ubuntu 22.04 and 24.04, Debian 12 and Fedora 41, by install.sh,
  install.ps1 and npm, and used the way an agent uses it, before it becomes
  the latest release.

## [1.0.0] - 2026-12-02

crag 1.0 is a new product under the old name: one memory shared by every coding
agent on a machine. It is a single Rust binary and one SQLite file, and it makes no paid AI
calls to remember. Nothing from 0.x carries over; see [Before 1.0](#before-10).

### Memory

- Two tools for the agent, `save` and `recall`, served over MCP by one local
  daemon.
- A note has a `headline` (one line, shown first) and a `subject` (a short key
  the agent names). The newest note on a subject is its current value; older
  ones are delivered under it, dated, never served as current.
- `refs` declare that a note `replaces`, `builds_on` or `see`s another. crag
  reads no relation from a note's words.
- `files` a note names are recorded with their commit; what git did to each
  since is said at delivery.
- Everything sessions saw is kept by folder: prompts, replies, tool calls and
  results, grouped into passages and searchable beside the notes.
- Search by words (BM25) and by meaning (bge-small, on the machine), nearest
  project first, across every project.

### Delivery

- **Where you left off.** The first prompt of a session gets where the last
  session in that folder stopped: the operator's last words, what the agent
  last did, and the latest handoff note.
- **With every prompt**, the notes and passages that matter, searched with the
  prompt, the agent's last reply and the files the session touched.
- **When a file opens**, the note another session saved after editing it.
- `crag init` keeps a short block in each agent's instruction file saying how
  to use the memory.

### Agents

- Claude Code, Codex, Gemini CLI, Kiro, Devin (Windsurf), Qwen Code and
  Factory Droid get notes with the prompt and when a file opens; GitHub
  Copilot and Grok Build when a file opens; Cursor through save and recall.
  `crag agents` lists what each one gets; `agents.json` is the same list.

### Install and operations

- `install.sh` and `install.ps1` fetch the signed release binary for the
  machine; `crag init` connects every agent found and starts the daemon as a
  background service (Task Scheduler, launchd, systemd). `crag uninstall`
  reverses it and leaves the memory file.
- One daemon serves many ledgers from one embedding engine; queries pre-empt
  background embedding, and a search that falls back to words only says so.
- A prompt's memory arrives in about 0.15 s. A note's other notes on its
  subject are found through an index (they were read by scanning every note,
  about 7 ms a note delivered), what git did to a note's files is asked once a
  minute per file and commit instead of on every prompt, and candidates found
  by meaning are read only until enough qualify. Before this, a prompt took
  0.9 s on average and 2% ran past the hook's time limit.
- Release assets carry build attestations and Sigstore keyless signatures.
- `npm install -g @whitehatd/crag` downloads the same binary.

### Improvement data

- `crag init` asks whether to share improvement data, and Enter says yes: one
  report a day of counts only (hook runs, their speed, failures by the reason
  crag printed, prompts that got memory, searches, saves and refusals).
  Never prompts, notes, code, paths, project names or who you are.
- `crag telemetry show | on | off | status | reset-id`. `DO_NOT_TRACK`, CI
  machines and `--telemetry off` or `CRAG_TELEMETRY=off` keep it off.

### Account (optional)

- `crag login` links a machine to a free crag.sh account the way `gh auth
  login` does: a code, approved in the browser. `crag logout` revokes the
  machine's token; `crag whoami` says which account it is linked to.
- A linked machine sends a heartbeat once an hour (crag version, connected
  agents, the memory's size as a range) and its daily usage counts, so the
  account page can show each machine and how crag is doing on it. Notes,
  prompts and code never leave the machine.
- `crag init` ends with a one-paragraph suggestion to log in. Nothing
  requires an account.

### Measured

- `bench/ab`: a blind replay of 72 days of real Claude Code sessions into
  every memory through its own intake (crag, Mem0, Letta, LangMem,
  agentmemory, claude-mem, Zep, Supermemory), graded on 270 returns to work
  after a break. Anyone can run it on their own history; `results.json` holds
  every score and no session content.
- The daemon can run on a replay clock (`CRAG_REPLAY=1`, `/clock`), so a
  replayed history is stored at the times it happened.
- LongMemEval, LoCoMo, BEAM, Memstate's benchmark and a replay of 233 real
  prompts. See the README for results.

## Before 1.0

Versions 0.1 to 0.6.8 (to July 2026) were a different product: a JavaScript
CLI that compiled governance rules into agents' instruction files, followed by
a Python engine that checked notes against the code. Both were retired in the
September 2026 move to Rust, and the last of their code was removed before
1.0. Their release notes are in this file at tag
[v0.6.8](https://github.com/WhitehatD/crag/blob/v0.6.8/CHANGELOG.md).
