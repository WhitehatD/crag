# The three tests on crag 1.1.0: one setting each, written down before them

December 25, 2026, 01:05. No question had been answered in this setting when this was
committed. Whatever the first official grading says is the figure.

## What changes, and what does not

The scores of December 23 are for texts an older crag handed over. LoCoMo and BEAM had
the texts of the published runs, which a script put together from what the program
found. Here every text is, word for word, what crag 1.1.0's own `recall` tool answers over MCP to
the question as it stands. That is what an agent gets.

| | LongMemEval_S | LoCoMo | BEAM 100K |
|---|---|---|---|
| Asked | `recall(query, project, limit=60)` | `limit=30` | `limit=60` |
| Tokens handed over (o200k) | about 29,000 | about 15,500 | about 28,000 |
| Answer prompt | [prompts/final.txt](prompts/final.txt), as in [PLAN.md](PLAN.md) | the published run's | the published run's |
| Effort | high | medium | medium |
| Answered by | Claude Opus 5.6 | Claude Opus 5.6 | Claude Opus 5.5 and Claude Opus 5.6 |
| Judge | gpt-4o-2024-08-06, the test's prompts | gpt-4o-mini-2024-07-18, the Mem0 paper's | gpt-4o-mini-2024-07-18, OmniMemEval's |
| Compared with | 98.6% | 96.2% | 77.4 and 72.8 |

- **The program:** rc/one bf63d00, built for Linux x64. The notes are the old ones, by Claude
  Haiku 5.5. The ledgers were made anew from the kept words and notes, and each thing has the time
  it has in the test.
- **LoCoMo gets less** because its chats are short. With `limit=60` crag would hand over about as much as a
  whole chat has, and that would say little about a memory.
- **BEAM is answered by both models** because the better figure of December was the older one's.
- **The channel:** `claude -p`, one fresh session a question ([through_p.py](through_p.py)), without tools, settings or servers.
  In December it was the interactive program. Which model answered is read from the reply.
- The checksums of the three files are in [release.py](release.py), which refuses any other.

## What was looked at before

No answer. Three counts of the texts, without a model:

| | December | Now |
|---|---:|---:|
| LongMemEval_S: questions with every message that holds the answer in the text, of 479 | 477 | 477 |
| LoCoMo: questions with every sentence the test names as proof in the text, of 1,535 | 1,283 | 1,359 |
| BEAM: words of the wanted facts that are in the text | 74.5% | 85.8% |

The amounts were chosen by these counts and the length of the chats: LoCoMo has 53.9% at 20, 88.5% at 30, 92.8% at 40
and 99.0% at 60. Under 30 crag quotes only the best part of each passage.

## Rules

- A session is void when another model answered, when there was more than one request, or when
  the answer was cut off or refused. It is asked again, three times at most, and kept.
- A question without an answer at the end counts as wrong.
- Each answer is graded once. No second run because the first was low.
- All questions are the figure. Those nobody ever looked at are given beside it.

## What came out

Added after the runs of December 25, 2026, 01:03 to 01:26. Nothing above was changed. Every
question has an answer, and each was graded once.

| | Answered by | December 23 | crag 1.1.0 | Never looked at |
|---|---|---:|---:|---:|
| LongMemEval_S | Claude Opus 5.6 | 493 of 500 = 98.6% | **494 of 500 = 98.8%** | 376 of 379 = 99.2% |
| LoCoMo | Claude Opus 5.6 | 1,482 of 1,540 = 96.2% | **1,476 of 1,540 = 95.8%** | 1,190 of 1,238 = 96.1% |
| BEAM 100K | Claude Opus 5.5 | 77.4 | **78.4** | 78.7 |
| BEAM 100K | Claude Opus 5.6 | 72.8 | **75.3** | 76.5 |

Question by question against December, and how often a difference at least as large comes from chance alone
(20,000 random swaps):

| | Better | Worse | By chance |
|---|---:|---:|---:|
| LongMemEval_S | 3 | 2 | 100% |
| LoCoMo | 22 | 28 | 48% |
| BEAM 100K, Opus 5.5 | 84 | 62 | 47% |
| BEAM 100K, Opus 5.6 | 97 | 62 | 6% |

So 1.1.0 is as good as what was measured in December, and none of these shows that it is better. More proof in the
text of LoCoMo (1,359 against 1,283) brought no more right answers.

At list price the answers cost $92, $149, $81 and $77. The grading cost less than a dollar.
