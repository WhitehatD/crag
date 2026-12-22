<p align="center">
  <a href="https://crag.sh">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="./assets/logo-dark.svg">
      <img src="./assets/logo.svg" width="240" alt="crag">
    </picture>
  </a>
</p>

<p align="center"><b>One memory on your computer that all your AI coding agents share,<br>so the next session knows what the last one decided.</b></p>

## Install

On macOS and Linux

```bash
curl -fsSL https://crag.sh/install.sh | sh
```

On Windows

```powershell
irm https://crag.sh/install.ps1 | iex
```

With npm it is `npx @whitehatd/crag init`. crag connects the agents it finds and
asks whether to bring in the sessions they already have. Then start a new
session in any of them and work as usual. There is no program for Linux or Windows
on ARM.

<p align="center">
  <a href="./assets/demo.mp4"><img src="./assets/demo.gif" width="100%" alt="A person tells one thing to an agent in one tool. The next morning a different agent, in another tool, already knows it."></a>
</p>

## What your agents get

Your agents write short notes while they work, and crag keeps what every session
saw. The next session is handed the notes that fit your prompt before it answers.
When it opens a file that another session changed, it is handed the note from that
session. The newest note on a subject counts, and the older one stays below it
with its date.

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
the table says no, it has to search by itself. For an agent that does not start
without an account, the table follows its own documentation.

## Results

Three public tests ask questions about long conversations that a memory has read
before.

| | crag | The closest others |
|---|---:|---|
| LoCoMo, 1,540 questions | **94.7%** | Synap 93.2, Supermemory 93.0, Mem0 92.5 |
| BEAM 100K, 400 questions | **76.5 points** | Maasv 76.4, then Counterparts, AI-Memory-Book and Excellent at 75.9 |
| LongMemEval_S, 500 questions | **95.4%** | Synap 95.6, Mastra 94.9, Hindsight 94.6 |

Claude Sonnet 5.5 answered from what crag handed it, and gpt-4o or gpt-4o-mini
graded. With the smaller Claude Haiku 5.5, crag gets 91.4%, 71.5 points and 88.6%.
The other scores are as published, most of them with other models answering.
Synap's answers got 95.0% when we graded them the way ours were. These runs used
crag as it was on December 1, 2026. The scripts and scores are in
[`bench/standard`](./bench/standard), and [crag.sh/benchmarks](https://crag.sh/benchmarks)
says who answered and who graded in every row.

## What stays on your computer

crag is one program, and your memory is one file, `~/.crag/engine.db`. It holds the
notes, and also what you type, what your agents answer and what their commands
print. crag sends none of it anywhere, except the notes you choose to share.

- crag replaces some kinds of passwords and keys before it keeps a line, and it
  misses others. Treat the file like the history of your shell.
- Your agent sends what crag hands it to its AI company, like everything else in
  the session.
<!-- NOW feat/optimise -->
- The first start downloads a search model, 128 MB on disk, so that searching by
  meaning happens on your computer.
<!-- /NOW feat/optimise -->
<!-- NOW feat/privacy -->
- Once an hour crag sends counts of how it runs, such as speed and errors, and
  never your words, your code or a file name. `crag telemetry show` prints the
  report, and `crag telemetry off` stops it.
<!-- /NOW feat/privacy -->
<!-- THEN feat/privacy
- crag asks whether it may send counts of how it runs, such as speed and errors.
  Nothing goes out before you say yes, and then at most one report a day.
  `crag telemetry show` prints it, and `crag telemetry off` stops it.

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
crag is free on one computer. To share a memory, run the server yourself with
`crag serve`, and see `crag core -h` for the commands.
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
A company can keep the shared notes on its own server. That is the same program,
started with `crag serve`, and it cannot read the notes either. Write to
support@crag.sh.
<!-- /NOW rc/cloud -->
<!-- THEN rc/cloud
A company can use its own login, add and remove people from its directory, and send
its security tools a list of who did what. It can also run the server itself, with
`crag serve`, which cannot read the notes either. See
[crag for companies](https://crag.sh/company) or write to support@crag.sh.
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

- [The docs](https://crag.sh/docs), and `crag --help` for every command
- [What crag keeps and how to report a security problem](./SECURITY.md)
- [The format of the signed record](./crates/crag-record/README.md), and what a check does not prove
- [How crag is measured](./bench/README.md)
- [What changed](./CHANGELOG.md)
- [Working on crag](./CONTRIBUTING.md)

crag is Fair Source, under the [FSL-1.1-ALv2](./LICENSE). You can use, read and
change it for free, also at work. You can't sell it as a competing product. Each
version becomes Apache 2.0 after two years. Built by
[Alexandru Cioc](https://github.com/WhitehatD).
