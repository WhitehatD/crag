# Standard tests

The scripts behind the LongMemEval, LoCoMo and BEAM rows of the README, and
the scores they produced ([`results.json`](./results.json)). Each script
starts crag on a throwaway ledger, feeds it the benchmark's conversations the
way the hooks would, and answers each question from what crag recalls.

| Test | Script | Needs |
|---|---|---|
| LongMemEval_S | `lme_all.py`, then `rejudge_official.py --only lme`; answered by Sonnet 5.5: `LME_ANSWER_MODEL=claude-sonnet-5-5 LME_ARMS=crag`, then `rejudge_official.py --only lme --lme-run lme500_sonnet.jsonl` | `data/longmemeval_s_cleaned.json`, `ANTHROPIC_API_KEY`, `CRAG_EXE`, `OPENAI_API_KEY` |
| LoCoMo | `locomo.py`, then `locomo_present.py --arms chrono` on the ledger it built, then `rejudge_official.py --only locomo`; answered by Sonnet 5.5: `LOCOMO_ANSWER_MODEL=claude-sonnet-5-5`, then `rejudge_official.py --only locomo --locomo-run locomo_present_40_30_sonnet.jsonl` | `data/locomo/locomo10.json`, `ANTHROPIC_API_KEY`, `OPENAI_API_KEY` |
| BEAM 100K | `beam_prepare.py`, `beam.py --scale 100k`, then `rejudge_crag_beam_omni.py`; answered by Sonnet 5.5: `BEAM_ANSWER_MODEL=claude-sonnet-5-5 BEAM_GRADE=0`, then `BEAM_RUN=beam_100k_sonnet.jsonl rejudge_crag_beam_omni.py` (`OPENAI_API_KEY` for gpt-4o-mini direct) | the BEAM parquet files, `ANTHROPIC_API_KEY`, `OPENROUTER_API_KEY` |

Claude Haiku 5.5 writes the notes and the answers. `rejudge_official.py`
grades the saved answers with each benchmark's own judge, prompts verbatim:
LongMemEval's `src/evaluation/evaluate_qa.py` on `gpt-4o-2024-08-06`
(temperature 0, 10 tokens, correct when the reply says yes), and the Mem0
paper's `evaluation/metrics/llm_judge.py` on `gpt-4o-mini-2024-07-18` (JSON
mode, temperature 0, correct when the label is CORRECT). It refuses a reply
from any other model version. It grades the references too: every note
crag saved pasted in (LongMemEval) and the whole conversation pasted in
(LoCoMo, `locomo.py`'s full arm). 4,580 answers graded for $1.16.

The OmniMemEval answer and judge prompts are read from a checkout of
MemTensor/OmniMemEval (`scripts/utils/prompts.py` at `ff13e4a`), copied to
`runs/omni_prompts_ff13e4a.py`. Every script writes one line per question to
`runs/` and can be stopped and resumed.
