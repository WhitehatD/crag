# crag with almost no footprint

The design that replaces the daemon and the neural model, the measurements that decided it, and how
it is built. Status: decided on 22 December 2026. Steps 1 and 2 of 8 are built and judged, and steps
2 to 8 are built at the same time ("Who builds what").
What is measured here comes from throwaway prototypes, except where it says "built".

## The decision

- **No process stays alive.** Each hook opens the ledger, answers, records what it saw and exits.
  `crag mcp` lives as long as its agent session.
- **No model runs when a question is asked.** A 2.5 MB encoder inside the program reads each note
  once, when it is saved, and adds the word pieces a question about it would use. A question is
  looked up in lists of words and pieces, and the matches are added up.
- **One SQLite file, with its own compact index.** Old text is packed. Nothing is deleted.
- ONNX Runtime, the 128 MB model download, the background service and port 8786 all go.

This joins two of the three prototypes: the runtime, index and packed store of *no-daemon*, and the
encoder of *save-time*. The combination was built and measured for this decision, because neither
prototype alone was the best at both speed and quality.

## The numbers that decided it

"Linux" is a Daytona sandbox with 4 vCPU and a synthetic ledger of public text (5,590 notes, 38,892
things seen). "Laptop" is Windows 11. Compare numbers within one row only. Own time is time above
starting the same program with nothing to do.

### Quality: which signals find the right note

All of these use the same ranker, run offline. Its weights were fitted without the questions they are
judged on. The verdicts are the scoreboard's, against today's crag with its model.

| Signals | real prompts, first 3 (n=351) | agent's own search (n=204) | LoCoMo, first 3 (n=630) | LoCoMo, 1/rank | LoCoMo, recall tool | Verdict |
|---|---|---|---|---|---|---|
| **today's crag** | 33.9% | 51.0% | 70.3% | 65.0% | 76.2% | |
| words | 36.5% | 58.8% | 68.6% | 61.3% | 73.7% | **worse** on 1/rank |
| words + word vectors (*no-daemon*) | 35.6% | 61.3% | 71.4% | 63.9% | 75.7% | cannot tell |
| learned terms (close to *save-time*) | 32.8% | 60.8% | 73.3% | 66.0% | 78.3% | cannot tell |
| **words + learned terms (chosen)** | **36.8%** | **61.8%** | **73.3%** | **66.2%** | **78.3%** | see below |
| words + vectors + learned terms | 36.8% | 60.8% | 73.2% | 65.3% | 77.6% | cannot tell |

Learned terms beat the word vectors on LoCoMo 1/rank (+2.4 points, interval +1.0 to +3.8) and in the
recall tool (+2.5, +0.5 to +4.4). With learned terms present the vectors add nothing, so their 3.9 MB
table is dropped.

The chosen design against today, measure by measure:

| Guarded measure | n | Today | Chosen | 95% interval | Verdict |
|---|---|---|---|---|---|
| own+LoCoMo, first 3 | 981 | 57.3% | 60.2% | +0.4 to +5.5 | better |
| own+LoCoMo, 1/rank | 981 | 52.0% | 52.9% | -1.2 to +2.9 | no worse |
| own, first 3 | 351 | 33.9% | 36.8% | -1.7 to +7.4 | no worse |
| own, 1/rank | 351 | 28.7% | 28.9% | -3.5 to +3.8 | **cannot tell** |
| own-tool | 204 | 51.0% | 61.8% | +3.9 to +17.6 | better |
| LoCoMo, first 3 | 630 | 70.3% | 73.3% | 0.0 to +6.0 | no worse |
| LoCoMo, 1/rank | 630 | 65.0% | 66.2% | -1.5 to +3.8 | no worse |
| locomo-tool | 630 | 76.2% | 78.1% | -1.1 to +4.8 | no worse |
| current | 20 | 70.0% | 100% | +10 to +50 | better |
| stranger | 80 | 2.5% | 0% | -6.2 to 0 | **cannot tell** (2 questions) |
| offtopic, silent | 40 | 0% | 0% | | no worse |

- The LoCoMo, `current` and `stranger` rows went through the real hooks and tools on Linux. The `own`
  rows come from an offline copy of the ranking, because those prompts may not leave the owner's
  machine. Checked against a real run of *no-daemon*, that copy gave the same five notes in the same
  order on all 204 agent searches, and scored 1.7 points lower than the real hooks on prompts.
- `seen` was not measured for this combination on the real ledger. *no-daemon*, whose code for it is
  kept, scored 97.3% against 92.0%.
- **No guarded measure is worse. Two are too close to call at this sample size, so the guard is not
  yet passed.** The steps below may not end with either of them worse.
- LoCoMo is licensed CC BY-NC, so it may judge the ranking but not shape it. Fitted on real prompts
  alone, the ranking still gives 36.2 / 60.8 / 72.7 / 66.0 / 78.3% on the five columns above, with the
  same two measures undecided. That is how the shipped weights are fitted.
- Built: the shipped weights come from real prompts alone, with one rule added. More of what a question
  asks for may not lower a note, and age may not raise one. The free fit broke it, by setting signs that
  say nearly the same against each other. Under the rule three of the fourteen signs are worth nothing
  and are gone, and with the prototype's encoder the five columns read 36.5 / 61.8 / 73.5 / 66.6 / 79.0%.

### What was only said

Today a prompt also quotes up to three passages of what was said in other sessions, found by meaning.
Both daemonless prototypes dropped this, and the guard does not measure it. It matters: the note in
`crates/crag/src/hook.rs` credits these quotes with raising LoCoMo answers from 74.4% to 84.3%.

LoCoMo's dialogues were lived through the hooks and 759 questions asked. Does the ranking find a turn
that holds the evidence?

| | first 1 | 3 | 5 | 10 | 20 |
|---|---|---|---|---|---|
| today, with its model | 50.1% | 72.7% | 80.6% | 86.8% | 92.0% |
| words | 52.7% | 72.9% | 80.1% | 85.2% | 89.5% |
| **words + learned terms** | **53.9%** | **75.6%** | **81.6%** | **86.8%** | **91.7%** |

| What a prompt quotes | holds the evidence | tokens |
|---|---|---|
| today: up to 3 above a similarity floor, 320 characters each | 31.4% | 129 |
| 1 of 160 characters | 25.4% (worse) | 40 |
| **1 of 200 characters, no floor** | **36.4%** (+0.7 to +9.1) | **49** |
| 1 of 320 characters | 45.5% | 78 |

Holding the evidence means at least half the words of the evidence turn. Today's row leaves out one
more filter the hook applies, so it is if anything too kind to today. The passages' ranking was fitted
on other LoCoMo conversations; the shipped one may not be (see above). Built, and ranked by the shipped
weights, it finds as much: see "What step 3 settled".

So the feature stays, needs no model, costs less, and loses the one similarity cutoff crag still had.

### Cost

| | Limit | *on-demand* | *save-time* | *no-daemon* | Chosen |
|---|---|---|---|---|---|
| Program, Linux x64 | 8 MB | 7.9 + 17.6 model | 7.9 | 7.9 | 6.9 (slice, see below) |
| When nobody uses it | nothing | nothing after 20 s | nothing | nothing | nothing |
| Peak memory of a call | 40 MB | 91 MB resident | 18 MB | 11 MB | 11 MB |
| Prompt hook own p95, Linux | 10 ms | 33 ms | 7.8 ms | 7.2 ms | 8.1 ms |
| Prompt hook, processor time | | about 50 ms | 4.9 ms | 2.8 ms | 2.6 ms |
| Prompt hook p95, a tenth of a core, 64 MB | 100 ms | 507-600 ms | 16-99 ms | 5 ms | 7-11 ms |
| Ledger, of the original | 25% | 116% | 24% | 17% | about 18% (estimate) |

MB here is 2^20 bytes, as the scoreboard prints it. For *save-time*, *no-daemon* and the chosen build,
the own p95 and the processor time of the prompt hook come from one sandbox, by turns, 120 calls each.
The other cells are each prototype's own report, except the chosen build's, which were measured here.

*on-demand* is ruled out by its own numbers: a transformer at question time cannot meet the hook
limit, and it does not find more (LoCoMo first 3: 71.4%).

More on the chosen build, on Linux. The timings by turns, the crowd and the kills were run just before the
small fix that rule 4 below describes, and were not repeated after it:

- Other hooks, own p50 / p95: after a tool 0.8 / 4.9 ms, before a tool 0.7 / 0.9, turn end 0.9 / 5.5.
- 200 hooks at once, 1,200 in all: none failed, the slowest took 87 ms, all 960 things seen were kept.
- 15,564 processes started in 60 s and 7,741 of them killed: none of 7,439 answered saves was lost, and
  the ledger passed its integrity check.
- An index of 200 notes built on ARM64 (emulated), encoder included, is byte for byte the one built on
  x64. So were 20 of 20 recalls and 20 of 20 prompts.
- The encoder takes about 50 ms of processor a note. A whole old ledger took 276 s of processor.

## How it works

### Tables

All are derived from `insights` and `observations` except `seen_block` and `attic`, which hold rows
moved out of older tables.

| Table | Holds |
|---|---|
| `note_part` | up to 8,192 notes: number, time, project, lengths |
| `note_list` | for each part and term, the notes it is in, with a weight. A term is the hash of a stemmed word (top bit set) or a word piece of the encoder (top bit clear) |
| `note_new` | notes not yet folded into a part, each with its terms and whether the encoder has read it |
| `note_changed` | numbers of notes added, changed or deleted, written by triggers on `insights` |
| `note_project` | the number each project goes by in a part |
| `seen_block` | rows of `observations`, packed 128 KB at a time |
| `seen_part`, `seen_list` | the word index of those rows; and, in parts of their own, passages of what was said with their learned terms |
| `seen_new`, `seen_folder` | passages that are not in a part yet, with their terms and how far they have been read; the number each folder goes by, with its project and harness |
| `session_now` | one row a session: files touched, last reply, searches, notes already shown |
| `attic` | rows of tables only the retired engine read, packed whole |

`insights`, `note_refs`, `note_files`, `note_origin` and the other tables notes live in do not change.

### The calls

- **Prompt.** One read transaction: the session's row, the lists for the words and pieces of the
  prompt, the last reply and the session's record, then the ledger is asked, best first, which notes
  still stand. The answer is printed. Then one short write transaction records the prompt.
- **After a tool, turn end.** Answer first, then one write transaction.
- **Before a tool.** Reads only.
- **Save.** Git is asked about the files first. Then one transaction, synced to disk before the reply:
  the note, its relations, and its own words in `note_new`. After the reply the bridge has the
  encoder read the note. The next call on the same bridge waits for that to end.
- **Recall.** As a prompt, plus the search over what was seen. A deadline of 10 s covers git too.
- **`crag tidy`.** Folds, packs, has the encoder read what waits, and runs the jobs that are due. A
  hook or a bridge starts it, detached and at low priority, when enough has gathered. A file lock lets
  one run at a time, and the system releases the lock when a process dies.

Where a second process cannot be started, the turn-end hook does one bounded piece of the same work.

### Rules the prototypes paid for

1. **The write-ahead log is emptied, not just copied back.** With no process holding the ledger, SQLite
   forgets how far it had copied, and every open reads the whole log again: 30 to 47 ms a hook. Once
   the log passes 512 KB, whoever just wrote copies it back and truncates it, without waiting for
   others.
2. **The ledger is put into write-ahead mode whenever it is not.** In the old journal mode one hook
   waited 96 s behind others.
3. **Static Linux builds bring their own allocator.** musl's makes about a thousand system calls a hook
   and keeps what SQLite frees.
4. **Folding takes only notes the encoder has read.** The first build of this design folded notes too
   early, and they never got their learned terms. That cost about a point on every LoCoMo measure and
   showed only through the real hooks.
5. **Which note stands is asked of `crag_core::subject`,** never worked out a second time in the index.
6. **What leaves a table of the index is overwritten.** A note moves from table to table before it is
   deleted, and a copy left in the free space would outlive it.

### Several writers at once

SQLite allows one writer at a time and any number of readers beside it. Writes are kept under a few
milliseconds: everything slow (reading, git, the encoder, packing) happens before the lock is asked
for, and `BEGIN IMMEDIATE` takes it at once, so no transaction can fail half way for want of it. Waits
are short, random and bounded: 3 s for a hook, 10 s for a save. Past that a hook still prints its
answer, says that the moment was not kept, and `crag status` counts it; a save is refused with the
reason. There is no shared process whose silence can stop everybody, which was the live failure.

Write-ahead mode needs memory shared between processes, so it does not work over a network file
system. There crag falls back to the rollback journal: correct, and slower with several at once.

### Killed at any moment

A commit is whole or absent. A killed hook loses at most the moment it was recording. A killed save
that had answered is on disk. Folding and packing build new rows beside the old ones and swap them in
one transaction, so a killed `tidy` leaves work to do again and nothing half done. After a power cut,
saves are kept because they are synced; the last seconds of things seen may be missing.

### Where nothing is as usual

- No home folder: the ledger is made in the temp folder.
- A folder that cannot be written, or a full disk: answers still come, read from the file as it is. A
  save says why it is refused.
- A wrong clock: age only ever lowers a note's place and is never negative. A save is never dated
  before the note it follows on its subject, so the newest value stays the current one.

## Moving an existing installation

Nobody has to do anything. The new program starts the move the first time anything runs it: a hook, a
bridge, or the old service at the next login.

1. **Add, change nothing.** The new tables and triggers are made and every note is indexed by its own
   words (seconds). From here hooks and tools work without the daemon. An older daemon that is still
   running can go on using the same ledger: what it writes is marked by the triggers and indexed by
   whoever looks next.
2. **End the old service.** Its registration (Task Scheduler, launchd, systemd) is stopped and removed.
   `crag daemon`, which that registration starts, now only does this and exits with success. On macOS
   the registration has to go first, since launchd restarts whatever exits. A daemon somebody started
   another way is left alone: steps 3 to 5 wait until it is gone, and `crag status` says so.
3. **Read.** The encoder reads the notes, newest first, then what was said. The largest
   ledger we have took 7 minutes for its notes on three low-priority threads of a laptop, and what was
   said in it is about as much text again. It may be interrupted at any point. Until it reaches a note,
   that note is found by its own words.
4. **Pack.** Old rows move into blocks a few hundred at a time. Each batch is unpacked again and
   compared before the originals are deleted, in the same transaction. Until this ends, the old
   full-text index answers for the rows it still covers. Then the retired tables are packed into
   `attic` the same way.
5. **Give the space back.** The file is rebuilt once when nobody is using it and there is room. If not,
   it stays larger and its free pages are used first.
6. **The model folder** `models--Xenova--bge-small-en-v1.5` is deleted from crag's own home. A folder
   named by `CRAG_MODELS` is left alone, since others may use it.

Hook and tool entries written by an older `crag init` keep working: `--url` is accepted and ignored.

**The way back.** An older crag cannot read a packed ledger. `crag unpack <new file>` writes a copy in
the old format. The same command is the proof that nothing is lost: a test packs a ledger, unpacks it
and compares every row of every table.

## What becomes of each part

| Today | Then |
|---|---|
| the daemon, its HTTP routes, token and port | gone from devices. The functions behind the routes stay and are called directly |
| `crag serve` | unchanged, behind the build feature `server`: its own image and download, not in the device program. It keeps axum and tokio |
| the hooks | the same commands and moments, now doing the work themselves |
| ONNX Runtime, fastembed, hf-hub, the `embed` feature | removed |
| core sync every 5 minutes | the bridge syncs at its start, 2 s after a save to a shared core, and on a recall when the last sync is over 5 minutes old, without making the answer wait. No shared core, no network |
| usage reports and the account heartbeat | done by `tidy` when they are due. Same consent, same contents |
| who wrote a message, which session saved a note | after the turn-end hook has answered, from the end of the transcript; older ones once, by `tidy` |
| `crag index` | does what `tidy` does, and waits for it |
| `--ledgers` and `/close` | gone. Benchmarks name a ledger with `--db` |

## Crates

`crates/crag-find` is new: words, word pieces, encoder, list format and ranking. It takes bytes and
gives bytes, with no database, files, clock or threads, and builds for `wasm32-unknown-unknown`, like
`crag-record`. A browser can then search a core with the same code and get the same order.

For the same order everywhere it uses no system mathematics and no fused multiply-add, and its sums
are made in one fixed order.

Built: the crate splits a note into sentences and picks a question's words itself, since a browser needs
both. crag-core has no copy of either any more.

## Where it runs, and how that is checked

| Target | Built | Tested |
|---|---|---|
| Linux x64, ARM64, ARMv7, RISC-V 64, one static file each | one Linux runner, `cargo-zigbuild`, musl | x64 and ARM64 on real runners; ARMv7 and RISC-V emulated |
| Windows x64, ARM64 | Windows runners | the same runners |
| macOS Intel, Apple | macOS runners | the same runners |
| FreeBSD x64 | the Linux runner | a virtual machine; released only when that passes |

Checks on every change:

- **Size**: no device program over 8,388,608 bytes. The measured slice is 7,262,104 bytes on Linux x64,
  7,191,552 on Windows x64 and 6,891,136 on ARM64. It lacks `init`, cores, sync and TLS, which
  *save-time* had in 8,259,984 bytes with axum and tokio still inside. The room is real but small.
- **Same answers**: one public ledger built and asked on every target must give the same bytes.
- **Almost nothing**: an empty image, 64 MB, a tenth of a core, read-only root, no network, an unknown
  user, no home. Also Alpine, Debian 10, Amazon Linux and the AWS Lambda base image.
- **Crowd and kill**: 200 hooks at once, then a minute of random kills. Nothing failed, lost or left
  running.

Before a release, by hand: the scoreboard on the owner's ledger, and one run each on Lambda, Cloud Run,
E2B, Daytona and Termux. The Linux download also keeps its old `-gnu` name, for installers already out
there.

## The seam for the signed record

The record (branch `feat/record`: `crag-record`, `crag-crypto` and `crag-core/src/record`) merges later.
It already works in processes that live for one call and does not know the daemon. It writes
`insights` itself, as a view of the signed entries. This design meets it in four places:

1. **Triggers, not calls.** Anything that writes `insights`, whether a save, an entry taken in, a sync
   or an import, marks the note in `note_changed`. The record needs no knowledge of the index.
2. **`Change::commit`** calls `view::merge_index` today, to clear erased words out of the old full-text
   index. That becomes `index::settle(conn)`: in the same transaction it indexes what changed and
   rewrites every list that held a deleted note. Hashes of an erased note's words must not outlive it.
3. **Which note answers a subject** is asked through `crag_core::subject`. When the record gives a
   subject two answers, search shows both with no change here.
4. **Signing happens inside the save's transaction**; the encoder stays outside it. Learned terms are
   never signed: any copy can make them again, byte for byte.

`ring`, which the record uses, builds for every target above. Its FIPS option (AWS-LC) is for the
server and is not part of the size limit. Migrations 63 (record) and 64 (history import) are taken on
other branches; this work has 65 to 68 and is renumbered at the merge.

## What is given up

- **Fewer notes a prompt.** Five and a quote, not eight and a list of numbers. On LoCoMo the right note
  is shown 78% of the time against 82%; on real prompts 43.9% against 41.9%. Shown *or numbered* on
  real prompts falls from 53% to about 44%. Six notes would give 47.6% and 79.8%, eight 51.9% and
  82.2%; each more note costs roughly 17 tokens a prompt (an estimate).
- **Meaning at question time.** A question in words that neither the note nor the encoder thought of is
  not found. The full model's advantage there did not show in any measure we have.
- **One daemon for several containers over HTTP.** They mount the ledger's folder or share a core.
- **An older crag reading a packed ledger.** See the way back.

## Limits it does not meet

- **Silence when nothing is useful.** It speaks on all 40 off-topic prompts, as today. Silence needs a
  cutoff on similarity, which AGENTS.md rules out, and the score could not carry one: silencing 80% of
  off-topic prompts would cost 8% of the right answers with one prototype's score, and silencing 95%
  would silence 80% of real prompts with the other's.
- **Ten prompts at once on a tenth of a core**: 400 to 450 ms against 100. They need about 30 ms of
  processor and get 10 ms in every 100.
- **Peak memory while moving a ledger**: 65 MB against 40 in the prototype, which finished inside a 64 MB
  container. Reading and folding the notes is down to 38 MB (step 2, below). Packing is not measured yet:
  smaller batches should fix it, and step 6 has to show that.
- **Silence about strangers**: of 80 questions about people it was never told of, crag names some note at
  every one, and today's crag stayed silent at two. That too would need a cutoff.

## Not settled

- **Share-alike texts.** Most of what the encoder learned from is CC BY-SA. The program holds none of it,
  only numbers learned from what another network says of it. Whether a licence reaches that far is not
  settled in law, and is the owner's call before release. That other network was itself trained on
  ELI5, GooAQ and MS MARCO, and is published under Apache-2.0.
- The chosen build was not timed on Windows. *no-daemon*, which does the same work, had an own p95 of
  7.7 ms for a prompt there.
- macOS, FreeBSD, Windows ARM64, Termux, Lambda, Cloud Run and real ARM hardware: nothing has run there.

## What step 1 settled

**The texts the encoder learns from.** Leaving ELI5 out was not enough. GooAQ, by the prototype's recipe the
largest source, says in its own README that it "should not be used for any commercial purposes", and the
news sentences came with no licence at all. Both are out too. Questions and best answers from twenty everyday Stack Exchange sites
and one question for each paragraph of SQuAD took their place. `tools/encoder/README.md` lists every
source with its licence, and `sources.json` pins each file by its hash.

| Built, on Linux | n | Prototype | Shipped | 95% interval |
|---|---|---|---|---|
| LoCoMo, first 3 | 630 | 73.3% | 74.1% | -0.3 to +1.9 |
| LoCoMo, 1/rank | 630 | 66.2% | 66.6% | -0.4 to +1.2 |
| LoCoMo, recall tool | 630 | 78.3% | 79.2% | -0.3 to +2.2 |

These are offline figures, from the ranking alone, like those of the table of signals above. Through the
real hooks the prototype gave 78.1% on the last.

**The same bytes everywhere.** A golden test of twelve texts, in five languages and more scripts, gives the
same bytes on x64 with and without AVX2, on emulated ARM64, ARMv7 and RISC-V, and as WebAssembly. CI runs all but the last.

**Speed**, in one sandbox by turns: 2.18 ms to read a text of 90 characters, against 2.04 for the prototype's
hand-written instructions, and 2.55 without AVX2. A question with its reply, asked of 5,590 notes held in
memory, takes 0.6 ms (p95 1.0).

**The program does not change.** crag built before and after this step is the same file, byte for byte
(Linux x64), so the scoreboard's figures for it stand.

## What step 2 settled

**Notes are found no worse than by today's crag with its model, and mostly better.** Asked through the real
hooks and tools: the owner's prompts on the owner's machine, the public questions in a sandbox (Linux, 4
vCPU), all against today's crag on the owner's machine.

| Guarded measure | n | Today | Step 2 | 95% interval of the change | Verdict |
|---|---|---|---|---|---|
| own+LoCoMo, first 3 | 981 | 57.3% | 61.1% | +1.2 to +6.3 | better |
| own+LoCoMo, 1/rank | 981 | 52.0% | 54.6% | +0.7 to +4.6 | better |
| own, first 3 | 351 | 33.9% | 37.9% | 0.0 to +8.0 | no worse |
| own, 1/rank | 351 | 28.7% | 32.6% | +1.0 to +7.2 | better |
| own-tool | 204 | 51.0% | 61.3% | +3.4 to +17.2 | better |
| LoCoMo, first 3 | 630 | 70.3% | 74.0% | +0.5 to +7.0 | better |
| LoCoMo, 1/rank | 630 | 65.0% | 66.9% | -0.6 to +4.5 | no worse |
| locomo-tool | 630 | 76.2% | 79.0% | 0.0 to +5.7 | no worse |
| seen (not touched by this step) | 150 | 92.0% | 92.0% | 0.0 to 0.0 | no worse |
| current | 20 | 70.0% | 100% | +10.0 to +50.0 | better |
| offtopic, silent | 40 | 0% | 0% | 0.0 to 0.0 | no worse |
| stranger | 80 | 2.5% | 0% | -6.2 to 0.0 | **cannot tell** (2 questions) |

- The shipped weights were fitted on all of the owner's prompts, so the `own` rows are a little kind. How
  much, offline: 37.3 / 29.2 / 61.3% with those weights, and 37.3 / 28.9 / 61.3% when each prompt is judged
  by weights that had not seen its fifth of the time line.
- No other sign helped: whether a note is of the innermost project, saved that day, long, or has a subject
  or a headline moved no held-out score by more than half a point.

**An older note's place is worth 1 less to the newest on its subject** (`FOLLOWED` in `rank.rs`). The newest
is shown where its own words put it, or a little below where the older one's did, whichever is higher.
Given the older one's place outright, as before, it came above notes that answer better: 27.8% 1/rank on
held-out real prompts against 28.9% (the agent's own searches went the other way, 62.3 against 61.3%, two
questions of 204). Which note is the newest is still asked of `crag_core::subject`.

**The container that gave 19 of 20 was asked later, not differently.** A note's age counts in its place, so two
that nearly tie change places as time passes. The check asked with room to spare first and in 64 MB some
minutes after, each by the clock of the moment. 200 prompts of public text, one thing changed at a time:

| Changed | The same notes in the same order | Groups of twenty with one or more changed |
|---|---|---|
| nothing | 200 of 200 | none |
| 64 MB and a tenth of a core | 200 of 200 | none |
| the clock, 2 minutes on | 198 | 2 of 10 |
| 5 or 10 minutes | 196 | 3 of 10 |
| 30 minutes | 191 | 5 of 10 |
| an hour | 184 | 7 of 10 |

The scoreboard now asks everything it compares answer by answer at one time.

**Nothing of a deleted note is left in the file.** The first version overwrote what it deleted from the lists,
but not the copies made as the note went from waiting to read to folded. A test looks for the number of a
deleted note's word in the bytes of the file, at each stage. In write-ahead mode the older pages stay in the
file until the log is copied back.

**Cost**, on Linux with the synthetic ledger of 5,590 notes:

| | First version | Now |
|---|---|---|
| All notes read and folded, four threads: peak memory | 92 MB | 38 MB |
| the same: processor, written | 385 s, 241 MB | 383 s, 273 MB |
| A question asked with its reply and record, warm | 4.0 ms | 0.9 ms |

- Parts are joined list by list and never taken apart into notes.
- Whether a handoff has a newer one is asked only of handoffs, and off an index by project and date
  (migration 65), where every note of every project shown was read before: 0.4 s from a cold disk.
- A note saved is indexed in 0.3 ms. One edited or deleted takes about 0.1 s, since every list of its part
  is looked through, and joining 700 notes to a part of 4,800 holds the writer's place for 0.2 s.

## What step 3 settled

Built: what was seen and said is packed and searched by the new index, and ONNX Runtime, fastembed, hf-hub,
the model and the feature `embed` are gone from the dependency tree.

**A passage is what is found of what was said**, as before: turns of one session joined up to 600
characters, a longer one cut. Each turn alone, given back with its neighbours, was tried on the same
759 questions and finds less (the evidence in the first 10 for 82.7% against 87.6%, offline). Its text is
read from the rows, so no copy of it is kept.

**Quality.** "Joined" is this step with steps 2 and 7 merged for the purpose; crag 1.0.8 with its model
is asked in the same kind of sandbox (Linux, 4 vCPU). `past` and `past-tool` are the new guarded sets of
the scoreboard: LoCoMo's conversations lived through the hooks, no note saved, 759 questions.

| | n | Today | Joined | 95% interval | |
|---|---|---|---|---|---|
| `past`: the prompt's quote holds the evidence | 759 | 29.4% | 39.5% | +5.8 to +14.2 | better |
| `past-tool`: the recall reply holds it | 759 | 17.8% | 54.3% | +32.8 to +40.2 | better |
| the evidence is in the first 10 passages | 759 | 86.8% | 87.9% | | |
| `seen`, the owner's ledger, all of it packed (Windows) | 150 | 92.0% | 96.0% | 0.0 to +8.0 | no worse |

Asked over HTTP, without the hook's own filter, today's quotes hold the evidence 31.4% of the time, as in the
table further up, and the new one 41.2%. The quote begins where a line or a sentence does when two stretches have as
much of the question: 41% against 35% for a window that begins anywhere (offline).

`seen` needs the reply to say when else the very same was seen (`also`), which step 7 prints. Without
that it is 88.7%: an identical copy stands in the place of 14 of the 150.

A recall gives rows and passages by turns, a row first. On `past-tool` that is worth 4 points over
rows alone.

**Size**, on the owner's ledger of 488 MB (tables with their indexes, MB):

| | Before | After |
|---|---|---|
| `observations` | 132 | 0.9 |
| its full-text index, `passages` and theirs | 118 | 0 |
| `note_sentences`, `source_embeddings` | 97 | 0 |
| `seen_block`: 108.6 MB of text packed | | 33.9 |
| `seen_list`, `seen_part` | | 32.6 |

38,892 rows of 38,892 were the same after, read by a second decoder written in Python. They were also the
same on a synthetic ledger, and on another whose `crag tidy` was killed 60 times before it was let finish.

**Cost**, on a synthetic ledger of 38,892 rows and 14,528 passages (Linux, 4 vCPU): 16 ms of processor a
passage, packing included; peak memory 14.7 MB. Through today's daemon a recall takes 22 ms (p95 53) and
recording a turn 1.6, and the daemon holds 10 MB of memory of its own. With the model it held 1,500 on Windows.


## What a search gives of what was said

Two changes to the reply of `recall`, tried on 118 questions of LongMemEval_S that may be looked at and then
run once on the other 382. Each question has a ledger of its own with about 48 chats and the notes a small
model wrote of them. No model answers: the reply is read for the facts the answer needs, each by its numbers
and names, or by its rarest words where it has fewer than three. That is a stand-in for a reader, and says
nothing of whether an answer would be right.

- **A turn that was said is found as a passage.** It is given as a row beside them only when the question
  quotes it: nine tenths of what is asked, by weight, close together. Before, the same talk filled places twice.
- **A passage is quoted up to 400 characters**, not 200. A prompt still quotes 200.

| | n | Before | After | 95% interval |
|---|---|---|---|---|
| LongMemEval_S, untouched: every fact is in the reply | 367 | 73.6% | 78.7% | +2.5 to +8.2 |
| the same: every chat that holds the answer is in it | 382 | 92.9% | 92.1% | -2.1 to +0.5 |
| the same: tokens a reply | 382 | 909 | 1,055 | |
| `past-tool` | 759 | 54.2% | 73.1% | +15.8 to +22.1 |
| the same: tokens a reply | 759 | 302 | 569 | |
| `past`, `locomo`, `locomo-tool`, `current`, `stranger` | | | no worse | |
| eight words out of an old turn find it again (looked-at chats) | 590 | 588 | 587 | |

- On `past-tool` each change alone is worth between 5 and 6 points, and both together 19.
- **It finds no more chats, and costs tokens.** For the same tokens a sixth note and a sixth moment put every
  chat in 94.0% of the replies and every fact in 76.6%. Asking for more finds chats, quoting more keeps what they say.
- **Not run: `own`, `own-tool`, `seen` and the tokens of real replies**, which need the owner's ledger. The
  order of the notes is untouched, so the first two cannot move. A real reply was estimated at about 1,600 tokens
  against a limit of 1,700. Here, where all that was seen is talk, five moments cost 146 more.

**The test itself asks for 20 notes and 30 passages, whole, and neither change touches that.** There the new
finder is about as good as crag 1.0.8 with its model: every fact is handed over on 347 of the 367 untouched
questions against 349 (12 gained, 14 lost). Of the 23 questions crag answered wrongly in December it now hands
over what was missing in three. Three are still short (the 27th of a list of 100, a concert, a contract
signed "four weeks ago"), and one is newly short.

The measure is a little kind: on the contract it took a passage about contracts for the fact.

**Tried and dropped, on the questions looked at:** a line for each chat not in the reply yet (more chats, but
fewer of the facts than the next notes by rank), passages lifted or lowered by the chat they are of, notes
lifted by a subject shared with the first ones (two questions of 112), other weights for passages (the shipped
ones are at the best of the range).

## Days, places in a list, and all of it whole

What the wrong answers on LongMemEval_S showed, built in general form. Tuned on the 121 of its 500 questions that may be
looked at; the ledgers now have each chat's own date as its time.

- **A day the question names or counts back to** (`crag-find/src/when.rs`): "four weeks ago", "last Saturday", "in the past
  two months", "since May 3", "between January 3 and February 5", 2023-05-20. What was saved, seen or said then comes up,
  the more so the less there is of that time, as with a rare word. Nothing is left out for it. Words that only count
  back are not looked for: an old "three weeks ago" counted from another day. English and dates in figures only, and only
  in an agent's own search: in a prompt a day is mostly beside the point.
- **A place in a list**: "the 27th", "step 7". The search quotes how the list opens and that line of it.
- **An address for everything seen**: `recall(session="@81234")` gives that turn or result whole, with the few beside it.
- **`limit=30` or more gives every word whole.** A long turn is opened around what was found (all of it up to 3,000
  characters, for the first twelve), a reply comes with the message it answers, and for each passage two more of the
  operator's own messages follow. The reply to a normal search says so; the tools' descriptions are as they were (299 tokens).

| | n | Before | After | 95% interval |
|---|---|---|---|---|
| `locomo`, first 3 and 1/rank; `current`; `stranger` | 730 | | the same | 0.0 to 0.0 |
| `locomo-tool` | 630 | 79.0% | 79.0% | 0.0 to 0.0 |
| `past` | 759 | 39.0% | 39.7% | -0.4 to +1.7 |
| `past-tool` | 759 | 72.9% | 72.6% | -1.6 to +1.1 |
| tokens a reply, `locomo-tool` / `past-tool` | | 555 / 568 | 582 / 599 | |
| the fullest normal reply of the test in `say.rs`, tokens (limit 1,700) | | | 1,637 | |
| looked-at questions, a normal search: every fact in the reply | 115 | 87 | 90 | 3 gained, none lost |

Before is 3e1dc98. Nothing a prompt is answered with has changed, so what moved in `past` is noise. **Not run: `own`,
`own-tool`, `seen` and the tokens of real replies**, which need the owner's ledger.

**How much is worth handing over.** Each fact has to stand in the reply word for word, or in a note with all its numbers
and names. That is stricter than the measure further up, which counted a person's age as handed over when it was not.

| `limit` | Tokens | Questions with every fact, of 115 | Facts word for word, of 224 |
|---|---|---|---|
| 40 passages, without the operator's further messages | 14,586 | 110 | |
| 60 passages, without them | 20,326 | 112 | |
| 30 | 15,980 | 113 | 219 |
| 40 | 20,348 | 114 | 221 |
| 60 | 28,942 | 115 | 223 |
| 80 | 37,285 | 115 | 224 |

So the operator's own words are worth more than more of everything. The test's contexts are the replies to `limit=60`, word for word.

**Not timed yet:** `limit=60` on a ledger of the size of a used one. It opens more packed blocks than a normal search.

## What step 7 settled

What crag puts in front of an agent, counted with `o200k_base` as the scoreboard does.

| Tokens | Limit | Before | After | How the after was counted |
|---|---|---|---|---|
| Every session: server text, two tools, instruction file | 300 | 1,441 | **299** (11, 149 and 76, 63) | the scoreboard, on the program |
| A prompt that speaks, 99 real prompts of 9 sessions | 150 | 834 | **141** | offline, see below |
| The same, a session's first prompt with nothing shown yet | | | 212 | offline |
| A reply to a real search, as many notes as asked for (5.8) | 1,700 | 2,594 | **about 1,600** | offline |
| A prompt, 154 made-up prompts of 14 sessions | | 632 | 113 | the scoreboard, on the program |
| A prompt / a search, LoCoMo | | 641 / 741 | 181 / 583 | the scoreboard, on the program |
| A save's reply, made-up notes | | 72 | 46 | the scoreboard, on the program |

"On the program" is one Linux sandbox with 4 vCPU, the commit before this step against this one by turns, both
without the model. "Before" on real text is crag 1.0.8 with its model on Windows. "Offline" is a copy of the
wording checked word for word against the program's own test, on the notes the ranking of step 2 gives the
owner's prompts. Three parts of it are stand-ins until step 3 is joined: which passage a prompt quotes, what of a
row seen is shown (180 characters, as step 3 sends), and what git says of a file. The same way of counting puts
today's reply at 2,674, 3% over what was measured. **The scoreboard on the owner's ledger has not run on this.**

**Five notes stay.** The average is under 150 with the fifth, because a note a session was shown is not said again
and no lower one takes its place: on real sessions two of the five are new. Filling the places up would cost 50
tokens a prompt for notes that are right 3 times in 100.

**A note no longer steps aside for a later one that names it.** It did so even when the later one was not shown.
On the real prompts that rule cost 1.1 points of the right note among the first three and 2.0 of it being shown.
A note that was replaced, or has a newer one on its subject, is still never delivered.

**The old value is named, not dropped.** A prompt has room for its number (`was #5701`); a search says it in its
own words. A note that is only built on or pointed to goes by its number.

**Quality**, against crag 1.0.8, with the weights fitted without the prompts they are judged on:

| Guarded measure | n | Before | After | 95% interval of the change | |
|---|---|---|---|---|---|
| own+LoCoMo, first 3 | 981 | 57.3% | 60.8% | +0.9 to +6.1 | better |
| own+LoCoMo, 1/rank | 981 | 52.0% | 53.1% | -1.0 to +3.1 | no worse |
| own, first 3 | 351 | 33.9% | 37.0% | -1.1 to +7.4 | no worse |
| own, 1/rank | 351 | 28.7% | 28.7% | -3.4 to +3.5 | **cannot tell** |
| own-tool | 204 | 51.0% | 61.3% | +3.4 to +17.2 | better |
| LoCoMo, first 3 | 630 | 70.3% | 74.0% | +0.5 to +7.0 | better |
| LoCoMo, 1/rank | 630 | 65.0% | 66.6% | -1.0 to +4.2 | no worse |
| locomo-tool | 630 | 76.2% | 79.2% | +0.2 to +6.0 | better |
| current | 20 | 70.0% | 100% | +10 to +50 | better |
| stranger | 80 | 2.5% | 0% | -6.2 to 0 | **cannot tell** (2 questions) |

The `own` rows are offline. The right note is shown on 42.5% of real prompts, against 41.9% before, and shown or
numbered on 42.5% against 53.0%: the list of numbers is gone. This step alone, against the commit before it,
changes no first note and no reply's notes; it takes 0.4 points off 1/rank and 2.9 off "shown" on LoCoMo, which
is what the sixth to eighth note were worth.

**Not known:** whether agents save as well from the shorter tool descriptions. The guard measures what is found,
not what agents write. A headline is now asked for in twelve words, since a prompt shows 80 characters of it: all
the headlines of the notes shown to real prompts are longer, 165 on average.

## The steps

Each leaves crag working with every gate green, and is one engineer's work. They are built at the same
time; the next section says how. Quality is judged by
`bench/perf/perf.py` after steps 2, 3, 5 and 7.

1. **`crag-find`** (built): the finder as a crate of its own, with the encoder's training tools. Nothing
   uses it.
2. **Notes by the new index**, inside today's daemon.
3. **What was seen and said by the new index**, inside today's daemon. ONNX and the model go.
4. **The calls as plain functions.** The daemon becomes a thin shell around them; `serve` moves behind
   its feature.
5. **No daemon.** Hooks and bridge call the functions themselves; `tidy` takes over the daemon's jobs.
6. **Moving over**: the old service ended, retired tables packed, space given back, `unpack`.
7. **Tokens**: the prompt block, the recall reply and the fixed text.
8. **Everywhere**: targets, CI, installers, benchmarks and documentation.

## Who builds what

Steps 2 to 8 are built at the same time, each on a branch of its own from the commit that added this
section. What one step needs of another is in the code already: the module, the signatures and the types.
A body that is not there yet returns `crag_core::not_built(step, what)`. **Code against the signature,
never around it.** Whoever has to change one says so in their result, and changes it on both sides.

| Step | Owns these files | Migration and tables |
|---|---|---|
| 2 | `crates/crag-find/`, `crag-core/src/index/mod.rs`, `index/notes*`, `recall/mod.rs`, `recall/sentences.rs`, `subject.rs`, `bench/perf/` | 65: `note_part`, `note_list`, `note_new`, `note_changed`, `note_project` |
| 3 | `crag-core/src/index/seen.rs`, `observe/`, `store/pack.rs`, `recall/embed.rs` and `recall/engine.rs` (deletes both), `crag/src/calls/past.rs` | 66: `seen_*` |
| 4 | `crag/src/calls/` but for `past.rs`, `crag/src/arrival.rs`, `daemon.rs`, `serve.rs`, `auth.rs` | none |
| 5 | `crag-core/src/session.rs`, `store/open.rs`, `deadline.rs`, `crag/src/hook.rs`, `standing.rs`, `mcp.rs`, `tidy.rs`, `status.rs`, `telemetry.rs`, `account.rs`, `sync.rs`, `core_cmd.rs` | 67: `session_now` |
| 6 | `crag-core/src/moving.rs`, `crag/src/moving.rs`, `service.rs`, `harness.rs`, `gates.rs`, and `init` and `uninstall` in `main.rs` | 68: `attic` |
| 7 | `crag/src/say.rs`, `crag-core/src/text.rs`, `crag/src/instructions.rs` | none |
| 8 | `.github/`, `install.*`, `npm/`, `deploy/`, `tools/`, build profiles, the allocator, `README.md`, `AGENTS.md`, `CHANGELOG.md`, the rest of `bench/` | none |

`crag-core` and `crag` stand for `crates/crag-core` and `crates/crag`. In `main.rs`, `store/schema.rs` and
`lib.rs` everything the steps add is there already; nobody owns them, and nobody should need to edit more
than the arm of a command of theirs.

### The seams

| Whoever needs | calls | provided by |
|---|---|---|
| notes about a question | `crag_core::recall(conn, &Ask, most)` | 2, built |
| the encoder to read notes | `crag_core::index::read_some(conn, &encoder, most, hands)` | 2, built |
| what changed indexed, in the same transaction | `crag_core::index::settle(conn)` | 2, built |
| what was seen, what was said | `index::seen::search`, `index::seen::said` | 3, built |
| the encoder to read what was said; how much it has yet to read; rows packed | `index::seen::read_some`, `unread_count`, `fold(conn, waiting)` | 3, built |
| every row seen, packed or not | `index::seen::each(conn, after, f)` | 3, built |
| bytes packed | `store::pack::{pack, unpack}` | 3, built |
| the last reply, the last prompt's time, an agent's folders | `observe::{last_reply, last_prompt_at, folders_of}` | 3, built |
| a save | `calls::save::save(Ledger, &Caller, &Save, Deadline)` | 4 |
| a recall | `calls::recall::recall(Ledger, &Caller, &Recall, Deadline)`, then `calls::moments::shown` | 4 |
| the past beside a recall's notes | `calls::past::find(conn, &Ask)` | 3, built |
| a moment read or recorded | `calls::moments::{first_prompt, touch, observe, before, after, edited, delivered, sighting}`, `Authors` | 4, built |
| the ledger open | `store::open::open(path, Who)`, and `empty_log` after a write | 5, built |
| a session's row | `crag_core::session::{read, before, write}` | 5, built |
| background work | `tidy::JOBS` runs one function of each step | 5 runs it; 2, 3 and 6 fill it |
| `tidy` started | `tidy::due(conn)`, `tidy::start(db)` | 5 |
| a ledger moved, and back | `crag_core::moving::{stage, step, unpack}` | 6 |
| the old service gone | `moving::{end_service, daemon_left, remove_model}` | 6 |
| the words of a block | `say::{prompt, after_tool, before_tool, left_off_paragraph, handoff_paragraph}` | 7; built with today's words |
| how much a prompt asks for | `say::PROMPT_ASKS` | 7 |
| what the server says of itself | `say::{INSTRUCTIONS, tool_defs}` | 7 |

### Rules at the seams

1. **Reading and writing are apart.** A function that reads writes nothing. One that writes joins the
   transaction its caller has open (`crag_core::store::together`), so a hook prints, then does all its
   writing in one transaction. Nothing below a call may use `unchecked_transaction` for itself.
2. **Only `observe` and `index::seen` name the table `observations`,** or any `seen_` table. A row may be in
   either place.
3. **A recall and a save answer in the JSON they answer in today.** `say::Hit`, `say::Said` and
   `crag_core::text` read it. A field may be added; one is taken away only with its reader. One is
   agreed on: step 3 adds `part` to each of `said`, the up to 200 characters that answer, and drops
   `similarity`. Step 7 quotes `part` where it is there, the start of `text` where it is not, and reads
   `similarity` no more.
4. **What is shown is decided in `say` alone:** how many notes, how long, which are passed over, and which
   count as shown. A hook hands over everything that was found.
5. **`calls` never prints words for an agent**, and never knows of HTTP or of a model.
6. **A list several steps add to is complete already:** the migrations, the test's list of tables,
   `tidy::JOBS` and the commands in `main.rs`. Fill in the function, not the list. A step may still change
   its own tables, in place: no ledger outside a temp folder has them.
7. **Dependencies.** Step 3 takes out `fastembed`, `ort` and the feature `embed`. Step 4 adds the feature
   `server` with `axum`, `tokio` and `futures-util`; step 5 takes the last use of them out of the device's
   program. A conflict in `Cargo.lock` is settled by building again, never by hand.
8. **Documents.** Only step 8 edits `README.md`, `AGENTS.md` and `CHANGELOG.md`. The others put the lines
   they want there in their result, and report their numbers here, under a heading of their own.
9. An `#[allow(dead_code)]` with a reason goes with the call it waits for.

### In what order they are merged

**2, 3, 4, 7, 5, 6, 8.** Each is brought up to the branch before it is merged, and the four gates run again.

- 2 first: it is in the code, and what is left of it is judging and whatever that turns up.
- 3 before 4: the model is gone before recall leaves the daemon. In `daemon.rs`, where both changed
  `recall` or `search`, step 4's text stands.
- 7 before 5: it touches nothing 5 does, and 5's timings are then taken with the final blocks. It may go
  in at any time after this section.
- 5 needs 3 and 4 merged to be tried end to end. Until then it can be built and tested against the
  functions marked built.
- 6 needs 5: an old service may only be ended once nothing asks it anything.
- 8 can put its build and CI work in early, and finishes last, with the final scoreboard.

The branch `fix/daemon-hang` also rewrites `daemon.rs`. If it reaches this branch first, step 4 takes its
deadlines and load test over and drops the rest. The failure it repairs cannot happen once step 5 is in.
