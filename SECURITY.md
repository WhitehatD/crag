# Security Policy

## Supported versions

crag ships from `master`. Security fixes land in the latest release and are
released as a patch bump. Older versions do not receive backports.

## Reporting a vulnerability

**Do not open a public GitHub issue for security reports.**

Email `alexc.forbusiness@gmail.com`, or use "Report a vulnerability" on the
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

- **The daemon listens on `127.0.0.1` only.** It is the one writer of one
  SQLite ledger and has no authentication: anything that can open a socket
  on loopback as the same user can call it. That is the same trust as the
  ledger file itself, which any process of that user can read.
- **crag keeps what sessions saw.** The hooks record every prompt, the
  agent's replies and each tool call with its output, by folder, and agents
  save notes. All of it stays in the ledger on this machine. Before anything
  is stored, lines that look like credentials (cloud keys, API tokens,
  private keys, passwords in URLs) are replaced, but a secret the scrubber
  does not recognise is kept as it was typed or printed. Treat the ledger
  like your shell history.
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
- **No network at run time** except one download: the first start fetches
  the embedding model (`BAAI/bge-small-en-v1.5`) into `~/.crag/models`. With
  no network, recall falls back to full-text search. crag sends no telemetry.
- **Installers verify what they fetch.** `install.sh`, `install.ps1` and the
  npm shim download one release asset and check it against the release's
  checksum before running it.

## Scope

In scope: the binary (daemon, MCP bridge, hooks, CLI), what `crag init`
writes into a harness's configuration (including the plugin module OpenCode
runs, `crates/crag/src/opencode/crag.js`), the installers, and the release
pipeline (`.github/workflows/release.yml`).

Out of scope: vulnerabilities in a harness itself (Claude Code, Codex,
Cursor, ...), in GitHub Actions, or in the npm registry; and a note or file
that carries harmful text on purpose (crag stores and delivers what agents
saw and saved; it does not judge it).
