# Changelog

All notable changes to crag are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- crag asks before it sends usage counts. `crag init` shows a whole report and
  asks for a yes or a no; an empty line is neither. Nothing is sent until you
  answer. When an agent sets crag up nobody is asked, and it is told to ask you.
  `--telemetry on|off` and `CRAG_TELEMETRY` answer ahead.
- Every machine is asked once more after this update, unless it had said no.
  Earlier versions also turned counts on without asking, and their file does not
  say which it was. Until you answer nothing is sent, also not by a daemon of an
  earlier version that is still running.
- One report a day at most, of a day that is over. It was one every hour.
  Nothing counted before your yes is ever sent.
- `crag telemetry off` and `DO_NOT_TRACK` stop every count, also from a machine
  linked to an account. Until now such a machine went on sending. A yes after a
  no gets a new random number, so its reports cannot be joined to earlier ones.
- A linked machine sends its report to the account and no longer a second one
  without a name. It needs a yes that names the account. The hourly heartbeat is
  gone, and so is the exact number of projects it held.
- The daemon's log no longer has the first words of every search and prompt. `crag
  forget` empties the log an earlier version left. On Linux the daemon writes to
  `~/.crag/logs/daemon.log` and no longer to the system's journal.
- `crag uninstall` ends recording at once, also in agents that are still open. Until
  now they went on until they were closed. `crag init` leaves out an agent that you
  removed crag from; `crag init --agent <name>` connects it again.
- What an agent does while the ledger is busy waits for it, in order. Until now it was
  given up after some seconds, and lost.

### Fixed

- `crag core delete-note` left a note's words in the ledger's file when the search
  index had grown in a certain way: SQLite's own merge of an index can keep a deleted
  word. The index is made anew now.

### Added

- `crag keep-out add <folder>` keeps crag out of a folder and everything in it.
  Nothing there is recorded, no agent gets notes there, and saving and searching are
  refused. `crag keep-out add --repo` writes `.crag/keep-out`, which a repository can
  carry for everybody who has it. It holds for all eleven agents, through links and in
  any letter case, after the folder was moved on the same disk, and for what a session
  elsewhere reads in the folder, or its subagents. When crag cannot read its list it
  records nothing, and `crag keep-out reset` starts over.
- `crag pause [30m|2h|1d]` and `crag resume`. A pause with a time ends by itself.
- `crag forget last`, `crag forget session <number>` and `crag forget folder <folder>`
  erase what was recorded, from the tables, the search index and the file itself, and
  no import brings it back. It shows what it found and asks first. A session goes with
  its subagents. With `--notes` the notes saved there go too, and `crag forget note
  <number>` erases one.
- `crag status` says whether crag records and what it leaves alone.
- `crag telemetry status` prints your answer, when you gave it, and the next
  report as it will be sent. `crag status` says in one line what becomes of the
  counts.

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
