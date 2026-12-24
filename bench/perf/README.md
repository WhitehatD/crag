# perf: the scoreboard

What crag costs, and whether it is still any good: speed, weight, tokens, quality, and the limits it
is held to. One command, one table, one JSON file, for any crag binary and any copy of a ledger.

```sh
pip install tiktoken                     # the tokenizer; everything else is Python's own and rustc
python perf.py copy ~/.crag/engine.db /tmp/copy.db     # SQLite's backup; the ledger in use is only read
python perf.py run --crag target/release/crag --ledger /tmp/copy.db
```

To judge a change, give the binary it is compared with. The two take turns (A B, B A) on the same
machine in the same minutes, are asked the same things, and quality is compared question by question:

```sh
python perf.py run --crag new/crag --against old/crag --ledger /tmp/copy.db
```

To try a Linux binary where there is next to nothing (64 MB, no swap, a tenth of a core, a read-only
root, no network, a user with no name and no home), one `--linux` a processor:

```sh
python perf.py run --ledger /tmp/copy.db --linux crag-x86_64 --linux crag-aarch64
```

One processor other than the machine's runs under Docker's emulation. The table says so: those times
say nothing about real hardware; whether it runs, what it answers and what it says when it fails do.

| Option | |
|---|---|
| `--only speed,crowd,weight,offline,tokens,quality` | some of the parts |
| `--sets own,silence,seen,public,past` | some of the parts of quality. `public` (LoCoMo, the changing facts, the strangers) and `past` (LoCoMo's conversations, only said) need nobody's ledger and run on any machine; the others are asked of the owner's, and stay on it |
| `--quick` | a look in about ten minutes; too few questions and runs to judge a change by |
| `--work DIR` | where copies and private text are kept, outside any repository; default the system's temp |
| `--models DIR`, `--no-models` | the model files the binary uses (default `~/.crag/models`), or that it uses none |
| `--baseline FILE.rows.json` | compare quality with an earlier run in place of running `--against` |

`perf.py compare OLD.rows.json NEW.rows.json` compares the quality of two finished runs. A whole run
takes about half an hour a binary on a busy 32-core laptop, three minutes a container, and 5 GB of
disk while it runs. The ledger has to hold what was seen as rows, since the questions are picked from
them: of one whose rows are packed, give what `crag unpack` writes. Keep the work folder between runs:
the real prompts are picked once per ledger copy and kept there, and two runs can only be compared on the
same prompts.

## How it measures

crag is only reached the way a harness reaches it: `crag hook <moment>` with the harness's payload on
stdin, `crag mcp` over stdio, and `crag daemon` where the binary has one. A crag with no daemon, or
one that starts a helper of its own, is measured by the same rules: whatever is running from the
binary's own path is what it weighs. `drive.rs` starts the processes and reads the clock and the
system's counters; it is one file with no dependencies, the same on Windows and in an empty image.
Each binary gets a home, a port and a ledger copy of its own. Reports and account calls are off, and
every address crag can be told to use points at a port that only counts who calls.

**Own time** is the time above starting an empty program the same way at the same moment. Times
include starting the crag process. They move with the machine's load, printed at the top: read them
across the two binaries of one run, never across runs. With `--against`, a surface is called `faster`
or `slower` when all five rounds say so and the middle one by more than 1.4 times; anything smaller is
judged by what load does not move: a hook's processor time (within 10% between identical runs), bytes
read, private memory, tokens.

**Held to 64 MB** is the state a machine short of memory puts a large process in: its pages are taken
away and it may keep 64 MB in RAM (Windows only; on Linux the container does this).

**The same answers** in a small container, on another processor or on another system are looked for at one
time, `NOW` in `perf.py`. A note's age counts in its place, so two that nearly tie change places as minutes
pass, on any machine: with the clock ten minutes on, 196 of 200 prompts are answered in the same order, an
hour on 184, and with 64 MB and a tenth of a core at the same moment all 200.

**Tokens** are counted with `o200k_base`, OpenAI's, because Claude's tokenizer is not published. Claude's
count of the same text differs by a factor that is close to constant, so changes and shares carry
over; the absolute numbers are o200k's. Two parts: what every session pays (tool names, descriptions
and schemas, the server's instructions, the block `crag init` writes), and what is said while it
works, from the last sessions of the ledger lived again in order through the hooks, on the ledger as it
stood before them. The session totals use the event counts of 149 real sessions (`perf.py session`
counts them again: the median holds 24 prompts, 99 tool calls, 5 recalls, 5 saves). The replay takes
the first 300 events of each session, where crag has said least yet and so says most: its blocks
come out about 1.4 times as long as the 787 delivered live in the same weeks (2,089 characters on
average). Read the total as a ceiling, and its change as the result.

## The quality guard

| Set | Asked | The right answer | What it cannot show |
|---|---|---|---|
| `own` | real prompts of the ledger's owner, each on the ledger as it stood the moment before, after the same reply, files and searches | the note the agent then opened or cited ([`replay/dataset.py`](../replay/dataset.py)) | Notes the agent used without a trace. And the label leans to the crag that was running then: an agent mostly opens what crag had shown it, so a better note it never saw counts as a miss |
| `own-tool` | the agent's own first search after that prompt | the same note | the same |
| `locomo` | questions of [LoCoMo](https://github.com/snap-research/locomo), five conversations saved as 1,270 dated facts through `crag mcp` | the facts drawn from the turns the benchmark gives as evidence | Work on code. Facts are one sentence, notes are longer. It is public and leans to no crag |
| `seen` | eight words out of the middle of an old prompt or tool result | the moment they were seen, in the recall reply | Questions put in other words |
| `past`, `past-tool` | LoCoMo again: its conversations are lived through the hooks, one speaker prompting and the other replying, and no note is saved. Then its questions are asked, of a new session's prompt and of the recall tool, twenty at a time on a ledger that has not heard the others | a line with at least half the words (of four letters or more) of a turn the benchmark gives as evidence | Whether the quote is the right half. Turns are short; a real reply is longer, and is cut into pieces. `past` is reported and not guarded: since 1.1 a prompt quotes nothing that was only said |
| `current` | twenty facts saved three times with a new value | the newest first, and no older one beside it | Anything subtler than one subject |
| `offtopic`, `smalltalk` | fifty prompts no project's memory can help with | nothing | How often crag is beside the point on a prompt it could have helped with |
| `stranger` | questions about people whose conversations were never saved | no note | the same |

Hit rates are given among the first three notes, among all the notes a block shows with words of
their own (the table says how many that is), and among those it only numbers. `right` is the share of
shown notes that was the labelled one: a floor on relevance, not a measure of it, since a shown note
can help and never be opened.

**Reading a comparison.** Both binaries answer the same questions, so only the questions whose answer
changed count. For each measure the table gives the change, its 95% interval (questions resampled),
how many questions moved, and one of:

- `worse`: the whole interval is below zero. A real loss.
- `better`: the whole interval is above zero.
- `no worse`: the interval ends above minus 2 points.
- `cannot tell`: neither. Look at the questions that moved, or give it more of them.

The guard passes when no guarded measure (marked `*`) is `worse` and none is `cannot tell`. How many
notes a block shows and how often it speaks are choices, so those measures are printed and not
guarded: weigh them against the tokens beside them.

**Noise.** The same binary run twice gives the same answers: ages are counted from a fixed clock, and an
answer that came late is asked for again (how often crag is late is a matter of speed, and is counted
there). On 22 Dec 2026, on a machine 57% busy, none of 2,115 questions changed its score between two
runs and two changed the order of the notes shown. So a question that moves is the change's doing.
What is left is the size of the sets: a change that moves `m` of `n` questions, and gains as many as
it loses, is `no worse` while `m` stays under about `(0.01 * n)²`: 12 of the 351 real prompts, 41 of
the 630 public questions, 100 of the 981 together. A net loss is `worse` once it is larger than twice
the square root of the questions moved: 10 questions if 25 moved.

It does catch a worse memory: today's crag built without its model
(`cargo build --release -p crag --no-default-features`) against today's:

| | n | today's | without its model | 95% interval of the change | |
|---|---|---|---|---|---|
| `own` + `locomo`, right note among the first 3 | 981 | 57.3% | 46.4% | -13.9 to -7.8 | worse |
| `own`, right note among the first 3 | 351 | 33.9% | 16.8% | -22.2 to -12.3 | worse |
| `locomo`, right note among the first 3 | 630 | 70.3% | 62.9% | -11.1 to -3.8 | worse |
| `locomo-tool`, right note in the recall reply | 630 | 76.2% | 68.4% | -11.3 to -4.3 | worse |
| `own-tool`, right note in the recall reply | 204 | 51.0% | 54.9% | -3.9 to +11.8 | cannot tell |
| `current`, newest first and alone | 20 | 70.0% | 100.0% | +10.0 to +50.0 | better |

## Baseline

What the same scoreboard says of the crag without a daemon that followed is in `docs/design/footprint.md`,
under "What joining everything settled".

crag 1.0.8 at `16150a3`, 22 Dec 2026: Windows 11, 32 cores 57% busy, a 488 MB ledger of 5,600 notes.
Two runs of the same binary; where they differ, both.

| Limit | | Measured | Met |
|---|---|---|---|
| Program, everything a device needs | 8 MB | 30.7 MB + 128 MB model | no |
| Works offline from the first second | same answers | it answers, by words alone: 0% the same | no |
| When nobody uses it | no process, or <10 MB, no CPU, no disk | 1,521 to 1,610 MB private, 37 MB read a minute | no |
| Peak memory while answering | 40 MB | 1,583 to 1,664 MB | no |
| A hook, own time, p95, laptop | 10 ms | prompt 965 to 1,503 ms; after a tool 147 to 180; before a tool 58 to 66 | no |
| 10 agents at once | under 10 times one | 6.5 times | yes |
| One static file, x64 | runs in an empty image | needs glibc | no |
| Runs with no home folder | yes | its daemon does not start | no |
| Correct in a 64 MB container | same answers | its daemon is killed for memory as it starts | no |
| A hook with a tenth of a core, p95 | 100 ms | the same | no |
| Starts from nothing but a temp folder | a saved note comes back | yes, by words, once it is given a home there | yes |
| Same answers on Linux x64 as on Windows | all | 20 of 20 | yes |
| Tokens every session pays | 300 | 1,441 (instruction file 663, `save` 365, server 226, `recall` 187) | no |
| Tokens a prompt, when it speaks | 150 | 834, on 93% of prompts | no |
| Tokens a prompt, nothing useful | none | speaks on 40 of 40 off-topic prompts, 782 tokens each | no |
| Ledger size | a quarter, nothing lost | all of it | no |
| Network | none | none | yes |

| Milliseconds, p50 / p95 | alone | 10 at once | 10 at once, held to 64 MB |
|---|---|---|---|
| prompt hook | 484 / 975 | 1,060 / 1,718 | 4,292 / 5,340 |
| tool hook, after | 57 / 153 | 79 / 144 | 78 / 373 |
| tool hook, before | 46 / 78 | 69 / 453 | |
| session start | 17 / 25 | 49 / 83 | |
| recall, new process | 524 / 1,403 | 1,364 / 2,320 | |
| save, open bridge | 97 / 167 | 354 / 753 | |
| daemon start | 2,556 / 7,343 | | |
| an empty program | 10 / 18 | | |

With the daemon held to 64 MB and ten agents at once, 11 to 16% of the hooks fail, which is the failure
seen live (`the daemon did not answer within 5 s`); in every other state 2 of 2,800 did. One recall
reads 121 MB. A median session costs 31,600 tokens: prompts 18,600, recall replies 11,100 (2,594 each),
what every session pays 1,441, save replies 364, tool calls 101. The other guarded scores: `own-tool`
51.0%, `seen` 92.0%, `current` 70.0%, `offtopic` 0%, `stranger` 2.5%; and, in a Linux sandbox of 4 vCPU, `past`
29.4%, `past-tool` 17.8%.

## Many at once, and killed at any moment

`crowd.py` asks what happens when everything happens together. `perf.py run` includes it; alone, with
any copy of a ledger, it takes about three minutes after the ledger was brought up to date:

```sh
python crowd.py --crag target/release/crag --ledger /tmp/copy.db
```

- **Crowd**: 10, 50 and 200 hooks side by side, in the mix a session makes. None may fail, and every
  prompt, tool result and reply that was sent has to be in the ledger. A crag that answers with silence
  under a crowd fails here.
- **Kills**: for a minute, saves, hooks and `crag tidy` are started six at a time and half of them killed
  within milliseconds. Every save that was answered has to be there, whole, and found again; the ledger
  has to pass `PRAGMA integrity_check`; and in the end nothing may be left running.

## What stays private

Prompts, notes and transcripts are read from the machine and kept in the work folder; delete it when
done. The JSON result holds numbers and where the rows file is; the `rows.json` beside it holds note
numbers and scores. Neither holds a word of a prompt or a note.
`fixtures.py` is written for this and true of nothing. LoCoMo is fetched once, pinned by checksum, and
is not in the repository (its licence is CC BY-NC 4.0).
