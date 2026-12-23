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

- **Nothing listens.** crag opens no port and keeps no process running. Hooks
  and the MCP bridge open the ledger file themselves, as the user who runs the
  agent: the user account is the boundary. (`crag serve`, the server for shared
  cores, is a separate program.)
- **crag keeps what sessions saw.** The hooks record every prompt, the
  agent's replies and each tool call with its output, by folder, and agents
  save notes. All of it stays in the ledger on this machine, except the notes
  of a core you share. Before anything is stored, what looks like a credential is
  blacked out where it stands: the key forms of the big providers, private keys,
  passwords in addresses, and values beside a name or a word that says password,
  token, secret or key. In a note that happens before it is signed, and its agent is
  told. The same check runs again on what crag hands to an agent. It cannot know every
  secret: a password that is an ordinary word in an ordinary sentence is kept as it
  was typed. Treat the ledger like your shell history.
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
  outright, the copy stays until crag next tidies up after a session, or the
  next `crag init` or `crag import`.
- **You decide what it leaves alone.** One function decides whether a moment may
  be recorded and notes may be handed over in it (`crates/crag-core/src/keep`).
  Every hook of every agent, the MCP bridge and an import of earlier sessions
  ask it before anything else. Where it says no, crag opens no ledger and counts
  nothing.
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
    the others the hook that runs after it erases the note again right away.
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
  file. So the change overwrites them and packs again what was packed with them, the
  whole ledger is written anew, and its log is emptied. That took 5 seconds for a ledger of 168 MB and
  28 seconds for one of 819 MB, with up to three times its size of disk space for that
  time. What agents do meanwhile is written once it is over. If it is cut off, `crag status`
  says so and the next `crag forget`, or `crag tidy`, which runs after a session, finishes it.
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
- **`crag uninstall` stops at once**, also for an agent that is still open. The ledger stays.
- **crag runs nothing it reads.** It never executes a command, a note, or
  anything an agent saved. It reads files only to record the ones a note
  declares (their hash and the commit), and runs `git` read-only to say
  what changed since.
- **What crag delivers is context, not instructions.** Notes are delivered
  into the agent's prompt marked as dated memory. A note can carry text that
  reads like an instruction, as any file the agent reads can; the harness's
  own permission model is the boundary, not crag.
- **The hooks are bounded.** Each hook answers within the time its harness
  gives it, and says so on one line when something could not be kept.
- **Every note is signed**, with a key that is made on this machine, kept in
  `<ledger>.key`, readable by the user who runs crag, and sent nowhere. A note
  whose words were changed in the ledger afterwards is not given to an agent,
  and `crag core verify` names it. Whoever can read that file can sign as this
  machine: `crag device new-key` ends an old key. What a signature proves, and
  what it does not, is in `crates/crag-record/README.md`.
- **What is shared is sealed first.** The notes of a core you share
  (`crag core share`) are sealed on this machine with a key the members'
  machines agree on over MLS (RFC 9420), and the server never has it. Sessions
  are never shared. The server does see the names of the core and its members,
  their public keys, who sent an entry and when, how long it is, and who fetched
  it when. It does not see what a note is about or which others it follows
  (`crates/crag-record/README.md`, 5.3). It can keep entries back, drop words or
  stop, and no more: a machine takes no key, member or note on its word.
  Somebody who is taken out keeps what they could read, and can open nothing
  that is saved after the core has its next key. A machine of an owner makes
  that key when it syncs, and until then the others send nothing.
- **The public list.** A server with an address keeps one: a code for each
  entry it takes in, never whose it is or what it says. Each machine checks that
  its list only grows. That two people are shown the same one they can check
  themselves (`crag core compare-list`), and witnesses can sign it. `crag core
  verify` names them, and nothing in the list shows who runs them.
- **`crag serve` is the server**, in the same program. Nothing starts it but
  the command. It listens on `127.0.0.1` unless it is told otherwise, asks every
  caller for a token, and speaks plain HTTP: put it behind something that ends
  TLS. It never needs a key that opens a note.
- **What leaves the machine.** Of the ledger only the notes of a core you share,
  sealed: no prompt, file, command or path that a session saw. crag works with no
  network at all. Besides that, two things use it:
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

In scope: the binary (MCP bridge, hooks, CLI, `crag serve`), the
signed record and its rules (`crates/crag-record`), what `crag init`
writes into a harness's configuration (including the plugin module OpenCode
runs, `crates/crag/src/opencode/crag.js`), the installers, and the release
pipeline (`.github/workflows/release.yml`).

Out of scope: vulnerabilities in a harness itself (Claude Code, Codex,
Grok Build, ...), in GitHub Actions, or in the npm registry; and a note or file
that carries harmful text on purpose (crag stores and delivers what agents
saw and saved; it does not judge it).
