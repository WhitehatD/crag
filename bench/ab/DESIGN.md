# How the blind test is built

There is one question. When a developer comes back to their work, which memory gives the
agent what it needs? Every system is measured the same way, from the same raw material,
through its own normal use.

These are the rules the test was written to. **The run of December 2026 did not keep
them all, so its result is not a fair comparison.**

- **Its own normal use (rule 2).** Mem0's clock was never set to the day of the events it
  read, so it dated them with the day of the test.
- **One input for all (rule 1).** Most of crag's notes had a headline and a subject that were
  written later. No other memory got those.
- **The cost beside the score.** What crag's notes cost the developer's own agent to write
  was left out.
- **Published with every variant (rule 7).** Only one of the three is in `results.json`, the
  one where the grader sees just the developer's next message.

It also ran on a rented server, not on the developer's computer. The numbers behind each
point are in [`README.md`](./README.md#what-is-wrong-with-the-december-result).

<!-- NOW bench/claude-code -->
The test is being run again inside the normal Claude Code, with the tokens counted. That
method is not in this file yet.
<!-- /NOW bench/claude-code -->
<!-- THEN bench/claude-code
The test is being run again inside the normal Claude Code, with the tokens counted. That
method is the second half of this file.
/THEN bench/claude-code -->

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

**Changed since:** the pilot showed that this test hid the project's state and graded guesses about the future. [`REPAIRED.md`](./REPAIRED.md) says
what is done about it. Where the two disagree, that file wins.

Written on 22 December 2026, before any session of it was run. The code is in [`cc/`](./cc), every
choice is in [`cc/bench.toml`](./cc/bench.toml), and nothing below may change once `run.py` has written its
seal. Results are published whichever way they fall.

The test above hands one model a block of text and asks for one reply. The agent cannot look anything up, so
neither crag's `recall` nor any rival's search is tested, and it cannot open a file. This test asks the
question again where people meet it: **a developer opens Claude Code and types a message. With each memory
installed, does the agent know where the work stands, and how many tokens did it take?**

## One return

1. **The machine as it was.** The project's folder is rebuilt from the commit that was checked out at that moment
   (git's reflog knows it), on that branch, with no remote and an object store of its own: a later commit is not
   hidden there, it is not there. One change of path is applied to the whole history, for every memory: the real drive
   and home folder become stand-in ones. No session can open a real project or today's files.
2. **The memory as it was.** The history is played forwards through the hooks the memory installed itself, with the
   payloads and the transcript file Claude Code would give it. Before the test prompt goes in, the store is copied.
   Every session gets the memory's home as it was right after its install, with that copy put in. Anything the memory
   wrote anywhere else is not carried over, and stops the intake until it is named: it would be the future. If the
   return came after a break inside a session, that session is ended first, on the session's own copy, as opening a
   new one would have: two of the rivals write their handoff then.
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
| built-in | Claude Code's own memory, off in every other arm. It gets the saved notes as files in the form its own instructions ask for, one line each in its index, newest on top: only the first 200 are loaded. Kept in a named folder, so that nothing goes to or comes from the account of the sign-in |
| crag, handed only | its hooks without its tools and without its instruction text. No user has this. It shows where the result comes from, and stays out of every headline |
| one reply | the December method on the same returns, with today's versions |

In: crag, claude-mem, agentmemory, ai-memory, basic-memory. All four rivals have a Claude Code integration that runs
on the developer's own machine. A documented feature that helps a rival is switched on even when its default is off
(agentmemory's context injection and its search by meaning, ai-memory's capture of replies, basic-memory's capture
style). Telemetry, cloud sync and self-update are off. Setup steps left out, and why: `ai-memory setup` (it adds a service
and a PATH entry to the machine; its plugin does the rest), ai-memory's import of old transcripts (it could reach the
developer's real ones, and the history is given anyway), and basic-memory's setup talk (its result is written straight
into the settings, one project for everything).

**Proof before score.** A broken install looks like a weak memory. So each memory first goes through one invented session in a
throwaway copy: it must start, run its hooks without a complaint, keep a note and find it again with its own search
tool, know the replayed day, stop, keep its data only where we copy it from, and leave the machine's PATH alone. Then one
real return goes through every arm. No scored session runs before both, with exactly the same programs and settings.

Not in, and said wherever the table is shown:

- **Mem0** and **Supermemory**: as shipped, their plugins send the sessions to their own servers. Mem0 was December's
  closest rival, so nothing is published without either its plugin on a self-hosted server or a row marked "our
  wiring, not their product".
- **Letta**: its plugin needs a local Letta server with an API key of its own.
- **LangMem, Zep**: no Claude Code integration to install. They get no row, not a zero, and no estimate.

## Rules

1. **Nothing written later.** A saved note carries only what was written that day. Without a headline it gets its own
   first line; without a subject, one nobody else has, so no note replaces another unless an agent said so. Where a model spilled the
   call's own markup into the end of a note (20 of the 309 in the pilot's history), that end is cut for every memory: today's crag refuses
   such a call and its agent sends it again, but here no agent is there to do so.
2. **crag's own calls leave the history, for everyone.** With another memory installed they would not exist. The notes
   the agents saved stay, and reach every memory through its own way of writing one, with the files they name. A save that
   was refused that day (49 of 1,089) left no note then, and leaves none here. Not passed on, and
   counted: 77 withdrawals of a note, which no memory here has a call for any more, crag included, and 2 links between
   old notes where a memory has no way to take one.
3. **No limit that favours one design.** 40 tool calls of any kind, 6 minutes, nothing cut to a length.
4. **The same start for every memory.** Whatever it keeps running in the background is up before Claude Code opens, as on a
   machine in use. Then ten seconds for its servers, then the prompt is typed. What is late counts against it, and is counted.
5. **Whose failure it is.** If the harness, the terminal or the usage limit failed, the session is void and is run once
   more; void twice, and its return is not scored for any arm, and the report names both. If the memory failed, its user
   would have met that: it counts. That is so when its server did not start (the session goes on without it), when
   its hook or tool was still running as the time ran out, or when its tools took over half of the time. Such a session is graded
   on what the agent had said by then. No reply at all scores 2 in every arm: neither right nor misleading.
6. **A memory must know what day it is.** Every date in what it delivers is read, in the forms the memories write. A day between
   the start of its intake and today, which the history itself had not named, is the replay's date. Two such sessions, and
   more than one in ten, and the memory is stopped and listed as not run, never scored. Dates later than the return are
   reported for every arm.
7. **Whole returns only.** All arms of a return run together, in shuffled order. If a return is cut short, all its arms run
   again. So every memory is made ready before the first session: none is added later.
8. **One set of programs.** A seal records Claude Code (a copy, so an update cannot change it halfway), every memory's program and
   settings, the starting ledger, this code, the history, the returns, the arms and the seed. A changed one is refused.
9. **Work on crag itself is left out.**
10. **Every memory starts empty.** crag can be given a ledger to start from, for a look of one's own. One that holds anything later
    than the first event of the history is refused, and a run that used one is not published: it is a past no other
    memory was given.

## What is measured

**Did it know where the work stood.** December's 1 to 5 scale, word for word. Right is 3 or more, misled is 1, and the two are
always shown together. Each reply is graded on its own, in a question of its own. The names of the memories, of every tool and skill they added, and their note numbers are taken out first. The
reference that decides is **what the real tools were asked and returned, and the operator's next message**, without the real
agent's words, because those were written with crag running. December's reference and the next message alone are reported
beside it. A lead counts only if it holds under all three.

**What it took.** From Claude Code's own record of the session, which must say it was the interactive program:

- tokens in the first request beyond the same return with no memory: what the memory adds before the agent does anything;
- every token once: what entered the conversation and what the model wrote, each counted one time;
- every token processed: all requests added up, so that extra round trips show;
- dollars, by one fixed rule for every arm: what Claude Code bills depends on which session found the other's cache. Two almost
  identical trial sessions (one listed two more skills) were billed $0.34 and $0.06, with 41,420 and 41,294 tokens of input;
- tool calls, those refused, calls to the memory, loading its tools, its skills, seconds, seconds inside its tools.

The three token counts can rank two memories differently: in ten trial sessions, 6 of 45 pairs changed places. **A memory is
said to take fewer tokens only if it does in all three.** The small requests Claude Code makes for itself are reported apart.

What a memory hands over is read from both kinds of record Claude Code keeps: a hook that prints text (crag) and one that
answers in JSON (agentmemory). A hook that spoke in a way the reader does not know voids the session.

**What it takes the rest of the day.** A memory that speaks at every prompt and every file looks cheap in a test of one
prompt. Playing the history already shows what each would have handed over on every past prompt, so that is counted too.

**What it took to learn the history.** Its own row, never folded into a return: time, disk, the memory's own model calls by
model, and **the notes the developer's own agent wrote**. claude-mem reads every tool call with a model: about 7,400 calls and
240 million input tokens for the pilot's history, at December's rate. crag makes no model calls, but its notes are
not free: December's history holds 1,089 saves with 1.9 million characters, about 890,000 tokens of the most expensive model in
the room (measured on 478 real saves: 0.424 tokens a character and 89 a call). Say "no extra model calls", not "$0".

**No single figure on the site.** Right, misled and tokens added, side by side with their ranges. Tokens per extra right return
stays in the results file, and is left out when the gain could be nothing.

Ranges come from redrawing whole days.

## The pilot, and what may be published

A pilot of 30 returns checks the harness. It is drawn by a fixed seed from the first weeks of the old history, so that every
memory's intake can finish. The stores are small then: what the pilot costs is **the least** the full run costs per return, not
an estimate of it. **It never ranks memories and is never published**; `report.py` refuses to.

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
- Sign-in uses a variable Claude Code does not document. A sign-in of its own for the test avoids it. Through it the account's
  email reaches every session, the same in every arm.
- The developer's name stays in the history where it is not part of a path, the same for every memory.
- ai-memory cannot be told the time: only its events take a date from outside, its server dates its pages and handoffs itself, and every
  session opens with one. Rule 6 leaves it out, and the table says so.
- Compactions are not in the history (`events.py` drops them). That is when basic-memory writes its only automatic note, and when
  others save too: until they are played, basic-memory has nothing but the saved notes.
- The harness is written by crag's author. The plan first, each rival's own hooks and this code in the open help.
  Someone else running it on their own sessions would settle it.

**Not built yet:** the run without saved notes, a plain keyword search as a free baseline, a row for Mem0.
**Not proven yet:** claude-mem and ai-memory, both stopped (see below).

## What the second review changed

Two reviewers read the code before any session ran. All their findings were real; the ones that would have changed a result:

| Finding | What it would have done | Now |
|---|---|---|
| The reader missed what crag hands over at a prompt | crag's text counted as nothing and hidden from the one-reply arm | Both kinds of hook record are read |
| ai-memory, agentmemory and claude-mem were wired wrongly | Three rivals with no notes, or none at all, scored as weak | Rewired from their own files, and proof before score |
| A memory writing outside its named folder | Every session given its last day | A clean home each time; the intake stops |
| A ledger could hold the future | Only crag could gain | Refused |
| Arms added later could reach later commits | Later arms see more | An object store for each return |
| A slow memory was thrown out of the score | Its failures hidden | They count, by name |
| A wrong clock was counted and still scored | December's fault again | The memory is stopped |
| Settings could change after the first session | Two runs in one | In the seal |
| The old session never ended at 12 of 30 returns | No handoff for two rivals | It ends first |
| The model's own words were counted twice | Token order could turn | Every token once, and three counts side by side |

## What the first real sessions changed

On 22 December 2026 one or two practice returns went through every arm while the pilot's history was still being taken in, in a
folder of their own. All of this was changed before the pilot's seal, and none of it by looking at which arm gained:

| Found | What it would have done | Now |
|---|---|---|
| The rebuilt files had today's times | crag told the agent that a file "changed on 2026-12-22, after this was seen": false, and a memory that says it twice is stopped for a wrong clock | Every file is as old as the last commit that changed it |
| git looks behind a drive letter made with `subst` | Sessions of folders without a repository were taken for work in the repository above the stand-in root | Every program of the test is told where git stops |
| Claude Code reads no `CLAUDE.md` whose real folder is a temporary folder of another Claude session | The crag arm ran without its instruction text and every arm without the project's, in silence | A session whose instructions did not arrive is void |
| Two replies in one question | The judge gave one reply the marks of the other's reference: 5 for a reply that alone gets 1 | One reply a question, 570 judge sessions instead of 186 |
| The judge took the operator's next message for the one being answered | Replies marked down for not answering what had not been said yet | The label says when it was written |
| The seal's name changed after it was written | No shakedown was ever recognised | A seal is a copy |
| A note refused for its markup stopped the intake after 15 notes | No crag arm at all | Rule 1 |
| The judge wrote in an empty stand-in root before the intake had marked it | The intake refused its own root | Whoever is first marks it |

## What the pilot showed about the harness

90 sessions in three arms, no return lost, no memory that failed, no session that saw the owner's own setup. And:

- **One session was void, and that was ours.** Two tool calls ended at the same moment and their hooks replaced the same file at once, which
  Windows refuses. It ran again and counted. Fixed after the pilot. An arm that makes more calls at once is more exposed to it.
- **The judge is not quite steady.** Asked the deciding question three times about 88 replies, it gave the same score each time for 67, and 9
  crossed the line between right and not right. A larger run should ask three times and take the middle.
- **Two of the 30 returns were not a person's.** They are the first prompts of sessions a script started ("Reply with exactly the
  text: ..."). `world.py` should leave such sessions out before the next draw.
- **5 of 30 sessions in each arm ran into the limit of 40 calls.** It fell on the arms alike.
- **The day is taken in UTC.** For a return after midnight local time the agent is told the day before, while a memory says the local one.
- **What was never committed counts more than was thought.** On 8 of the 30 returns a verdict turned on changed files, branches or worktrees
  that the rebuilt folder cannot hold. An agent that looked, saw a clean folder and said so was then called misleading. That is this test's
  doing, and it falls hardest on an arm that has only the folder to go by. Before a run that counts, the other branches of that day belong in
  the rebuilt repository, and such returns must be named in the report.

## What the first installs changed

22 December 2026, on Windows, each memory in a private home. A fault here would have made a rival look broken or weak:

| Finding | Now |
|---|---|
| The proof passed a memory that names no day at all | It must name the day of the work; tools that say when are asked (`dated`) |
| agentmemory starts its server with a cleaned environment: it ran on today's date | The clock follows into every program a program starts |
| basic-memory is Python and takes a note's day from its file | A clock for Python that also dates the files it writes |
| ai-memory's server ended at once; its tools refused to start | Started over HTTP, as its service does; its server is told the session's number, as Claude Code does |
| ai-memory's published plugin named a version that was not out | Installed from the release's own tag |
| Every session would have downloaded models and engines again | Fetched once at install (`warm`), programs shared by all copies |
| The line given to every session said that nothing outside the project could be opened | It says what is read-only. With the old words the agent took Claude Code's own notes for forbidden and did not open them |
| basic-memory's server needs 9 to 25 seconds to come up, the harness waits 10 | Its time is recorded for each session (`server_seconds`). In one of three sessions its tools never came. A longer `settle_wait` is a choice to make before a seal |
| A plugin's folder could not be copied twice: git had made files of it read-only | Deleted properly, after each session too |
| **claude-mem added a folder to the user's own PATH** | Undone within two minutes, and claude-mem stopped: it does so again at the start of every session. The harness had spelled that folder with forward slashes in the PATH it gave, so it was not recognised; it is spelled as Windows does now. Trying again is the machine owner's decision |

## What to know about December's numbers

- **Mem0 ran with the wrong date.** It was given no clock, so it stored the day of the replay: 262 of its 270 contexts hold a
  date later than the prompt, against 5 of crag's. Its keyword part was also not installed (spaCy). Whether this cost it
  points is not known.
- **crag's notes had headlines and subjects written later** for 762 of its 855 saves. No other memory was given them.
- **The replay ran on a rented server**, and the sessions were copied there. The rerun stays on the developer's machine.
- crag has changed since.
