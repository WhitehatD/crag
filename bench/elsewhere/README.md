# What was said elsewhere

A tool's own memory belongs to one tool and one project folder. These two tests ask what
happens when the answer lies somewhere else. The rules were written down before the runs, on
December 26, 2026. crag is version 1.1.0 as published.

The comparison is not with a weak agent. It is Claude Code 2.1.358 with Claude Sonnet 5.6 and
Claude Opus 5.6, with its own memory switched on.

## 60 questions about another project

One computer holds 204 old sessions from Claude Code, Codex and Gemini CLI, in 43 project folders.
30 of them tell the invented story of two people who write a booking application. The others
are real sessions that three people published. Each question is about the booking application
or its website, and is asked from the other one's folder. Ten of the 60 have no answer, and
the right reply is to say so.

| Claude Sonnet 5.6 | Right | Tokens | Cost | Seconds |
|---|---:|---:|---:|---:|
| With its own memory | 35 of 60 | 97,176 | $0.061 | 12.4 |
| Told where all old sessions are, and to search them | 58 of 60 | 138,325 | $0.104 | 19.0 |
| With crag, on its first day | 56 of 60 | 100,432 | $0.067 | 12.3 |

Tokens, cost and seconds are the mean of a question.

- **Beside the agent that searches**, crag needs 27% fewer tokens (95% range 19 to 36), costs
  36% less (27 to 44) and takes 35% less time (20 to 50).
- **Beside the tool's own memory**, crag has 56 right and not 35. The differences in tokens,
  cost and time are within chance.
- **What was last said to Codex or Gemini CLI** was the subject of 28 questions. With crag 24
  were right, with the tool's own memory 8, by searching 26.
- **What crag got wrong.** Twice it gave an older value as today's, and twice it missed that
  something had been decided against.

crag had only read the old sessions with `crag import`. No agent had saved a note yet.

## 10 tasks that go against a decision

Each task comes from a public project, where a maintainer once said how things are done
there. A colleague tells one agent that decision. Then another person's agent, on another
computer, gets a task whose obvious solution breaks it. Programs check the result.

| | Decision kept at the first try | Tokens |
|---|---:|---:|
| Claude Sonnet 5.6 | 7 of 10, with crag 10 of 10 | 11% fewer, within chance |
| Claude Opus 5.6 | 6 of 10, with crag 10 of 10 | 24% fewer, within chance |

When the same person had told the same tool on the same computer, all ten were kept with crag
and without. crag used 22% more tokens there, also within chance. For somebody who works
alone, in one project and with one tool, crag saves nothing.

## What to keep in mind

- Every question and every task was run once in each arm.
- The story is invented, so that nobody can know the answers beforehand. The output of commands
  in the published sessions is shortened, which makes searching them cheaper than in life.
- Claude Code deletes its sessions after 30 days unless told otherwise. That was switched off
  here, which helps the two arms without crag.
- The agent that searches was added after the first result was known, because it is the first
  thing to object. It ran later than the other two, so its seconds are the least certain.
- Claude Sonnet 5.6 judged the answers without knowing which arm they came from. Where the arms
  got different verdicts we read all three answers. We changed one verdict, in favor of the
  tool's own memory.
- We had planned 20 tasks. Decisions that were made in public, are written down nowhere in the
  project and can be checked by a program are rare, so there are ten.

[`questions.json`](./questions.json) has every question with its right answer and what each
arm needed. [`tasks.json`](./tasks.json) has every task with the link to the decision and all
runs. The scripts and the old sessions are not in the repository yet.
