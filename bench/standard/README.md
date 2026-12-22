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

| Test | Claude Sonnet 5.5 answering | Claude Haiku 5.5 answering | Graded by |
|---|---:|---:|---|
| LoCoMo | **94.7%** | 91.4% | the Mem0 paper's judge, gpt-4o-mini |
| LongMemEval_S | **95.4%** | 88.6% | LongMemEval's own judge, gpt-4o |
| BEAM 100K | **76.5** | 71.5 | OmniMemEval's BEAM judge, gpt-4o-mini |

BEAM counts points, not percent.

## Beside the scores others publish

The published scores at or above crag's that we found by December 22, 2026, and well known memories below it. There may be others. The link is where the score stands.

### LoCoMo

1,540 questions about long chats between two people.

| Memory | Correct | Answered by | Graded by | Whose run |
|---|---:|---|---|---|
| ByteRover | 96.1% | Gemini 3.1 Pro | Gemini 3 Flash | [self-reported, on 1,536 questions](https://github.com/campfirein/brv-bench) |
| ContextStream | 95.7% | Claude Opus 5.5 | gpt-4o-mini, the majority of three gradings | [self-reported](https://contextstream.io/benchmarks) |
| **crag** | **94.7%** | Claude Sonnet 5.5 | the Mem0 paper's judge, gpt-4o-mini | [our run](./results.json) |
| Zep | 94.7% | gpt-5.4 | gpt-5.4 | [self-reported](https://www.getzep.com/research/memory-benchmarks/) |
| livemem | 94.7% | Gemini Flash and Claude Haiku 4.5 | not stated | [self-reported](https://todofor.ai/blog/agent-memory-benchmarks-livemem) |
| Synap | 93.2% | gpt-5-mini | gpt-5-mini | [self-reported](https://www.maximem.ai/evals) |
| Supermemory | 93.0% | Claude Sonnet 5.5 | gpt-4o-mini | [self-reported](https://supermemory.ai/research) |
| Mem0 | 92.5% | not stated | not stated | [self-reported](https://mem0.ai/research) |
| Hindsight | 92.0% | not stated | not stated | [self-reported](https://hindsight.ai/oss/blog/2026/03/23/agent-memory-benchmark) |
| Backboard | 90.0% | Gemini 2.5 Pro | GPT-4.1 | [self-reported](https://github.com/Backboard-io/Backboard-Locomo-Benchmark) |
| Honcho | 89.9% | Claude Haiku 4.5 | gpt-4o-mini | [self-reported](https://plasticlabs.ai/blog/research/Benchmarking-Honcho) |
| Letta | 74.0% | gpt-4o-mini | not stated | [self-reported](https://www.letta.com/blog/benchmarking-ai-agent-memory/) |
| LangMem | 58.1% | gpt-4o-mini | the Mem0 paper's judge | [the Mem0 paper](https://arxiv.org/abs/2504.19413) |
| Whole chat pasted in, no memory | 90.3% | | | This only works because these chats are short. Same judge as crag, Haiku 5.5 answering |

The same memories in other hands or other settings. Zep 75.1%, [as listed by Backboard](https://github.com/Backboard-io/Backboard-Locomo-Benchmark). Zep 66.0%, [in the Mem0 paper](https://arxiv.org/abs/2504.19413). livemem 95.0%, the same answers, graded by its maker with gpt-4o-mini. Mem0 88.5%, [1,144 of its answers, graded again by the maker of another memory](https://dev.to/vbcherepanov/i-graded-my-memory-server-next-to-mem0s-published-answers-its-a-tie-and-here-is-how-mem0-gets-6n6). Mem0 68.4%, [in the Mem0 paper](https://arxiv.org/abs/2504.19413). Hindsight 89.6%, [in its paper](https://arxiv.org/abs/2512.12818).

With Claude Haiku 5.5 answering, crag has 91.4%, and 8 of the others in this table have more.

### LongMemEval_S

500 questions about long chat histories.

| Memory | Correct | Answered by | Graded by | Whose run |
|---|---:|---|---|---|
| ContextStream | 96.8% | Claude Opus 5.5 | LongMemEval's own judge, gpt-4o | [self-reported](https://contextstream.io/benchmarks) |
| ClickHouse Loom | 96.6% | Claude Opus 5.5 and gpt-6-luna | LongMemEval's own judge, gpt-4o | [self-reported](https://github.com/ClickHouse/loom/blob/main/docs/benchmarks/results.md) |
| Exabase M-1 | 96.4% | Gemini 3 Flash | Gemini 3 Flash | [self-reported](https://exabase.io/research/exabase-achieves-state-of-the-art-on-longmemeval-benchmark) |
| Graphon | 96.2% | not stated | LongMemEval's prompts, model not stated | [self-reported](https://graphon.ai/blog/ai-memory-benchmarks-2027) |
| AI-Memory-Book | 96.0% | gpt-6.2-sol | OmniMemEval's judge, gpt-4o-mini | [run by its maker with OmniMemEval](https://github.com/MemTensor/OmniMemEval/blob/main/docs/user_memory/benchmark_results/longmemeval.md) |
| Synap | 95.6% | Gemini 3.8 Flash, about 11K tokens with its 4.9K-token answer prompt | gpt-4o, LongMemEval's prompts | [self-reported](https://www.maximem.ai/evals) |
| Agent Zero Memory | 95.6% | gpt-5.5 | LongMemEval's own judge | [self-reported](https://arxiv.org/abs/2608.29606) |
| Chronos | 95.6% | Claude Opus 4.6 | LongMemEval's own judge | [self-reported](https://arxiv.org/abs/2603.16862) |
| **crag** | **95.4%** | Claude Sonnet 5.5 | LongMemEval's own judge, gpt-4o | [our run](./results.json) |
| Mastra | 94.9% | gpt-5-mini | gpt-4o | [self-reported](https://mastra.ai/research/observational-memory) |
| Hindsight | 94.6% | Gemini 3.1 Pro, 44K tokens | Gemini 2.5 Flash-Lite, its own prompts | [self-reported](https://agentmemorybenchmark.ai/dataset/longmemeval) |
| Mem0 | 94.4% | not stated | not stated | [self-reported](https://mem0.ai/research) |
| Supermemory | 94.0% | Claude Sonnet 5.5 | LongMemEval's own judge, gpt-4o | [self-reported](https://supermemory.ai/research) |
| Honcho | 90.4% | Claude Haiku 4.5 | LongMemEval's own judge, gpt-4o | [self-reported](https://plasticlabs.ai/blog/research/Benchmarking-Honcho) |
| Zep | 90.2% | gpt-5.4 | gpt-5.4 | [self-reported](https://www.getzep.com/research/memory-benchmarks/) |
| Every note pasted in, no memory | 72.2% | | | All of crag's notes handed over at once, Haiku 5.5 answering |
| Whole history pasted in, no memory | 60.2% | | | [All 115,000 tokens handed to gpt-4o. Not our run, Mastra lists it](https://mastra.ai/research/observational-memory) |

The same memories in other hands or other settings. Synap 95.0%, its published answers, graded by us with LongMemEval's judge. Hindsight 91.4%, [in its paper](https://arxiv.org/abs/2512.12818). Mem0 91.0%, [400 of its answers, graded again by the maker of another memory](https://dev.to/vbcherepanov/i-graded-my-memory-server-next-to-mem0s-published-answers-its-a-tie-and-here-is-how-mem0-gets-6n6). Zep 71.2%, [in its paper, on gpt-4o](https://arxiv.org/abs/2501.13956).

With Claude Haiku 5.5 answering, crag has 88.6%, and 14 of the others in this table have more.

### BEAM 100K

400 questions about chats of about 100,000 tokens.

| Memory | Points | Answered by | Graded by | Whose run |
|---|---:|---|---|---|
| past.dev | 92.1 | gpt-5.6-luna | gpt-5.6-luna | [self-reported](https://past.dev/benchmarks/beam) |
| Mastra | 83.3 | Claude Opus 5.5 | Gemini 3 Flash | [self-reported](https://mastra.ai/research/observational-memory-beam) |
| Graphon | 83.3 | not stated | Gemini 3 Flash | [self-reported](https://graphon.ai/blog/ai-memory-benchmarks-2027) |
| Exabase M-1 | 76.9 | Gemini 3 Flash | Gemini 3 Flash | [self-reported](https://exabase.io/research/exabase-achieves-state-of-the-art-on-beam-benchmark) |
| **crag** | **76.5** | Claude Sonnet 5.5 | OmniMemEval's BEAM judge, gpt-4o-mini | [our run](./results.json) |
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

With Claude Haiku 5.5 answering, crag has 71.5, and 11 of the others in this table have more.

<!-- /scores -->

## Before you compare

- **crag is not first on every list.** On LoCoMo and LongMemEval_S other makers
  report more, some of them with the same grading model as ours. On BEAM 100K crag
  has the highest score we know from OmniMemEval's judge, by 0.1 points. Makers who
  used another judge report more, up to 92.1.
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

crag hands the answering model about 23,000 characters a question, or about 5,400
tokens.

## Run them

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

# LoCoMo. Start crag on an empty ledger first. locomo.py writes the notes,
# locomo_present.py answers from the same ledger.
"$CRAG_EXE" daemon --db runs/locomo_deep.db --port 8832 &
python -I locomo.py --daemon http://127.0.0.1:8832
export LOCOMO_ANSWER_MODEL=claude-sonnet-5-5
python -I locomo_present.py --daemon http://127.0.0.1:8832 --budget 40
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
- [`published.json`](./published.json) has the scores of the others, with who answered,
  who graded and where it stands.
- [`../chart.py`](../chart.py) writes the tables above and the picture in the
  repository's README from these two files.
