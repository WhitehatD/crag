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

<p align="center">Say this to your coding agent. It does the rest.</p>

```text
Set up crag. Follow https://crag.sh/setup.md
```

## Why

On Monday you settle something with one agent. On Thursday another one changes it back,
because nobody told it.

crag is one memory for all of them. You say "Tests never run on the live database", and
your agent saves that with the date and your name. Every agent you open afterwards gets it
when it matters, whatever tool it runs in. You don't say it twice.

When something must not change without you, add "ask me first". With crag's check on GitHub,
a pull request that touches it waits until you say yes.

## In numbers

We asked an agent 60 questions about things that had been said earlier, in another project
and partly to another tool.

| | Right answers | Tokens | Cost | Time |
|---|---:|---:|---:|---:|
| **With crag** | **56 of 60** | **100,000** | **6.7 cents** | **12 s** |
| Searching all old sessions | 58 of 60 | 138,000 | 10.4 cents | 19 s |
| With the tool's own memory | 35 of 60 | 97,000 | 6.1 cents | 12 s |

An agent with crag knows about as much as one that searches everything, with 27% fewer
tokens, 36% cheaper and 35% faster.

Then we gave agents work that went against something a colleague had decided. With crag they
kept the decision in 20 of 20 runs, without it in 13. The questions went to Claude Sonnet
5.6, the work to Sonnet 5.6 and Opus 5.6, two of the best models there are.

If you work alone, on one project and in one tool, that tool's own memory is enough, and
crag saves you nothing. [How we tested, with every number](./bench/elsewhere/README.md)

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/results-dark.svg">
    <img src="./assets/results-light.svg" width="760" alt="Three public tests of AI memory. crag gets 96.2% on LoCoMo, 98.8% on LongMemEval and 78.4 points on BEAM 100K, beside Zep, Supermemory, Mem0 and Hindsight, with who answered and who graded.">
  </picture>
</p>

[Every score we know, the higher ones too](./bench/standard/README.md)

## What you get

**While you work.** Your agent writes a short note when something is decided, fixed or
turned out not to work. The notes that fit come with your next message, and the note about a
file comes when an agent opens that file. A new session also hears where the last one
stopped, and any agent can search what you typed and what was answered before. At the
install crag offers to bring in the sessions you already have.

**When you change your mind.** The newest decision counts, and the old one stays under it
with its date. If two people decided differently, agents see both until somebody settles it.
Every note is signed on the computer it was written on, so a changed word shows.

**In a team.** What Emily tells her agent, Josh's agent knows about five minutes later, for
the projects they share. The notes are encrypted before they leave the computer, and the
server that passes them on can't read them.

**On your computer.** Everything is one file. crag needs no account, works offline, leaves
nothing running and calls no AI service, so there is no second bill. It keeps itself up to
date. It blacks out
the passwords and keys it recognizes. You can keep it out of a folder, pause it and erase
what it kept.

## Ask me first

You say it in your own words, in any language and any tool.

```text
you    Tests never run on the live database. They delete everything. Ask me first.
crag   Saved #12 in shop. Marked #12 ask me first.
```

Every other agent then reads that you want to be asked. If a pull request changes a file the
decision is about anyway, the check turns red, you are asked for a review, and one comment
says why.

> **Ask Emily Carter first**
>
> Emily Carter asked to be asked before this changes. This pull request changes
> `.env.test`.
>
> Tests never run on the live database. They delete everything.
>
> It waits until Emily Carter approves this pull request or no longer asks.

It turns green when you approve, or when the change leaves that file alone. An agent can
repair the pull request by itself, but it can't say yes for you. The check goes by files, so
it misses the same mistake in a file no note is about. To end it, say "you can change the
test database on your own from now on".

For this and for sharing with a team you need a small server of your own for now. Sharing
through crag.sh is not open yet. [Set up the server](./deploy/serve/README.md), then
[turn on the check](./check/README.md).

## Works with

crag works with ten tools, on Windows, macOS, Linux and FreeBSD. They are Claude Code, Codex,
GitHub Copilot, Gemini CLI, Kiro, Devin (Windsurf), Qwen Code, Factory Droid, OpenCode and
Grok Build (formerly Cursor).

<details>
<summary>What each tool lets crag do</summary>

Every one saves notes, searches them, shares them with your team and understands "ask me
first".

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

</details>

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

</details>

## Questions

**I already have an AGENTS.md or CLAUDE.md.**
Keep it. It holds the rules for every session. crag adds the decisions that come after it
and brings only those that fit.

**My tool already has a memory.**
It stays in that one tool, and other people's agents never see it. crag is the same memory
in all of them, and it knows who said what.

**Is this not what CODEOWNERS does?**
CODEOWNERS asks somebody to review everything in a folder. "Ask me first" is about one
decision, and agents know it before they write the code.

**Can crag stop an agent?**
No. An agent can ignore what crag tells it. The pull request is where a change has to wait,
once you make the check required on GitHub.

**What leaves my computer?**
Nothing crag keeps, unless you share it. Your agent sends what it reads to its AI company, as
it does today. crag asks once whether it may send counts of how it runs, and they never hold
your words. Once a day it asks GitHub whether there is a newer crag, and says nothing about
you or your computer. [Everything that can leave](./SECURITY.md)

**Who decides what the next version is?**
Not GitHub alone, and not one key alone. Two of three have to sign a release before your crag
takes it: the workflow that built it in public, the owner's key and a spare key. Somebody who
gets into the GitHub account has one of them, and that is not enough. A release
then waits a day, tries itself on your computer, and only then takes the old one's place.
`crag update back` undoes it, `crag update off` ends it. [How that
works](./docs/design/update.md)

## When you need a command

| To | Type |
|---|---|
| see that crag works in each of your agents | `crag status` |
| see what you want to be asked about | `crag ask-first` |
| have crag record nothing for two hours | `crag pause 2h` |
| keep crag out of a folder | `crag keep-out add <folder>` |
| erase the last session | `crag forget last` |
| get the newest crag now, or stay on this one | `crag update`, `crag update off` |
| take crag out of every agent, and keep your notes | `crag uninstall` |

If you installed with npm, write `npx @whitehatd/crag` where it says `crag`.

---

[Changes](./CHANGELOG.md) · [Security](./SECURITY.md) · [The signed
record](./crates/crag-record/README.md) · [Contributing](./CONTRIBUTING.md) ·
support@crag.sh

You can use, read and change crag for free, also at work, but not sell it as a competing
product. Each version becomes Apache 2.0 after two years ([FSL-1.1-ALv2](./LICENSE)). Built by
[Alexandru Cioc](https://github.com/WhitehatD).
