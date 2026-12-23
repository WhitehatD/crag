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
moment, and every token counted. The method is the second half of [`DESIGN.md`](./DESIGN.md). A pilot of
30 returns was run on 22 December 2026 to check the harness. A pilot is never published, so it has no numbers here.

```sh
pip install pyte psutil pywinpty        # ptyprocess instead of pywinpty on Linux and macOS
python -I cc/dry.py                     # checks the harness: no Claude, no memory, nobody's data (--light: a few seconds)
python -I cc/world.py keep              # now: git forgets where you were after 90 days
python -I cc/world.py choose            # draws the returns
python -I cc/run.py --plan              # what is ready, what is missing, how much it is; starts nothing

# for every memory in the run, before the first session:
python -I cc/memories.py install crag   # into a private folder
python -I cc/memories.py prove crag     # one invented session: does this wiring work at all?
python -I cc/intake.py crag             # plays your history into it; hours, resumable

python -I cc/judge.py needs             # which messages need memory, asked before any reply exists
python -I cc/run.py --shakedown         # one return in every arm, never scored
python -I cc/run.py                     # the run, resumable
python -I cc/judge.py grade             # then control, guess, one-reply
python -I cc/report.py
```

Leave a memory out with `--arms none,crag-handed,crag`, the same in every `run.py` command. The arms belong to the run: one more
later means a new `out` folder, because arms run days apart are not a comparison.

Your own choices go in `out-cc/local.toml`, over [`cc/bench.toml`](./cc/bench.toml): which crag program
(`memory.crag.exe`), which ledger to start from (`memory.crag.ledger`, copied and never written; empty
for a new one), where the events are, and the stand-in root (an empty folder: what is in it is rebuilt and
deleted; on Windows a drive letter made with `subst`, over a folder that is not in the temporary folder of a Claude session: Claude Code
reads no instructions from there). A ledger with anything later than your first event is refused, since it would hold the
answers, and a run that used one cannot be published. For a crag without a background program, empty three settings:

```toml
[memory.crag]
exe = "D:/builds/crag.exe"
serve = []
ready = ""
idle = []
```

Leave `--url` in the two flag lists for as long as the program takes it. Without it crag looks for a daemon at
its usual port, where your own may be listening. The ledger reaches it in `CRAG_DB` too. `memories.py prove crag` says
whether the note it saved went into the copy.

Another program or another setting is another run: give it its own `out` folder.

It is heavy: playing 15,000 events into one memory starts 15,000 to 27,000 short programs, and grading through Claude
Code opens about twice as many sessions as the test itself. Do it when nobody needs the machine. Everything uses your own
Claude Code sign-in, read in place, and stops at `week_ceiling` percent of your weekly limit: the sessions, the judge, and
the intake of a memory that calls a model. Installs, proofs and intakes of different memories may run side by side; the sessions and the
judge run alone. `cores` in `[run]` caps the processors all of it may use: agentmemory's own model takes every one it sees.

## The repaired test

The first runs of `cc/` showed that the test, not the memories, set the score: the project's state was missing and the future was asked.
[`REPAIRED.md`](./REPAIRED.md) says what was wrong and what is done about it. It is switched on by naming three folders in `out-cc/local.toml`, all
on one drive, none inside a repository, and none a drive letter made with `subst`:

```toml
[world]
root = "D:/t/w/"              # the stand-in root the sessions see
homes = "D:/t/s"              # their private folders
kept = "D:/t/k"               # the rebuilt worlds of the returns
past = "D:/t/p"               # the past of each return as text, for the models that make the facts
```

```sh
python -I cc/world.py choose            # then install, prove and intake of each memory, as above
python -I cc/recorded.py                # the file versions your transcripts hold
python -I cc/rebuilt.py                 # the world of every return
python -I cc/rebuilt.py compare         # against the files the real agents opened: who leaves the test
python -I cc/facts.py past              # then make, check, weigh, seal: before any memory is run
python -I cc/run.py --shakedown --arms blank,none,sources,crag
python -I cc/run.py --arms blank,none,sources,crag
python -I cc/judge.py marks             # the score; then grade and regrade, the 1 to 5 scale beside it
python -I cc/scores.py                  # the table, and whether the lists hold
```

`cc/draw.py` draws and seals other returns for a figure that counts. `cc/snapshot.py` keeps what git does not, so that a return of
today can be rebuilt whole.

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
