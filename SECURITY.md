# Security

## Reporting a problem

Write to support@crag.sh. Please do not open a public issue for it.

Tell us three things.

1. What is wrong, what somebody could do with it, and what they would need to
   have first.
2. The smallest steps that show it. That is the note, the prompt or the tool
   call, and the `crag` command it was used with.
3. What `crag --version` prints, and your operating system.

We aim to answer within 72 hours, and to tell you what we found within a week. When
the fix and the public notice come out is agreed with you.

## Supported versions

Only the newest release. A fix comes out as a new release, and older ones do not
get it.

## Who crag keeps out

crag runs on your computer, under your own account. That account is the border.
Other accounts, other computers and web pages are kept out. A program that runs
under your account is not, because it can read crag's files as it can read all
your others.

- On macOS and Linux the memory file, the signing key and every token are made
  so that only your account can read them.
- On Windows the key and the tokens have an access list of their own. The memory
  file has that of its folder, and the usual folder is inside your user folder.
- A memory file that version 1.0.8 or an earlier one made on macOS or Linux
  keeps the permissions it had, until you share a core from it.
  `chmod 600 ~/.crag/engine.db*` closes it.

## What crag keeps

Everything is in one file, `~/.crag/engine.db`. It holds the notes agents save,
and what every session saw. That is each prompt, each reply and each tool call
with its output, sorted by folder. crag throws none of it away with time.

**The file is not encrypted.** If somebody could take the disk, use the disk
encryption of your system.

**Passwords and keys can end up in it.** crag looks at each line a session saw,
and replaces the whole line when it finds a kind of secret it knows. These are
AWS access keys, live Stripe keys, GitHub and Slack tokens, Anthropic keys, the
older OpenAI keys, `Bearer` tokens, and `password=` with a value after it. It can
miss others. Some it is known to miss are

- a password inside a web address or a database address
- `password: ` with a colon, and names such as `API_KEY=`
- OpenAI keys that begin with `sk-proj-`, and keys of Google, GitLab and npm
- the lines of a private key, of which only the first is replaced

A note is kept as the agent wrote it, without that check. So treat the memory
file like the history of your shell. If a secret got in, change the secret.

**Old sessions come in only after your yes.** `crag init` counts the sessions
your agents kept before crag and asks once. `crag import` does the same when you
run it. crag reads those files, never writes to them, and replaces the same kinds
of secrets. It does not read the files and tables that hold an agent's sign-in.

If an agent has its database open, crag copies the whole file to
`~/.crag/import`, where only your account can read it, and reads the copy. For
some agents that file holds their sign-in too. The copy is deleted as soon as
that agent is read, and also when you stop the import. If the process is killed,
the copy stays until the background program starts, or until `crag init` or
`crag import` runs again.

**Erasing.** `crag core delete-note` erases the words of a note. Every other copy of
a shared core erases them too, the next time it syncs. The sessions that quote the
note stay.

<!-- NOW feat/privacy -->
The search index inside the memory file can keep a word of a deleted note. There is
no command yet that erases a session. `crag import --undo` takes an import back.
<!-- /NOW feat/privacy -->
<!-- THEN feat/privacy
`crag forget` erases a session, or everything about a folder, from the tables,
the search index and the file itself. It shows what it found and asks first.
Notes stay unless you add `--notes`. It cannot reach the agent's own history, a
backup, or what the agent sent to its AI company.

**Leaving something out.** `crag keep-out add` keeps crag away from a folder, and
`crag pause` stops it for a time. In such a folder crag records nothing, hands
over no notes, and refuses to save or search. It can miss a folder that a command
reaches only through a variable, a script or an alias. If crag cannot read its
list of folders it records nothing at all, and `crag status` says why.
/THEN feat/privacy -->

## What is signed

Every note is signed on your computer when it is saved, and linked by a hash to
the notes it was saved over. Notes from before the record are signed once, after
the update. The key is in `~/.crag/engine.db.key`. It is made on your computer and
never sent anywhere.

`crag core verify` checks every signature and every link. It fails when a single
word was changed. You can also check a memory without crag. `crag core export`
writes it to a file, and
[`verify_core.py`](./crates/crag-record/tests/verify_core.py) is a short program
that shares no code with crag. It needs Python 3.11 or newer and one package.

```sh
pip install cryptography
python verify_core.py memory.crag
```

A good check shows that nobody changed the words. It does not show

- that the words are true
- who a key belongs to, beyond the name the owner of the memory gave it
- when a note was written, since the date is that of the writer's own clock
- that nothing is missing from the copy you were given
- that the key was not stolen

[Section 6 of the format](./crates/crag-record/README.md#6-what-the-record-shows-and-what-it-does-not)
has the reasons. What sessions saw is not signed, and neither is what an import
brought in.

## What is encrypted when you share

Nothing is shared until you run `crag core share`. That puts one named memory,
called a core, on a server, for your other computers or for other people.

<!-- NOW rc/cloud -->
The server is `crag serve` on a machine of your own, and
[its guide](./deploy/serve/README.md) says how to set it up. Sharing through crag.sh
is not open yet.
<!-- /NOW rc/cloud -->
<!-- THEN rc/cloud
The server is crag.sh, or `crag serve` on a machine of your own. Both run the same
program.
/THEN rc/cloud -->

Only the notes of that core go there. What your sessions saw stays on your
computer. Each note is sealed with AES-256-GCM before it leaves. The key is made on
the computer that shared the core, and the server never gets it.

The server cannot read

- the words of a note, its subject, its project or its files
- which notes a note is linked to, and what it says about them
- when a note was written

The server can read

- the name of the core, when it was made, and the name you gave each person in it
- each person's public key, and the account the core belongs to
- about how many notes there are, how long each is, when it arrived and who sent it
- how many earlier entries each note is linked to
- that two of the cores it keeps are written by the same computer
- which notes had their words deleted, and who asked for that
- who asks for new notes, and when

[Section 5.3 of the format](./crates/crag-record/README.md#53-what-the-server-still-learns)
has the same list in the words of the format.

The server cannot change a note or add one of its own, because every computer checks
the signatures. It could keep a note back.

**An invite is a secret.** It is one line that lets one person in, once, within
seven days. Whoever uses it first is in. Send it where only that person reads it.

**Removing somebody is about what comes after.** `crag core remove-member` ends
that person's access, and the core gets a new key. What that person already had
stays with them.

**An export is not encrypted.** Whoever has the file can read it.

**Your own server.** `crag serve` listens on `127.0.0.1` unless you tell it
otherwise. It has no HTTPS of its own, so put a web server that has it in front
before other computers use it. It keeps a hash of each token and never the token,
except its own admin token, which it writes beside its data when you give it none.
`--open`, which lets anybody make a core, works on `127.0.0.1` only.

<!-- THEN rc/keys
TO BE WRITTEN. The public list, one identity across devices, team keys and a
company's own key each change the two lists above. The public list shows codes of
notes to everybody. Take the facts from the READMEs of crag-tlog, crag-principal,
crag-mls, crag-keys and crag-audit, and from the code that uses them.
/THEN rc/keys -->

## What leaves your computer

<!-- NOW feat/optimise -->
- **The search model comes in.** The first start downloads it from Hugging Face to
  `~/.crag/models`. It is `Xenova/bge-small-en-v1.5`, another account's copy of
  BAAI's model. Without it crag searches by words only.
<!-- /NOW feat/optimise -->
<!-- NOW feat/privacy -->
- **Usage counts go out every hour, unless you turn them off.** They go to
  `api.crag.sh` under a random number. They say how fast crag ran, what failed,
  how many prompts, sessions and notes there were, which agents you use, and
  roughly how many notes and projects you have. They never hold a prompt, a note,
  code, or the name of a file or a project. `crag telemetry show` prints the
  report. `crag telemetry off` ends them for good, and `crag init --telemetry off`
  never starts them. None go out while `DO_NOT_TRACK` is set, or on build machines.
  That is not kept as your answer, so a later `crag init` without `DO_NOT_TRACK`
  turns them on.
- **After `crag login`, a message goes to your account every hour.** It holds the
  name of the computer, its system, the version of crag, the agents crag is
  connected to, how many notes you have as a range, and the number of projects.
  The usage counts of each day go to your account as well, also after
  `crag telemetry off` and while `DO_NOT_TRACK` is set. `crag logout` ends both.
<!-- /NOW feat/privacy -->
<!-- THEN feat/privacy
- **Usage counts go out once a day at most, and only after your yes.**
  `crag init` shows a whole report and asks. Nothing is sent before you answer. A
  report goes to `api.crag.sh` under a random number. It is about a day that is
  over, and never about one before your yes. It says how fast crag ran, what
  failed, how many prompts, sessions, notes and projects there were, and which
  agents you use. It never holds a prompt, a note, code, or the name of a file or a
  project. `crag telemetry status` prints your answer and the next report.
  `crag telemetry off` and `DO_NOT_TRACK` end all of it. Nothing is sent from build
  machines.
- **After `crag login`, your account gets what its page shows of this computer.**
  That is its name, its system, the version of crag and the agents crag is
  connected to. It goes again with each usage report, and only then. `crag logout`
  ends it.
/THEN feat/privacy -->
- **The notes of a core you share go out sealed**, as the part before this one says.

What your agent sends to its AI company is between you and that company. The notes
crag hands to the agent are part of it.

## What crag does on your computer

- **It runs nothing it reads.** crag never executes a command from a note or from
  a session. It opens the files of your project only to see whether they changed,
  and it runs `git` only to read.
- **What it hands over is context, not instructions.** A note reaches the agent
  marked as dated memory. A note can still hold words that read like an
  instruction, as any file can. What the agent may do is decided by the agent's own
  permissions, and not by crag.
- **It does not hold up your agent for long.** Each hook ends within the time the
  agent gives it.
<!-- NOW feat/optimise -->
- **Its background program answers only you.** The program listens on `127.0.0.1`,
  and at each start writes a new random token to `~/.crag/daemon-<port>.token`. A
  call without that token gets `401`. A request from a web page, which carries an
  `Origin` header, gets `403`, and so does one whose `Host` is not this computer
  and that port. `/health` needs no token and holds no memory. When the program is
  not running, a prompt gets one line that says so.
<!-- /NOW feat/optimise -->
<!-- THEN feat/check
- **`crag check --github` tells GitHub who decided what.** It runs in a workflow of
  your default branch. Its comment says who decided about the files that changed,
  when, and what. In a public repository it leaves out what was decided, unless
  `show-words` is on. It runs no code of a pull request. Its key reads every note of
  the core, so keep it in a GitHub environment that only the default branch can use.
  Whoever may push can set a status of the same name by hand.
/THEN feat/check -->

## Checking a download

`install.sh`, `install.ps1` and the npm package compare what they downloaded with
the checksum in the same release. That catches a damaged download. It does not
catch a release that somebody else made.

To check that too, every archive of a release has a Sigstore signature and a GitHub
attestation. They prove that `.github/workflows/release.yml` of this repository
built it.

```sh
gh attestation verify <file> --repo WhitehatD/crag \
  --signer-workflow WhitehatD/crag/.github/workflows/release.yml

cosign verify-blob --bundle <file>.sigstore.json \
  --certificate-identity-regexp '^https://github.com/WhitehatD/crag/.github/workflows/release.yml@' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  <file>
```

## What counts as a problem of crag

These do.

- the `crag` program with all its commands, `crag serve` included
- what `crag init` writes into the settings of an agent, with the plugin for
  OpenCode (`crates/crag/src/opencode/crag.js`)
- the format of the signed record
- the installers and the npm package
- the workflows that build a release and the server's image

These do not.

- a fault in an agent, in GitHub or in the npm registry
- a note or a file that somebody wrote to mislead an agent, since crag keeps what
  agents saw and saved and does not judge it
