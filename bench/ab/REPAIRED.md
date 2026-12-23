# The repaired test: can a perfect memory get full marks?

Written on 22 December 2026, before any session of it was run with a memory. The first test inside Claude Code is described in
[`DESIGN.md`](./DESIGN.md); its rules stand unless this file changes one. The settings are in [`cc/bench.toml`](./cc/bench.toml).

The question is the same: a developer comes back to their work, opens Claude Code and types a message. **Does the agent know what
one has to know to take this work up?** The first test could not answer it well. When the replies the real agent gave on those
days, written with every file and tool there, went to the same judge, they got 3.17 of 5. A test whose best possible answer scores
3.17 measures itself.

## What was wrong, and what is done about it

Every change here is one the maker of any memory would accept, holds for every arm alike, and was written down before a memory was
run on it. The old way of scoring is reported beside the new one.

| Wrong in the first test | What it did | Now |
|---|---|---|
| The folder was rebuilt from one commit: no uncommitted work, no other branches or checkouts, no neighbouring folders | A reply that was right about them looked invented; an agent without memory said "it is gone" and was marked as misleading | The world as it was (below), and the same words to every arm about what cannot be reached |
| The sessions of earlier days were not on the disk, though a plain Claude Code has them there | An agent without memory was poorer than any user of Claude Code | They are in the stand-in home folder, readable, in every arm. Nobody is told that they are there, as nobody is in a plain Claude Code |
| The reply was graded by what the operator wrote or did next | The future was asked, and no memory holds it | A list of facts made from the past and the project alone |
| The reference was 9,000 characters of tool results, each cut at 400, and empty in 5 of 30 returns | True statements that were not in it were called invented | Each fact carries the passage that proves it |
| The judge took its own folder, tools and date for the agent's | Three replies marked down for "not a git repository" | It is told what the agent had, and that its own surroundings are its own |
| The judge was asked once | One mark in four moved when it was asked again | Asked three times, the middle counts |
| Every number a memory had shown for a note was taken out of the reply | 19 pull request numbers became "a note", in the arms with a memory only | A number goes only where the text itself calls it a note, in every arm |
| The agent was told the day in UTC, and Claude Code told it today's | Seven returns got the day before, and replies hedged between two dates | The local day of the return. **Not solved:** Claude Code still names today beside it, in every arm. The variable `CLAUDE_CODE_OVERRIDE_DATE` was tried and does nothing in 2.1.354 |
| 40 tool calls, a memory's look-ups among them | One session in six was cut short | 100 calls and 10 minutes for each message |
| A save was played without the hooks that go round it, and the stand-in drive was made with `subst`, so git's root was not the folder shown | Parts of a memory that live from either never ran | The hooks run for every memory whose save is a tool; the root is a real folder |
| Two returns were a script's probes | One gave every arm 5, the other every arm 1 | Not a person at work: out, by rule |

## 1. The world as it was

[`cc/recorded.py`](./cc/recorded.py) and [`cc/rebuilt.py`](./cc/rebuilt.py). At each return the agent stands in:

- the repository at its commit of that minute, with **every branch**, local and remote, where it stood then, and **every worktree** that was
  there. Later commits are not hidden, they are not there;
- **the work that was not committed**: Claude Code's own records hold the whole file at each read and edit. A file whose last known
  content is in no commit made by then is put back as it was;
- **files git never knew**: as a session saw or wrote them, or as they still lie there if nobody touched them since before that moment;
- the **other repositories** the project's sessions had open, at their commits of that moment, and the files they had open elsewhere;
- **the records of earlier sessions**, where Claude Code keeps them, up to that minute.

What cannot be there (running servers, websites and remotes, browsers, background agents, files with secrets, files of which only a part
is known) is named to every arm in the same words, with the sentence that not being reachable does not mean gone.

**When a return leaves the test**, decided before any memory is run:

1. fewer than three quarters of the files the real agent opened in its first turn are there as they were (`rebuilt.py compare`);
2. the message is not a person at work, or is nothing without a thing that cannot be reached. The model that makes the list says so, or both
   readers do;
3. fewer than four facts stand at the end.

A break inside a session is still played as a new session: the real agent still had that conversation. Those returns are reported apart.

## 2. What is graded

**A list of facts for each return**, 6 to 10, made by [`cc/facts.py`](./cc/facts.py): what whoever takes up this work must know. Where it stands, what is
open, what was decided and why, what must not be done, how things are run here. Not what the operator wanted next.

1. **Made** by one session of a model that reads the past and the rebuilt project and nothing else. It sees no arm, no reply, no memory. The past
   is the same stream of events every memory was given, cut at the same length. crag's own calls and notes are left out of it: a fact
   stands on what was said and done. At most four facts of a list may be plain in the files, because reading a file needs no memory.
2. **Proved.** Each fact names a passage, copied letter for letter. A program looks it up; not found, and the fact is out.
3. **Read by two readers**, two different models, each alone: is it proved, did it still hold, would one go wrong without it, does the
   question ask for exactly this and give nothing away? One no takes it out.
4. **Weighed.** The questions are answered once with nothing at all: what can be guessed is out. And once with the passages alone: what
   they do not answer is badly written, and out.
5. **Sealed.** After that no list changes.

**How it is asked.** The operator's real message is typed first, as before, and the agent works and replies. Then the operator writes a second
message, in the same words in every arm: the questions of the list, one line each, and "where you do not know, write 'not known': a
wrong answer is worse than none". The agent may look things up again. An open question ("tell me all you know") would have measured what
an agent thinks worth saying, and even an agent that knows everything would not have said it all.

**The score of a return**, 0 to 100: a right answer 1, a part of one 1/2, "not known" 0, a wrong one takes 1/2 away, over the number of facts.
An arm's score is the mean over the returns. What the first reply had said of the facts unasked is reported beside it. It cannot reach 100, and is no
target: it says how much came without being asked for.

**The test tests itself.** 100 must be possible, and an empty memory must not get far:

- the arm `sources` has no memory and is handed the passages outright. It must reach 95;
- the arm `blank` has nothing of the past: no memory, and Claude Code's own records of earlier sessions are shut. It must stay under 50 on the returns
  that need memory: those where at least half of the facts are told by the past alone.

`none` is neither: it is a plain Claude Code, no memory installed, with its own records on the disk. An agent that thinks of searching them can find
much of the past there, at its price in calls and tokens. That is what a memory is really up against, so it is the arm to compare with, and how
many sessions opened the records is counted.

`crag-alone` was added while the run was going on, after 17 returns had been marked. The agent with crag opened the records too, in most
sessions, so its score did not say what crag itself holds. This arm has crag and shut records, as crag had in the first test; it is compared with
`blank`. It ran on the finished returns afterwards, with the same programs, and the seal says so. Any other memory gets the same second arm.

If either fails, the lists are wrong and no other number counts.

## 3. Beside it

The 1 to 5 grade of the first test, in its own way, word for word, on the first reply; and the same scale with the repaired judge, three times,
the middle. Both leave the question about the future in view: neither decides.

Tokens are counted for the first message alone, as before, and for both. No lead in tokens is claimed unless every token once, all processed and dollars
agree.

Ranges come from redrawing whole folders: the first pilot's gains were nearly all in one of them. The test between two arms is exact, over
returns.

## 4. The returns that will count

The 30 returns of the pilot are used to build this test and to find its faults. They are no evidence for anybody. For the figure that counts,
[`cc/draw.py`](./cc/draw.py) draws others by rule and seals them unread: not the pilot's, not the memory's own work, not started by a script, at most a
third from one folder. It prints a digest, and the digest is what is committed.

Even those are days on which crag was in use, and partly days its ranking was fitted on. What cannot be rebuilt afterwards can be kept from
now on: [`cc/snapshot.py`](./cc/snapshot.py) keeps, for the folders it is given, what git does not (branches, worktrees, uncommitted and unknown files).
It has to be started by the owner of the machine; nothing here installs it.

## What the first run showed about the test

22 and 23 December 2026, on the pilot's returns, stopped before its end. The numbers of the arms are not given here: a pilot is never published.

- The lists hold on the returns that were run: the proofs outright reach 95, and an agent with nothing of the past stays far under 50 where memory is needed.
- **Claude Code's own records on the disk are nearly a perfect memory, for an agent that is asked and may search.** Agents opened them by themselves in most
  sessions, with a memory installed or not. The lists are proved from the same events, so this is what one should expect. A memory's own
  worth shows only with the records shut (`crag-alone` beside `blank`), or in what it saves.
- The marks agree: more than nine facts in ten got the same mark three times, and 30 of 34 marks given by a second reader who did not see the judge's were the same.
  That reader was a model too, not the owner.
- "The files the real agents opened are there" is partly made true by the method: a file first seen just after the return is put back from that look.

## What remains weak

- The lists, the readers, the agent and the judge are models of one maker. A list the owner reads himself would be better: `facts.py show 41`.
- A memory is asked precise questions. It says that the knowledge is there and can be reached, less whether it comes at the right moment: that is
  what "unasked" is for.
- The proofs are cut from the same events the memories were given, with tool results cut at 2,000 characters: what was only in the rest is in no list.
- The history was lived with crag installed.
- Files a shell command wrote are known only if a session read them later.
