<p align="center">
  <img src="https://raw.githubusercontent.com/WhitehatD/crag/master/assets/logo.svg" width="200" alt="crag">
</p>

<p align="center"><b>Your AI agents forget. crag doesn't.</b></p>

crag is one memory on your computer that all your AI coding agents share. What you
decide in Claude Code today, Codex knows tomorrow.

## Install

```bash
npx @whitehatd/crag init
```

crag finds the agents on your computer and connects each one. Then work as you always
do. The commands on this page start with `crag`. After an install with npm, write
`npx @whitehatd/crag` in its place. `crag agents` shows every agent crag supports and
what it gets.

`crag init` also asks whether to bring in the sessions your agents kept before crag.
`crag import --undo` takes that back.

## What it does

- **It remembers.** Your agents write short notes while you work, and crag also keeps
  what each session saw.
- **It tells the next agent.** A new session gets the notes that matter, in most agents
  before it starts to answer. It does not matter which agent wrote them.
- **The newest note wins.** When a decision changes, agents are shown the new one, with
  the old one and its date under it.
- **It stays with you.** The memory is one file on your computer, and crag makes no paid
  AI calls of its own. Notes leave the computer only when you share them, and they are
  sealed first.
- **You can check it.** Every note is signed, and `crag core verify` finds a changed word.

<!-- NOW feat/privacy -->
Once an hour crag sends counts of how it runs and which agents you use, and never what
you or your agents wrote. `crag telemetry show` prints them and `crag telemetry off`
stops them. A computer you linked with `crag login` goes on sending counts to your
account until `crag logout`.
<!-- /NOW feat/privacy -->
<!-- THEN feat/privacy
crag asks before it sends counts of how it runs, and they never hold what you or your
agents wrote. `crag keep-out add <folder>` keeps it out of a folder, `crag pause 2h` stops
it for a while, and `crag forget last` erases the last session.
/THEN feat/privacy -->

`crag uninstall` disconnects every agent. Your notes stay.

## What this package is

The first run downloads crag for your computer from
[GitHub](https://github.com/WhitehatD/crag/releases), checks its SHA-256 and puts it in
`~/.crag/bin`.

<!-- NOW feat/optimise-ship -->
crag runs on Windows and Linux with an Intel or AMD processor, and on Macs. On Linux it
needs glibc 2.35 or newer, as in Ubuntu 22.04 and Debian 12.
<!-- /NOW feat/optimise-ship -->
<!-- THEN feat/optimise-ship
crag runs on Windows, macOS and Linux, on Intel, AMD and ARM processors.
/THEN feat/optimise-ship -->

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
