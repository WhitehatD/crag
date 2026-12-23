<p align="center">
  <a href="https://crag.sh">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="./assets/logo-dark.svg">
      <img src="./assets/logo.svg" width="240" alt="crag">
    </picture>
  </a>
</p>

<p align="center"><b>One memory on your computer that all your AI coding agents share,<br>so the next session knows what the last one decided.</b></p>

Sarah tells Claude Code that prices include tax, and Claude Code saves a short note.
The next day she opens Codex in the same project and asks about the checkout. Before
Codex answers, crag hands it the note.

```text
#1 shop, 2026-12-22: Prices include tax. Don't add it at checkout.
  "Prices in the shop already include tax, so checkout must not add it again."
  subject checkout.tax
```

<!-- THEN new-demo
<p align="center">
  <a href="./assets/demo.mp4"><img src="./assets/demo.gif" width="100%" alt="TO BE WRITTEN from what the finished recording shows, from its first frame to its last."></a>
</p>

/THEN new-demo -->
## Install

On macOS and Linux

```bash
curl -fsSL https://crag.sh/install.sh | sh
```

On Windows

```powershell
irm https://crag.sh/install.ps1 | iex
```

With npm it is `npx @whitehatd/crag init`. After that, write `npx @whitehatd/crag`
where this page says `crag`.

crag connects the agents it finds and asks whether to bring in the sessions they
already have. Then open a new terminal and run `crag status`, which says how each of
them is connected. Start a new session in any of them and work as usual.

<!-- NOW test/install-eleven -->
If crag misses an agent that you never opened before, open it once and run
`crag init` again.

<!-- /NOW test/install-eleven -->
<!-- NOW feat/optimise-ship -->
crag runs on Windows and Linux with an Intel or AMD processor, and on Macs. On Linux
it needs glibc 2.35 or newer, as in Ubuntu 22.04 and Debian 12.
<!-- /NOW feat/optimise-ship -->
<!-- THEN feat/optimise-ship
crag runs on Windows, macOS and Linux, on Intel, AMD and ARM processors.
/THEN feat/optimise-ship -->

## What your agents get

<!-- NOW test/install-eleven -->
Your agents write short notes while they work, and crag keeps what every session
saw. The next session is handed the notes that fit your prompt before it answers.
When it opens a file that another session changed, it is handed the note from that
session. The newest note on a subject counts, and the older one stays below it
with its date.
<!-- /NOW test/install-eleven -->
<!-- THEN test/install-eleven
Your agents write short notes while they work, and crag keeps what every session
saw. The next session is handed the notes that fit your prompt before it answers.
When it opens a file that a note is about, it is handed that note. The newest note
on a subject counts, and the older one stays below it with its date.
/THEN test/install-eleven -->

<!-- The rows are agents.json, notes_with_prompt and notes_after_tool. -->

| Notes come | with your prompt | when a file is opened |
|---|:---:|:---:|
| Claude Code | yes | yes |
| Codex | yes | yes |
| Gemini CLI | yes | yes |
| Kiro | yes | yes |
| Devin (Windsurf) | yes | yes |
| Qwen Code | yes | yes |
| Factory Droid | yes | yes |
| OpenCode | yes | yes |
| Grok Build | no | yes |
| GitHub Copilot | no | yes |
| Cursor | no | no |

Each of these agents can also save a note or search the memory at any time. Where
the table says no, ask the agent to look in crag.

<!-- NOW fix/grok-build-rename -->
Cursor, Devin and Kiro do not run without an account, so we have not watched a whole
session in them. Their rows follow their own documentation.
<!-- /NOW fix/grok-build-rename -->
<!-- THEN fix/grok-build-rename
Cursor has been called Grok Build since November 30, 2026. Its desktop app, Devin and
Kiro do not run without an account, so we have not watched a whole session in them.
Their rows follow their own documentation.
/THEN fix/grok-build-rename -->

## Results

Three public tests ask questions about long conversations that a memory has read
before. With Claude Sonnet 5.5 answering, crag gets **94.7%** right on LoCoMo,
**95.4%** on LongMemEval_S and **76.5 points** of 100 on BEAM 100K.

<p align="center">
  <a href="./bench/standard/README.md">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="./assets/results-dark.svg">
      <img src="./assets/results-light.svg" width="760" alt="crag beside Zep, Supermemory, Mem0 and Hindsight on LoCoMo, LongMemEval and BEAM 100K, with who answered and who graded.">
    </picture>
  </a>
</p>

Some makers report higher scores on each of these tests, most of them with other
models. [`bench/standard`](./bench/standard/README.md) lists those we know, with who
answered and who graded, and says how to run the tests yourself. With the smaller
Claude Haiku 5.5, crag gets 91.4%, 88.6% and 71.5 points. These runs used crag as it
was on December 1, 2026.

## What stays on your computer

crag is one program, and your memory is one file, `~/.crag/engine.db`. It holds the
notes, and also what you type, what your agents answer and what their commands
print. crag sends none of it anywhere, except the notes you choose to share.

- crag replaces some kinds of passwords and keys in what a session types and prints,
  and it misses others. A note is kept as the agent wrote it. Treat the file like
  the history of your shell.
- Your agent sends what crag hands it to its AI company, like everything else in
  the session.
- An account is optional. crag offers one after the install, and on one computer it
  works the same without it.
<!-- NOW feat/optimise -->
- The first start downloads a search model, 128 MB on disk, so that searching by
  meaning happens on your computer.
<!-- /NOW feat/optimise -->
<!-- NOW feat/privacy -->
- Once an hour, unless you turn it off, crag sends counts of how it runs and which
  agents you use, under a random number. They never hold your words, your code or a
  file name. `crag telemetry show` prints the report, and `crag telemetry off` stops
  it. A computer you linked with `crag login` goes on sending counts to your account
  until `crag logout`.
<!-- /NOW feat/privacy -->
<!-- THEN feat/privacy
- crag asks whether it may send counts of how it runs and which agents you use, under
  a random number. Nothing goes out before you say yes, and then at most one report a
  day. `crag telemetry show` prints it, and `crag telemetry off` stops it.

You decide what crag leaves alone.

```bash
crag keep-out add <folder>    # record nothing in this folder
crag pause 2h                 # record nothing for two hours
crag forget last              # erase the last session
```

/THEN feat/privacy -->

[SECURITY.md](./SECURITY.md) lists everything that can leave, what an account
adds, and what crag cannot catch.

## Teams

A team can share the memory of a project. Emily tells her agent that prices include
tax, and within about five minutes Josh's agent can know it too. Notes are sealed
on your computer before they leave, and the server cannot read them. What your
sessions saw is never shared. One small file in the repository, `.crag/core`, says
which memory its notes go to, so your other projects stay yours.

Every note is signed when it is saved, so you can check that nobody changed its
words. `crag core verify` does that, and
[a short Python script](./crates/crag-record/tests/verify_core.py) does it without
crag.

<!-- NOW rc/cloud -->
crag is free on one computer. To share a memory you set up a server of your own, with
`crag serve`. [This guide](./deploy/serve/README.md) has every step, for you and for
the people who join.
<!-- /NOW rc/cloud -->
<!-- THEN rc/cloud
crag is free on one computer. Read [how teams work](https://crag.sh/docs/teams) and
[what sharing costs](https://crag.sh/pricing).
/THEN rc/cloud -->

<!-- THEN feat/check
### Pull requests

When a pull request changes a file that a decision is about, crag shows the
decision there and waits for the person who made it.

> **Emily Carter**, December 18, 2026. Signed
>
> Prices include tax. Don't add it at checkout.

It passes when she approves the change or replaces the decision. No AI reads your
pull request. `crag check setup` gets a repository ready, and
[the guide](./check/README.md) has every step.

/THEN feat/check -->
### Companies

<!-- NOW rc/cloud -->
A company keeps its shared notes on [its own server](./deploy/serve/README.md), and
that server cannot read them either. Write to support@crag.sh with any question.
<!-- /NOW rc/cloud -->
<!-- THEN rc/cloud
A company can use its own login, add and remove people from its directory, and send
its security tools a list of who did what. It can also
[run the server itself](./deploy/serve/README.md), which cannot read the notes either.
See [crag for companies](https://crag.sh/company) or write to support@crag.sh.
/THEN rc/cloud -->

## Take crag out

```bash
crag uninstall
```

<!-- NOW test/install-eleven -->
That takes crag out of every agent, and `crag uninstall --agent codex` takes it out
of one. Your notes stay in the folder `~/.crag` until you delete it.
<!-- /NOW test/install-eleven -->
<!-- THEN test/install-eleven
That takes crag out of every agent and puts your settings files back as they were.
`crag uninstall --agent codex` takes it out of one. Your notes stay in the folder
`~/.crag` until you delete it.
/THEN test/install-eleven -->

## Read more

<!-- NOW rc/cloud -->
- `crag --help` prints every command, and `crag core -h` those for shared memories
<!-- /NOW rc/cloud -->
<!-- THEN rc/cloud
- [The docs](https://crag.sh/docs), and `crag --help` for every command
/THEN rc/cloud -->
- [What crag keeps and how to report a security problem](./SECURITY.md)
- [The format of the signed record](./crates/crag-record/README.md), and what a check does not prove
- [How crag is measured](./bench/README.md)
- [What changed](./CHANGELOG.md)
- [Working on crag](./CONTRIBUTING.md)

crag is Fair Source, under the [FSL-1.1-ALv2](./LICENSE). You can use, read and
change it for free, also at work. You can't sell it as a competing product. Each
version becomes Apache 2.0 after two years. Built by
[Alexandru Cioc](https://github.com/WhitehatD).
