# Changelog

All notable changes to crag are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

crag keeps itself up to date. **Everybody on 1.1.3 or an older one has to update by hand once
more**: run the install line again, or `npx @whitehatd/crag@latest init`.

### Added

- Once a day, while you work, crag looks for a newer release, in a process of its own that no
  prompt and no hook waits for. Offline it says nothing and tries again later.
- It takes a release only when two of three signed it: the workflow on GitHub that built it, the
  owner's key, and a spare one. It checks that itself. No one of them is enough, so neither a
  stolen GitHub account nor a stolen computer can put a program into your agents.
- A release goes in a day after your crag first saw it. Until then it can be taken back.
- The new one tries itself on your computer first, and takes the old one's place in one step,
  also while agents are using it. If your memory has to change, a copy from before is kept for two
  weeks. If the new one does not run, the old one is put back.
- `crag update` does it now, `check` only looks, `back` puts the version before back, and `off`
  stays on this one. `CRAG_NO_UPDATE=1` turns it off as well, and so does `DO_NOT_TRACK` unless
  you ran `crag update on`. On build machines it is off.
- Installed with `CRAG_VERSION`, crag stays on that version. Installed from a mirror
  (`CRAG_RELEASES`), it looks for updates there.
- `crag status` has a line about updates, and `crag init` says that they are on.
- A release has every program alone as well, packed with zstd, and `update.json`, which names them.

### Fixed

- On Linux a session that was open while crag was replaced could no longer start its work in the
  background.

## [1.1.3] - 2026-12-27

Black windows no longer flash up on Windows while an agent works.

### Fixed

- On Windows a black window with the title of git opened for a moment, several times in a
  row, when crag put the ledger in order in the background. crag now has a console without a
  window there, and what it starts is in it. The same is so for hooks and for the npm package,
  which did it in agents that are an app of their own.
- On a Mac without Apple's developer tools, `git` opens a window that offers to install them.
  crag asks git by itself, and takes such a Mac for one without git now. Install the tools, or
  another git, and crag uses it from then on.

## [1.1.2] - 2026-12-26

A better answer when an agent searches crag. On the first searches of 50 questions about
another project, the session with today's answer is in the first reply 45 times, up from 42.

### Fixed

- A search gave back the question the agent was just answering, in the place of something
  that helps. Until it has been answered it comes last, after everything else.
- A search that names a project gave matches of other projects between those of that
  project. They come after them now.
- A reply told agents to ask with `limit=30` when they need more, which returns everything
  whole, some 45,000 characters. It says `limit=15` now, for some 5,000.

There is no 1.1.1 to install. Its tests found that a search missed some prompts that had been
answered, so it was not published.

## [1.1.0] - 2026-12-26

Nothing runs in the background any more, and there is no model to download. Every note
is signed, and a team can share a memory. You can tell crag what to leave alone and what
to forget, and say "ask me first" about a decision.

Coming from 1.0: install this version and run `crag init`. It ends the old background
program and its service, takes crag's settings in every agent over, and keeps every
note. The memory is then packed a little at a time while crag goes on working. One of
705 MB with 6,000 notes and 45,000 things seen took 13 minutes on four processors and
had 189 MB afterwards. It may be cut off at any moment and goes on where it was.
`crag index` does it at once, and `crag unpack <file>` writes a copy crag 1.0 can open.

### Added

- The page a prompt is about. With a prompt an agent gets the page of the project that
  fits it, quoted as the file is at that moment, and where two others are. Pages are
  the Markdown files of a project, whatever tool wrote them, and what Claude Code, Qwen
  Code, Gemini CLI and Grok Build keep for the project in the home folder. On 270
  made-up questions a right page was among the three for 199, and 34 of 60 prompts that
  need no page got none. Cursor, Grok Build and clients without hooks get it with the reply
  to `recall`. `crag tidy` reads the pages of a project after the first prompt in it, at
  low priority. A project may have 2,000 pages and 4 MB of text. `crag status` says how many there are.
- `crag pause pages` and `crag resume pages` turn that off and on.
- Silence when no note fits. With every prompt an agent was given the five best notes,
  whatever they were worth. Now a note comes unasked only when it is likely enough to help.
  On 114 real prompts of one person, crag was silent at 36 of the 51 that wanted no note, where it
  had been at 11, and brought a right note as often as before, at 32 of 63. Notes that mislead were 6, before 2.
  For eight other people with some 55 notes each it was silent at 43 of 97 such prompts, before at 30, and
  brought a right note at 125 of 139, before at 120. So most prompts that want none still bring one there.
  Prompts in another language than the notes can bring less than before, most of all in one other than English, German and Dutch.
  A note that says what is no longer so can still come: save a newer one over it. A search with `recall` gives what it always gave.
  `crag tidy` first reads what your notes mean, some minutes for a few thousand, at low priority, and
  `crag status` says how many are left. Until then, and in the program for very small devices, the five best come.
- A note your agent saved in the session, or was given by `recall`, is not said to it
  again until its context is compacted, and the next best one comes instead. crag sees that in Claude Code and
  Codex. In other tools such a note is not said again in that session.
- "Ask me first". Say it to your agent about a decision, and the agent marks the
  note it saves with it, or an older one. Every agent on the team is then told that
  you asked to be asked before this changes: with the prompt, before it edits a file
  the note is about where the tool lets crag speak there, after it touched one, and
  whenever it reads the note. crag can tell an agent. It cannot stop one. The mark is
  a signed entry of its own, so it reaches everybody in the core. It stays when somebody
  saves a newer note about the same thing, and when somebody else deletes the note. You
  end it by saying so. The team reads your name, as crag.sh or your
  company's login knows you. A name only you say has that of your computer beside it.
- You ask for it, end it and see it by talking to your agent, in your own words, in any
  language and in every tool. "Run it by me before anyone changes that", "you can change
  the tax on your own from now on", "what do I want to be asked about?" Your agent hands
  crag your sentence, and crag looks whether you typed it, so an agent can do neither by
  itself. Where crag's hooks do not run, it has seen no message, and the mark waits for
  `crag ask-first` for a week at most.
- crag knows again who wrote a message in Qwen Code 0.31, which keeps what a hook adds in
  the same message.
- `crag ask-first` lists what you want to be asked about, with what is only on this
  computer and what somebody else deleted. `crag ask-first 12` marks
  a note and `crag ask-first --stop 12` takes it back. It wants a terminal and the
  word yes.
- `crag check` shows the notes about the files a change touches, and waits for
  whoever said "ask me first" about one. A note nobody marked is only shown. It
  compares two commits, or the files in the folder with where the branch left the
  default branch, and reads this machine's ledger or a file `crag core export` wrote.
  It exits with 0 when nobody has to be asked, 1 while it waits and 2 when it could
  not look. `--json` and `--markdown` print the same for a program and for a comment.
  `.crag/check.toml` on the default branch says who is who on GitHub, who may stand in
  for whom and which files to leave out. Whoever asked answers by approving, or
  somebody the settings name, and an approval counts while the files are as they were
  then. A newer note answers nothing.
- A GitHub Action, `WhitehatD/crag/check`, that runs the same check on pull requests.
  It asks whoever said "ask me first" for a review, writes one comment, which it
  changes in place, and one status called `crag / decisions`. It runs from the default
  branch, also for pull requests from forks, checks nothing of them out, and looks at
  every open one again every two hours. In a public repository the comment leaves out
  what the notes say, unless `show-words` is on. A pull request opened in your name
  does not wait for you, also when your agent opened it, and commits of others in it are
  named. One that edits who answers for whom always gets a comment. A pull request into a
  branch without this check is compared with the default branch too, and its status stays
  open while it would wait there. `check/README.md` has the guide and the two workflows to
  copy.
- The action can answer as a GitHub app and not as `github-actions`. With
  `id-token: write` in the workflow it asks `api.crag.sh` for a token of the crag app
  for this one repository, writes the comment, the status and the request for a review
  with it, and ends it. Where the app is not installed or our server does not answer,
  `github-actions` writes the same, and the log says why. The app is not registered
  yet, so until then nothing is asked. `token` takes a token of an app of your own.
- `crag check setup` gets a repository ready for that. It writes the two workflows
  and `.crag/check.toml` with everybody who writes in the core, changes no file that
  is there, and says what is left to do with the commands and the addresses for this
  repository. It guesses names on GitHub from the commits and marks each with
  `guess = true`. A guess counts for nothing until somebody takes that line out.
  Whoever is logged in to crag.sh with GitHub is known, and not guessed.
- `crag check --page` writes every note about the files of a repository as one page to
  open in a browser: who said it, when, whether it is signed, who wants to be asked
  first, what is still open and what stood before. It has no script and loads nothing,
  and only this account can read the file.
- `crag check key <owner/name>` makes a key that reads a shared core and can do
  nothing else, for the secret of a repository. `crag core log` shows it, and
  `crag core remove-member` takes it back.
- Every note is signed by the computer it was saved on. `crag core show` says
  what stands on each subject, now or on a date, `crag core note` who wrote a
  note, and `crag core verify` checks all of it.
- A named memory, called a core, for each project that wants one. `crag core new` makes
  it, and `crag core use` writes `.crag/core` into a repository. Once that file is
  committed, every agent in the repository saves there. All other notes stay in the core
  `personal`.
- A core can be shared between your computers and with a team, through a server of your
  own (`crag serve`; `deploy/serve` has the guide). Notes are sealed before they leave and
  the server cannot read them. `crag core share`, `invite`, `join` and `remove-member` do
  it, and `crag core log` shows who came and went. Sharing through crag.sh is not open
  yet.
- A server that was put back from a backup gets back what it lost. A computer sees when it
  syncs that the server is at an earlier day, and sends what is missing there, deletions
  too. When somebody came or left since, the others wait until a computer of the owner has
  synced. Whoever joined after the backup was made needs a new invite.
- When two people answer the same subject without having seen each other's note, both
  answers are shown and the subject is called open. The next note on it, saved where both
  are known, settles it.
- `crag init` finds the sessions your agents kept before crag was attached,
  says how many and how far back they go, and asks once about each agent
  whether to bring them in. It covers every agent crag connects: Claude Code,
  Codex, both programs of Grok Build, GitHub Copilot (VS Code and the command
  line), Gemini CLI, Devin, OpenCode, Kiro, Qwen Code and Factory Droid.
  `--import` and `--no-import` answer beforehand; without either, nothing is brought in
  when nobody is at the terminal.
- `crag import` does the same any time. It can be stopped and run again
  without recording anything twice, `--dry-run` only counts, `--list` shows
  the imports made, and `--undo` takes one back whole.
- First notes, for whoever asks for them. Say "Run crag first-notes and do what it
  says" in one of your tools: it reads its own recent sessions once and writes notes
  from them. The question before that says how many sessions, how many tokens and
  where the text goes, and nothing is read before a yes. A note says when it was
  written and which session it is from and is kept in the personal core.
  `crag first-notes show` shows them whole, and `crag first-notes undo` takes all of
  them back. crag does not bring this up by itself.
- What the first notes are written from is what you typed. Answers of the agent
  and commands it ran are shown only of a session whose own file shows that
  nothing from outside had come into it by then: no web page, no other server, no
  file from outside the repository, no command crag does not know. Only the files of
  Claude Code and Codex can show that so far, so in every other agent it is your
  own words alone. Pasted and long texts are left out.
- A first note that tells later agents to do something is refused unless you typed
  that yourself, and one that sends them to an address always is. The newest thing
  you said on a subject stands, however old the session is it was said in.
- An agent whose shell does not say its name (Kiro and Devin) reads nothing until
  you type `crag first-notes --agent <name>` in a terminal of your own.
- When there is much more to read than you were told, crag asks once more. After a
  no or an undo nobody asks again; `crag first-notes ask` does.
- `crag status` says when bringing in the old sessions was stopped before its end.
- An agent that runs `crag init` gets the question about the old sessions to put to
  the person, with one command for each answer. An answer given anywhere closes the
  question everywhere, `crag answer` asks again, and `crag status` says who answered.
- `crag agents --json` says how each agent's shell is known, what it asks a
  person with, and how much of a command's output its model gets whole.
- The sessions of Grok Build 2, which keeps them in another place than 1.
- History an agent keeps in a form crag cannot read is named with the reason.
- crag for Linux on ARM64, ARMv7 and RISC-V, for Windows on ARM64 and for
  FreeBSD. `install.sh`, `install.ps1` and `npx @whitehatd/crag` know them all.
- `crag core move` does not put a note in a shared core while it holds what looks like
  a key or a password. crag 1.0 kept every word as it came. It names the note and says
  what to do, and `--anyway` moves it when it is no secret.
- crag works where there is next to nothing: with no home folder, no network, a
  read-only disk but for a temp folder, 64 MB of memory and a tenth of a
  processor. With a full disk it still answers, and says what it cannot keep.
- `recall` names the file a result came from, by its whole path, in every
  supported agent.
- `crag tidy` does the work nobody waits for: hooks start it when enough has
  gathered. `crag unpack <file>` writes a copy of the ledger that crag 1.0 can
  open.
- A session's first prompt opens with where the last one in the folder left its
  work: what it was asked and answered, what it started that nobody saw end, and
  what is not committed or not pushed. `recall(session=...)` says the same, takes
  the start of an id, and with a query searches that session alone.
- A search understands days ("last Saturday", "in the past two months",
  2026-05-20) and places in a list ("the 27th"), gives three more notes a line
  each, and with `limit=30` or more gives every word whole.
- Everything seen has a number below zero: `recall(source_id=-80211)` opens it
  whole, with what stood beside it in its session.
- `CRAG_RELEASES` names a mirror the installers fetch from.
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
- `crag forget thing <number>` erases one message, one answer, or one command with its
  output, by the number recall shows for it. The rest of the session stays and goes on
  being recorded. An import leaves the thing out, also in a fork of the session;
  `SECURITY.md` has the limits. `--file <path>` takes many numbers, one on a line.
  `--dry-run` shows what any `crag forget` would erase.
- `crag status` says whether crag records and what it leaves alone.
- `crag telemetry status` prints your answer, when you gave it, and the next
  report as it will be sent. `crag status` says in one line what becomes of the
  counts.
- `tests/install`: crag installed for each agent on a clean Linux machine and
  used as that agent uses it, with the agent's own program where it runs
  without an account.
- GitHub Copilot gets notes with your prompt, and the Grok Build desktop app
  (formerly Cursor) when it opens or changes a file. Grok Build CLI gets crag's
  instructions, in `~/.grok/AGENTS.md`.
- What Copilot, Gemini CLI, both of Grok Build's programs and Qwen Code print,
  answer and fail at is recorded, as it is for the other agents.
- crag's tools are allowed when `crag init` runs in Grok Build CLI, Devin,
  Factory Droid and Kiro too, each in its own way. In Factory Droid one call to crag
  ended a `droid exec` run below `--auto high` with an error.
- An agent that keeps its configuration elsewhere is found there:
  `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `COPILOT_HOME`, `QWEN_HOME`, `KIRO_HOME`,
  `GROK_HOME`, `XDG_CONFIG_HOME` and `CURSOR_CONFIG_DIR`. So is one that is
  installed and was never started.
- `crag status` names the agents that are here and that crag is not connected
  to, and says when a program is one its maker calls legacy: the Cursor CLI
  (`cursor-agent`) and Grok CLI 1.x. crag works in both.

### Changed

- **Nothing runs in the background any more.** The daemon, its service, port 8786
  and its token are gone. Each hook opens the ledger, answers and ends. The first
  run of this version ends the service an older one registered.
- **No model to download.** The embedding model (128 MB) and the ONNX runtime are
  gone. A small encoder inside the program reads each note once, when it is saved.
  crag answers in full from the first second, offline.
- An existing ledger moves over by itself, a little at a time, while crag goes on
  working. Old text is packed and nothing is deleted. While the new tables are made, at
  the very start, a hook can say nothing for some seconds.
- crag puts at most 300 tokens in front of an agent per session, down from 1,441. Run
  `crag init` once more to get the short instruction block.
- A prompt gets up to five notes, a line each. What was only said in another session no
  longer comes with it: that helped at 11 of 443 real prompts. `recall` finds it.
- What a session was given is not given to it again: a note only when a prompt names its
  number or its subject.
- With its notes crag says that the code as it is now wins over a note.
- `save` asks for a story that opens with when it will be needed.
- On Linux crag is one static file for every distribution, old ones and Alpine
  included. It no longer needs glibc 2.35. The download is called
  `x86_64-unknown-linux-musl`; the old name, `x86_64-unknown-linux-gnu`, stays
  and holds the same file.
- On Windows crag no longer needs the Visual C++ runtime.
- `crag serve`, the server for shared cores, is in the program everybody
  downloads. The image `ghcr.io/whitehatd/crag-serve` runs the same.
- The installers find the latest release without GitHub's API, which turned
  away machines that share an address with many others.
- One check for secrets in everything crag keeps and hands out. It knows the forms
  of many more providers, passwords in addresses, and what stands beside a name or
  a word like `password`, `token` or `key`, in several languages. In what a session
  saw, the secret alone is blacked out and its line stays. In a note that
  happens before it is signed, and its agent is told what kind it was. What older notes and sessions hold is blacked out when it
  is handed to an agent.
- Nobody at a terminal is no answer any more. An empty line was a yes to the
  question about old sessions and is now no answer, and the question stays open
  until somebody types yes or no.
- Old sessions agreed to through an agent are brought in by a process of their
  own, so an agent's limit on how long a command runs does not cut them short.
- Where work in a folder stopped, and how new a search result is, go by when
  it was seen, not by when it was recorded.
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
- `crag forget` also empties the log an earlier version's daemon left, which had the
  first words of every search and prompt.
- `crag uninstall` ends recording at once, also in agents that are still open. Until
  now they went on until they were closed. `crag init` leaves out an agent that you
  removed crag from; `crag init --agent <name>` connects it again.
- What an agent does while something holds the ledger for long is written once it is
  free, in order. Until now it was given up after some seconds, and lost.
- Cursor is called Grok Build, its name since 30 November 2026. Its maker counts
  it as one product with the CLI of that name, and so does crag: ten tools.
  `agents.json` has them under `products`. Under `agents` it has the eleven
  programs crag connects, each with its `product`.
- The names crag has for the two stay, in `--agent`, in your notes and in
  `agents.json`: `cursor` is the Grok Build desktop app, `grok-build` is Grok
  Build CLI. `crag agents` shows these names beside the programs' own.
- The signed record has a new kind of entry, 7, for "ask me first". An older crag
  keeps it, passes it on and says that it does not understand it. Everything else in
  the core reads and verifies as before.
- A file in another repository than the one a note is saved in, also one in a
  submodule, is not signed with the note. What was signed was its path without the
  repository, and everybody else took it for a file of this one. Your own machine
  still shows what git did to it.

### Removed

- `crag daemon` only ends what an older crag left running. `--url`, `--ledgers`
  and `--no-service` are accepted and do nothing.
- Several containers can no longer share one daemon over HTTP. They mount the
  ledger's folder, or share a core.

### Fixed

- Two repositories whose folders have the same name no longer share their notes when the
  first was only ever saved to by a tool without hooks. The second is now named after the
  folder above it as well, as it was after a session.
- Hooks no longer wait for a daemon that has stopped answering.
- A save is written whole or not at all, with its relations and its files.
- A git that hangs is ended after 10 seconds.
- On Linux and macOS crag no longer runs `hostname` each time it starts. One that hung
  held up the hook, and the agent with it.
- A recall and a prompt's hook no longer read whole tables of the ledger, which
  took seconds once it was hundreds of megabytes.
- `crag core delete-note` left a note's words in the ledger's file when the search
  index had grown in a certain way: SQLite's own merge of an index can keep a deleted
  word. The words are out of the file now.
- Where Grok Build CLI is installed and Cursor never was, crag no longer finds a
  Cursor: the CLI's installer makes a `cursor-agent` command, and the CLI a
  `~/.cursor` folder. `crag init` takes out what an earlier one wrote there.
- Grok Build CLI no longer says "Hooks loaded with 5 errors" at every start. It
  reads `~/.cursor/hooks.json` too and refused crag's hooks for the desktop app;
  they are written so that it passes over them. Hooks of your own in that file
  it still counts.
- A note about a file comes when the file is opened, whichever agent saved it:
  crag knows its own save and each agent's edit tools by the names they all
  use, and a note that lists the file comes before one whose session only
  changed it. Codex, which opens files through the shell, is read there.
- A note about a file also comes when the file cannot be opened: Claude Code
  refused the answer, which named the wrong event.
- With a ledger crag cannot read, the end of a turn no longer makes the agent
  go on: one answer cost Claude Code nine requests.
- Settings files are changed in place: comments, indentation, permissions and
  links stay. One with comments in it is no longer skipped.
- `crag uninstall` puts every file back byte for byte, removes the ones crag
  made and its lines in `.profile`, `.bashrc` and `.zshrc`. One agent's removal no longer
  takes the hooks another agent shares.
- Codex: what you decided about your own hooks (trusted, turned off) stays
  with them when crag's are added or removed. crag's instructions go into
  `AGENTS.override.md` when you have one.
- Factory Droid: crag's hooks go into `~/.factory/hooks.json` when you have
  one, which Droid reads instead. Files changed with a GPT model count.
- Devin: crag no longer hides your `~/.windsurf/global_rules.md`, and its
  instructions are given once when Claude Code is installed too.
- Qwen Code: crag's tools run in its default Auto mode without a classifier
  being asked about each call.
- Grok Build desktop app: a note saved in it goes to the project that is open,
  and so does a command that names no folder.
- OpenCode before 1.3.4 is told to update instead of being given a plugin that
  stops it. A note about a file a Code Mode script opens reaches the model.
- `recall` says who said something: you, the agent, or that nobody recorded it.
- `crag status` says when crag is switched off in the agent's own settings.
- `install.sh` makes the settings file of your shell when you have none, so a new
  terminal finds `crag`.
- On macOS and Linux a new memory file can be read by your account only. One that an
  earlier version made keeps the permissions it had, until you share a core from it.
  `chmod 600 ~/.crag/engine.db*` closes it.
- What a hook was told is written down later where it had no answer in time, could not
  open the ledger, or found it being brought up to date. It was lost before. `crag status`
  still says when a moment could not be kept.
- "Where you left off" passes over a session that was only opened, for `/resume` say, and
  never takes a notice of a background task for what you asked last.
- The address for a security problem is support@crag.sh.

### Security

- A cloned repository could run a program of its own on your computer. It takes a
  repository that was made for it: with a folder in it that git takes for a repository of
  its own, whose settings name a program. When crag asked git about a file in that folder,
  after a save that named it or before a tool call on it, git started the program. Every
  version since 1.0.0 is affected. crag asks git at the top of the working tree now, never
  in such a folder, and tells git to start nothing that a repository names and to fetch
  nothing.
- A path on another computer (`\\server\share\file`) in a tool call is not looked at any
  more, unless the session works there. Windows signs in to the computer such a path
  names, and crag looked before you were asked whether the call may be made.
- What an answer of `recall` quotes cannot end crag's own block, pass for a message of your
  agent's program, or begin like one of crag's lines and say something in your name.
- The words an agent searches for, and the end of a long reply, are kept without the
  secrets in them.
- On Windows the npm package starts the PowerShell of Windows by its full path. It looked
  in the folder it was run in first.
- SQLite 3.54, and newer versions of the libraries that read JSON, zstd, addresses and
  encrypted connections, each of which had a known hole.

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
