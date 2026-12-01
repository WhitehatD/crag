# The blind test on your own sessions

Does a memory help an agent pick up your work after a break? This runs that on
your own Claude Code history, blind.

1. **Cases.** `cases.py` takes the first prompt of each of your sessions, and
   any prompt after a break of 2 hours or more, from
   `~/.claude/projects/*/*.jsonl`. With each it keeps what really happened next:
   the agent's reply once it had worked with tools, and your next message.
2. **crag's memory, as it stood then.** `deliver.py` copies your ledger, winds the
   copy back to just before each prompt (later notes, sessions and passages
   removed) and runs crag's real prompt hook on it. Your ledger is only read.
3. **Rivals, optional.** Each searches the same notes, saved before the prompt:
   `rival_agentmemory.mts` (agentmemory hybrid), `rival_aimem.py` (ai-memory's
   `memory_query`), `rival_mem0.py` (a Mem0 store built by `../mem0/run_mem0.py`).
   A rival runs only if its output file exists.
4. **Answer and grade.** `ab.py` has the same model (Claude Haiku 5.5) write the
   agent's opening reply once per memory, each memory cut to the length of
   crag's, plus once with no memory. A grader (Claude Sonnet 5.5) sees the replies
   shuffled and unlabelled and scores each from 1 to 5 against what really
   happened. It prints each memory's mean, wins and losses against crag with a
   sign test, and a bootstrap 95% interval of crag's lead.

```sh
export ANTHROPIC_API_KEY=...
python -I cases.py                         # AB_START / AB_END limit the dates
python -I deliver.py cases.json "$(command -v crag)"
python -I ab.py                            # about $0.01 a case with no rivals
```

Robustness, on the answers already written (`AB_REGRADE=ab.jsonl`):
`AB_SEED=other` reshuffles, `AB_GRADER=claude-haiku-5-5` changes the grader,
and `AB_REF=next` hides the real agent's reply from the grader. Use that last
one if your sessions already ran with crag, whose memory shaped that reply.

Only the answering and grading calls leave your machine, carrying your prompts,
the memory blocks and what happened next.
