# bench

How crag is measured against other memory systems. Every number crag publishes comes from a
script here, run on a ledger anyone can point it at.

## ab: a blind test on your own sessions

[`ab/`](./ab) opens each of your real sessions again with crag, with each rival and with no
memory, and has a grader that cannot tell them apart score the agent's first reply against what
really happened. On 270 returns to work across 72 days of one developer's sessions (September to
December 2026), the agent knew where things stood: crag 51%, Mem0 34%, Letta 24%, LangMem 21%,
agentmemory 21% (169 of 270), no memory 13%. The rules are in [`ab/DESIGN.md`](./ab/DESIGN.md),
every number in [`ab/results.json`](./ab/results.json), and the regradings (reshuffled, a
different grader, the grader shown only the operator's next message) and what to discount in the
[main README](../README.md#results).

## replay: your own sessions

Your real prompts, each replayed against the ledger as it stood just before it: later notes are
deleted and later replacements undone on a copy. The needed note is the one the agent then
opened (`recall(source_id=N)`) or cited. A system scores when that note is in its top 3 for the
same prompt.

```sh
export CRAG_DB=~/.crag/engine.db          # read only; the replay works on a copy
python replay/dataset.py                  # prompts from your Claude Code transcripts
# in a folder with dataset.json and ledger.db, a copy of the ledger made with SQLite's backup:
python path/to/bench/replay/hook_rows.py
```

[`crag.py`](./crag.py) is how these scripts reach crag: they run the program itself, as an agent does.
`CRAG_EXE` names another than this checkout's release build.

`mem0/run_mem0.py` and `zep/run_zep.py` feed the same notes, in save order, into Mem0 and into
Graphiti (Zep's open-source engine) and score them on the same prompts.

What it measures and what it does not: it counts a prompt only where the agent later went and
looked a note up. A note the hook delivered and the agent simply used leaves no such trace, so
the replay understates any system that delivers unasked, crag first.

## load: a daemon under twenty agents

`load/daemon.py` starts a daemon of its own on a copy of a ledger and calls it as twenty agents'
hooks do, the end of each turn included, each call gone at its own timeout, while the ledger is
backed up (copied in one step, then the copy checked) and then held by another process. It
prints, per phase and call, how many were answered, refused as busy or left to time out.

```sh
python load/daemon.py --crag target/release/crag --ledger copy.db --models ~/.crag/models
```

## stale: someone else's benchmark

`stale/crag_arms.py` runs [STALE](https://github.com/icedreamc/STALE) (implicit conflicts,
false premises) with crag as the memory: plain search over crag's notes against crag's delivery,
same notes, same model.

## perf: what crag costs, and a guard on what it finds

[`perf/`](./perf) measures any crag binary against any copy of a ledger with one command: speed, weight,
tokens, the size of what it leaves on disk, the same in a container with 64 MB and a tenth of a core,
and a quality guard that compares two binaries question by question. Every change to crag's cost is
judged by it.

## Results, 2026-11

Current build (passages and the new ranking, 30 Nov 2026), needed note among the first 20
returned: crag 55.7% (top 3: 30.6%), agentmemory hybrid 35.6%, ai-memory 33.0%, Zep 22.6%,
Mem0 21.5%. The tables below are the 29 Nov build, kept for their setup notes.

| replay, 233 real prompts | needed note in top 3 | generative LLM calls in the memory layer |
|---|---|---|
| crag prompt hook | 23.2% | none |
| ai-memory 3.6.5 | 17.6% | none |
| vector search, bge-small | 15.9% | none |
| Mem0 2.2.1 (Haiku 5.5) | 12.0% | one per note saved |
| BM25 | 12.0% | none |
| Zep / Graphiti 0.32 (Haiku 5.5) | 8.2% | six per note saved |

At depth, needed note among each system's first 20 (crag's prompt block names 20):
crag 41.3%, ai-memory 33.0%, vector search 24.3%, Zep 22.6%, Mem0 21.5%. ai-memory
and Zep were searched on their finished stores with later notes filtered out, and
match their live top-3 scores (18.0% and 8.5%). Mem0 rewrites and deletes memories
as later notes arrive, so it was run live, read at top 3 and top 20 at each prompt
(`DEPTH=20 MEM0_DIR=... python mem0/run_mem0.py`): 21.5% top 20, 12.0% top 3. Every
Mem0 figure crag publishes is from that one run. A first ingest of the same notes,
read at top 3 only, scored 18.5% (crag only / Mem0 only 32 / 21, p = 0.17): Mem0's
model extracts differently on each ingest.

Prompt by prompt at top 3 (crag only / other only): Zep 44 / 9 (sign test
p < 0.001), Mem0 39 / 13 (p < 0.001), ai-memory 26 / 13 (p = 0.05).

Load time is not compared. The LLM call count is fixed by each system's design
(Mem0 one call per note, Graphiti about six), but wall-clock time depends on the
model API's speed and on how many calls a harness runs at once, so it measures
the harness as much as the memory. For the record: crag embedded the 4,543 notes
in about 2 minutes on one machine; the Mem0 run took about an hour at 16 parallel
adds, Graphiti about 6 hours at 40 parallel episodes.

Setup notes: Mem0 and Graphiti embed with the same bge-small as crag. Graphiti
runs without its cross-encoder reranker (its default needs OpenAI), in its own
hybrid BM25 + vector order; 20 of 4,543 notes failed its extraction. A Mem0
memory or Graphiti fact credits every note it came from. ai-memory is loaded
by its own `reindex` and searched with its ranked `memory_query`.

| STALE, 59 scenarios, Haiku 5.5 | score |
|---|---|
| crag | 61% |
| plain search over the same notes | 55% |
