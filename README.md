<p align="center">
  <img src="./assets/logo-mark-dark.svg" width="72" alt="crag">
</p>

<h1 align="center">crag</h1>

<p align="center"><b>Your AI agents forget. crag doesn't.</b></p>

<p align="center">
One memory shared by every coding agent on your machine: Claude Code, Codex,<br>
Grok Build (formerly Cursor), Gemini CLI, Copilot, Kiro, Devin, Qwen Code, Factory Droid and OpenCode.<br>
Open a new session, say "continue", and the agent already knows where you left off.
</p>

<p align="center">
  <a href="https://crag.sh">Website</a> &nbsp;·&nbsp;
  <a href="#install">Install</a> &nbsp;·&nbsp;
  <a href="#results">Results</a> &nbsp;·&nbsp;
  <a href="./bench">Run the tests yourself</a>
</p>

<p align="center">
  <a href="./assets/demo.mp4"><img src="./assets/demo.gif" width="100%" alt="One preference told to Claude Code once; Codex and Gemini CLI already know it in their next sessions."></a>
</p>

<br>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/results-dark.svg">
    <img src="./assets/results-light.svg" width="760" alt="After a break, how often the agent already knew where you left off: crag 51%, Mem0 34%, Letta 24%, LangMem 21%, agentmemory 21%, no memory 13%.">
  </picture>
</p>

<p align="center"><sub>We replayed 72 days of real coding work into every memory. Then we checked 270 times whether the agent knew where you left off after a break. A judge graded each answer without knowing which memory gave it. Dashed bars are estimates. <a href="#results">How it was run.</a></sub></p>

## Install

```bash
curl -fsSL https://crag.sh/install.sh | sh     # macOS, Linux, FreeBSD
irm https://crag.sh/install.ps1 | iex          # Windows
```

One file, with nothing to install or download beside it. It works
offline from the first second. On Linux the same file runs on
every distribution, on x64, ARM64, ARMv7 and RISC-V; Windows and macOS have it
for both of their processors.

crag finds the agents on your machine and connects each one. Nothing runs in the
background: crag starts when an agent needs it and ends when it has answered.
Then just work. `crag uninstall` takes it out again, leaves your settings files
as they were before it, and keeps your memory file.

To connect or detach only some agents, name them: `crag init --agent opencode`,
`crag uninstall --agent codex,kiro`. Every other agent is left as it is.
`crag agents` lists the names.

### The sessions you already have

Your agents kept their sessions before crag was there. `crag init` counts them
(for example "214 sessions of Claude Code, 37 of Codex and 12 of Kiro, going
back to March 2026") and asks once whether to bring them in. Every agent crag connects
is covered: Claude Code, Codex, both programs of Grok Build, GitHub Copilot (VS
Code and the command line), Gemini CLI, Devin, OpenCode, Kiro, Qwen Code and
Factory Droid. The answer is kept per agent: one you add later is asked about then.

- Each prompt, reply and tool result goes in at the time it happened, with the
  same replacing of passwords and keys as live recording.
- It only reads your agents' files. Nothing is sent anywhere.
- What came in is found by its words at once, and by meaning over the next
  hours: that part runs slowly on purpose, to keep your machine cool.
- You can work while it runs, and stop it: `crag import` carries on where it
  stopped, and running it again adds only what is new.
- `crag import --undo` takes the whole import back. `crag import --dry-run`
  says what is there and brings in nothing.
- What it cannot read it names, with the reason: Copilot's chats in JetBrains
  and its command line's sessions from before October 2025, what Gemini CLI
  saved with `/chat save`, and the encrypted chats of the old Windsurf Cascade.

A script answers beforehand with `crag init --import` or `crag init
--no-import`. Without either, and with nobody at the terminal, nothing is
brought in and the question stays open. `crag answer` asks it again.

### The first notes

At the start there are no notes. If you want some from the work you did before,
ask for them: say "Run crag first-notes and do what it says" in the tool. It reads
its own recent sessions once and writes them. crag does not bring this up by itself.

- Nothing is read before you say yes. The question says how many sessions it is
  about, how many tokens it takes and where the text goes. crag does not know what
  your plan or key costs.
- Each tool reads only its own sessions and sends them to the model you have set
  in it. Another tool may read them only after you say so at a terminal.
- crag calls no model. The agent you asked does it, in its own shell.
- The agent gets short pieces of what you typed. Of a session that took in nothing
  from outside it also gets pieces of the answers and the commands that ran often.
  Only Claude Code and Codex keep a record that can show that, so the others get
  your words alone. Files, web pages and long or pasted texts are left out, and
  passwords and keys crag knows by their form are blacked out.
- A note that tells later agents to do something is refused unless you typed it.
- Kiro and Devin do not say their name where they run commands. For them you type
  the yes yourself: `crag first-notes --agent kiro`, in a terminal.
- Every note says when it was written and which session it is from.
  `crag first-notes` lists them, `crag first-notes show` shows them whole, and
  `crag first-notes undo` takes them all back.
- Stopped half way, the same words go on from there. No session is read twice.

`crag init` asks whether crag may send usage counts, and shows you a whole
report before you answer: hook speed, errors, how many notes reached your
agents. Only a yes turns them on. One report a day at most, never with a prompt,
a note, code, or a file or project name in it. `crag telemetry status` prints
your answer and the next report, and `crag telemetry off` stops every report
from this machine.

Some work is nobody's business. `crag keep-out add <folder>` keeps crag out of a
folder and everything in it: nothing there is recorded, and no agent gets notes
there. With `--repo` a repository says so itself, on every computer that has it.
`crag pause 2h` stops crag for a while, and `crag forget last` erases the last
session from the tables, the search index and the file. Notes stay until you say
otherwise: `--notes` erases them too, and `crag forget note <number>` erases one.
`crag status` shows what crag leaves alone.

An account is optional. `crag login` links the machine to a free crag.sh
account, whose page lists your machines and says when an update is out. With
usage counts on, they go to your account, and its page shows how crag is doing
for you. Your notes stay on the machine, unless you share a core with your other
computers or your team: then its notes are sealed here first, and the server
cannot read them. Sessions are never shared.

## What it does

- **Picks up where you left off.** crag keeps what every session saw and said.
  The first prompt of a new session gets where the last one stopped: your last
  words, what the agent was doing, and the notes that matter. No saving needed.
- **Every agent shares it.** A note Claude Code saves is there for Codex,
  Grok Build and the rest, in every project, with the nearest project first.
- **It arrives before the agent asks.** crag runs in each agent's own hooks and
  puts what matters next to your prompt, and next to a file when the agent
  opens one that a note is about.
- **The newest note wins.** An agent names what a note is about, such as
  `deploy.port`. Save a new note on the same subject and every agent gets the
  new value, with the old one shown under it, dated.
- **Stored on your machine, no paid AI calls to remember.** One binary, one SQLite file,
  local search by a note's words and by those a question about it would use.
  Remembering costs nothing per note.

## Works with

Ten tools. Cursor is one of them under its new name, Grok Build, which it has
had since 30 November 2026. The desktop app and the CLI of that name keep their
settings in different places, so each has a row.

| | Notes with your prompt | Notes when a file opens | Save and recall |
|---|:---:|:---:|:---:|
| Claude Code | ✓ | ✓ | ✓ |
| Codex | ✓ | ✓ | ✓ |
| Gemini CLI | ✓ | ✓ | ✓ |
| Kiro | ✓ | ✓ | ✓ |
| Devin (Windsurf) | ✓ | ✓ | ✓ |
| Qwen Code | ✓ | ✓ | ✓ |
| Factory Droid | ✓ | ✓ | ✓ |
| OpenCode (1.3.4 or newer, 2.x, desktop app) | ✓ | ✓ | ✓ |
| GitHub Copilot | ✓ | ✓ | ✓ |
| Grok Build desktop app (formerly Cursor) | | ✓ | ✓ |
| Grok Build CLI | | ✓ | ✓ |

The Grok Build desktop app, Kiro and Devin run no session before you sign in, so
our tests have not seen a model of theirs read a note: for those three the first
two columns rest on their documentation. The others were run, against a scripted
model.

The maker of Grok Build still ships two older programs that it calls legacy: the
Cursor CLI (`cursor-agent`), which runs no session before you sign in either, and
Grok CLI 1.x. crag connects to both. When one of them has become the new CLI,
run `crag init` again.

## Ask me first

Mark the decisions that matter. crag tells agents to ask you first, and the pull request
waits for you.

Say it to your agent. "Prices include tax. Ask me first before anyone changes this." From
then on every agent on your team reads this beside the note, with the name you have in the
core your team shares.

> Emily Carter asked to be asked before this changes (2026-12-22).

A pull request that changes a file the note is about says the same, and asks her for a
review. It passes once she approves it or no longer asks.

> **Ask Emily Carter first**
>
> Emily Carter asked to be asked before this changes. This pull request changes
> `src/checkout/total.ts`.
>
> Prices include tax. Don't add it at checkout.

Every other note about those files is there too, folded away, and holds nothing up. An
agent cannot mark anything by itself. You have to type "ask me first", and "stop asking me
first" to end it. crag never says that a change is wrong, and no AI
reads your pull request.

The check is a GitHub Action and needs a core your team shares. The merge button waits once
you require the check, and an administrator can still merge. A pull request opened under
your own name does not wait for you, also when your agent opened it.

```bash
crag ask-first                          # what you want to be asked about
crag check                              # what a pull request from here would wait for
crag check setup --core acme/backend    # get this repository ready, and see what is left to do
crag check --page                       # every note about these files, as a page to open
```

The guide is in [`check/`](./check/README.md).

## Results

### Real coding work, graded blind

We replayed 72 days of one developer's real Claude Code sessions (46,463 prompts,
tool calls and replies) into each memory through its own intake: its own hooks
or its own add call, unchanged. We picked 270 times the developer came back to
work after a break, and stopped the replay just before each one, so no memory
could see ahead.

Each time, the same model (Claude Haiku 5.5) wrote the agent's first reply
from each memory's context, and once with no memory. A judge (Claude Sonnet
5.5) saw the replies shuffled and unlabelled and scored each against what
really happened next.

| | Knew where you left off | Got the facts wrong | Paid to remember |
|---|---:|---:|---:|
| **crag** | **51%** | 14% | **$0** |
| crag, day one (no saved notes) | 46% | 7% | $0 |
| Mem0 | 34% | 31% | $12.18 |
| Letta | 24% | 43% | $0 |
| LangMem | 21% | 41% | $4.31 |
| agentmemory (169 of 270, stopped for time) | 21% | 20% | $0 |
| No memory | 13% | 10% | |

Head to head on the same question, crag's reply was graded higher than Mem0's
129 times and lower 68 times. Against Letta it was 150 to 42, LangMem 147 to
50, agentmemory 80 to 29 and no memory 129 to 51 (sign test p < 0.0001 for
each). The order holds when the judge never sees the real agent's reply (that
reply was written with crag running), on the questions that need memory, and
on the busiest days.

claude-mem (stopped for cost after 17 of the 270, about $90 projected), Zep and
ai-memory (too costly to run here, scored in an earlier test) are estimated:
about 29%, 27% and 36%. Supermemory's self-hosted server never processed the
history.

### Standard tests

| | crag | Published, for comparison |
|---|---:|---|
| LongMemEval_S, 500 questions | **95.4%** answered by Claude Sonnet 5.5; 88.6% by Claude Haiku 5.5. Graded by LongMemEval's own judge (gpt-4o) | Synap 95.6 (Gemini 3.8 Flash, gpt-4o judge; 95.0 when we grade its published answers with the same script as crag's), Mastra 94.9 (gpt-5-mini, gpt-4o), Hindsight 94.6 (Gemini 3.1 Pro, graded by Gemini 2.5 Flash-Lite with its own prompts), Mem0 94.4 (gpt-5 answering and grading with its own prompt), Supermemory 94.0 (Claude Sonnet 5.5, gpt-4o), Honcho 90.4 (Claude Haiku 4.5, gpt-4o), Zep 90.2 (gpt-5.4 answering and grading); every note crag saved pasted in 72.2 |
| LoCoMo, 1,540 questions | **94.7%** answered by Claude Sonnet 5.5; 91.4% by Claude Haiku 5.5. Graded by the Mem0 paper's judge (gpt-4o-mini) | Synap 93.2 (gpt-5-mini answering and grading), Supermemory 93.0 (Claude Sonnet 5.5, gpt-4o-mini), Mem0 92.5 (gpt-5, its own judge), Hindsight 92.0 (models not stated), Backboard 90.0 (Gemini 2.5 Pro, GPT-4.1 judge), Honcho 89.9 (Claude Haiku 4.5, gpt-4o-mini), Zep 75.1, Letta 74.0, LangMem 58.1; the whole chat pasted into Haiku 5.5 90.3 |
| BEAM 100K, 400 questions | **76.5** answered by Claude Sonnet 5.5; 71.5 by Claude Haiku 5.5. Graded by OmniMemEval's BEAM judge (gpt-4o-mini) | Maasv 76.4, Counterparts 75.9, AI-Memory-Book 75.9, Excellent 75.9, ThreadAtlas 73.1, cachly 73.0, Mem0 70.4, Hindsight 70.2, Letta 69.2, Zep 68.7, MemOS 66.9, Supermemory 66.0, all OmniMemEval runs on the same judge |
| Search, right note in the top 20 of 233 real prompts | 55.7% | agentmemory 35.6%, ai-memory 33.0%, Zep 22.6%, Mem0 21.5% |

The results on this page were measured with crag 1.0, which searched with an
embedding model. crag has replaced it since; on the scoreboard in
[`bench/perf`](./bench/perf) the new search finds the right note at least as often,
and these tests have not been run again.

Claude Haiku 5.5 writes crag's notes in every run; the model named answers
from what crag recalls (about 23,000 characters per question). Each benchmark's
own judge grades, prompts verbatim: LongMemEval's script on gpt-4o, the Mem0
paper's prompt on gpt-4o-mini. LongMemEval_S is answered with the answer
prompt OmniMemEval publishes; with crag's own answer prompt it is 93.8% on
Sonnet and 85.6% on Haiku. Every other score is as its maker published it,
with the models it names; only Supermemory and Honcho used LongMemEval's own
judge. Re-grades have scored some of them lower (Mem0 91.0 on LongMemEval;
Backboard 22.4 on LoCoMo; Synap 95.0 on LongMemEval, graded by us from its
published answers). crag hands the answerer about 6,000 tokens per question;
Synap about 11,000, its 4,900-token answer prompt included. Every script, and how each rival was set up,
is in [`bench/`](./bench). The replay's numbers are in
[`bench/ab/results.json`](./bench/ab/results.json); the standard tests' scripts
and scores are in [`bench/standard/`](./bench/standard).

### Run it on your own sessions

The blind test runs on your own Claude Code history: see
[`bench/ab`](./bench/ab). Your transcripts stay on your machine; only the
answering and grading calls go to the model you choose.

<details>
<summary><b>For developers</b></summary>

<br>

**The two tools an agent gets:**

- `save(story, headline, subject, files?, refs?, project?)` keeps one note.
  `headline` is one line saying what it decides; `subject` is a short stable
  key, and the newest note on a subject is its current value. `files` are
  paths from the repository root; crag says later what git did to each.
  `refs` declares that a note replaces or builds on another. A save is refused
  only for a missing or malformed field.
- `recall(query?, source_id?, project?, limit?)` searches every project's
  notes and everything sessions saw, nearest folder first. `source_id` opens
  one note whole.

```text
crag init | uninstall          set up or remove crag on this machine
  [--agent <name>]...          only for the agents named, e.g. --agent opencode
  [--import | --no-import]     bring in earlier sessions, or don't, without asking
crag answer                    whether to bring in earlier sessions, asked again
crag first-notes [show | undo] the first notes, from your own earlier sessions
crag import                    bring in the sessions your agents kept before crag
  [--dry-run | --list]         say what is there; list the imports made
  [--undo [<n>]]               take one back whole
crag agents                    every agent crag supports and what it gets
crag status                    what the memory holds, and what crag leaves alone
crag keep-out                  the folders crag leaves alone
  add | remove <folder>        change them; add --repo writes .crag/keep-out
  reset                        start over when crag cannot read its list
crag pause [30m|2h|1d]         record nothing for a while, or until crag resume
crag forget                    the last sessions on record
  last | session <number>      erase one
  | folder <folder>            erase everything about a folder; --notes its notes too
  | note <number>              erase one note
crag login | logout | whoami   link this machine to a crag.sh account (optional)
crag telemetry                 your answer on usage counts, and the next report
  on | off | show              change it, or print what a report holds
crag connect <agent>           print the config for one agent
crag core                      named memories, sharing them, and who wrote what
crag ask-first                 what you want to be asked about before it changes
crag check                     the notes about the files a change touches
crag index                     read and pack everything now, instead of a little at a time
crag unpack <file>             a copy of the ledger that crag 1.0 can open
crag mcp | hook                what the agent attachments run
```

Rust, one static binary, SQLite, and an encoder of 2.5 MB inside it that reads each
note once, when it is saved. No model runs when an agent asks. Release binaries are
signed (Sigstore) and carry build attestations. The gate every change passes is
in [`CONTRIBUTING.md`](./CONTRIBUTING.md); the layout is in
[`AGENTS.md`](./AGENTS.md); what crag keeps and how it is protected is in
[`SECURITY.md`](./SECURITY.md).

</details>

---

<p align="center">Fair Source (<a href="./LICENSE">FSL-1.1-ALv2</a>): free to use, read and modify, including at work. You can't sell it as a competing product. Each version becomes Apache 2.0 after two years.<br>Built by <a href="https://github.com/WhitehatD">Alexandru Cioc</a> · <a href="https://crag.sh">crag.sh</a></p>
