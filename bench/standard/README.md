# Standard tests

The scripts behind the LongMemEval, LoCoMo and BEAM rows of the README, and
the scores they produced ([`results.json`](./results.json)). Each script
starts crag on a throwaway ledger, feeds it the benchmark's conversations the
way the hooks would, and answers each question from what crag recalls.

| Test | Script | Needs |
|---|---|---|
| LongMemEval_S | `lme_all.py` | `data/longmemeval_s_cleaned.json`, `ANTHROPIC_API_KEY`, `CRAG_EXE` |
| LoCoMo | `locomo.py`, then `locomo_present.py --arms chrono` on the ledger it built | `data/locomo/locomo10.json`, `ANTHROPIC_API_KEY` |
| BEAM 100K | `beam_prepare.py`, `beam.py --scale 100k`, then `rejudge_crag_beam_omni.py` | the BEAM parquet files, `ANTHROPIC_API_KEY`, `OPENROUTER_API_KEY` |

The OmniMemEval answer and judge prompts are read from a checkout of
MemTensor/OmniMemEval (`scripts/utils/prompts.py` at `ff13e4a`), copied to
`runs/omni_prompts_ff13e4a.py`. Every script writes one line per question to
`runs/` and can be stopped and resumed.
