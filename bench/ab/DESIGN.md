# The blind test: design

One question: when a developer comes back to their work, which memory gives the agent
what it needs? Every system is measured the same way, from the same raw material, through
its own normal use.

## Rules

1. **One input for all.** The developer's own agent transcripts, replayed in time order as
   events: `prompt`, `reply`, `tool_call` (name, input, output). Tool outputs are cut to
   the same length for every system. Nothing else is given to any system: no notes
   prepared by crag, no hand-built records.
2. **Each system learns through its own intake.** An adapter passes each event to the
   system the way the system's own integration would. A system whose integration takes
   only the conversation gets only `prompt` and `reply`; one that watches tool calls gets
   those too. crag gets what its hooks record, including the agent's own `save` calls,
   which are ordinary tool calls in the transcript, visible to every system.
3. **No future.** The replay stops at each test prompt before that prompt is ingested and
   asks every system for context. Nothing later has been ingested yet, so nothing needs
   filtering or rewinding.
4. **Each system answers as it would be used.** `context(prompt, folder)` returns the text
   the system would put in front of the agent at that moment: its own injected block if it
   has hooks (crag, claude-mem), its own search over the prompt if it is a library (Mem0,
   Zep, Letta, LangMem, Supermemory, the others).
5. **Same answer, same grader.** The same model writes the agent's opening reply from each
   context, every context cut to the same length. A grader that sees the replies shuffled
   and unlabelled scores each from 1 to 5 against what really happened next.
6. **Test prompts.** The first prompt of every session and every prompt after a break of an
   hour or more.
7. **Published with every variant.** Reshuffled order, a second grader, and the grader shown
   only the developer's next message (because the real sessions ran with crag, the real
   agent reply was shaped by crag's memory).

## The adapter

```python
class Adapter:
    name: str
    takes: set[str]          # which event kinds its own integration receives
    def ingest(self, event): ...            # one event, in time order, with its timestamp
    def context(self, prompt, folder) -> str: ...
```

Every system's model calls (extraction, summaries) use the same model, Claude Haiku 5.5,
and the same embedder where the system lets it be chosen, bge-small. What each one costs to
ingest the history is reported beside its score.

## How each system takes the history in

Two runs, as the systems are used: **day one** (only what the system captures by itself from the
sessions) and **after use** (that, plus the notes the agents chose to save, given to each system
through its own write call). The agents' saves are the `save` tool calls in the transcripts; their
text goes to every system that has a way to write a memory, so no system gets notes the others lack.

| System | Its own intake | Day one | After use | Context at a test prompt |
|---|---|---|---|---|
| crag | hooks: prompts, replies, tool calls | hooks | + `save` | its prompt hook's block |
| claude-mem | hooks: an observer model reads every tool call | observer | + `save_memory` | its session-start block |
| agentmemory | hooks: tool calls as observations | hooks | + `memory_save` | its context for the session |
| Mem0 | `add` of each turn's messages, model extraction | turns | + `add` of the note | `search(prompt)` |
| LangMem | memory manager over each turn, model extraction | turns | + the note | store search |
| Supermemory | a document per turn, its memory mode | turns | + document | `search(prompt)` |
| Letta | archival memory | turns | + `archival_memory_insert` | archival search |
| ai-memory, agentmem, basic-memory | only what an agent writes | nothing (scores as no memory) | the notes | their search |

A turn is the developer's prompt and the agent's reply to it. Every context is cut to the same
number of characters, AB_CONTEXT_CHARS (default 6000), for every system.

Zep (Graphiti) is not replayed: its extraction made about 0.6 model calls per event in a trial (a
projected $25-55 for the history), and in the earlier run where every tool searched the same notes
it scored 2.11 of 5, barely above no memory (2.00). Its number is reported from that run, labelled.

---

# The same test inside Claude Code

Written on 22 December 2026, before any session of it was run. The code is in [`cc/`](./cc), every
choice is in [`cc/bench.toml`](./cc/bench.toml), and nothing below may change once `run.py` has written its
seal. Results are published whichever way they fall.

The test above hands one model a block of text and asks for one reply. The agent cannot look anything up, so
neither crag's `recall` nor any rival's search is tested, and it cannot open a file. This test asks the
question again where people meet it: **a developer opens Claude Code and types a message. With each memory
installed, does the agent know where the work stands, and how many tokens did it take?**

## One return

1. **The machine as it was.** The project's folder is rebuilt from the commit that was checked out at that moment
   (git's reflog knows it), on that branch, with no later commit and no remote. One change of path is applied to
   the whole history, for every memory: the real drive and home folder become stand-in ones. No session can
   open a real project or today's files.
2. **The memory as it was.** The history is played forwards through the hooks the memory installed itself, with the
   payloads and the transcript file Claude Code would give it. Before the test prompt goes in, the store is copied.
   Every session runs on its own copy.
3. **The normal program.** Claude Code is started in a pseudo-terminal, the interactive program and never `-p`,
   with its default model and effort, a private home folder and none of the owner's settings, hooks,
   skills or servers. The prompt is typed key by key; a paste reaches the model marked as pasted.
4. **The agent decides.** It has Read, Glob, Grep, read-only git commands, and whatever the memory installs. Tool
   search is on, as for any user. One line is added to the system prompt, the same for all: the date, and that the
   session is read-only. It says nothing about memory and does not ask where the work stands.
5. **The turn ends** when Claude Code says so. The reply is what follows the last tool call.

## Arms

| Arm | What it is |
|---|---|
| no memory | Claude Code with its built-in memory off; the project's own instructions are there |
| each memory | installed as its documentation says, with its tools, skills and instruction text. This is what a user gets, and the only arm that may be shown |
| crag, handed only | its hooks without its tools and without its instruction text. No user has this. It shows where the result comes from, and stays out of every headline |
| one reply | the December method on the same returns, with today's versions |

In: crag, claude-mem, agentmemory, ai-memory, basic-memory. All four rivals have a Claude Code integration that runs
on the developer's own machine. A documented feature that helps a rival is switched on even when its default is off
(agentmemory's context injection). Telemetry, cloud sync and self-update are off.

Not in, and said wherever the table is shown:

- **Mem0** and **Supermemory**: as shipped, their plugins send the sessions to their own servers. Mem0 was December's
  closest rival, so nothing is published without either its plugin on a self-hosted server or a row marked "our
  wiring, not their product".
- **Letta**: its plugin needs a local Letta server with an API key of its own.
- **LangMem, Zep**: no Claude Code integration to install. They get no row, not a zero, and no estimate.

## Rules

1. **Nothing written later.** A saved note carries only what was written that day. Without a headline it gets its own
   first line; without a subject, one nobody else has, so no note replaces another unless an agent said so.
2. **crag's own calls leave the history, for everyone.** With another memory installed they would not exist. The notes
   the agents saved stay, and reach every memory through its own way of writing one.
3. **No limit that favours one design.** 40 tool calls of any kind, 6 minutes, nothing cut to a length.
4. **Ten seconds for every memory to be ready**, then the prompt is typed. What is late counts against it, and is counted.
5. **Whose failure it is.** If the harness, the terminal or the usage limit failed, the session is void and is run once
   more; void twice, and its return is not scored for any arm. If the memory failed, its user would have met that: it counts.
6. **A memory must know what day it is.** If what it delivers carries the date of the replay, its clock is wrong. It is
   fixed or listed as not run, never scored.
7. **Whole returns only.** All arms of a return run together, in shuffled order, or the return is not scored.
8. **One set of programs.** A seal records the programs, versions, settings, returns and seed. A changed one is refused.
9. **Work on crag itself is left out.**

## What is measured

**Did it know where the work stood.** December's 1 to 5 scale, word for word. Right is 3 or more, misled is 1, and the two are
always shown together. Each reply is graded alone, after the names of the memories, their tools and their note
numbers are taken out. The reference that decides is **what the real tools were asked and returned, and the
operator's next message**, without the real agent's words, because those were written with crag running. December's
reference and the next message alone are reported beside it. A lead counts only if it holds under all three.

**What it took.** From Claude Code's own record of the session:

- tokens in the first request beyond the same return with no memory: what the memory adds before the agent does anything;
- new tokens: each counted once, when it first enters the conversation. Two identical trial sessions cost $0.34 and $0.06
  because the second found the first one's cache; they had 41,420 and 41,294 new tokens. So this is the main count, and
  dollars follow one fixed rule for every arm;
- tokens read again, tokens written, tool calls, calls to the memory, seconds.

**What it takes the rest of the day.** A memory that speaks at every prompt and every file looks cheap in a test of one
prompt. Playing the history already shows what each would have handed over on every past prompt, so that is counted too.

**What it took to learn the history.** Its own row, never folded into a return: time, disk, model calls, and **the notes the
developer's own agent wrote**. crag makes no model calls, but its notes are not free: December's history holds 1,089 saves with
1.9 million characters, about 470,000 tokens of the most expensive model in the room. Say "no extra model calls", not "$0".

**No single figure on the site.** Right, misled and tokens added, side by side with their ranges. Tokens per extra right return
stays in the results file, and is left out when the gain could be nothing.

Ranges come from redrawing whole days.

## The pilot, and what may be published

A pilot of 30 returns checks the harness and gives the cost of the full run. It is drawn by a fixed seed from the first
weeks of the old history. **It never ranks memories and is never published**; `report.py` refuses to.

The headline must come from returns made **after** the crag build is frozen. Days since 2 December are not unseen: the
release build's ranking is being fitted on them. Of December's 270 returns, 149 can be run this way (84 were not in a
repository, 30 were work on crag, 7 could not be typed or placed), so about half of a developer's returns count. Until
there are about 150, every number says "on days crag was tuned on".

Afterwards the site could say: on one developer's work, done with crag installed, the agent in Claude Code knew
where things stood X times in 100 with crag and Y with each memory that runs locally. It could not say memories
compare that way in general. That needs someone whose history never had crag.

## What the review of this design changed

Two designs were written and then attacked. Every objection, and what became of it:

| Objection | Answer |
|---|---|
| Days since 2 December are being tuned on | Accepted: only returns after the freeze carry the headline |
| December's Mem0 had the wrong clock and a missing part | Accepted: its old contexts are never set beside a new crag; footnote below |
| No files, plus a hint about "where the work stands" | Accepted: files are on in every arm, and the hint is gone |
| crag's cost of remembering left out the agent's own notes | Accepted: counted and charged |
| Switching tool search off punishes memories with many tools | Accepted: it stays on |
| A call limit taken from crag's own habits | Accepted: 40 calls of any kind |
| A one-prompt test hides what hooks add all day | Accepted: counted over the whole history |
| Dollars depend on which arm ran first | Accepted: new tokens, and one fixed rule for dollars |
| Intake divided over the returns makes rivals look absurd | Accepted: its own row |
| One combined figure | Accepted: not on the site |
| No reference free of crag's influence, or chosen afterwards | Accepted: named above, before the run |
| Headlines written later, or by a model that sees the subjects | Accepted: rule 1 |
| A leak check would void a rival whose clock cannot be set | Accepted: rule 6 comes first |
| Default settings switch agentmemory's main feature off | Accepted: on |
| "Handed" is nobody's product | Accepted: diagnosis only, for crag only. The text removed is its whole instruction block |
| A pilot on the newest returns is tuning on the test | Accepted: old returns only |
| The closest rival may vanish | Accepted: no publication without a Mem0 row |
| Libraries were denied folder, dates and length | Accepted for any row we wire ourselves; none is in the pilot |
| "No memory" shuts out project instructions | Accepted: they are back, without what they say about crag |
| The history was made with crag | Accepted as a limit. A second run without the saved notes belongs beside the headline |
| Two rules for a slow start | Accepted: rule 4, with 10 seconds, about what a person waits, not the 30 suggested |
| The owner as the human check | Accepted, after the names are taken out |
| Publication depending on the result | Accepted: promised above |
| Keep a run without files as a diagnosis | **Rejected**: the one-reply arm already is that, with far less work |

## What remains weak

- One developer, one machine, one way of working, and a history lived with crag.
- Work that was not committed is missing from the rebuilt folder. That hurts a memory that is right about it.
- The agent is told the date of the return but Claude Code also shows it today's.
- Project instructions reach the agent as the user's own instructions, because project settings are shut out so that no old
  project hook can run.
- Sign-in uses a variable Claude Code does not document. A sign-in of its own for the test avoids it.
- The harness is written by crag's author. The plan first, each rival's own hooks and this code in the open help.
  Someone else running it on their own sessions would settle it.

**Not built yet:** the run without saved notes, a plain keyword search as a free baseline, a row for Mem0.
**Not proven yet:** any real session through this code, and every rival's install, clock and store. `run.py --shakedown` is
the first step.

## What to know about December's numbers

- **Mem0 ran with the wrong date.** It was given no clock, so it stored the day of the replay: 262 of its 270 contexts hold a
  date later than the prompt, against 5 of crag's. Its keyword part was also not installed (spaCy). Whether this cost it
  points is not known.
- **crag's notes had headlines and subjects written later** for 762 of its 855 saves. No other memory was given them.
- **The replay ran on a rented server**, and the sessions were copied there. The rerun stays on the developer's machine.
- crag has changed since.
