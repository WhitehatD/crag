<p align="center">
  <a href="https://crag.sh">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="./assets/logo-dark.svg">
      <img src="./assets/logo.svg" width="240" alt="crag">
    </picture>
  </a>
</p>

<h3 align="center">Agents write the code. You decide.</h3>

<p align="center">crag keeps who decided what, tells every agent,<br>and has a pull request wait for whoever decided.</p>

<p align="center">
  <a href="./check/README.md">
    <picture>
      <source media="(prefers-reduced-motion: reduce)" srcset="./assets/ask-first.png">
      <img src="./assets/ask-first.webp" width="830" alt="Emily types into Claude Code, Prices include tax, ask me first. A pixel crab carries the note to Josh's Codex, which then builds the checkout without adding tax. Three weeks later a pull request adds tax at checkout. Its check is red, says Ask Emily Carter first, and quotes her note.">
    </picture>
  </a>
</p>

Emily tells Claude Code that prices include tax, and to ask her first. Claude Code saves
that as a short note. The next day Josh asks Codex for the checkout total, and crag hands
Codex the note before it answers. Three weeks later a pull request adds tax at checkout.
Its check says who decided what, and stays red until Emily approves.

## Install

Say this to your coding agent.

```text
Set up crag. Follow https://crag.sh/setup.md
```

It installs crag, connects the agents on your computer and tells you what it did. On one
computer that is all, and it needs no account. A team, and the check on pull requests,
also need [a server of your own](#teams).

To install it yourself, on macOS and Linux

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

crag is one file with nothing to install or download beside it, and it works offline.
It runs on Windows, macOS and Linux, on Intel, AMD and ARM processors, and on FreeBSD.
Nothing runs in the background. crag starts when an agent needs it and ends when it has
answered. It calls no AI service, so there is no key and no second bill.

## Ask me first

Some decisions should not change without you. Say so to your agent, "Prices include tax.
Ask me first before anyone changes this", and every agent on the team reads beside that
note that you asked to be asked. crag tells an agent. It cannot stop one.

The pull request is where it waits. When one changes a file the note is about, a check on
GitHub fails and asks for your review.

> **Ask Emily Carter first**
>
> Emily Carter asked to be asked before this changes. This pull request changes
> `src/checkout/total.ts`.
>
> Prices include tax. Don't add it at checkout.

It passes when you approve or no longer ask. Make the check required on GitHub, and
nothing is merged before that. No AI reads your pull request. The check needs a memory
your team shares. `crag check setup` gets a repository ready, and
[the guide](./check/README.md) has every step.

## What your agents get

Your agents write short notes while they work, and crag keeps what every session
saw. The next session is handed the notes that fit your prompt before it answers.
When it opens a file that a note is about, it is handed that note. The newest note
on a subject counts, and the older one stays below it with its date. When a new session
goes on with the work of the last one in the folder, it also hears where that one
stopped.

With a prompt your agent also gets the page of your project that it is about, if one is.
A page is a Markdown file you or your agents wrote, like docs, rules and an agent's own
notes on the project. crag quotes the part that fits, as the file is at that moment, and
says where two others are. It reads the pages of a project once, after your first prompt
there, and again when they change, at low priority. On a laptop 225 short pages took
between 37 and 80 seconds. A small network inside crag does this on your computer. It knows English,
German and Dutch. `crag pause pages` turns it off.

At the start there are no notes. If you want some from the work you did before, say
"Run crag first-notes and do what it says" to an agent. It says what it would read and
how many tokens that takes, and reads nothing before you say yes.

<!-- The rows are agents.json, notes_with_prompt and notes_after_tool. -->

| Notes come | with your prompt | when a file is opened |
|---|:---:|:---:|
| Claude Code | yes | yes |
| Codex | yes | yes |
| GitHub Copilot | yes | yes |
| Gemini CLI | yes | yes |
| Kiro | yes | yes |
| Devin (Windsurf) | yes | yes |
| Qwen Code | yes | yes |
| Factory Droid | yes | yes |
| OpenCode | yes | yes |
| Grok Build desktop app (formerly Cursor) | no | yes |
| Grok Build CLI | no | yes |

Each of these agents can also save a note or search the memory at any time. Where
the table says no, ask the agent to look in crag. It then gets the page as well.

Cursor has been called Grok Build since November 30, 2026. Its desktop app, Devin and
Kiro do not run without an account, so we have not watched a whole session in them.
Their rows follow their own documentation.

## Beside what you have

- **AGENTS.md and CLAUDE.md** hold the rules for every session. crag keeps the decisions
  that come after them, one by one, with their dates. It leaves your project's file alone
  and adds one short block to your personal instructions.
- **Your tool's own memory** stays in that tool. Claude Code also
  [deletes its sessions after 30 days](https://code.claude.com/docs/en/claude-directory)
  unless you change that. crag keeps yours for all your agents until you erase them.
- **Git** says who committed a line. crag says who decided that it should be so.

## What stays on your computer

crag is one program, and your memory is one file, `~/.crag/engine.db`. It holds the
notes, and also what you type, what your agents answer and what their commands
print. It also holds what crag read of your pages, to find them again. crag sends none of
it anywhere, except the notes you choose to share.

- crag blacks out passwords and keys it can tell by their form or by the word beside
  them, in what a session types and prints and in the notes. It misses others. Treat
  the file like the history of your shell.
- Your agent sends what crag hands it to its AI company, like everything else in
  the session.
- An account is optional. crag offers one after the install, and on one computer it
  works the same without it.
- crag asks whether it may send counts of how it runs and which agents you use, under
  a random number. Nothing goes out before you say yes, and then at most one report a
  day. `crag telemetry show` prints it, and `crag telemetry off` stops it.

You decide what crag leaves alone.

```bash
crag keep-out add <folder>    # record nothing in this folder
crag pause 2h                 # record nothing for two hours
crag pause pages              # hand over no pages of your projects, only notes
crag forget last              # erase the last session
crag forget thing 4711        # erase one message, answer or command by its number
```

[SECURITY.md](./SECURITY.md) lists everything that can leave, what an account
adds, and what crag cannot catch.

## Teams

A team can share the memory of a project. What Emily tells her agent, Josh's agent can
know within about five minutes. Notes are sealed on your computer before they leave, and
the server cannot read them. What your sessions saw is never shared. One small file in
the repository, `.crag/core`, says which memory its notes go to, so your other projects
stay yours.

Every note is signed when it is saved, so you can check that nobody changed its
words. `crag core verify` does that, and
[a short Python script](./crates/crag-record/tests/verify_core.py) does it without
crag.

crag is free on one computer. To share a memory you set up a server of your own, with
`crag serve`. [This guide](./deploy/serve/README.md) has every step, for you and for
the people who join. A company does the same, and its server cannot read the notes
either. Write to support@crag.sh with any question.

## Does it find the right note

Three public tests ask questions about long conversations that a memory has read
before. With Claude Sonnet 5.5 answering, crag gets **94.7%** right on LoCoMo,
**95.4%** on LongMemEval_S and **76.5 points** of 100 on BEAM 100K.

<details>
<summary>crag beside other memories</summary>

<p align="center">
  <a href="./bench/standard/README.md">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="./assets/results-dark.svg">
      <img src="./assets/results-light.svg" width="760" alt="crag beside Zep, Supermemory, Mem0 and Hindsight on LoCoMo, LongMemEval and BEAM 100K, with who answered and who graded.">
    </picture>
  </a>
</p>

</details>

Some makers report higher scores on each of these tests, most of them with other
models. [`bench/standard`](./bench/standard/README.md) lists those we know, with who
answered and who graded, and says how to run the tests yourself. With the smaller
Claude Haiku 5.5, crag gets 91.4%, 88.6% and 71.5 points, and with Claude Opus 5.6
96.2%, 97.8% and 72.8 points. The judges are gpt-4o-mini, gpt-4o and gpt-4o-mini. All of
these runs, made in December 2026, used what crag handed over on December 1.

A test build of version 1.1 had 98.6% on LongMemEval_S with Claude Opus 5.6 on
December 23, 2026, graded by gpt-4o. It handed over about five times as much text for
each question. That is no result of a release, so it is measured again on this one.

## Take crag out

```bash
crag uninstall
```

That takes crag out of every agent and puts your settings files back as they were.
`crag uninstall --agent codex` takes it out of one. Your notes stay in the folder
`~/.crag` until you delete it.

## Read more

- `crag --help` prints every command, and `crag core -h` those for shared memories
- [What crag keeps and how to report a security problem](./SECURITY.md)
- [The format of the signed record](./crates/crag-record/README.md), and what a check does not prove
- [How crag is measured](./bench/README.md)
- [What changed](./CHANGELOG.md)
- [Working on crag](./CONTRIBUTING.md)

crag is Fair Source, under the [FSL-1.1-ALv2](./LICENSE). You can use, read and
change it for free, also at work. You can't sell it as a competing product. Each
version becomes Apache 2.0 after two years. Built by
[Alexandru Cioc](https://github.com/WhitehatD).
