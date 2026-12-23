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
  is stored, what looks like a credential is blacked out where it stands: the key
  forms of the big providers, private keys, passwords in addresses, and values
  beside a name or a word that says password, token, secret or key. A note that
  holds one is refused. The same check runs again on what crag hands to an agent.
  It cannot know every secret: a password that is an ordinary word in an ordinary
  sentence is kept as it was typed. Treat the ledger like your shell history.
- **Earlier sessions come in only with your yes.** `crag init` counts them and
  asks once about each agent, and `crag import` does it when you run it. It
  reads the files where your agents keep their sessions, never writes there,
  and puts what it reads through the same replacing of credentials. Files and
  tables that hold an agent's sign-in are never read for it.
- **First notes send old text to your agent's model, only after your yes.** What
  you typed in recent sessions is sent. Answers and often-run commands are added
  only from sessions whose own file shows that nothing from outside had come in by
  then, so that an instruction on a web page or in somebody else's file does not
  become a note. crag knows a short list of harmless tools and commands and takes
  everything else for outside. What it cannot see: a short passage you pasted
  without a mark looks typed, and a hostile file inside your own project is read as
  yours. A session that did not begin in a git repository shows no answers at all.
  A note that gives an order you did not type is refused, but crag judges
  words here, not meaning. Look the notes through; `crag first-notes undo` takes
  all of them back.
- **An agent's yes is the agent's word.** crag writes down which agent passed it
  on. It cannot see whether you were asked. A shell that does not say which agent
  it belongs to is given nothing until you typed the yes for that agent in a
  terminal, and crag then writes that it does not know who typed it: another agent
  that names itself nowhere could use the same name.
- **A database an agent has open is copied to be counted or read**, into
  `~/.crag/import`, readable by your account alone. The copy is of the whole
  file, which for some agents holds their sign-in too. It is deleted as soon as
  that agent is read, and when you stop the import. If the process is killed
  outright, the copy stays until the daemon starts or any `crag init` or `crag
  import` command runs, whichever is first.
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
- **What leaves the machine.** Nothing from the ledger: no note, prompt,
  file, command or path. Three things use the network:
  - the first start downloads the embedding model
    (`BAAI/bge-small-en-v1.5`) into `~/.crag/models`; with no network, recall
    falls back to full-text search;
  - **usage counts** (hook timings, error counts, how many notes and
    passages were delivered), once a day to `api.crag.sh`. `crag init` shows
    what is sent and turns them on unless you decline; `crag telemetry off`,
    `CRAG_TELEMETRY=off` or `DO_NOT_TRACK` turn them off, and they are never
    sent from CI. `crag telemetry show` prints a report exactly as it would
    be sent;
  - only after `crag login`: an hourly heartbeat to your account (crag
    version, connected agents, the ledger's size band) and the same counts.
    `crag logout` stops both and revokes the machine's token.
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
