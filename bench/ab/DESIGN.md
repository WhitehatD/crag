# How the blind test is built

There is one question. When a developer comes back to their work, which memory gives the
agent what it needs? Every system is measured the same way, from the same raw material,
through its own normal use.

These are the rules the test was written to. **The run of December 2026 did not keep
them all, so its result is not a fair comparison.**

- **Its own normal use (rule 2).** Mem0's clock was never set to the day of the events it
  read, so it dated them with the day of the test.
- **One input for all (rule 1).** Most of crag's notes had a headline and a subject that were
  written later. No other memory got those.
- **The cost beside the score.** What crag's notes cost the developer's own agent to write
  was left out.
- **Published with every variant (rule 7).** Only one of the three is in `results.json`, the
  one where the grader sees just the developer's next message.

It also ran on a rented server, not on the developer's computer. The numbers behind each
point are in [`README.md`](./README.md#what-is-wrong-with-the-december-result).

<!-- NOW bench/claude-code -->
The test is being run again inside the normal Claude Code, with the tokens counted. That
method is not in this file yet.
<!-- /NOW bench/claude-code -->
<!-- THEN bench/claude-code
The test is being run again inside the normal Claude Code, with the tokens counted. That
method is the second half of this file.
/THEN bench/claude-code -->

## Rules

1. **One input for all.** The developer's own agent transcripts, replayed in time order as
   events: `prompt`, `reply`, `tool_call` (name, input, output). Tool outputs are cut to
   the same length for every system. Nothing else is given to any system: no notes
   prepared by crag, no hand-built records.
2. **Each system learns through its own intake.** An adapter passes each event to the
   system the way the system's own integration would. A system whose integration takes
   only the conversation gets only `prompt` and `reply`; one that watches tool calls gets
   those too. crag gets what its hooks record, including the agent's own `save` calls,
   which are ordinary tool calls in the transcript, visible to every system.
3. **No future.** The replay stops at each test prompt before that prompt is ingested and
   asks every system for context. Nothing later has been ingested yet, so nothing needs
   filtering or rewinding.
4. **Each system answers as it would be used.** `context(prompt, folder)` returns the text
   the system would put in front of the agent at that moment: its own injected block if it
   has hooks (crag, claude-mem), its own search over the prompt if it is a library (Mem0,
   Zep, Letta, LangMem, Supermemory, the others).
5. **Same answer, same grader.** The same model writes the agent's opening reply from each
   context, every context cut to the same length. A grader that sees the replies shuffled
   and unlabelled scores each from 1 to 5 against what really happened next.
6. **Test prompts.** The first prompt of every session and every prompt after a break of an
   hour or more.
7. **Published with every variant.** Reshuffled order, a second grader, and the grader shown
   only the developer's next message (because the real sessions ran with crag, the real
   agent reply was shaped by crag's memory).

## The adapter

```python
class Adapter:
    name: str
    takes: set[str]          # which event kinds its own integration receives
    def ingest(self, event): ...            # one event, in time order, with its timestamp
    def context(self, prompt, folder) -> str: ...
```

Every system's model calls (extraction, summaries) use the same model, Claude Haiku 5.5,
and the same embedder where the system lets it be chosen, bge-small. What each one costs to
ingest the history is reported beside its score.

## How each system takes the history in

Two runs, as the systems are used: **day one** (only what the system captures by itself from the
sessions) and **after use** (that, plus the notes the agents chose to save, given to each system
through its own write call). The agents' saves are the `save` tool calls in the transcripts; their
text goes to every system that has a way to write a memory, so no system gets notes the others lack.

| System | Its own intake | Day one | After use | Context at a test prompt |
|---|---|---|---|---|
| crag | hooks: prompts, replies, tool calls | hooks | + `save` | its prompt hook's block |
| claude-mem | hooks: an observer model reads every tool call | observer | + `save_memory` | its session-start block |
| agentmemory | hooks: tool calls as observations | hooks | + `memory_save` | its context for the session |
| Mem0 | `add` of each turn's messages, model extraction | turns | + `add` of the note | `search(prompt)` |
| LangMem | memory manager over each turn, model extraction | turns | + the note | store search |
| Supermemory | a document per turn, its memory mode | turns | + document | `search(prompt)` |
| Letta | archival memory | turns | + `archival_memory_insert` | archival search |
| ai-memory, agentmem, basic-memory | only what an agent writes | nothing (scores as no memory) | the notes | their search |

A turn is the developer's prompt and the agent's reply to it. Every context is cut to the same
number of characters, AB_CONTEXT_CHARS (default 6000), for every system.

Zep (Graphiti) is not replayed: its extraction made about 0.6 model calls per event in a trial (a
projected $25-55 for the history), and in the earlier run where every tool searched the same notes
it scored 2.11 of 5, barely above no memory (2.00). Its number is reported from that run, labelled.
