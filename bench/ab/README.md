# The blind test, on your own sessions

Does a memory help an agent pick up your work after a break? This replays your
own Claude Code history into each memory and grades what each one gives the
agent, blind. The rules are in [`DESIGN.md`](./DESIGN.md).

## How it works

1. **`events.py`** reads your transcripts (`~/.claude/projects/*/*.jsonl`, or
   `AB_TRANSCRIPTS=<glob>`) and writes them as one stream of events in time
   order: every prompt, tool call and reply. It also picks the test prompts:
   the first prompt of each session, and every prompt after a break of an hour
   or more (`AB_GAP_H`). With each it keeps what really happened next.
2. **`replay.py <tool>`** feeds that stream into one memory through its own
   intake, an adapter in [`adapters/`](./adapters) per tool. At each test
   prompt it stops before the prompt goes in and asks the memory what it would
   put in front of the agent. Nothing later has been read yet, so no memory
   sees ahead.
3. **`grade.py <tools>`** has one model (Claude Haiku 5.5) write the agent's
   first reply from each memory, every memory cut to the same length, and once
   with no memory. A judge (Claude Sonnet 5.5) sees the replies shuffled and
   unlabelled and scores each from 1 to 5 against what happened next.
4. **`results.py`** turns the grades into `results.json`: scores only, no
   prompts, memories or answers. The README chart and crag.sh read it.

```sh
export ANTHROPIC_API_KEY=...
python -I events.py
TOOLS="crag-auto crag-used mem0-turns letta-turns langmem-turns"
for t in $TOOLS; do python -I replay.py $t; done
python -I grade.py $TOOLS
python -I results.py
```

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
| `supermemory-turns` | its memory API | a Supermemory server (`SM_URL`) |

Each adapter's docstring says exactly how it calls the tool. Tools that call a
model to read your history (Mem0, LangMem, Zep, claude-mem) cost money in
proportion to it; `replay.py --budget` stops a run at a dollar cap.

## Inside Claude Code

[`cc/`](./cc) asks the same question in the normal, interactive Claude Code: each memory installed as
its documentation says, the agent free to use its tools, the project's files as they were at that
moment, and every token counted. The method is the second half of [`DESIGN.md`](./DESIGN.md). It has
not been run yet, so it has no numbers here.

```sh
pip install pyte psutil pywinpty        # ptyprocess instead of pywinpty on Linux and macOS
python -I cc/dry.py                     # checks the harness: no Claude, no memory, nobody's data
python -I cc/world.py keep              # now: git forgets where you were after 90 days
python -I cc/world.py choose            # draws the returns
python -I cc/memories.py install crag   # once per memory, into a private folder
python -I cc/intake.py crag             # plays your history into it; hours, resumable
python -I cc/run.py --plan              # what is ready, what is missing
python -I cc/run.py --shakedown         # one return in every arm
python -I cc/run.py                     # the run, resumable
python -I cc/judge.py needs             # and grade, control, guess, one-reply
python -I cc/report.py
```

Your own choices go in `out-cc/local.toml`, over [`cc/bench.toml`](./cc/bench.toml): which crag program
(`memory.crag.exe`), which ledger to start from (`memory.crag.ledger`, copied and never written; empty
for a new one), where the events are, and the stand-in root. For a crag without a background program,
set `serve`, `ready` and `idle` to empty and drop `--url` from the two flag lists.

It is heavy: playing 15,000 events into one memory starts 15,000 to 27,000 short programs. Do it when
nobody needs the machine. Test sessions use your own Claude Code sign-in, read in place, and stop at
`week_ceiling` percent of your weekly limit.

## Variants

`AB_REF=next` hides the real agent's reply from the judge and grades from your
next message only. Use it if your sessions already ran with crag, whose memory
shaped that reply. `AB_SEED` reshuffles the order the judge sees, and
`AB_GRADER` changes the judge.

## What leaves your machine

Your transcripts stay where they are. The answering and grading calls go to
the model you choose, carrying the test prompts, each memory's context and
what happened next. Tools that call a model while reading (Mem0, LangMem, Zep,
claude-mem) send your history to that model too, as they would in normal use.
`results.json` holds scores only.

`ab.py`, `cases.py`, `deliver.py` and the `rival_*` scripts are the earlier
test, where every tool was given crag's saved notes instead of the raw
history.
