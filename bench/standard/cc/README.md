# The public tests with a larger model answering

crag's memory stays as it was in the published runs of December 21, 2026. The text it
handed over for each question was kept. Here that text goes, word for word and in the
same answer prompt, to another model. The test's own judge grades the answers.

Only the answering model changes, so a difference comes from the model.

| File | What it does |
|---|---|
| `tests.py` | The questions of the three tests, from the kept runs. Run it alone to see that they give the published scores |
| `chan.py` | Asks one question in a fresh session of the interactive Claude Code |
| `run.py` | Asks all of them, and goes on where it stopped |
| `official.py` | Grades with the published scripts' own functions |
| `report.py` | Writes the tables and `results-opus.json` |

## How a question is asked

- Claude Code runs in a terminal, as for a person, never with `-p`. It uses the sign-in
  that is already on the machine. No key reaches it.
- Each question has its own session and its own empty home folder. There are no tools,
  no servers, no memory and no settings of the owner.
- The question is the user's message. The system prompt is one line. Claude Code adds
  about 1,000 tokens of its own, such as the folder and the date.
- LongMemEval_S names a date in each question, and Claude Code is told the same date.
  For the other two tests it tells the model today's.
- The session's own record says which model answered. If it was another one, or if there
  was more than one request, the session is void and is asked again.

## Run it

You need the kept runs and data in one folder (`CRAG_STUDY`), and an empty folder with
nothing above it as the root in `channel.toml`. On Windows that is a drive letter made
with `subst`.

```sh
python -I tests.py                      # the published scores, from the kept files
python -I run.py --proof --tests lme    # 40 questions with Sonnet 5.5, to check the way of asking
python -I official.py lme claude-sonnet-5-5
python -I run.py                        # both Opus models, all three tests
python -I official.py lme claude-opus-5-5 --follow
python -I run.py --blind                # 60 questions with the memory left out
python -I report.py --write
```

To stop, make the file `out/stop`. Delete it and run the same command to go on.

The judge needs an OpenAI key. `official.py` reads it from the file named in
`CRAG_JUDGE_ENV`, and no other program sees it.
