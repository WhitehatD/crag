# How crag is tested

The scores crag gives for itself come from the scripts in this folder. Where a script
is missing, the page says so. A score of another memory is what its maker or another
test published, or what a script here measured.

| Folder | What it asks | Where it stands |
|---|---|---|
| [`standard`](./standard) | Can an AI answer questions about long chats from what the memory hands it? Three public tests | Runs of December 1 and 21, 2026 |
| [`ab`](./ab) | After a break, does the agent know where your work stands? Your own sessions, graded blind | December's result is not a fair comparison. It is being run again |
| [`replay`](./replay) | Does the note the agent needed come back? Your own prompts | Runs of November 2026 |
| [`stale`](./stale) | Does the agent notice that a fact has changed? A public test | Run of December 1, 2026 |
| [`load`](./load) | Does crag keep answering while twenty agents use it? | Prints the result on your computer |

The folders named after other memories hold the scripts that put the same notes into
them for `replay`. [`panel`](./panel) is a page that shows which tests are running.

## The public tests

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/results-dark.svg">
    <img src="../assets/results-light.svg" width="760" alt="crag beside Zep, Supermemory, Mem0 and Hindsight on LoCoMo, LongMemEval and BEAM 100K, with who answered and who graded. The same numbers are in the tables of bench/standard.">
  </picture>
</p>

On a phone, read the tables in [`standard/README.md`](./standard/README.md) instead. They
have every score we know, the higher ones too, and how to run each test. `python bench/chart.py` draws this picture and writes
those tables from two files, [`standard/results.json`](./standard/results.json) and
[`standard/published.json`](./standard/published.json).

## Your own work, graded blind

`ab` opens your real sessions again with crag, with other memories and with none. A
grader who cannot tell them apart scores the agent's first reply against what really
happened next. We ran it in December 2026 on 72 days of one developer's work. **Do not
read that result as crag against the others.** One of the others had the wrong clock,
and crag's cost left out the notes its own agent wrote.
[`ab/README.md`](./ab/README.md) explains what went wrong and how the test is being run
again.

## Does the right note come back?

`replay` takes each of your real prompts and asks a memory for notes, as things stood
just before that prompt. The note that was needed is the one the agent then opened or
named. A memory scores when that note is among its first results.

| 233 real prompts of one developer | In the first 20 | In the first 3 | AI calls to keep one note |
|---|---:|---:|---|
| crag, November 30 | 55.7% | 30.6% | none |
| crag, November 29 | 41.3% | 23.2% | none |
| agentmemory 0.9.34 | 35.6% | 15.9% | none |
| ai-memory 3.6.5 | 33.0% | 17.6% | none |
| Vector search, bge-small | 24.3% | 15.9% | none |
| Zep's engine, Graphiti 0.32 | 22.6% | 8.2% | about six |
| Mem0 2.2.1 | 21.5% | 12.0% | one |
| Word search, BM25 | not measured | 12.0% | none |
| agentmem | 9.4% | 2.1% | none |

What to keep in mind.

- The developer worked with crag. The needed note is one that the agent opened in crag,
  or named after crag had shown it, so the test leans towards crag.
- A note that arrived by itself and was simply used leaves no trace, so it is not
  counted for anyone.
- crag's search was changed between the two dates and measured on the same prompts, so
  the newer line shows crag at its best here.
- Mem0 and Graphiti used Claude Haiku 5.5 and the same bge-small as crag. Graphiti ran
  without its reranker, which needs OpenAI, and could not take in 20 of the 4,543 notes.
- Mem0 writes its memories a little differently each time. An earlier intake of the same
  notes had 18.5% in the first 3, and we show the later one, 12.0%, because only that
  one was read at both depths.

The numbers were noted from the runs. The files behind them hold private notes and are
not in the repository. Nor is the script that read crag's first 20. The one below reads
the first 3.

It needs a memory file that no crag newer than 1.0.8 has opened, such as an old backup,
and crag 1.0.8 to read it. The script removes later notes from a copy of your memory. Once
a newer crag has signed the notes, the file itself refuses that, whichever crag runs.

```sh
export CRAG_DB=~/.crag/engine.db          # read only; the replay works on a copy
python replay/dataset.py                  # your prompts, from Claude Code's own files
# in a folder with dataset.json and ledger.db, a copy of the ledger made with SQLite's backup:
python path/to/bench/replay/hook_rows.py  # the first 3, beside vector and word search
```

[`crag.py`](./crag.py) is how these scripts reach crag: they run the program itself, as an agent does.
`CRAG_EXE` names another than this checkout's release build.
`dataset.py` knows the author's project folders by name. Put yours in its `project()`.
For the other memories, make a new folder with `dataset.json` and a fresh copy of your
memory in it, named both `ledger.db` and `ledger0.db`. Set `CRAG_REPLAY_DIR` to that
folder and run the script in the folder with their name.

## Does it notice that a fact has changed?

`stale/crag_arms.py` runs [STALE](https://github.com/icedreamc/STALE), a public test of
facts that change without anyone saying so. It compares notes as crag hands them over
with a plain search through the same notes.

| 308 scenarios with three questions each, Claude Haiku 5.5 | Right |
|---|---:|
| Notes as crag hands them over | 569 of 924, 62% |
| Plain search through the same notes | 562 of 924, 61% |

That is no real difference. A first run on 59 scenarios had 61% against 55%, and the
full run did not confirm it.

## Twenty agents at once

`load/daemon.py` starts a crag of its own on a copy of your memory and calls it as
twenty agents would, each call gone at its own time limit. Meanwhile the memory is
backed up, and then another program holds it. The script prints how many calls were
answered, refused as busy or left to time out.

```sh
python load/daemon.py --crag target/release/crag --ledger copy.db --models ~/.crag/models
```

## What crag costs, and whether it still finds as much

[`perf/`](./perf) measures any crag program against any copy of a memory with one command: speed, weight,
tokens, the size of what it leaves on disk, the same in a container with 64 MB and a tenth of a core,
and a check that compares what two programs find, question by question. Every change to crag's cost is
judged by it.

