<p align="center">
  <img src="https://raw.githubusercontent.com/WhitehatD/crag/master/assets/logo.svg" width="200" alt="crag">
</p>

<p align="center"><b>Your AI agents forget. crag doesn't.</b></p>

One memory shared by every coding agent on your machine: Claude Code, Codex,
Grok Build (formerly Cursor), Gemini CLI, Copilot, Kiro, Devin, Qwen Code, Factory
Droid and OpenCode.
Open a new session, say "continue", and the agent already knows where you left off.

<p align="center">
  <a href="https://github.com/WhitehatD/crag/blob/master/assets/demo.mp4"><img src="https://raw.githubusercontent.com/WhitehatD/crag/master/assets/demo.gif" width="100%" alt="One preference told to Claude Code once; Codex and Gemini CLI already know it in their next sessions."></a>
</p>

## Install

```bash
npx @whitehatd/crag init
```

crag finds the agents on your machine and connects each one. Nothing runs in the
background: crag starts when an agent needs it and ends when it has answered.
Then just work. `crag uninstall` removes it and leaves your memory
file where it is.

To connect or detach only some agents, name them: `crag init --agent opencode`,
`crag uninstall --agent codex,kiro`. Every other agent is left as it is.
`crag agents` lists the names.

Your agents kept their sessions before crag was there. `crag init` counts them
and asks once about each whether to bring them in, for every agent it connects.
`crag import` does it later, and `crag import --undo` takes it back.

To keep crag out of a folder: `crag keep-out add <folder>`. To stop it for a while:
`crag pause 2h`. To erase the last session: `crag forget last`.

The first run downloads the crag binary for your machine from
[GitHub Releases](https://github.com/WhitehatD/crag/releases), checks its
SHA-256 and puts it in `~/.crag/bin`. Without npm:

```bash
curl -fsSL https://crag.sh/install.sh | sh     # macOS, Linux, FreeBSD
irm https://crag.sh/install.ps1 | iex          # Windows
```

## What it does

- **Picks up where you left off.** crag keeps what every session saw and said.
  The first prompt of a new session gets where the last one stopped: your last
  words, what the agent was doing, and the notes that matter.
- **Every agent shares it.** A note Claude Code saves is there for Codex,
  Grok Build and the rest, in every project, with the nearest project first.
- **It arrives before the agent asks.** In supported agents, crag puts what
  matters next to your prompt, and next to a file when the agent opens one.
- **The newest note wins.** Save a new note on the same subject and every agent
  gets the new value, with the old one shown under it, dated.
- **Stored on your machine.** One binary, one SQLite file, search
  that needs no network. Remembering makes no AI calls.

## Results

<img src="https://raw.githubusercontent.com/WhitehatD/crag/master/assets/results-light.svg" width="760" alt="After a break, how often the agent already knew where you left off: crag 51%, Mem0 34%, Letta 24%, LangMem 21%, agentmemory 21%, no memory 13%.">

We replayed 72 days of real coding work into every memory, then checked 270
times whether the agent knew where you left off after a break. A judge graded
each answer without knowing which memory gave it.
[How it was run](https://github.com/WhitehatD/crag#results).

## Links

- Website: [crag.sh](https://crag.sh)
- Source, docs and every agent crag supports: [github.com/WhitehatD/crag](https://github.com/WhitehatD/crag)
- Issues: [github.com/WhitehatD/crag/issues](https://github.com/WhitehatD/crag/issues)

License: [Functional Source License 1.1, Apache 2.0 future](https://github.com/WhitehatD/crag/blob/master/LICENSE).
Each version becomes Apache 2.0 two years after its release.
