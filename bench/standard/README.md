# Three public tests of AI memory

Each test gives a memory long chats to read, then asks questions about them. crag
reads each chat on a ledger made for the test. A small model writes notes about it
through crag's own save, as an agent would. Then another model answers each question
from what crag hands it, and a third one grades the answer.

| Test | What it asks |
|---|---|
| LoCoMo | 1,540 questions about 10 long chats between two people. The set's 446 trick questions, which have no answer, are left out |
| BEAM 100K | 400 questions about 20 chats of about 100,000 tokens. An answer earns part of a point for each fact it gets right |
| LongMemEval_S | 500 questions, each with about 48 earlier chats between a person and an assistant |

## What crag scores

Claude Haiku 5.5 wrote the notes in every run.

<!-- scores, written by bench/chart.py -->

| Test | crag | Answered by | With Claude Sonnet 5.5 | With Claude Haiku 5.5 | Graded by |
|---|---:|---|---:|---:|---|
| LoCoMo | **96.2%** | Claude Opus 5.6 | 94.7% | 91.4% | the Mem0 paper's judge, gpt-4o-mini |
| LongMemEval_S | **98.8%** | Claude Opus 5.6 | 95.4% | 88.6% | LongMemEval's own judge, gpt-4o |
| BEAM 100K | **78.4** | Claude Opus 5.5 | 76.5 | 71.5 | OmniMemEval's BEAM judge, gpt-4o-mini |

BEAM counts points, not percent. LongMemEval_S and BEAM 100K are crag 1.1.0, run on December 25, 2026 ([how](./cc/PLAN-1.1.0.md)). LoCoMo ran twice, with 96.2% on December 23 and 95.8% on 1.1.0, a difference within chance. On BEAM 100K crag 1.1.0 gets 75.3 with Claude Opus 5.6. The runs with Haiku and Sonnet are of December 2026, on crag's build of December 1.

The same texts from crag, word for word, answered by larger models in Claude Code and graded by the same judges (2026-12-23, [how](./cc/README.md)):

| Test | Claude Opus 5.5 | Claude Opus 5.6 | Graded by |
|---|---:|---:|---|
| LoCoMo | 94.6% | 96.2% | the Mem0 paper's judge, gpt-4o-mini-2024-07-18 |
| LongMemEval_S | 95.6% | 97.8% | LongMemEval's own judge, gpt-4o-2024-08-06 |
| BEAM 100K | 77.4 | 72.8 | OmniMemEval's BEAM judge, gpt-4o-mini-2024-07-18 |

## Beside the scores others publish

The highest published scores we found by December 23, 2026, and well known memories below them. There may be others. The link is where the score stands.

### LoCoMo

1,540 questions about long chats between two people.

| Memory | Correct | Answered by | Graded by | Whose run |
|---|---:|---|---|---|
| Hologres Open Memory (Alibaba Cloud) | 96.8% | not stated | not stated | [self-reported](https://github.com/aliyun/hologres-openmemory-locomo-benchmark) |
| MeMoon | 96.7% | not stated | not stated | [self-reported](https://harnessrouter.ai/memory/locomo) |
| **crag** | **96.2%** | Claude Opus 5.6 | the Mem0 paper's judge, gpt-4o-mini | [our run](./results.json) |
| Omega Memory | 96.2% | not stated | not stated | [self-reported, on another set of 1,986 questions](https://github.com/future-agi/omega) |
| ByteRover | 96.1% | Gemini 3.1 Pro | Gemini 3 Flash | [self-reported; it names its models only in the command that repeats the run](https://github.com/campfirein/brv-bench) |
| SAWM Basira | 96.0% | Claude Opus 5.5 | the Mem0 paper's prompt, gpt-4o-mini | [self-reported](https://github.com/SAWM-io/basira-locomo) |
| ContextStream | 95.7% | Claude Opus 5.5 | gpt-4o-mini, the majority of three gradings | [self-reported](https://contextstream.io/benchmarks) |
| Mem-infinity-4B | 95.0% | DeepSeek-V4.1-Flash | the Mem0 paper's prompt, gpt-4o-mini | [self-reported](https://arxiv.org/abs/2612.05129) |
| livemem | 95.0% | Gemini Flash and Claude Haiku 4.5 | gpt-4o-mini | [self-reported](https://todofor.ai/blog/agent-memory-benchmarks-livemem) |
| Zep | 94.7% | gpt-5.4 | gpt-5.4 | [self-reported](https://www.getzep.com/research/memory-benchmarks/) |
| EverOS | 94.7% | gpt-4.1-mini | gpt-4o-mini, the majority of three gradings | [self-reported](https://github.com/EverMind-AI/EverOS/blob/main/benchmarks/locomo.md) |
| Synap | 93.2% | gpt-5-mini | gpt-5-mini | [self-reported](https://www.maximem.ai/evals) |
| Supermemory | 93.0% | Claude Sonnet 5.5 | gpt-4o-mini | [self-reported](https://supermemory.ai/research) |
| Mem0 | 92.5% | not stated | not stated | [self-reported](https://mem0.ai/research) |
| Hindsight | 92.0% | not stated | not stated | [self-reported](https://hindsight.ai/oss/blog/2026/03/23/agent-memory-benchmark) |
| Backboard | 90.0% | Gemini 2.5 Pro | GPT-4.1 | [self-reported](https://github.com/Backboard-io/Backboard-Locomo-Benchmark) |
| Honcho | 89.9% | Claude Haiku 4.5 | gpt-4o-mini | [self-reported](https://plasticlabs.ai/blog/research/Benchmarking-Honcho) |
| Letta | 74.0% | gpt-4o-mini | not stated | [self-reported](https://www.letta.com/blog/benchmarking-ai-agent-memory/) |
| LangMem | 58.1% | gpt-4o-mini | the Mem0 paper's judge | [the Mem0 paper](https://arxiv.org/abs/2504.19413) |
| Whole chat pasted in, no memory | 90.3% | | | This only works because these chats are short. Same judge as crag, Haiku 5.5 answering |

The same memories in other hands or other settings. Omega Memory 98.6%, the other of its two judges. SAWM Basira 95.8%, a second grading of the same answers. SAWM Basira about 92, with a strict gpt-4o judge. livemem 94.7%, the same answers, the judge not named. Zep 75.1%, [as listed by Backboard](https://github.com/Backboard-io/Backboard-Locomo-Benchmark). Zep 66.0%, [in the Mem0 paper](https://arxiv.org/abs/2504.19413). EverOS 95.8%, against corrected answers. Mem0 88.5%, [1,144 of its answers, graded again by the maker of another memory](https://dev.to/vbcherepanov/i-graded-my-memory-server-next-to-mem0s-published-answers-its-a-tie-and-here-is-how-mem0-gets-6n6). Mem0 68.4%, [in the Mem0 paper](https://arxiv.org/abs/2504.19413). Hindsight 89.6%, [in its paper](https://arxiv.org/abs/2512.12818).

With Claude Haiku 5.5 answering, crag has 91.4%, and 14 of the others in this table have more.

### LongMemEval_S

500 questions about long chat histories.

| Memory | Correct | Answered by | Graded by | Whose run |
|---|---:|---|---|---|
| **crag** | **98.8%** | Claude Opus 5.6 | LongMemEval's own judge, gpt-4o | [our run](./results.json) |
| Omega Memory | 98.6% | Claude Opus 5.5 | GPT-6.2 Sol | [self-reported, in a mode that is off by default](https://github.com/future-agi/omega) |
| SAWM Basira | 98.4% | Claude Opus 5.5 | LongMemEval's own judge, gpt-4o | [self-reported](https://github.com/SAWM-io/basira-longmemeval) |
| Recallium | 98.4% | Claude Opus 5.5 | LongMemEval's own judge, gpt-4o | [self-reported](https://recallium.ai/benchmarks) |
| Titan Memory | 98.2% | Claude Opus 5.5 | LongMemEval's own judge, gpt-4o | [self-reported](https://github.com/kuwosaad/titan-longmemeval/blob/main/gpt4o-regrade/results.md) |
| augmem | 98.0% | Claude Opus 5.5 | LongMemEval's own judge, gpt-4o | [self-reported](https://github.com/augmentation-ai/augmem/tree/main/bench/longmemeval-s-20261212) |
| MeMoon | 97.4% | not stated | not stated | [self-reported](https://harnessrouter.ai/memory/longmemeval) |
| FluctlightDB | 97.4% | gpt-4o and GPT-5 | LongMemEval's prompts, gpt-4o | [self-reported](https://arxiv.org/abs/2608.12365) |
| ContextStream | 96.8% | Claude Opus 5.5 | LongMemEval's own judge, gpt-4o | [self-reported](https://contextstream.io/benchmarks) |
| ClickHouse Loom | 96.6% | Claude Opus 5.5 and gpt-6-luna | LongMemEval's own judge, gpt-4o | [self-reported](https://github.com/ClickHouse/loom/blob/main/docs/benchmarks/results.md) |
| Exabase M-1 | 96.4% | Gemini 3 Flash | Gemini 3 Flash | [self-reported; the variant follows from its 115,000 tokens a question](https://exabase.io/research/exabase-achieves-state-of-the-art-on-longmemeval-benchmark) |
| Graphon | 96.2% | not stated | LongMemEval's prompts, model not stated | [self-reported](https://graphon.ai/blog/ai-memory-benchmarks-2027) |
| AI-Memory-Book | 96.0% | gpt-6.2-sol | OmniMemEval's judge, gpt-4o-mini | [run by its maker with OmniMemEval](https://github.com/MemTensor/OmniMemEval/blob/main/docs/user_memory/benchmark_results/longmemeval.md) |
| Synap | 95.6% | Gemini 3.8 Flash, about 11K tokens with its 4.9K-token answer prompt | gpt-4o, LongMemEval's prompts | [self-reported](https://www.maximem.ai/evals) |
| Agent Zero Memory | 95.6% | gpt-5.5 | "the official LLM judge", model not stated | [self-reported](https://arxiv.org/abs/2608.29606) |
| Chronos | 95.6% | Claude Opus 4.6 | LongMemEval's own judge, gpt-4o | [self-reported](https://arxiv.org/abs/2603.16862) |
| Mastra | 94.9% | gpt-5-mini | gpt-4o | [self-reported](https://mastra.ai/research/observational-memory) |
| Hindsight | 94.6% | Gemini 3.1 Pro, 44K tokens | Gemini 2.5 Flash-Lite, its own prompts | [self-reported](https://agentmemorybenchmark.ai/dataset/longmemeval) |
| Mem0 | 94.4% | not stated | not stated | [self-reported](https://mem0.ai/research) |
| Supermemory | 94.0% | Claude Sonnet 5.5 | LongMemEval's own judge, gpt-4o | [self-reported](https://supermemory.ai/research) |
| Honcho | 90.4% | Claude Haiku 4.5 | LongMemEval's own judge, gpt-4o | [self-reported](https://plasticlabs.ai/blog/research/Benchmarking-Honcho) |
| Zep | 90.2% | gpt-5.4 | gpt-5.4 | [self-reported](https://www.getzep.com/research/memory-benchmarks/) |
| Every note pasted in, no memory | 72.2% | | | All of crag's notes handed over at once, Haiku 5.5 answering |
| Whole history pasted in, no memory | 60.2% | | | [All 115,000 tokens handed to gpt-4o. Not our run, Mastra lists it](https://mastra.ai/research/observational-memory) |

The same memories in other hands or other settings. Omega Memory 98.8%, with GPT-6.2 Astra grading. SAWM Basira 98.6%, a second grading of the same answers. SAWM Basira 98.2 and 98.4, with half the context. Recallium 90.2%, with gpt-4o answering. Titan Memory 97.8%, with GPT-6.2 Sol grading, its own headline. ClickHouse Loom 97.8%, with gpt-6.1-sol grading. ClickHouse Loom 97.6%, with Claude Opus 5.5 grading. Synap 95.0%, its published answers, graded by us with LongMemEval's judge. Hindsight 91.4%, [in its paper](https://arxiv.org/abs/2512.12818). Mem0 91.0%, [400 of its answers, graded again by the maker of another memory](https://dev.to/vbcherepanov/i-graded-my-memory-server-next-to-mem0s-published-answers-its-a-tie-and-here-is-how-mem0-gets-6n6). Zep 71.2%, [in its paper, on gpt-4o](https://arxiv.org/abs/2501.13956).

With Claude Haiku 5.5 answering, crag has 88.6%, and 21 of the others in this table have more.

### BEAM 100K

400 questions about chats of about 100,000 tokens.

| Memory | Points | Answered by | Graded by | Whose run |
|---|---:|---|---|---|
| SAWM Basira | 92.4 | Claude Opus 5.5 | gpt-5.6-luna, ExaBase's prompts | [self-reported](https://github.com/SAWM-io/basira-beam) |
| past.dev | 92.1 | gpt-5.6-luna | gpt-5.6-luna | [self-reported](https://past.dev/benchmarks/beam) |
| Lobu | 88.6 | gpt-5.6-luna | gpt-5.6-luna, ExaBase's prompts | [self-reported](https://github.com/lobu-ai/agent-memory-benchmark/blob/HEAD/docs/beam-100k.md) |
| Jelly | 87.6 | gpt-5.6-luna | gpt-5.6-luna, ExaBase's prompts | [self-reported](https://github.com/SmartJellyAi/memory-benchmarks) |
| augmem | 86.8 | not stated | not stated | [self-reported](https://augmentationai.com/benchmarks/) |
| Omega Memory | 84.5 | not stated | a stand-in judge, model not stated | [self-reported](https://futureagi.com/blog/omega-benchmarks-methodology-configs-and-caveats/) |
| MeMoon | 84.3 | not stated | not stated | [self-reported](https://harnessrouter.ai/memory/beam-100k) |
| Mastra | 83.3 | Claude Opus 5.5 | Gemini 3 Flash | [self-reported](https://mastra.ai/research/observational-memory-beam) |
| Graphon | 83.3 | not stated | Gemini 3 Flash | [self-reported](https://graphon.ai/blog/ai-memory-benchmarks-2027) |
| Cognee | 79.0 | not stated | not stated | [self-reported](https://www.cognee.ai/ai-memory-benchmarks) |
| **crag** | **78.4** | Claude Opus 5.5 | OmniMemEval's BEAM judge, gpt-4o-mini | [our run](./results.json) |
| Exabase M-1 | 76.9 | Gemini 3 Flash | Gemini 3 Flash | [self-reported](https://exabase.io/research/exabase-achieves-state-of-the-art-on-beam-benchmark) |
| Maasv | 76.4 | gpt-4.1-mini | OmniMemEval's BEAM judge, gpt-4o-mini | [run by its maker with OmniMemEval](https://github.com/MemTensor/OmniMemEval/blob/main/docs/user_memory/benchmark_results/beam.md) |
| Counterparts | 75.9 | gpt-4.1-mini | OmniMemEval's BEAM judge, gpt-4o-mini | [run by its maker with OmniMemEval](https://github.com/MemTensor/OmniMemEval/blob/main/docs/user_memory/benchmark_results/beam.md) |
| AI-Memory-Book | 75.9 | gpt-6.1-terra | OmniMemEval's BEAM judge, gpt-4o-mini | [run by its maker with OmniMemEval](https://github.com/MemTensor/OmniMemEval/blob/main/docs/user_memory/benchmark_results/beam.md) |
| Excellent | 75.9 | gpt-4.1-mini | OmniMemEval's BEAM judge, gpt-4o-mini | [run by its maker with OmniMemEval](https://github.com/MemTensor/OmniMemEval/blob/main/docs/user_memory/benchmark_results/beam.md) |
| ThreadAtlas | 73.1 | gpt-4.1-mini | OmniMemEval's BEAM judge, gpt-4o-mini | [run by its maker with OmniMemEval](https://github.com/MemTensor/OmniMemEval/blob/main/docs/user_memory/benchmark_results/beam.md) |
| cachly | 73.0 | gpt-4.1-mini | OmniMemEval's BEAM judge, gpt-4o-mini | [run by its maker with OmniMemEval](https://github.com/MemTensor/OmniMemEval/blob/main/docs/user_memory/benchmark_results/beam.md) |
| LCM-X | 71.8 | gpt-4.1-mini | OmniMemEval's BEAM judge, gpt-4o-mini | [run by its maker with OmniMemEval](https://github.com/MemTensor/OmniMemEval/blob/main/docs/user_memory/benchmark_results/beam.md) |
| Mem0 | 70.4 | gpt-4.1-mini | OmniMemEval's BEAM judge, gpt-4o-mini | [run by OmniMemEval](https://github.com/MemTensor/OmniMemEval/blob/main/docs/user_memory/benchmark_results/beam.md) |
| Hindsight | 70.2 | gpt-4.1-mini | OmniMemEval's BEAM judge, gpt-4o-mini | [run by OmniMemEval](https://github.com/MemTensor/OmniMemEval/blob/main/docs/user_memory/benchmark_results/beam.md) |
| Letta | 69.2 | gpt-4.1-mini | OmniMemEval's BEAM judge, gpt-4o-mini | [run by OmniMemEval](https://github.com/MemTensor/OmniMemEval/blob/main/docs/user_memory/benchmark_results/beam.md) |
| Zep | 68.7 | gpt-4.1-mini | OmniMemEval's BEAM judge, gpt-4o-mini | [run by OmniMemEval](https://github.com/MemTensor/OmniMemEval/blob/main/docs/user_memory/benchmark_results/beam.md) |
| MemOS | 66.9 | gpt-4.1-mini | OmniMemEval's BEAM judge, gpt-4o-mini | [run by OmniMemEval](https://github.com/MemTensor/OmniMemEval/blob/main/docs/user_memory/benchmark_results/beam.md) |
| Supermemory | 66.0 | gpt-4.1-mini | OmniMemEval's BEAM judge, gpt-4o-mini | [run by OmniMemEval](https://github.com/MemTensor/OmniMemEval/blob/main/docs/user_memory/benchmark_results/beam.md) |

The same memories in other hands or other settings. SAWM Basira 88.6, with gpt-5.6-luna answering. Supermemory 75.3, [its own figure](https://supermemory.ai/research/).

With Claude Haiku 5.5 answering, crag has 71.5, and 18 of the others in this table have more.

<!-- /scores -->

## Before you compare

- **Others report more on each of the three.** Some of them used the same grading model
  as ours. On BEAM 100K with OmniMemEval's judge the nearest other is 0.1 points below
  crag, and makers who used another judge report up to 92.1.
- **The answering model matters as much as the memory.** crag's BEAM answers came
  from Claude Sonnet 5.5, and most of the others from the older gpt-4.1-mini. The line
  under each table says where crag stands with the smaller Claude Haiku 5.5.
- **Judges differ too.** Many makers grade themselves with a model and a prompt of
  their own. Ours are the test's own prompts, word for word, for LongMemEval_S, the
  Mem0 paper's for LoCoMo and OmniMemEval's for BEAM.
- **The answer prompt counts.** The LongMemEval_S score uses the answer prompt that
  OmniMemEval publishes. With crag's own prompt it is 93.8% with Sonnet and 85.6%
  with Haiku.
- **A small gap means little.** We graded Synap's published LongMemEval_S answers
  with our script and got 475 right of 500, where Synap counts 478. crag has 477.
- **These runs are not today's crag.** They used the build of December 1, 2026
  (commit d9e3487), and each was run once. The LongMemEval_S run with Haiku was made in
  parts, 282 questions on a rented server on December 1 and the other 218 on
  December 21.
- **98.6% on LongMemEval_S came from a test build.** On December 23, 2026 Claude Opus 5.6
  answered 493 of the 500 right (98.6%) and Claude Opus 5.5 480 (96.0%), graded by
  LongMemEval's own judge, gpt-4o-2024-08-06. crag then handed over 60 notes and what
  goes with them, about 29,000 tokens a question, with a prompt of our own. That crag
  was a branch of 1.1 and no release, so the figure is in no table here. It is measured
  again on the release. [cc/PLAN.md](./cc/PLAN.md) has the setting, written before the run.

crag hands the answering model about 23,000 characters a question, or about 5,400
tokens.

## Run them

`CRAG_EXE` is crag 1.1 or newer: the scripts talk to `crag mcp`. For the published runs
they spoke to the crag of December 1, so what comes out today is a new measurement.

Every script writes one line per question to `runs/`, so a stopped run goes on where
it was. The keys pay for the models. The Sonnet runs cost about $37 for LongMemEval_S
and $31 for LoCoMo.

Put these in place first.

- `data/longmemeval_s_cleaned.json`, `data/locomo/locomo10.json`, and the BEAM parquet
  files in `data/beam/`.
- `runs/omni_prompts_ff13e4a.py`, a copy of `scripts/utils/prompts.py` from
  [MemTensor/OmniMemEval](https://github.com/MemTensor/OmniMemEval) at `ff13e4a`.

```sh
export ANTHROPIC_API_KEY=... OPENAI_API_KEY=...
export CRAG_EXE=/path/to/crag

# LongMemEval_S. The script starts crag by itself.
export LME_SAID=30 LME_REPLY_CHARS=2000 LME_ARMS=crag
export LME_ANSWER_MODEL=claude-sonnet-5-5 LME_OUT=lme500_sonnet.jsonl
python -I lme_all.py --budget 40
python -I rejudge_official.py --only lme --lme-run lme500_sonnet.jsonl

# LoCoMo. locomo.py writes the notes into a new ledger, locomo_present.py answers from it.
python -I locomo.py --db runs/locomo_deep.db
export LOCOMO_ANSWER_MODEL=claude-sonnet-5-5
python -I locomo_present.py --db runs/locomo_deep.db --budget 40
python -I rejudge_official.py --only locomo --locomo-run locomo_present_40_30_sonnet.jsonl

# BEAM 100K. The first line needs pyarrow.
python beam_prepare.py data/beam 100k
export BEAM_ANSWER_MODEL=claude-sonnet-5-5 BEAM_GRADE=0 BEAM_OUT=beam_100k_sonnet.jsonl
python -I beam.py --scale 100k --budget 20
BEAM_RUN=beam_100k_sonnet.jsonl python -I rejudge_crag_beam_omni.py
```

Leave out the lines that name Sonnet to let Claude Haiku 5.5 answer. The answers are
then in `runs/lme_all.jsonl`, `runs/locomo_present_40_30.jsonl` and
`runs/beam_100k.jsonl`, so name those to the judge.

`rejudge_official.py` refuses a grade from any other version of the judge than
`gpt-4o-2024-08-06` for LongMemEval_S and `gpt-4o-mini-2024-07-18` for LoCoMo.

## Where the numbers are

- [`results.json`](./results.json) has crag's scores, by kind of question, with the
  settings of each run.
- [`cc/results-opus.json`](./cc/results-opus.json) has the runs with the larger models.
- [`published.json`](./published.json) has the scores of the others, with who answered,
  who graded and where it stands.
- [`../chart.py`](../chart.py) writes the tables above and the picture in the
  repository's README from these two files.
