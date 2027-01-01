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
get it. From 1.2.0 on, crag brings itself to the newest one. An older one has to be
installed once by hand.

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

It also holds what crag read of the pages of your projects: Markdown files that git does not
ignore, and the notes an agent keeps on the project in your home folder. For each there is
its path, its title, its words in the order of the alphabet, and numbers a network made of its passages. That is
enough to tell what a page is about, so treat it like the page. crag reads them only in a project
where you asked an agent something. `crag pause pages` turns this off and erases it. Nothing of
it is in a shared core.

And it holds what a small network inside crag made of each note and of the last answer of each
session: 384 numbers, which crag holds your next prompt against. Nobody can read the words in them, but
they tell what a text was about. They stay in this file, are in no shared core and are not sent
anywhere. Those of an answer go when you forget the session or the folder, and three
days after the session.

**The file is not encrypted.** If somebody could take the disk, use the disk
encryption of your system.

**Passwords and keys can end up in it.** crag blacks out what looks like one before
anything is stored. It knows the forms of the big providers' keys, private keys,
passwords in web addresses, and a value beside a name or a word that says password,
token, secret or key, in several languages. Only the secret goes and its line stays. In
a note that happens before it is signed, and the agent is told. crag looks again at
everything it hands to an agent. An older version stored notes as they came, so
`crag core move` looks at a note before it goes to other people, and names the one that
holds something like it. It cannot know every secret. A password that is an
ordinary word in an ordinary sentence is kept as it was typed. So treat the memory
file like the history of your shell. If a secret got in, change the secret.

**Old sessions come in only after your yes.** `crag init` counts the sessions
your agents kept before crag and asks once. `crag import` does the same when you
run it. crag reads those files, never writes to them, and replaces the same kinds
of secrets. It does not read the files and tables that hold an agent's sign-in.

If an agent has its database open, crag copies the whole file to
`~/.crag/import`, where only your account can read it, and reads the copy. For
some agents that file holds their sign-in too. The copy is deleted as soon as
that agent is read, and also when you stop the import. If the process is killed,
the copy stays until crag tidies up after a session, or until `crag init` or
`crag import` runs again.

**First notes send old text to your agent's model, only after your yes.** Nobody is
offered them. When you ask an agent for them, it reads what you typed in recent
sessions. It gets answers and commands only of a session whose own file shows that
nothing from outside had come in by then. A short passage you pasted looks typed, and a
hostile file inside your own project is read as yours. A note that gives an order you
did not type is refused, but crag judges words here and not meaning, so read them.
`crag first-notes undo` takes all of them back.

**A yes that an agent passes on is that agent's word.** crag writes down which agent it
was. It cannot see whether you were asked.

**Erasing.** `crag core delete-note` erases the words of a note. Every other copy of
a shared core erases them too, the next time it syncs. The sessions that quote the
note stay.

`crag forget` erases a session, or everything about a folder, from the tables,
the search index and the file itself. With a folder goes what crag read of the pages in it.
The pages are your files and stay. They are read again when somebody works in that project
again, and those in a part of it that you erased only when they are written anew. It shows what it found and asks first.
Notes stay unless you add `--notes`. A session goes with its subagents and records
nothing more. The whole file is written anew, which took 28 seconds for one of 819 MB
and needs up to three times its size on the disk for that time. A note an agent saves
meanwhile waits up to 45 seconds, and the agent is told when that was not enough. When it
is cut off, `crag status` says so and the next `crag forget` or `crag tidy` finishes it.
crag cannot reach the agent's own history, a backup, what a disk keeps of blocks that were
written over, or what the agent sent to its AI company.

`crag forget thing <number>` erases one message, one answer, or one command with what it
printed, and nothing else of the session. The words go from everywhere crag copies them
to: the index, and what the next session is told of where this one stopped. What the
session searched for, and what it says its runs in the background are for, lose the words
that only the erased thing had. The name of its folder goes as well when nothing else was
seen there, with what crag read of the pages there. A note that was saved there stays, and
says where that was. So does the path of a file an import read, and an agent can name a
folder of its own after yours. crag does not look for the same words elsewhere. When another
entry says exactly the same, or recall shows others with it under one number, it names those
and leaves them.

The agent still has it in its own files, so crag keeps when it was, and of a session it saw
itself which one. The folder and the tool are kept as a hash, and of the words nothing, but
for the last point here.
`crag import` leaves out what fits that, also in a fork of the session. This has its limits:

- Something else of that very time can be left out as well: what another session of the
  same agent did in the same folder within 15 seconds of it, if crag did not see that
  itself; and, once an import was taken back, a call of the same tool that has the same
  time, or that stands in the same turn of a copy another program made.
- A fork is known by its times, which agents leave as they were. Where one wrote them anew,
  as an older Codex can have done, an import from the fork brings the thing back.
- The Grok Build desktop app, formerly Cursor, also writes a plain transcript, which is read
  where its database does not have the session. It says no times. Of a session crag saw
  itself, an import takes nothing from it. What came from it is known by its place in the
  file. A fork of which only such a file is left brings the thing back.
- Old chats of the Kiro editor have no name for what was said, so the import knows it by a
  hash of the words. That hash stays.

**Leaving something out.** `crag keep-out add` keeps crag away from a folder, and
`crag pause` stops it for a time. In such a folder crag records nothing, hands
over no notes and no pages, and refuses to save or search. A page crag read there before is
silent at once, and what was read of it is erased. It holds through links, in any letter
case, for the worktrees of a repository, and after the folder was moved on the same
disk. When a session elsewhere opens something in the folder, nothing of it is recorded
until you type again. crag can miss a folder that a command reaches only through a
variable, a script or an alias, or by a search from above that prints no names. If it
cannot read its list of folders it records nothing at all, and `crag status` says why.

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

A note whose words were changed in the file is not given to an agent. Whoever can read
the key can sign as this computer. `crag device new-key` ends an old key.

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

The server is `crag serve` on a machine of your own, and
[its guide](./deploy/serve/README.md) says how to set it up. Sharing through crag.sh
is not open yet.

Only the notes of that core go there. What your sessions saw stays on your
computer. Each note is sealed with AES-256-GCM before it leaves. The computers of the
members agree on the key among themselves (MLS, RFC 9420), and the server never gets it.

The server cannot read

- the words of a note, its subject, its project or its files
- which notes a note is linked to, and what it says about them
- when a note was written

The server can read

- the name of the core, when it was made, and the name you gave each person in it
- each person's public key, and the account the core belongs to
- about how many notes there are, how long each is, when it arrived and who sent it
- how many earlier entries each note is linked to
- who is on the team, who let them in or took them off, and when
- that two of the cores it keeps are written by the same computer
- which notes had their words deleted, and who asked for that
- who asks for new notes, and when

[Section 5.3 of the format](./crates/crag-record/README.md#53-what-the-server-still-learns)
has the same list in the words of the format.

The server cannot change a note or add one of its own, because every computer checks
the signatures, and it can let nobody in. It could keep a note back.

**The public list.** A server with an address keeps one. It has a code for each entry it
took in, and says neither whose it is nor what it says. Every computer checks that the
list only grows. Two people can check that they are shown the same one
(`crag core compare-list`), and others can be asked to sign it as witnesses. Nobody
outside signs ours yet.

**A key that only reads.** `crag check key` makes one for the check on pull requests. The
server refuses it everything but reading. `crag core log` shows it, and
`crag core remove-member` takes it back.

**An invite is a secret.** It is one line that lets one person in, once, within
seven days. Whoever uses it first is in. Send it where only that person reads it.

**Removing somebody is about what comes after.** `crag core remove-member` ends
that person's access. The core gets a new key when a computer of an owner syncs, and
until then the others send nothing. What that person already had stays with them.

**An export is not encrypted.** Whoever has the file can read it.

**Your own server.** `crag serve` listens on `127.0.0.1` unless you tell it
otherwise. It has no HTTPS of its own, so put a web server that has it in front
before other computers use it. It keeps a hash of each token and never the token,
except its own admin token, which it writes beside its data when you give it none.
`--open`, which lets anybody make a core, works on `127.0.0.1` only.

## What leaves your computer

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
- **The notes of a core you share go out sealed**, as the part before this one says.
- **Once a day crag asks whether there is a newer one.** It fetches one small file from
  `github.com`, or from the mirror it was installed from. The request says "crag" and
  nothing else: no version, no system, no number of this computer. GitHub sees your
  address, as with every request, and shows everybody how often a file was fetched. The
  first request goes out a day after you begin to use crag. None goes out on a build
  machine, in a pause, or with `DO_NOT_TRACK`, and `crag update off` ends them. The next
  part says what is done with the answer.

What your agent sends to its AI company is between you and that company. The notes
crag hands to the agent are part of it.

## How crag updates itself

Whoever could put a program in the place of crag would be inside every agent you use. So
crag takes a release by itself only when **two of these three** signed it.

1. **The release workflow on GitHub.** The signature proves that `release.yml` of this
   repository built it, from the public code at the tag of that very version, on a machine
   of GitHub. It is in Sigstore's public log, where anybody can see it.
2. **The key of crag's owner.** It is on the owner's computer, and on no server.
3. **The owner's spare key**, for the day the first one or GitHub's signature is not to be
   had. It is on that computer too.

Somebody who gets into the GitHub account, or into a server of crag, has one of them at the
most. Whoever controls the owner's computer has both keys, so that computer is what this
rests on. crag checks the signatures itself, without a network, against what is
in the program you have. They are on one file that names every program by its SHA-256, so a
mirror cannot change anything either.

Then it is careful with your computer.

- A release goes in a day after your crag first saw it signed. If something turns out to be
  wrong with it in that day, its signature is taken away, and your crag leaves it.
- The new one first tries itself here: it saves a note in a memory made for that and finds it,
  and looks whether it can go on with yours. If your memory has to change for it, crag
  copies it first and tries the change on the copy. That copy is as readable as the memory
  itself. It is deleted after two weeks, and by `crag forget`.
- It takes the old one's place in one step. Agents that are open go on with the old one. If
  the new one does not run there, the old one is put back.
- It never goes to an older version, and never turns on something that sends or records
  more than before.
- It writes its own lines in your agents anew where they changed. What you took out stays out,
  and a hook you did not trust in Codex is not trusted by an update.

`crag status` says what happened, `crag update back` puts the version before back, and
`crag update off` stays on the one you have. A crag you built yourself, one that another
program manages, and the image of `crag serve` are never replaced.

What this does not do:

- It cannot know that it is being kept from hearing of a newer version. It then stays as it
  is.
- A release that is bad and was signed is taken, like any other. That is what the day is for.
- A program that runs under your account can replace crag as it can everything else of yours.

[The design](./docs/design/update.md) has the reasons.

## What crag does on your computer

- **Nothing listens.** crag opens no port and leaves no process running. A hook opens
  the memory file as you, answers and ends. What it starts in the background, to put things in
  order or to look for a newer crag, ends by itself. Only `crag serve` listens, and only when you
  start it.
- **It runs nothing it reads.** crag never executes a command from a note or from
  a session. It opens the files of your project only to see whether they changed,
  and it runs `git` only to read.
- **What it hands over is context, not instructions.** A note reaches the agent
  marked as dated memory. A note can still hold words that read like an
  instruction, as any file can. What the agent may do is decided by the agent's own
  permissions, and not by crag.
- **It does not hold up your agent for long.** Each hook ends within the time the
  agent gives it.

## What the check on pull requests does

- **`crag check --github` runs in a workflow of your default branch.** It talks to
  GitHub and to the server your core is shared through, and sends that server nothing
  but its key. To GitHub go the comment, the status and a request for a review. They
  name who asked to be asked first about the files that changed, and the notes about
  them. In a public repository it leaves out what the notes say, unless `show-words` is
  on, and does not mention a note nobody marked. No code of a pull request is checked
  out or run.
- **Its key reads every note of the core.** Keep it in a GitHub environment that only
  the default branch can use.
- **What it does not stop.** Whoever opens a pull request can add a job with the name of
  the check, and whoever may push can set a status of that name by hand. Requiring the
  check from a GitHub App rules out both. Whoever may push to the default branch can
  change the workflow. An approval that is taken back is found within two hours.
- **The crag app is not registered yet.** Until it is, the check answers as
  `github-actions` and asks our server for nothing. Once it is, GitHub signs a line that
  says which repository the run is of and who started it, crag sends that line to
  `api.crag.sh`, and gets a token for that one repository which ends with the run.
  Nothing about the notes or the pull request is sent to us.
- **"Ask me first" does not show who sat at the computer.** The mark is signed after a
  message typed there, or after a yes in a terminal. An agent runs as the same user, and
  one that sets out to pretend can. GitHub Copilot, Gemini CLI, Kiro, Devin, Factory Droid
  and Grok Build do not say whether a message came from you or from the tool itself, so
  one the tool wrote counts too when it holds the words and the agent asks for the mark.
  Which sentence asks for a mark or ends one is for your agent to understand. One that is
  wrong marks what you never asked about, or ends what you still want. It has to give a
  sentence you typed in one of your last two messages to end one, and is told to tell you.
  `crag ask-first` lists them all. crag tells agents of a mark and stops none of them.
- **`crag check setup` guesses who is who on GitHub.** Anybody can make up what it goes
  by. A guess lets nobody answer until a person takes `guess = true` out.
- **`crag check --page` writes notes in plain text into one file.** Only your account can
  read it. Whoever you give it to can read all of it.

## Checking a download

`install.sh`, `install.ps1` and the npm package compare what they downloaded with
the checksum in the same release. That catches a damaged download. It does not
catch a release that somebody else made. Updates are checked for that by crag itself, as the
part about them says. The first install is not.

To check it, every archive of a release has a Sigstore signature and a GitHub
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

What the owner signed is `update.json`, and its signature is `update.json.sig`. With the
public keys in [`crates/crag-release/trust`](./crates/crag-release/trust), `ssh-keygen`
checks it.

```sh
(echo "crag $(cat owner.pub)"; echo "crag $(cat spare.pub)") > crag.keys
ssh-keygen -Y verify -f crag.keys -I crag -n update@crag.sh -s update.json.sig < update.json
```

## What counts as a problem of crag

These do.

- the `crag` program with all its commands, `crag serve` included
- what `crag init` writes into the settings of an agent, with the plugin for
  OpenCode (`crates/crag/src/opencode/crag.js`)
- the format of the signed record
- the installers, the npm package, and how crag updates itself
- the workflows that build a release and the server's image

These do not.

- a fault in an agent, in GitHub or in the npm registry
- a note or a file that somebody wrote to mislead an agent, since crag keeps what
  agents saw and saved and does not judge it
