# The full run on LongMemEval_S: one setting, written down before it

December 23, 2026, 02:40. Nothing of the 500 had been answered in this setting when this was written; what came out is at the end. Whatever the first official grading says is the figure.

## The setting

| | |
|---|---|
| Answers | Claude Opus 5.6 in the owner's signed-in, interactive Claude Code. A fresh session for each question, no tools, no second look |
| Reading effort | **high** (the 489 of December 22 were at medium, the default) |
| What crag hands over | `out/contexts/all-60.jsonl`: what crag's own `recall` answers to the question, with `limit=60`. About 29,000 tokens a question (before: 5,600) |
| Which crag | branch feat/accuracy-lme, commit 232bcb4. The notes are the old ones, by Claude Haiku 5.5 |
| The file's checksum | sha256 832603a230eed16c179293f03759220af722d98f521e886d98269353f5b75858. The program refuses any other file |
| Prompt | [prompts/final.txt](prompts/final.txt), the same for every question. It is the system prompt and holds what crag handed over |
| The user's message | [prompts/question.txt](prompts/question.txt): the date of the question, and the question |
| Judge | the test's own, gpt-4o-2024-08-06, with its own prompts |

So three things differ from the 489: what crag hands over, the prompt, and the effort. All three have to stand beside the new figure.

## How to run it

    subst W: <this folder>\out\w
    python -I run.py --tests top --models claude-opus-5-6
    python -I official.py top claude-opus-5-6 --follow
    python -I report.py --top

Then the same with `claude-opus-5-5`.

It goes on where it was if it is stopped (make the file `out/stop`; delete it before going on).

- A session is void when the program failed, or another model or more than one request answered, or the answer was cut off or refused. It is
  asked again, whatever it said. Each void session is kept in `out/void.jsonl`.
- A question that still has no answer at the end counts as wrong.
- Each answer is graded once. No second grading, no second run because the first was low.

## Which figures are given

1. All 500 questions.
2. The 379 nobody had looked at. This one flatters: every earlier wrong answer was read, and so is not among them. The old run has 379 of
   379 there. It can only show what the new setting breaks.
3. The 400 outside the 100 that were drawn by chance for looking at. The old run has 390 there. This is the fairest of the three, but its
   ten earlier wrong answers have been read as well, and that must be said.

## Why this setting

All trials used only the 121 questions one may look at. "Hard" are the 28 of them that some model or setting had got wrong at least once.
They were chosen for being wrong, so their share says nothing about the whole test. Each number is a fresh set of answers.

**What crag hands over matters most.**

| Handed over (same prompt, high effort) | Tokens | All 121 | The 28 hard ones, three times |
|---|---|---|---|
| 40 notes and what goes with them | 20,000 | 117 | 24, 24, 22 |
| **60 notes and what goes with them** | 29,000 | **119** | 26, 23, 26 |

The published contexts had 110 of these 121 right with the old prompt at medium effort. The difference between 40 and 60 may be chance.
60 was taken because it is the smallest amount at which no fact is missing on the released questions.

**The prompt matters a little, perhaps.** On an earlier version of the contexts (40 notes):

| Prompt | Effort | All 121 | The hard ones again | Length of an answer |
|---|---|---|---|---|
| OmniMemEval's, as published | medium | 112 | 22 of 28 | 480 characters |
| ours, longer replies | high | 115 | 21 of 28 | 500 |
| ours, short replies | high | 115 | 22 of 28 | 350 |

That is within chance. On the first contexts of the evening the old prompt was as good as ours. The short one was taken because it says the
answer first, and its answers are the easiest to read. One sentence was changed afterwards: when something was never said, the reply says
that it can't tell, before it names the nearest thing.

**The effort made no difference one could see.** The final prompt with 40 notes, on the 28 hard ones, twice each:

| Effort | Right | Share of answers with some thinking first |
|---|---|---|
| medium | 24, 25 | 89% |
| high | 24, 24 | 98% |
| extra high | 23, 24 | 98% |

High was taken without proof that it helps. In the run of December 22, at medium and with the old prompt, Claude answered 415 of the 500
without thinking first, and we would rather have lists and sums thought through. Extra high takes longer and brought nothing.

**It does not make things up more often.** We asked 103 questions after taking everything out of the context that comes from the chats
holding the answer. The right reply is then that it was never said. The old prompt said so on 101, ours on 100. In two cases both used
something else that was still there and does bear on the question. In the third ours named an exhibition from two and a half weeks before
for "two weeks ago", and said that the date fits only loosely. This was tried on the published contexts, not on the new ones. Ten more
questions are of this kind in the test itself; nine of them came out right every time in the final setting.

## Both halves together, checked before the run (03:02)

The 121 released questions, one fresh answer each, official judge:

| | Old prompt, medium effort | Our prompt, high effort |
|---|---|---|
| Published contexts, 5,600 tokens | 110 (the run of December 22, whose wrong answers are among these questions by choice) | 112 |
| `all-60`, 29,000 tokens | 117 | **119** |

Together they are no worse than either alone, so the setting stays. crag's side gives most of it: 7 questions with either prompt. The prompt and
the effort give 2, which chance could do as well. Claude Opus 5.5 gets the same setting after Opus 5.6, with the same rules.

From 03:01 on, 14 to 20 sessions may run at once instead of 6 to 8. That changes nothing in what is asked.

## What stays wrong, and why

In the final setting these came out wrong at least once in three. We leave them as they are and bend
no answer toward the key.

- **370a8ff4.** January 19 to April 10 is 81 days, or 11.6 weeks. The key says 15.
- **gpt4_2f8be40d.** The sister's wedding is in the chats, without a date. The key leaves it out. We count it and say that it has no date.
- **09ba9854_abs.** The key says no bus fare was ever given. The assistant had given one in the chats, and the answer names it as an estimate.
- **9ee3ecd6.** The answer is "You need to earn 100 more points", as in the key. The judge marks it wrong when the 300 needed in all are
  named as well. We do not leave the 300 out to please it.
- **37f165cf.** Right twice. Once the total was right and the answer added that January and March were never mentioned.

d851d5ba, where a $5,000 concert is in the chats and not in the key, came out right in the final setting and wrong once with 40 notes. It can go either way.

## What to expect

The last trial had 119 of 121. That is no forecast for the 500: these questions were used to choose the setting. We expect a few answers
that were right before to be wrong by chance.

## How the trials were done

- About 1,950 trial answers were graded, for $1.30. They are in `out/trial`, with their grades.
- Some rules of the prompt were written after reading wrong answers to released questions: take "last week" as loosely as people do; answer
  when a detail was left open and nothing speaks against it; leave out what-ifs; say that you can't tell when something was never said. They
  are worded for any question and name none.
- [trial.py](trial.py) refuses to ask or show a question that is not released.
- No untouched question, answer or context was read. The full file was only counted and compared by checksum.
- Three trials were stopped early, for speed or because a file had been replaced while it was being read. Their wrong answers were
  read, helped to word the prompt and went into the list of hard questions. No table above counts them. They are in `out/trial/old` and,
  for the contexts named `looked-40-60`, in `out/trial`.

## What came out (December 23, 03:11 and 03:18)

First and only official grading of each model:

| | All 500 | The 379 never looked at | The 400 outside the 100 drawn by chance |
|---|---|---|---|
| Claude Opus 5.6 | **493 (98.6%)**, before 489 | 377, before 379 | 395, before 390 |
| Claude Opus 5.5 | **480 (96.0%)**, before 478 | 371, before 375 | 384, before 383 |

Neither gain is more than chance (won 9, lost 5; won 13, lost 11). Claude Code gave two questions of Opus 5.5 to Claude Opus 4.8 on all six
tries; they have no valid answer and count as wrong. Of the wrong answers among the untouched questions only the number and the kind were
looked at.
