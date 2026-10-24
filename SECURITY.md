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
2. A minimal reproducer: the instruction file or note, the check, and the
   `crag` command or MCP call that triggers it.
3. `crag --version` and the platform.

You can expect an acknowledgment within 72 hours, an assessment within a
week, and a fix and advisory coordinated with you.

## Threat model

crag runs on a developer's machine and in CI.

- **The daemon listens on `127.0.0.1` only.** It is the one writer of one
  SQLite ledger and has no authentication: anything that can open a socket
  on loopback as the same user can call it.
- **A check reads; it never runs.** `path`, `file_contains` and
  `config_key` read files; `git_history` reads the repository; `port` and
  `http` connect to what the check names. A `judged` check may name a
  `command`, and crag never runs it: the agent does, and reports what came
  back.
- **What a check reads comes from its statement.** A check may only read a
  name its own statement writes, so a note cannot make crag read a path or
  URL it does not mention.
- **The hooks are bounded.** A prompt hook answers within its wait and a
  post-tool hook within its budget; with the daemon down, both return at
  once and say nothing.
- **Installers verify what they fetch.** `install.sh`, `install.ps1` and the
  npm shim download one release asset and check it against the release's
  checksum before running it.

## Scope

In scope: the binary (daemon, MCP bridge, hooks, CLI), what `crag init`
writes into a harness's configuration, the installers, and the release
pipeline (`.github/workflows/release.yml`).

Out of scope: vulnerabilities in a harness itself (Claude Code, Codex,
Cursor, ...), in GitHub Actions, or in the npm registry; and an instruction
file or note that names something harmful on purpose.
