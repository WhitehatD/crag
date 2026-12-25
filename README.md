<p align="center">
  <a href="https://crag.sh">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="./assets/logo-dark.svg">
      <img src="./assets/logo.svg" width="240" alt="crag">
    </picture>
  </a>
</p>

<h3 align="center">Agents write the code. You decide.</h3>

<p align="center">crag remembers what you decided and tells every AI coding agent you use,<br>so the next one doesn't undo it.</p>

<p align="center">
  <picture>
    <source media="(prefers-reduced-motion: reduce)" srcset="./assets/ask-first.png">
    <img src="./assets/ask-first.webp" width="830" alt="Emily tells Claude Code that tests never run on the live database, because they delete everything, and to ask her first. A pixel crab carries her note along the shore to Josh. He tells Codex to fix the failing tests, and Codex won't point them at the live database. Two weeks later another agent opens a pull request that does it anyway. crag stops it and asks Emily, and an agent fixes it before she looks. The live data is safe. crag works with Claude Code, Codex, Grok Build, GitHub Copilot, Gemini CLI, Kiro, Devin, Qwen Code, Factory Droid and OpenCode.">
  </picture>
</p>

## What is crag?

Your coding agents don't know what you told another one last week. They ask again, or
they change back something you had already settled.

crag is a small program that keeps your decisions for them. You tell one agent, "Tests
never run on the live database. They delete everything." It saves that as a short note,
with the date and who said it. From then on every agent you use is handed the note when it
matters, in whatever tool, without you saying it again.

If a decision should not change without you, add "ask me first". With crag's check on
GitHub, a pull request that touches it then waits for your yes.

## What it does

### It keeps what you decide

- **It writes things down while you work.** Your agent saves a note when something is
  decided, fixed or turned out not to work. You can also just say "remember that".
- **The newest decision counts.** When you change your mind, agents get the new one, with
  the old one and its date under it. When two people decided differently, agents see both
  until somebody settles it.
- **It shows who decided.** Every note is signed on the computer it was written on. If
  anybody changes its words later, it shows. You can also look up what stood on any day.

### It tells your agents

- **You don't have to ask.** The notes that fit come with your prompt, a line each. When
  an agent opens a file, the note about that file comes along, and it says when the file
  has changed since.
- **It carries on where you stopped.** A new session hears what the last one was doing,
  also when that was in another tool.
- **It finds old sessions.** crag keeps what you typed, what your agents answered and what
  their commands printed, and any agent can search it.
- **It reads your documents.** With a prompt comes the passage of your project's Markdown
  files that it is about.
- **It starts with what you have.** At the install it offers to bring in the sessions your
  agents already kept, so you don't begin with nothing.

### It asks you first

- **Agents are told to ask.** Say "ask me first" about a decision, and every agent reads
  that you want to be asked before it changes.
- **Pull requests wait.** A check on GitHub names who decided, quotes the decision and
  asks that person for a review. No AI reads your code for it.
- **An agent can fix it before you look.** What crag writes is all an agent needs to
  repair the pull request. It can't say yes for you. The check turns green when you
  approve, or when the change leaves your decision alone.
- **You see it all on one page.** crag writes every decision about a repository into one
  page, with who made it and who wants to be asked.

### It works for a team

- **One memory for each project.** What Emily tells her agent, Josh's agent knows within
  about five minutes. Your other projects stay yours.
- **Nobody else can read it.** Notes are encrypted on your computer before they leave, and
  the server that passes them on can't open them.

### It stays yours

- **Everything is one file on your computer.** You need no account, and it works offline.
- **It costs nothing to run.** Nothing runs in the background, and crag calls no AI
  service, so there is no key and no second bill.
- **You decide what it leaves alone.** It blacks out the passwords and keys it recognizes.
  You can keep it out of a folder, pause it, and erase anything it kept.

## Install

Say this to your coding agent.

```text
Set up crag. Follow https://crag.sh/setup.md
```

It installs crag, connects the agents on your computer and tells you what it did. Start
a new session, and work as always.

<details>
<summary>Install it yourself</summary>

On macOS and Linux

```bash
curl -fsSL https://crag.sh/install.sh | sh
```

On Windows

```powershell
irm https://crag.sh/install.ps1 | iex
```

With npm

```bash
npx @whitehatd/crag init
```

crag runs on Windows, macOS, Linux and FreeBSD, on Intel, AMD and ARM processors.

</details>

## Works with

Claude Code, Codex, GitHub Copilot, Gemini CLI, Kiro, Devin (Windsurf), Qwen
Code, Factory Droid, OpenCode and Grok Build (formerly Cursor).

Every one saves notes, searches them, shares them with your team and understands "ask me first".
The rest depends on what the tool lets crag do.

| | Notes with your message | A note with the file | Told before a change |
|---|:---:|:---:|:---:|
| Claude Code | yes | yes | yes |
| Codex | yes | yes | yes |
| Qwen Code | yes | yes | at the first touch |
| OpenCode | yes | yes | at the first touch |
| GitHub Copilot | yes | yes | at the first touch |
| Gemini CLI | yes | yes | at the first touch |
| Kiro | yes | yes | at the first touch |
| Devin (Windsurf) | yes | yes | at the first touch |
| Factory Droid | yes | yes | at the first touch |
| Grok Build | no | yes | at the first touch |

Kiro, Devin and the Grok Build desktop app need an account, so we could test those three
only in part.

## For a team and for pull requests

On one computer crag is free and works right after the install. To share decisions with
others, or to have pull requests wait, you also need a small server of your own for now.
Sharing through crag.sh is not open yet.

1. [Set up the server and invite your team](./deploy/serve/README.md)
2. [Turn on the check for pull requests](./check/README.md)

## How "ask me first" works

**1. Say it to your agent.** In your own words and your own language, in every tool. You need
no command.

```text
you    Tests never run on the live database. They delete everything. Ask me first.
crag   Saved #12 in shop. Marked #12 ask me first.
```

"Run it by me before anyone changes that" does as well, also for something you decided long
ago. Your agent understands you, and crag checks that you really typed that sentence, so an
agent can't just claim it.

**2. The other agents are told.** Josh's agent wasn't there when you decided. When it gets to
that file, crag tells it that you want to be asked.

**3. A pull request waits.** If one changes a file the decision is about, you are asked for a
review, the check `crag / decisions` turns red, and one comment says why.

> **Ask Emily Carter first**
>
> Emily Carter asked to be asked before this changes. This pull request changes
> `.env.test`.
>
> Tests never run on the live database. They delete everything.
>
> It waits until Emily Carter approves this pull request or no longer asks.

It turns green when you approve, or when the pull request is changed so that it leaves the
file as it was. An agent can do that by itself. A newer note never counts as your yes,
whoever saved it. The check goes by files, so it does not see the same mistake in a file no
note is about.

**4. It ends when you say so.** "You can change the test database on your own from now on", or
"you don't have to ask me about any of these anymore". And when you've lost track, ask your
agent, "What do I want to be asked about?"

Your own workflows can react as well. The action says whether it waits and for whom, so
it can start an agent or send you a message. [The guide](./check/README.md) has it all.

## Questions

**I already have an AGENTS.md or CLAUDE.md. Why crag?**
Keep it. That file holds the rules for every session. crag keeps the decisions that come
after it, one by one, and brings only those that fit. It leaves your project's file alone.

**My tool already has a memory. Why crag?**
That memory stays in that one tool, and other people's agents never see it. crag is the
same memory in all of them, and it knows who said what.

**Is "ask me first" not what CODEOWNERS does?**
CODEOWNERS asks somebody to review everything in a folder. "Ask me first" is about one
decision. The pull request shows the sentence itself, and agents know it before they
write the code.

**Can crag stop an agent?**
No. It tells an agent, and the agent can still ignore it. The pull request is where a
change has to wait, once you make the check required on GitHub.

**What leaves my computer?**
Nothing crag keeps, unless you share it. Your agent sends what it reads to its AI company,
as it does today. crag asks once whether it may send counts of how it runs, and they never
hold your words. [Everything that can leave](./SECURITY.md)

**How well does it find the right note?**
Three public tests ask questions about long chats a memory has read. With Claude Sonnet
5.5 answering, crag gets 94.7% on LoCoMo, 95.4% on LongMemEval_S and 76.5 of 100 points
on BEAM 100K. Some makers report higher scores, most of them with other models.
[All results, theirs too, and how to run the tests](./bench/standard/README.md)

## When you need a command

Most of the time you only talk to your agent. These are for the rest.

| To | Type |
|---|---|
| see that crag works in each of your agents | `crag status` |
| see what you want to be asked about | `crag ask-first` |
| have crag record nothing for two hours | `crag pause 2h` |
| keep crag out of a folder | `crag keep-out add <folder>` |
| erase the last session | `crag forget last` |
| take crag out of every agent, and keep your notes | `crag uninstall` |

`crag --help` prints the others. If you installed with npm, write `npx @whitehatd/crag`
where it says `crag`.

## Read more

- [What crag keeps, and how to report a security problem](./SECURITY.md)
- [What changed in each version](./CHANGELOG.md)
- [How the signed record works](./crates/crag-record/README.md)
- [How to work on crag](./CONTRIBUTING.md)

You can use, read and change crag for free, also at work. You can't sell it as a competing
product. Each version becomes Apache 2.0 after two years. The license is
[FSL-1.1-ALv2](./LICENSE). For help, write to support@crag.sh. Built by
[Alexandru Cioc](https://github.com/WhitehatD).
