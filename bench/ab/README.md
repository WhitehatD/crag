# The blind test on your own sessions

Does a memory help an agent pick up your work after a break? This test plays your own
Claude Code history into each memory and grades, blind, what each one gives the agent.
The rules are in [`DESIGN.md`](./DESIGN.md).

## What is wrong with the December result

We ran it in December 2026 on 72 days of one developer's work, with 270 returns after a
break. The first reply knew where the work stood in 51% of them with crag, 34% with Mem0,
24% with Letta, 21% with LangMem and 13% with no memory. All the numbers are in
[`results.json`](./results.json). **It is not a fair comparison, so please do not quote it
as one.** Three things were wrong.

1. **Mem0 had the wrong clock.** The test set crag's clock to the day of every event and left
   Mem0's at the day of the test. So 262 of the 270 texts Mem0 handed over carry a date later
   than the prompt they were made for. For crag it is 5. The part of Mem0 that searches by
   words was not installed either. Nobody can say what this cost Mem0.
2. **crag was said to pay $0 to remember.** crag calls no AI model of its own, but the
   developer's own agent writes the notes. This history holds 1,089 calls to save one, about
   890,000 tokens of that agent's writing. `cost_to_read_history` in `results.json` counts
   only what the memory itself paid, which was $12.18 for Mem0.
3. **It ran on a rented server.** The sessions were copied there. So it does not show what
   happens on the developer's own computer.

There is a fourth. 762 of the 855 notes that crag got had a headline and a subject that were
written later. No other memory was given those.

The counts in these four points were made on the developer's private sessions. They are in
no file here, so you cannot check them from this repository.

Two limits stay, however well it is run. It is one developer's work, and that work was done
with crag.

<!-- NOW bench/claude-code -->
It is being run again inside the normal Claude Code. Each memory is installed as its own
documentation says and told the right day. The agent can open the project's files and use
the memory's tools, and every token is counted, the notes the agent wrote included. Mem0
and Supermemory are not in it yet, because their plugins send the sessions to their own
servers. There is no result yet, and the code is not in this folder yet.
<!-- /NOW bench/claude-code -->
<!-- THEN bench/claude-code
It is being run again inside the normal Claude Code. Each memory is installed as its own
documentation says and told the right day. The agent can open the project's files and use
the memory's tools, and every token is counted, the notes the agent wrote included. Mem0
and Supermemory are not in it yet, because their plugins send the sessions to their own
servers. There is no result yet. How to run it is below, under
[Inside Claude Code](#inside-claude-code).
/THEN bench/claude-code -->

## How it works

1. **`events.py`** reads your transcripts (`~/.claude/projects/*/*.jsonl`, or
   `AB_TRANSCRIPTS=<glob>`) and writes every prompt, tool call and reply in the order they
   happened. It also picks the returns, which are the first prompt of each session and every
   prompt after a break of an hour or more (`AB_GAP_H`). With each it keeps what really
   happened next.
2. **`replay.py <tool>`** plays that history into one memory the way the memory takes it in,
   through an adapter in [`adapters/`](./adapters). At each return it stops before the prompt
   goes in and asks the memory what it would put in front of the agent. Nothing later has
   been read yet, so no memory sees ahead.
3. **`grade.py <tools>`** has Claude Haiku 5.5 write the agent's first reply from each
   memory, all cut to the same length, and once with no memory. Claude Sonnet 5.5 then sees
   the replies shuffled and without names, scores each from 1 to 5 against what happened
   next, and the script prints the result. A score of 3 or more means the reply knew where
   the work stood.

```sh
export ANTHROPIC_API_KEY=...
export CRAG_EXE=/path/to/crag
export AB_AFTER_USE=1                       # the other memories get the saved notes too
python -I events.py
TOOLS="crag-auto crag-used mem0-turns letta-turns langmem-turns"
for t in $TOOLS; do python -I replay.py $t; done
python -I grade.py $TOOLS
```

`results.py` wrote December's `results.json` from its grades. It also reads the grades of an
earlier test that is not published, so it does not run on a fresh copy of this repository.

## The tools

| Adapter | Intake | Needs |
|---|---|---|
| `crag-auto` | its own hooks only | a crag build (`CRAG_EXE`) |
| `crag-used` | its hooks, plus the agents' own `save` calls | the same |
| `mem0-turns` | each turn through `Memory.add` | `pip install mem0ai` |
| `langmem-turns` | LangMem's memory store manager | `pip install langmem` |
| `letta-turns` | archival memory | a Letta server (`LETTA_URL`) |
| `zep-turns` | Graphiti episodes | Neo4j and `graphiti-core` |
| `agentmemory-hooks` | its own Claude Code hooks | its server (`AGENTMEMORY_PKG`) |
| `claudemem-hooks` | its own hooks and observer | claude-mem installed (`CLAUDEMEM_HOME`) |
| `supermemory-turns` | its memory API | a Supermemory server (`SM_URL`). In December it never finished reading the history |

Each adapter says at its top exactly how it calls the tool. Tools that call a
model to read your history (Mem0, LangMem, Zep, claude-mem) cost money in
proportion to it; `replay.py --budget` stops a run at a dollar cap.

## Variants

`AB_REF=next` hides the real agent's reply from the judge and grades from your
next message only. Use it if your sessions already ran with crag, whose memory
shaped that reply. `AB_SEED` reshuffles the order the judge sees. For another
judge, change the model's name in `grade.py`.

## What leaves your machine

The scripts leave your transcripts where they are. The answering and grading calls go to
the model you choose, carrying the test prompts, each memory's context and
what happened next. Tools that call a model while reading (Mem0, LangMem, Zep,
claude-mem) send your history to that model too, as they would in normal use.
`results.json` holds scores only.

`ab.py`, `cases.py`, `deliver.py` and the `rival_*` scripts are the earlier
test, where every tool was given crag's saved notes instead of the raw
history.
