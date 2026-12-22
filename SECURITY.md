# Security Policy

## Supported versions

crag ships from `master`. Security fixes land in the latest release and are
released as a patch bump. Older versions do not receive backports.

## Reporting a vulnerability

**Do not open a public GitHub issue for security reports.**

Email `support@crag.sh`, or use "Report a vulnerability" on the
repository's Security tab, with:

1. What the issue is and the threat model it breaks: what an attacker can
   do, what access is assumed, and the impact.
2. A minimal reproducer: the note, prompt or tool call, and the `crag`
   command, hook or MCP call that triggers it.
3. `crag --version` and the platform.

You can expect an acknowledgment within 72 hours, an assessment within a
week, and a fix and advisory coordinated with you.

## Threat model

crag runs on a developer's machine, as the user who installed it.

- **The daemon listens on `127.0.0.1` only, and every call is checked.** At
  each start it writes a random token to `~/.crag/daemon-<port>.token`,
  readable by the user who runs it, and refuses any call without that token
  (`401`). A request carrying an `Origin` header, which a browser adds to a
  cross-origin request, is refused, and so is one whose `Host` is not
  loopback and the daemon's port, which stops DNS rebinding (`403`).
  `/health` carries no memory and needs no token. A process running as the
  same user can read the token, as it can read the ledger file itself: the
  user account is the boundary.
- **crag keeps what sessions saw.** The hooks record every prompt, the
  agent's replies and each tool call with its output, by folder, and agents
  save notes. All of it stays in the ledger on this machine. Before anything
  is stored, lines that look like credentials (cloud keys, API tokens,
  private keys, passwords in URLs) are replaced, but a secret the scrubber
  does not recognise is kept as it was typed or printed. Treat the ledger
  like your shell history.
- **You decide what it leaves alone.** One function decides whether a moment may
  be recorded and notes may be handed over in it (`crates/crag-core/src/keep`).
  Every hook of every agent, the MCP bridge, the daemon's writers and an import of
  old transcripts ask it before anything else. Where it says no, crag opens no
  ledger, calls no daemon and counts nothing.
  - *A folder*, from a list on this computer (`crag keep-out add`) or by a file in
    it that a repository can carry (`.crag/keep-out`). It holds for everything
    below the folder, in any letter case, by either slash, through links, and for
    the worktrees of a repository. crag also knows the folder by the number the disk
    has for it, so it still holds after the folder was moved or renamed on the same
    disk.
  - *What a session elsewhere reads there.* A call that names something in the
    folder is not recorded, and neither is anything after it until you type again:
    the answer can repeat it. The same holds for a subagent and the session it works
    for, in both directions, and for the result of a task that ran in the background.
    crag reads the words of a command for that, its patterns (`cat clients/*/key`)
    and the names it printed, as git writes them too. A command that names more
    places than crag looks up (8,000) is treated as one that was in the folder.
  - *What it cannot see:* a folder that a command reaches only through a variable, a
    script or an alias, or by a search of a folder above it that prints no names. A
    session that stands in the folder is always covered.
  - *What the agent saves.* A session that is left alone cannot save or search:
    in Claude Code, Codex, Devin and OpenCode the call is refused before it runs. In
    the others the hook that runs after it erases the note again right away. Cursor
    has no hook for such a call, and none that says what its agent read, so a note
    it saves by itself after it read the folder from somewhere else stays.
  - *A pause* (`crag pause`), for a time or until `crag resume`. Nothing is sent or
    synced by itself in it either. What was asked in a pause is not recorded when its
    answer comes after it. A clock that is set back does not open a pause that is over.
  - The rules are in `~/.crag/privacy.toml`. If that file cannot be read, was cut off
    or is gone, crag records nothing and `crag status` says why. `crag keep-out
    reset` starts over, and keeps the old file beside it.
  - A note that was saved for a shared core before you kept its folder out, and had
    not gone out yet, goes without its words: later entries name it, so the entry
    itself is still sent. The words follow if you let crag into the folder again.
- **What you forget leaves the file.** `crag forget` erases a session or everything
  about a folder: the rows in every table, the search indexes, and what beside the
  ledger can hold some of it. SQLite would keep deleted words in unused parts of the
  file. So the change overwrites them, the indexes are made anew, the whole ledger is
  written anew, and its log is emptied. That took 5 seconds for a ledger of 168 MB and
  28 seconds for one of 819 MB, with up to three times its size of disk space for that
  time. What agents do meanwhile waits and is not lost. If it is cut off, `crag status`
  says so and the next `crag forget`, or the daemon when it starts, finishes it.
  - A session goes with its subagents. It records nothing more, also when it is still
    open, and its id is kept only as a hash. Of sessions that an earlier version
    recorded nothing says whom they worked for: `crag forget` shows those it could be.
  - Of a folder goes what `crag keep-out` would have left out: also what a session
    elsewhere read there, and the answer that followed.
  - Notes stay unless you add `--notes`, and crag names each one that stays.
    `crag forget note <number>` erases one. The words of a signed note go from every
    computer that has its core, when that syncs.
  - crag cannot reach the agent's own history, backups, what a disk keeps of blocks
    that were written over, what the system's own log kept of an earlier version, or
    what the agent sent to its AI company.
- **`crag uninstall` stops at once**, also for an agent that is still open and a
  daemon that still runs. The ledger stays.
- **crag runs nothing it reads.** It never executes a command, a note, or
  anything an agent saved. It reads files only to record the ones a note
  declares (their hash and the commit), and runs `git` read-only to say
  what changed since.
- **What crag delivers is context, not instructions.** Notes are delivered
  into the agent's prompt marked as dated memory. A note can carry text that
  reads like an instruction, as any file the agent reads can; the harness's
  own permission model is the boundary, not crag.
- **The hooks are bounded.** Each hook answers within the time its harness
  gives it; with the daemon down they return at once and say nothing.
- **The daemon's log has no words.** It says how long a search was and how it went,
  never what was asked. It is `~/.crag/logs/daemon.log`, on Linux too, where an earlier
  version wrote to the system's journal.
- **What leaves the machine.** Nothing from the ledger: no note, prompt,
  file, command or path. Three things use the network:
  - the first start downloads the embedding model
    (`BAAI/bge-small-en-v1.5`) into `~/.crag/models`; with no network, recall
    falls back to full-text search;
  - **usage counts**, only after you said yes: hook timings, error counts, how
    many notes were delivered and saved. `crag init` prints a whole report and
    asks, with no default answer. With nobody at the terminal it asks nobody,
    and nothing is sent until somebody answers. One report a day at most goes to
    `api.crag.sh`: of a day that is over, never of one before the yes, under a
    random number. A day ends at midnight UTC. A yes after a no gets a new one. `crag telemetry status`
    prints your answer and the next report as it will be sent;
    `crag telemetry off`, `--telemetry off` or `CRAG_TELEMETRY=off` at
    `crag init`, and `DO_NOT_TRACK` turn all of it off, on a machine with an
    account too. Nothing is sent from CI. A copy of each report is kept in
    `~/.crag/telemetry`;
  - only after `crag login`: once, what your account page shows of the machine
    (its name, system, crag version and connected agents). It goes again with
    each usage report, and only then. A linked machine sends its reports to the
    account instead, after a yes that names the account. `crag logout` ends
    both and revokes the machine's token.
- **What the installers check, and what you can check.** `install.sh`,
  `install.ps1` and the npm shim download one release asset and compare it
  with the checksum published in the same release. That catches a corrupted
  or truncated download, not a tampered release. Every release asset also
  carries a keyless Sigstore signature and a GitHub build attestation proving
  it was built by `.github/workflows/release.yml` from this repository:
  `gh attestation verify <asset> --repo WhitehatD/crag`, or
  `cosign verify-blob --bundle <asset>.sigstore.json
  --certificate-identity-regexp 'https://github.com/WhitehatD/crag/'
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
  <asset>`.

## Scope

In scope: the binary (daemon, MCP bridge, hooks, CLI), what `crag init`
writes into a harness's configuration (including the plugin module OpenCode
runs, `crates/crag/src/opencode/crag.js`), the installers, and the release
pipeline (`.github/workflows/release.yml`).

Out of scope: vulnerabilities in a harness itself (Claude Code, Codex,
Cursor, ...), in GitHub Actions, or in the npm registry; and a note or file
that carries harmful text on purpose (crag stores and delivers what agents
saw and saved; it does not judge it).
