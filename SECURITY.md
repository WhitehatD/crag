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
- **`crag check --github`** runs in a workflow of the default branch and talks
  to GitHub and to the server the team's core is shared through. It sends that
  server nothing but its key. To GitHub it sends the comment, the status and a
  request for a review: who asked to be asked first about the files that changed, and
  the notes about them. In a public repository what the notes say is left out unless
  `show-words` is on, and a note nobody marked is not mentioned. No code of a
  pull request is checked out or run, and what a pull request changes in `.crag/`
  counts once it is merged. The key reads every note of the core: keep it in a GitHub
  environment that only the default branch can use.

  What it does not stop: anybody who opens a pull request can add a job with the
  name of the check, which counts beside crag's own and is alone until crag has
  answered, and whoever may push can set a status of that name by hand. Requiring the
  check from the crag app, or from a GitHub App of your own, rules out both. Whoever
  may push to the default branch can change the workflow. A pull request can keep crag
  from hearing at once that an approval was taken back. crag then finds it within two
  hours. A status belongs to a commit. One that passed in a branch without this check is
  not green where it would wait on the default branch. One that passed in another branch
  that requires the check is green elsewhere until crag has looked, about a minute. Whoever
  may write in the core can delete any note in it and gives each note its date. Deleting a
  note ends nobody's "ask me first" but their own.
- **The crag app.** Where a workflow says `id-token: write` and the app is
  registered, GitHub signs a line about the run, which repository it is of and who
  started it. crag sends that line to `api.crag.sh` and gets a token for this one
  repository. It writes pull request comments, requests for a review and statuses. It
  gives no access to the files of the repository, but GitHub lets an app that may write
  on pull requests read them as well, with the lines they change. crag reads nothing
  with it. It is left out of the log, used for the answer alone and ended with the run.
  Nothing about the notes or the pull request is sent to us.
- **"Ask me first"** is a mark that a person's computer signed after a message that
  was typed there, or after a yes in a terminal. Setting one and ending one take
  different words, and a sentence is good for one note or for those it names. It does not
  show who sat at the computer: an agent runs as the same user, and one that sets out to
  pretend can. crag tells agents of a mark and stops none of them. The mark keeps the
  names of the files the note was about, also when the note is deleted.
- **`crag check setup`** guesses who is who on GitHub from the commits and from what
  each writer says of itself, and anybody can make up both. A guess is written with
  `guess = true` and lets nobody answer until a person takes that line out.
- **`crag check --page`** writes notes in plain text into one HTML file, which only
  this account can read (mode 0600, or an access list of its own on Windows). The
  words of a note are shown as text. The page has no script, and its policy lets the
  browser load nothing. Whoever the file is given to can read all of it.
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
