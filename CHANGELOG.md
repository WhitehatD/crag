# Changelog

All notable changes to crag are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Every note is signed when it is saved, and linked by a hash to the notes it
  was saved over. `crag core verify` checks all of it, and fails when a single
  word was changed. The notes you already have are signed once after the
  update, while you work.
- The format of that record is written down in `crates/crag-record`. A short
  Python program beside it checks an exported memory without using crag. It
  needs the package `cryptography`.
- Named memories, called cores. `crag core new` makes one. `crag core use`
  writes `.crag/core` into a repository, and once that file is committed every
  agent in the repository saves there. All other notes go to the core
  `personal`, as before.
<!-- NOW rc/cloud -->
- A core can be shared with your other computers and with other people.
  `crag core share` puts it on a server of your own. `crag core invite` makes
  one line that lets one person in, and `crag core join` uses that line. Each
  note is sealed before it leaves, so the server cannot read it. What your
  sessions saw is never sent.
<!-- /NOW rc/cloud -->
<!-- THEN rc/cloud
- A core can be shared with your other computers and with other people.
  `crag core share` puts it on crag.sh, which needs `crag login`, or on a
  server of your own. `crag core invite` makes one line that lets one person
  in, and `crag core join` uses that line. Each note is sealed before it
  leaves, so the server cannot read it. What your sessions saw is never sent.
/THEN rc/cloud -->
- crag brings shared notes up to date when it starts, every five minutes, and
  soon after a save. `crag core sync` does it at once.
- `crag core remove-member` ends somebody's access and gives the core a new
  key. What that person already had stays with them. `crag core log` shows who
  came, who went and what was done, and `crag core delete` takes a core off
  its server.
- `crag serve` is the server for shared cores, to run on a machine of your
  own. `deploy/serve` has a guide for it, and a Dockerfile.
- `crag core note` says who saved a note, on which computer, with which agent
  and in which session, as the one who saved it says.
- When two people answer the same subject without having seen each other's
  note, both answers are shown and the subject is called open. The next note
  on it, saved where both are known, settles it.
- `crag core delete-note` erases the words of a note. Its signature stays, so
  the record can still be checked.
- `crag core export` and `crag core import` pass a core on as a file, and
  `crag core move` puts notes into another core.
- `crag init` finds the sessions your agents kept before crag, says how many
  there are and how far back they go, and asks whether to bring them in. It
  does this for every agent that `crag agents` lists. `--import` and
  `--no-import` answer beforehand. When nobody is at the terminal and neither
  is given, nothing is brought in.
- `crag import` does the same at any time. You can stop it and run it again,
  and nothing is recorded twice. `--dry-run` only counts, `--list` shows the
  imports made, and `--undo` takes one back whole.
- Old sessions that crag cannot read are named, with the reason.
- When crag's background program, the daemon, is asked for more than it can
  do, it says `the daemon is busy` at once and no longer lets the agent wait. A hook whose
  record cannot be written yet is told that it is queued.
- `/health` says what the daemon is doing. It gives the requests under way and
  waiting, the write that holds the memory file and for how long, and how many
  requests were refused, ran out of time or were given up. A write that takes
  more than 2 seconds is named in the log.
- `bench/load/daemon.py` puts the calls of twenty agents on a daemon of its
  own and measures whether it keeps answering.

### Changed

- A signed note is never edited, not even by a command to the database. To
  change what it says, save a new note on the same subject.
- Where work in a folder stopped, and how new a search result is, go by when
  it was seen and not by when it was recorded.
- The address for a security problem is support@crag.sh.

### Fixed

- The daemon no longer goes silent when the memory file is slow to write. One
  slow write could leave every agent without memory until it ended, and
  `/health` without an answer. Requests now wait without holding up the
  others.
- A search stops when the one who asked has gone, and every request has a time
  limit.
- A save is written in one step, so it holds up other agents far less. When it
  fails, nothing of it is kept and it can be sent again. The same is true of
  relations declared on a note that exists.
- A save waits up to 20 seconds for a memory file that another program holds.
  Then it says that the daemon is busy and that nothing was written. Before,
  it failed with `database is locked`.
- A hook's record that has to be tried again is written once and whole.
- The end of a turn reads only the messages of its own session. It read every
  message in the memory, and held up other writes while it did.
- A `git` that does not end within 10 seconds is ended, with every process it
  started.
- A search, a prompt and the first prompt in a new folder no longer read whole
  tables, which took seconds in a memory of hundreds of megabytes. They find
  the same notes in the same order. The daemon adds two small indexes to an
  existing memory the first time it runs, and answers meanwhile.
- After each tool call the daemon no longer looks through every note for
  something left to index. It looks only when something was said or saved.
- `install.sh` makes the settings file of your shell when you have none, so a
  new terminal finds `crag`. Before, it said that it had added crag to your
  path when it had changed nothing.

### Security

- On macOS and Linux a new memory file can be read by your account only. One
  that an earlier version made keeps the permissions it had, until you share a
  core from it. `chmod 600 ~/.crag/engine.db*` closes it.
- `SECURITY.md` is corrected. It said that passwords in web addresses and
  whole private keys are replaced before crag keeps a line, and they are not.
  It said that a prompt hears nothing when the daemon is not running, and it
  gets one line that says so.
<!-- NOW feat/privacy -->
- It also said that usage counts go out once a day. They go out every hour,
  unless you turn them off with `crag telemetry off`.
<!-- /NOW feat/privacy -->

<!-- THEN feat/privacy
### Added, to decide what crag keeps

- `crag keep-out add <folder>` keeps crag out of a folder and everything in
  it. Nothing there is recorded, no agent gets notes there, and saving and
  searching are refused. `crag keep-out add --repo` writes `.crag/keep-out`,
  which a repository can carry for everybody who has it.
- `crag pause` stops crag for a time, such as `30m`, `2h` or `1d`, or until
  `crag resume`.
- `crag forget last`, `crag forget session` and `crag forget folder` erase
  what was recorded, from the tables, the search index and the file itself. No
  import brings it back. crag shows what it found and asks first. `--notes`
  erases the notes saved there too, and `crag forget note` erases one.
- `crag status` says whether crag records, and what it leaves alone.
- `crag telemetry status` prints your answer and the next report as it will be
  sent.

### Changed, in what crag sends

- crag asks before it sends usage counts. `crag init` shows a whole report and
  asks for a yes or a no. Nothing is sent until you answer. When an agent sets
  crag up, nobody is asked and the agent is told to ask you.
- Every computer is asked once more after this update, unless it had said no.
  Earlier versions turned counts on without asking.
- One report a day at most, about a day that is over. It was one every hour.
  Nothing counted before your yes is ever sent.
- `crag telemetry off` and `DO_NOT_TRACK` stop every count, also on a computer
  that is linked to an account. Until now such a computer went on sending.
- The hourly message of a linked computer is gone, and with it the exact
  number of projects.
- The daemon's log no longer has the first words of every search and prompt.
  On Linux it is `~/.crag/logs/daemon.log` and no longer the system's journal.
- `crag uninstall` ends recording at once, also in agents that are still open.
- What an agent does while the memory file is busy waits for it, in order.
  Until now it was given up after some seconds, and lost.

### Fixed, when a note is deleted

- `crag core delete-note` could leave a word of the note in the search index
  inside the memory file. The index is made anew now.

/THEN feat/privacy -->
<!-- THEN feat/check
### Added, the check on pull requests

- `crag check` shows the decisions about the files a change touches, and waits
  for whoever made them. It exits with 0 when nobody has to answer, 1 while it
  waits and 2 when it could not look. `--warn` shows the decisions and holds
  nothing back.
- `WhitehatD/crag/check` is a GitHub Action that does the same on pull
  requests. It writes one comment, which it keeps up to date, and one status
  called `crag / decisions`. In a public repository the comment leaves out
  what was decided, unless `show-words` is on.
- `crag check setup` gets a repository ready. It writes two workflows and
  `.crag/check.toml`, changes no file that is there, and says what is left for
  you to do. It guesses who is who on GitHub, and a guess counts for nothing
  until somebody confirms it.
- `crag check --page` writes every decision about the files of a repository as
  one page to open in a browser. The page has no script and loads nothing.
- `crag check key` makes a key that can read a shared core and do nothing
  else, for the secret of a repository. `crag core remove-member` takes it
  back.

/THEN feat/check -->
<!-- THEN test/install-eleven
### Added, in the agents crag connects

- GitHub Copilot gets notes with your prompt, and Cursor when it opens or
  changes a file. Grok Build gets crag's instructions.
- crag's two tools are allowed when `crag init` runs in Grok Build, Devin,
  Factory Droid and Kiro too, each in its own way.
- An agent that keeps its settings elsewhere is found there, through
  `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `COPILOT_HOME`, `QWEN_HOME`, `KIRO_HOME`,
  `XDG_CONFIG_HOME` and `CURSOR_CONFIG_DIR`. So is one that is installed and
  was never started.
- `tests/install` installs crag for each agent on a clean Linux machine and
  uses it as that agent does.

### Fixed, in the agents crag connects

- A note about a file comes when the file is opened, whichever agent saved it.
  A note that lists the file comes before one whose session only changed it.
- With a memory file crag cannot read, the end of a turn no longer makes the
  agent go on.
- Settings files are changed in place. Comments, indentation, permissions and
  links stay, and a file with comments in it is no longer skipped.
- `crag uninstall` puts every file back byte for byte, removes the ones crag
  made and its lines in `.profile`, `.bashrc` and `.zshrc`, and stops the
  daemon where there is no service manager.
- What you decided about your own hooks in Codex stays when crag's are added
  or removed.
- Devin no longer loses sight of your `~/.windsurf/global_rules.md`.
- A note saved in Cursor's desktop app goes to the project that is open.
- OpenCode before 1.3.4 is told to update. It was given a plugin that stopped
  it.
- `crag init` starts the daemon in containers whose `systemctl` does nothing,
  GitHub Codespaces among them.
- `crag status` says when crag is switched off in the agent's own settings.

/THEN test/install-eleven -->
<!-- THEN rc/keys
### Added, for teams and companies

TO BE WRITTEN when the four parts work. They are the public list that shows a
note was there on a date, one identity across your devices, keys that a team's
own devices make, and a company's own key with its log and legal holds. Write
only what a command does.

/THEN rc/keys -->
<!-- THEN feat/optimise
### Changed, in how crag runs

TO BE WRITTEN when it is finished. crag no longer keeps a program running in
the background and no longer downloads a search model. The lines about the
daemon under Added and Fixed above then speak of something this release does
not have, and go. Numbers only from a run of the release itself.

/THEN feat/optimise -->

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
