<p align="center">
  <img src="https://raw.githubusercontent.com/WhitehatD/crag/master/assets/logo.svg" width="200" alt="crag">
</p>

<h3 align="center">Agents write the code. You decide.</h3>

<p align="center">crag remembers what you decided and tells every AI coding agent you use,<br>so the next one doesn't undo it.</p>

<p align="center">
  <img src="https://raw.githubusercontent.com/WhitehatD/crag/master/assets/ask-first.webp" width="830" alt="Emily tells Claude Code that tests never run on the live database, because they delete everything, and to ask her first. A pixel crab carries her note along the shore to Josh. He tells Codex to fix the failing tests, and Codex won't point them at the live database. Two weeks later another agent opens a pull request that does it anyway. crag stops it and asks Emily, and an agent fixes it before she looks. The live data is safe. crag works with Claude Code, Codex, Grok Build, GitHub Copilot, Gemini CLI, Kiro, Devin, Qwen Code, Factory Droid and OpenCode.">
</p>

Your coding agents don't know what you told another one last week. They ask again, or
they change back something you had already settled. crag keeps your decisions as short
notes and hands every agent the ones that matter, in whatever tool.

## Install

Say this to your coding agent.

```text
Set up crag. Follow https://crag.sh/setup.md
```

Or do it yourself.

```bash
npx @whitehatd/crag init
```

crag finds the agents on your computer and connects each one. Then work as you always
do. The commands on this page start with `crag`. After an install with npm, write
`npx @whitehatd/crag` in its place. It works with Claude
Code, Codex, Grok Build (formerly Cursor), Gemini CLI, GitHub Copilot, Kiro, Devin, Qwen
Code, Factory Droid and OpenCode. `crag agents` shows what each of them gets.

`crag init` also asks whether to bring in the sessions your agents kept before crag.
`crag import --undo` takes that back.

## What it does

- **It keeps what you decide.** Your agents write short notes while you work, and crag
  also keeps what each session saw.
- **It tells the next agent.** A new session gets the notes that matter, in most agents
  before it starts to answer. It does not matter which agent wrote them.
- **It waits for you.** Say "ask me first" about a decision, and every agent is told to ask
  you. A team that shares its notes can have a pull request wait for you too.
  [How to set that up](https://github.com/WhitehatD/crag/blob/master/check/README.md)
- **The newest note wins.** When a decision changes, agents are shown the new one, with
  the old one and its date under it.
- **It stays with you.** The memory is one file on your computer, and crag makes no paid
  AI calls of its own. Notes leave the computer only when you share them, and they are
  sealed first.
- **You can check it.** Every note is signed, and `crag core verify` finds a changed word.

crag asks before it sends counts of how it runs, and they never hold what you or your
agents wrote.
`crag keep-out add <folder>` keeps it out of a folder, `crag pause 2h` stops
it for a while, and `crag forget last` erases the last session.

`crag uninstall` disconnects every agent. Your notes stay.

## What this package is

The first run downloads crag for your computer from
[GitHub](https://github.com/WhitehatD/crag/releases), checks its SHA-256 and puts it in
`~/.crag/bin`. From then on crag keeps itself up to date there, and this package runs whatever
version is the newest. `crag update off` ends that.

crag runs on Windows, macOS and Linux, on Intel, AMD and ARM processors, and on FreeBSD.
Nothing stays running in the background, and there is nothing else to download.

You can also install it without npm. Then `crag` works by its name in a new terminal.

```bash
curl -fsSL https://crag.sh/install.sh | sh     # macOS, Linux
irm https://crag.sh/install.ps1 | iex          # Windows
```

More is at [crag.sh](https://crag.sh) and on
[GitHub](https://github.com/WhitehatD/crag). For help, write to support@crag.sh.

crag is free to use, read and change, also at work. You may not sell it as a competing
product. Each version becomes Apache 2.0 after two years. The license is
[FSL-1.1-ALv2](https://github.com/WhitehatD/crag/blob/master/LICENSE).
