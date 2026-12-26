# crag with almost no footprint

The design that replaces the daemon and the neural model, the measurements that decided it, and what
building it settled. Decided on 22 December 2026 and built the same day in eight steps, which are one
program since; "What joining everything settled" has the numbers of the whole. The sections up to "What
step 1 settled" speak of the prototypes that decided it, except where they say "built".

## The decision

- **No process stays alive.** Each hook opens the ledger, answers, records what it saw and exits.
  `crag mcp` lives as long as its agent session.
- **No model runs when a note is looked for.** (One does with a prompt since 1.1: a network of 13.5 MB inside the
  program reads it, for the pages of a project, see `pages.md`, and to say nothing where no note fits, see "Silence
  when no note fits". A search still runs none.) A 2.5 MB encoder inside the program reads each note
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

So the feature stayed, needed no model, cost less, and lost the one similarity cutoff crag still had. **A prompt quotes nothing
any more since** ("Nothing that was only said comes with a prompt"); a search still gives those passages.
Tried again on 24 December 2026 and not built: a quote only where its words hold a tenth of what was asked. On 204 other prompts it was quiet at 57.6% of those the quote did not help, but it lost 2 of the 6 quotes that help, where 1 was allowed.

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
| `session_now` | one row a session: files touched, last prompt and reply, searches |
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
  hook or a bridge starts it, on its own and at low priority, when enough has gathered. A file lock lets
  one run at a time, and the system releases the lock when a process dies. On Windows it has a
  console without a window, which the programs it starts share: with none, each would open a window.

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
are short, random and bounded: 3 s for a hook, 45 s for a save, which nobody can make later, and 10 s
for whatever else a bridge writes. Past that a hook still prints its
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
   full-text index answers for the rows it still covers. Then the old indexes and vectors go, and the
   retired tables are packed into `attic` the same way.
5. **Give the space back.** The file is rebuilt once when nobody has written for a second and there is
   room for it twice. If not, it stays larger and its free pages are used first.
6. **The model folder** `models--Xenova--bge-small-en-v1.5` is deleted from crag's own home. A folder
   named by `CRAG_MODELS` is left alone, since others may use it.

Hook and tool entries written by an older `crag init` keep working: `--url` is accepted and ignored.

**The way back.** An older crag cannot read a packed ledger. `crag unpack <new file>` writes a copy in
the old format. The same command is the proof that nothing is lost: a test packs a ledger, unpacks it
and compares every row of every table but the vectors, which the older crag makes again.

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

- **Size**: no device program over 8,388,608 bytes.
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
- **A prompt within 10 ms**, see "What joining everything settled".
- **Ten prompts at once on a tenth of a core**: 2.0 to 3.7 s at the p95. Each needs about 17 ms of processor
  and all ten share 10 ms in every 100.
- **40 MB for a hook**: 40.8 at the most, in a run with many saves; without them 36.7.
- **Silence about strangers**: of 80 questions about people it was never told of, crag names some note at
  every one, and today's crag stayed silent at two. That too would need a cutoff.

## Not settled

- **Share-alike texts.** Most of what the encoder learned from is CC BY-SA. The program holds none of it,
  only numbers learned from what another network says of it. Whether a licence reaches that far is not
  settled in law, and is the owner's call before release. That other network was itself trained on
  ELI5, GooAQ and MS MARCO, and is published under Apache-2.0.
- Real ARM and RISC-V hardware, a phone, macOS, Windows on ARM, and Lambda or Cloud Run themselves: nothing
  has run there. CI runs Windows and macOS on GitHub's machines; none of its workflows has run yet.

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

## What joining steps 2 and 3 settled

**Neither step changes what the other finds.** Against step 2 alone, no score moves on 1,360 public questions about
notes (Linux, 4 vCPU), and on 605 of the owner's all notes shown are the same, in the same order (Windows). Past
talk is found as step 3 found it (Linux):

| | n | Step 2, or step 3 joined for the trial | The two together |
|---|---|---|---|
| LoCoMo: first 3, 1/rank, recall tool | 630 | 74.0 / 66.9 / 79.0% | 74.0 / 66.9 / 79.0% |
| `current`, `stranger` | 20, 80 | 100%, 0% | 100%, 0% |
| `past-tool` | 759 | 54.3% | 54.5% |
| `past`, once step 7's words are in | 759 | 39.5% | 39.5% |
| own: first 3, 1/rank (Windows) | 351 | 37.9 / 32.6% | 37.9 / 32.6% |
| own-tool (Windows) | 204 | 61.3% | 61.3% |

- **Until step 7 is merged a prompt quotes nothing**: `say` still asks for the `similarity` that step 3 took out,
  as agreed in rule 3.
- **The scoreboard winds a packed ledger back.** What was seen after a prompt is taken out of the index of what is
  packed too (`rig.blot`), so that no prompt is asked with its own future in the ledger. On made-up rows, all of
  19 earlier ones asked for were still found, and none of 17 later ones, nor of 15 of a session taken out.
- **`index::seen::held`** counts how many passages have each word of a question, for whoever has to tell a rare
  word from a common one. The tables an older crag kept that in are filled no more.
- The golden test of `crag-find` gives the same bytes with step 2's weights on x64 with and without AVX2, and on
  emulated ARM64, ARMv7 and RISC-V; the crate builds as WebAssembly.

## What step 4 settled

`crag/src/calls/` does all that stood behind the daemon's routes, and the daemon is a shell over it: 954
lines of handlers became 200. Numbers are from Daytona sandboxes (Linux, 4 vCPU), the commit before and this
one built the same way, without the model.

| | n | Before | After |
|---|---|---|---|
| LoCoMo, first 3 | 630 | 74.0% | 74.0% |
| LoCoMo, 1/rank | 630 | 67.1% | 67.1% |
| LoCoMo, recall tool | 630 | 79.2% | 79.2% |
| current / stranger | 20 / 80 | 100% / 0% | 100% / 0% |
| questions whose score moved | 1,360 | | 0 |
| slowest `/health` while 64 clients save, observe and recall, three runs of 10 s | | 402 to 623 ms | 19 to 54 ms |
| program of the server image | | 12.7 MB | 11.5 MB |

- **The same calls, the same answers.** 697 made-up calls on every route, sent to the old daemon and the new
  one, are answered alike but for five refusals, reworded because they named what crag no longer has. What the
  two wrote is the same in all 65 tables, but for random keys and when the encoder ran, which also differ
  between two runs of the old one.
- **Writes left the async workers.** A handler used to wait for the ledger on a worker, so a few waiting
  writers kept everything else from being answered, `/health` too. That was the shape of the live failure.
- **A save is all or nothing.** The note, its relations, its files, its place in the index and the record that
  it was tried are one transaction. Before, a relation that could not be written was only logged, and a headline
  was kept beside relations that were refused. What git, folders and the system are asked comes before it.
- **Nothing under `calls/` can name an HTTP type**: crag builds without `server`, and then holds no axum,
  tokio or hyper. CI checks both. The tests hold the server whatever is built, so no test depends on a feature.
- **Until step 3 is merged a build with the model does not use it to answer**: what was said is found by its
  words. That is why 3 comes before 4.
- **A deadline is looked at between two questions to git**, never during one, and `past::find` is not given one. One
  git may take 10 s at most (`read/git.rs`).

## What step 5 settled

A hook opens the ledger, answers, keeps what it saw and ends. The bridge calls save and recall itself. What the
daemon did beside that is `crag tidy`. Nothing runs when no session is open.

All figures but the Windows ones are from Daytona sandboxes (Linux, 4 vCPU), on a made-up ledger of 5,590 notes
and 38,892 things seen, brought to rest first. "Joined" is steps 2, 3, 4, 7, 5 and 6 merged for the trial,
without the daemon. "Before" is the commit the steps began from, with its daemon, without the model. The two
took turns in one sandbox.

| Own time, p95 | Limit | Before | Joined |
|---|---|---|---|
| prompt | 10 ms | 37.5 | **20.0, not met** |
| after a tool / before a tool / turn end | 10 ms | 7.7 / 4.3 / 6.6 | 3.8 / 2.2 / 6.6 |
| prompt, 10 at once | | 386 | 48 |
| after a tool, 10 at once | | 38.9 | 11.3 |
| recall / save, in an open bridge | | 14.2 / 10.4 | 32.0 / 28.2 |

| Many at once, and killed | Before | Joined |
|---|---|---|
| 1,200 hooks, 200 at a time | 292 failed, 188 of 960 things kept, slowest 24.6 s | 0 failed, 960 kept, slowest 1.0 s |
| a minute of random kills | 0 of 3,963 answered saves lost, a process left running | 0 of 4,895 lost, nothing left running |
| 64 MB, a tenth of a core: the same answers as with room to spare | | 5 runs out of 5, 0 of 675 calls failed |
| step 8's 20 places | 17, given a home folder | 20, without one |
| 10 sessions at once in 64 MB with a tenth of a core | prompts lost in 4 of 10 runs | nothing lost in 10 of 10 |

**This step changes no answer.** With step 4 alone beside it, the public sets give the same first note on all of
1,360 questions, and no guarded measure moves. The quicker choice of sentences changes no word of 200 prompts
and 100 searches.

**The prompt is over its limit because of what it asks for, not of how.** One prompt is 79 million instructions.
Opening the ledger, the session's row, the answer and the write are about 5 million of them. The rest is recall:
50 million to find what was said, 11 million to find the notes, 10 million to choose their sentences. The
prototype's whole prompt took a fifth of the processor time. Three places to begin:

- `say::PROMPT_ASKS.said` asks for eight passages, and a prompt quotes one. Each unpacks a block of 128 KB: 15
  million. The session's own words are passed over before they are counted now, so two or three are enough.
- `crag_find::rank` sorts every note and passage that shares a word with the prompt. Only the best few are read.
- The word pieces of every sentence that may win are looked up one by one.

A bridge's save is slower since each waits until the encoder has read the note before it (12 ms).

**On Windows**, one short run with turbo off, on a laptop that was 10 to 25% busy with other work, 24 to 40 calls of
each: a prompt has an own p50 of 21 ms, the other hooks 5 to 7. The p95 of a prompt (80 to 120 ms) says more about
the laptop than about crag, but the limit of 10 ms is not met there either.

**A session is pointed to the last one only when its first prompt goes on with it** (changed since: see
"Where the last session left its work")
(`crag-core/src/session/goes_on.rs`). Before, every first prompt was, and agents followed the pointer on
prompts that had nothing to do with it. It is given when the prompt names a file the last session touched,
shares a word with it that is not common, or has no subject of its own. The index says which words are
common, so it works in any language; a nearly empty ledger tells every session, as before.

On the owner's real first prompts, through the joined program on a copy of the ledger as it is now, with a
last session in the folder (n=80):

| | Before | Now |
|---|---|---|
| given | 80 | 36 |
| of those, the prompt did go on with it | 28 | 25 |
| of those, it did not | 52 | 11 |
| left out though it did | 0 | 3 |

- One reader judged them, and had read the prompts before the limits were chosen, so these numbers are a
  little kind. The limits hardly matter: rare at 1 in 33, 50 or 100 changes one or two answers.
- Two of the three left out do ask where the last session left off, and name a subject beside it that nothing
  kept of that session mentions. The notes and the quote still come.
- With the ledger as it was before each prompt, the rule gives it to 37 (by a copy of the rule, not the program).
- Cursor, Grok Build and Copilot drop what a prompt hook prints, so there nobody can be pointed anywhere.
  Copilot, Kiro and Factory Droid send no reply: of their sessions the files, searches and last prompt are known.

What was found on the way, beside the rules above:

- **A crowd needs a line.** With only SQLite's waits, 12 of 960 things were lost: some asked again and again and
  were passed over for 3 s. Hooks now lock the file `<ledger>-line` first. The system wakes them one at a time
  in the order they came, and one that dies gives its place up. A bridge and `crag tidy` do not stand in it: they
  have 10 s.
- **Waits grow** from 0.2 to about 8 ms. Two hundred that ask every half millisecond leave no processor to the
  one that writes.
- **Emptying the log waits for the disk twice**, 6.5 ms. A turn's end does it past 512 KB, a hook somebody waits for
  only past 1 MB. One hook adds 40 to 60 KB.
- **A sandbox holds a crowd back.** Daytona stops all processes for the rest of a tenth of a second once four
  processors' worth is used. That is what the 60 to 90 ms at 10 at once are.
- **No home folder is not the current folder.** A prompt without `HOME` was answered with nothing.
- **musl's memory** cost 1,871 system calls a prompt and 4 ms of processor. With `heap.rs`, 303.

Changed at the seams:

- `moments::first_prompt` is two: `begun` writes that a session began, `handoff` reads the last one's.
- `session::did(conn, session, folder, at, &Did)` reads the row again and changes it, in the caller's transaction, so
  two hooks of one session lose nothing of each other's.
- Hooks no longer write `tool_calls`: which tool was called, and on what, is in what was seen. `arrival::link_resumed`
  reads `session_now`.
- `index::notes::held` and `index::seen::held` are new: how many notes, and passages, have each word. The second
  reads today's `passages` and is written again for `seen_list` when step 3 is merged.
- Before a tool nothing is written, so usage reports no longer count those runs, unless one failed.

## What step 6 settled

**What is kept, and what is made again.** The word indexes and the vectors are dropped, with only how their
tables were made kept. Everything else a retired engine left is packed into `attic`: the rows of each table a
megabyte at a time, column by column, and first of all its SQL, so `crag unpack` makes the very table again.
Passages were to be made again from what was said. They are packed instead, without their vectors, because the
code that grouped them goes with step 3. On the owner's ledger that costs 2.1 MB.

**What does not come back.** The vectors, in `note_sentences`, `source_embeddings` and `passages.vector`. An
older crag makes each again with its model, as it does for a new note, and finds by words until it has.

**How far a ledger has come is not written down.** Its tables show it. So a move that is killed goes on where
it was, and a ledger whose old tables an older crag has made again is moved again. Numbers go on from where
they were, so no number ever stands for two rows.

**Who is waited for.** The service an older `crag init` registered is ended first, by the first `crag tidy`, by
`crag init`, or by itself at the next login. Any other `crag daemon` on the ledger is found among the
processes or on port 8786, and nothing is packed until it is gone. The notes are read meanwhile.

| Measured in a sandbox with 4 vCPU, on a synthetic ledger of 515 MB | |
|---|---|
| Peak memory while moving, the encoder's reading included | 33.7 MB (limit 40; the prototype took 65) |
| Peak memory of `crag unpack` | under 25 MB |
| The ledger afterwards | 116 MB, 22% |
| Three writers and a reader beside it: writes that were given up after 3 s | 0 of 8,550 |
| The longest a write waited | 1.1 s, while parts of the index of what was seen were joined; p99 90 ms |

The move rests after each piece for as long as the piece took. Without that it takes 54 s instead of 83, and
the p99 of a write is 155 ms.

These were taken with step 3's packing as it stood that evening, joined to this step by hand. The owner's
ledger may not leave the owner's machine. Its retired tables, 169 MB with their indexes, come to 10.5 MB,
computed from a copy that was only read. What was seen and the index of the notes come on top, so whether it ends below
a quarter has to be measured there once all steps are joined.

**Checked on real systems.** With a real crag 1.0.8 and a user's systemd, the service was gone whether the login,
`crag daemon` by hand or `crag tidy` came first. A 1.0.8 daemon somebody had started stayed, went on saving and
finding on the ledger with the new tables in it, and packing waited. 1.0.8 then found notes and talk in what
`crag unpack` wrote. The Windows build passed the tests of the move and of the kills under Wine; that Windows
itself answers what the listing of processes asks was seen on a Windows 11. **Not checked:** the Task
Scheduler and launchd themselves. `.github/e2e/old_service.py` does that, on a CI machine of each system.

## What joining steps 4, 5 and 6 settled

The daemon is gone from the code: `daemon.rs`, `auth.rs`, `wire.rs`, the feature `daemon`, and step 5's stand-in for
save and recall. The hooks' and the bridge's tests run against the real calls. Steps 3 and 7 are not in it, so what
was said is still found by the old index, `crag tidy` says that three of its jobs are not built, and no ledger is packed.

From one Daytona sandbox (Linux, 4 vCPU), on a made-up ledger in the format of crag 1.0 with 5,590 notes, 38,892
things seen and 14,620 passages. "Before" is the commit the steps began from, with its daemon. Both without the model,
by turns. This table has the old search of passages in it; step 5's has steps 3 and 7 instead.

| | Limit | Before | Joined |
|---|---|---|---|
| public questions whose score moved | | | 0 of 1,360 |
| prompt, own p95 | 10 ms | 60.8 | **41.4, not met** |
| after a tool / before a tool / turn end, own p95 | 10 ms | 7.7 / 4.1 / 6.6 | 7.4 / 1.6 / 7.1 |
| prompt, 10 at once, own p95 | | 1,314 | 93 |
| recall / save in an open bridge, own p95 | | 22.4 / 10.4 | 14.5 / 23.5 |
| peak memory of a hook | 40 MB | 61, with its daemon | **47, not met** |
| running when nobody uses it | nothing | 16 MB | nothing |
| 1,200 hooks, 200 at a time | | | 0 failed, 960 of 960 kept, slowest 1.2 s |
| a minute of random kills | | | 0 of 4,635 answered saves lost, nothing left running |
| program, static | 8 MB | 12.3 | **11.3, not met** |

**The passages are part of both misses of a prompt.** Forty plain prompts on the same ledger with them peak at 35 MB
and take 23.0 ms at the p95; without them 24 MB and 17.5 ms. So step 3, which replaces that search, should bring the
memory under its limit, and the time not by itself.

**The 20 places of step 8** pass once the three jobs of step 3 are left out of `tidy::JOBS`. As the branch stands, the
13 that begin with `crag index` stop there, because it ends with 1 when a job fails.

Two gaps no step owned are closed. **A git that hangs is ended after 10 s**; before, it held an open bridge's call for
ever. **The end of a reply in `session_now` loses its lines with credentials**, like all else that is recorded.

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
- **What was seen is opened with what is beside it**: `recall(source_id=-81234)` gives that turn or result whole, and under it
  how the few before and after it in its session begin.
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
| Every session: server text, two tools, instruction file | 300 | 1,441 | **300** (9, 154 and 76, 61) | the scoreboard, on the program |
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

**A search gives three more notes, a line each** (`MORE` in `calls/recall.rs`): number, day and 80 characters of
the headline, after the five said in full and before what was seen. A caller that names a `limit` gets that many
and no more, and so does the prompt hook. Nothing else in a reply changes: 115 of 115 real replies were the same but
for the three lines.

| | n | Five | Five and three | 95% interval of the change | |
|---|---|---|---|---|---|
| Real searches, the open part of the owner's prompts: right note in the reply | 109 | 58.7% | 66.1% | +2.8 to +12.8 | 8 won, 0 lost |
| locomo-tool | 630 | 79.0% | 82.1% | +1.7 to +4.4 | 19 won, 0 lost |
| The same questions answered by Haiku 5.5 from the reply alone | 629 | 39.7% | 42.9% | +0.3 to +6.0 | 49 won, 29 lost |
| Tokens of a real reply's notes | 115 | 720 | 811 | | |

More lines can only add a right note, so the first two rows say how many, not whether. The third looks for harm: a
lower note did not mislead on balance. Whether agents open the sixth to eighth note is not known.

Most of the gain on real searches is the room and not the ranking: the project's three newest notes in the same
three lines would have given 64.2%, and three of its newest 200 at random 60.0%. The next note an agent uses is often
one saved lately. LoCoMo's facts have no such lean, and gain 3.1 points.

**The words of the older note that matched are not said in place of the one before the newest.** Tried in the reply
and at a prompt, where the newest note of a subject stands in for an older one the question found:

- In the reply it won 3 of 109 real searches and lost 1 (-1.8 to +5.5): not more than chance.
- At a prompt it won 4 of 184, but in three of the four the label is wrong or a note already shown answers as well.
- On twenty made-up subjects with three values each, asked for today's value in the words of the oldest note, Haiku
  gave an old value 11 times in 20 from such a reply, and never from today's.
- It does answer what was decided back then: 20 of 20 against none. The number is still said, and opens it.

A headline is asked for in twelve words, since a prompt shows 80 characters of it: all the headlines of the notes
shown to real prompts are longer, 165 on average.

## What a note is asked to say

**A story opens with when it will be needed**: `Story: "When X or Y: ..."` in what `save` says of itself, for the
words `decision, result or preference, with`, which the instruction file says as well. The guard cannot show what
this does: it measures what is found, not what agents write, and its rows do not move (LoCoMo first 3 74.0%,
locomo-tool 79.0%, current 100%, stranger 0%, before and after). So agents were given work to save.

The work is invented: 18 sessions of six pieces of work, each saved twice under each wording by Claude Opus 5.6 in
the normal Claude Code, with crag's own server. Another model, which saw no note, wrote what a person would type
weeks later: a question, a piece of work, and a remark of a few words. They were asked through the prompt hook of a
ledger that also held 1,080 other notes about the same work, written the old way.

| 396 questions, two rounds of saving | Before | After | 95% interval of the change |
|---|---|---|---|
| Right note in first 3 | 74.7% | 79.3% | +1.4 to +7.7 |
| Right note shown (first 5) | 80.8% | 85.5% | +2.5 to +7.1 |
| 1/rank | 66.0% | 70.1% | +1.8 to +6.5 |
| In the recall reply | 81.4% | 86.5% | +2.8 to +7.5 |
| First 3, the 113 that share at most one word with what is asked for | 45.1% | 58.4% | +7.1 to +19.5 |
| First 3, with the other notes written the new way too | 74.7% | 77.9% | +0.1 to +6.2 |

- **The last row is the one to go by.** Once every note is saved this way the others open so too, and the right one
  no longer stands out by it: +3.2, not +4.5.
- Of the three kinds of message, a piece of work gains most (first 3 65.9% to 72.0% in that last row, +1.2 to +10.6), a
  question less (+0.0 to +7.2), and a remark of 3 to 9 words nothing (79.5% both, -4.5 to +4.9). Notes and messages
  are both written by models that picture the same moment, which people's own words may not do.
- "Before" is step 7's own short wording. It was not compared with crag 1.0.8's longer one (`save`
  took 365 tokens there, 149 here).
- All 377 notes saved the new way open so, and none of 378 saved the old way. A story is 14 to 16 tokens longer,
  a recall reply 14. A session pays 300 tokens, from 299.
- Each round alone says the same (first 3 +4.0 and +5.1). Without the other notes there is little to win: 93% are
  in the first 3 either way.
- **It costs something:** notes on the cause of a fault are found less often, first 3 92.6% to 86.1% (-13.0 to
  -0.9, 54 questions). Why was not looked into.
- An older value is now quoted by its headline and then its story. By the story alone, the 120 characters there
  are for it would often end before the value.
- A note on where a day's work stopped no longer has the word `session` in how it opens, by which a handoff is
  known: 1 of 221 notes was taken for one, from 8 of 222.

- The loss on the causes of faults stays in the last row too: 92.6% to 85.2% (-14.8 to -0.9).

**Not known:** what other models write from these words, and what it does for real notes. Notes that exist are not
changed by it.

## Judged once, on prompts nobody had looked at

45% of the owner's prompts, by whole session, were put aside before the accuracy work began, and asked once at its
end: 157 prompts of 50 sessions, and the 88 searches agents made after them. "Accuracy" is steps 2 and 7 with the two
changes above. The intervals are paired and draw whole sessions.

| | crag 1.0.8 | Step 2 | Accuracy | against 1.0.8 | against step 2 |
|---|---|---|---|---|---|
| own, first 3 | 28.7% | 34.4% | 36.9% | +8.3 (+3.1 to +13.5) | +2.5 (+0.6 to +4.9) |
| own, first 5 | 31.8% | 38.9% | 38.9% | +7.0 (-0.6 to +13.6) | 0.0 (-4.5 to +3.5) |
| own, all that is shown (7.5, 7.1 and 4.3 notes) | 35.0% | 43.9% | 38.9% | +3.8 (-2.2 to +9.5) | -5.1 (-12.8 to 0.0) |
| own, 1/rank | 25.8% | 31.6% | 32.3% | +6.5 (+1.4 to +11.1) | +0.8 (-1.7 to +3.1) |
| own-tool, the reply as it comes (5, 5 and 8 notes) | 48.9% | 63.6% | 69.3% | +20.5 (+9.2 to +31.5) | +5.7 (+1.4 to +10.0) |
| own-tool, the first 5 | 48.9% | 63.6% | 63.6% | +14.8 (+3.7 to +25.7) | 0.0 |
| own-tool, each asked for 8 | 56.8% | 69.3% | 69.3% | +12.5 (+2.9 to +22.0) | 0.0 |

- **The weights of step 2 had been fitted on these prompts too.** With weights fitted by the same tool on the other
  55% alone, first 3 is 37.6% (+3.2 to +14.7 against 1.0.8) and the reply 69.3%, so the gain is not theirs. Which
  signs are weighed was still chosen with all prompts in view.
- **Neither accuracy change moves a prompt's notes.** The +2.5 at a prompt is step 7's: a note no longer steps aside
  for a later one that names it. The +5.7 in a reply is the three lines (5 won, 0 lost). What a note is asked to say
  cannot show here, since every one of these notes was saved before.
- The older crag was asked with its model, and again whenever the machine made it late. It showed the same notes as in
  its earlier run on 245 of 245, and so did step 2.
- Over both parts, twins once, first 3 is 33.4% for 1.0.8 and 39.9% here (341 prompts), and the reply 50.8% and 67.5%
  (197 searches). About a fifth of the prompts read have no note that could have been earned, so these are low as
  numbers and sound as differences.

## Notes found by what they mean

The network that finds pages (`crag_find::vectors`) gives each note one vector: of its subject, headline, tags and
body, the first 256 entries. `rank_near` weighs how near that is to the question beside the eleven signs. The program
does not rank by it, for a prompt or for a search. What it does with the vectors, and with the reply read ahead, is in the
next section, with weights of their own.

The open part of the owner's prompts, twins once: 184 prompts and 109 searches of 64 sessions. Weights fitted without the
session they are judged on, for today's signs as well; ten divisions into five parts, and the mean of them. The
intervals draw whole sessions. The bar was set before: +3 points of first 3, and searches no worse.

| Change against today's signs | read at a prompt | own, first 3 (38.4%) | own, 1/rank (28.8%) | a search's first 5 (58.1%) | its first 8 (65.3%) |
|---|---|---|---|---|---|
| the prompt alone | 32 entries, as for pages | +2.1 (-1.2 to +5.9) | +3.4 (+1.5 to +5.8) | +1.3 (-2.6 to +4.7) | +0.6 (-3.2 to +4.3) |
| **`TOGETHER`**: and the prompt with the reply | 64 and 64 | +4.4 (+0.7 to +8.8) | +4.7 (+2.1 to +7.8) | +2.6 (-2.3 to +7.0) | +1.7 (-2.8 to +6.3) |
| the same | 32 and 32 | +2.7 (-1.1 to +6.8) | +3.5 (+1.3 to +6.2) | +1.7 (-2.3 to +5.2) | +1.4 (-2.7 to +5.5) |
| the same | 256 and 256 | +4.8 (+1.3 to +9.1) | +5.2 (+2.7 to +7.6) | +2.5 (-2.5 to +6.9) | +1.2 (-3.2 to +5.5) |
| **`AHEAD`**: and the reply alone, read before the prompt comes | 32 | +3.6 (-0.4 to +8.5) | +4.0 (+1.8 to +6.5) | +1.7 (-3.1 to +5.9) | +1.7 (-2.7 to +6.0) |

- **The reply is what wins.** The prompt alone does not meet the bar.
- `AHEAD` was thought of after the others had been scored, so its figure is worth less.
- The nearest passage and the nearest few sentences of a note in place of the whole, at 256 entries: +1.6 for the prompt alone, +4.7
  with the reply. No better than one vector a note, for nine times the room and several times the reading.
- In a search the right note is found a little more often and stands a little lower: 1/rank -1.2 (-4.5 to +1.6).
- LoCoMo, 630 questions without a reply: first 3 74.0% to 74.6% for `TOGETHER` (-1.1 to +2.5, no worse) and 73.8% for `AHEAD` (-2.1 to
  +1.7, cannot tell); the recall reply 79.0% to 78.7% for both (-2.1 to +1.6, cannot tell).
- On a Windows laptop a thread reads 32 entries in 10.8 ms, 64 in 21.7 and 256 in 110. So at a prompt `TOGETHER` adds 33 ms of a thread to
  what pages take already, and `AHEAD` nothing but the comparing, for 110 ms in the background after each reply. A note takes
  about as long as a reply, once, and 384 bytes.
- **The right notes were found by an older crag**, which ranked by vectors as well as by words. That may favour vectors here. Only
  a test where every candidate was read can say.

## Silence when no note fits

With every prompt an agent was given the five best notes, whatever they were worth, and most prompts want none. The
owner asked for silence there. Nothing said unasked had a floor until now, since a plain one under the old score had failed: chosen on other prompts it
lost as many right notes as it was worth. A floor under a score that was learned for the purpose passed.

**The rule** (`crag_find::unasked`). Each note gets a sum of the eleven signs a search goes by, weighed anew, of its place
on its subject, and of two likenesses of its vector: to the prompt (32 entries) and to the agent's last reply alone (its last
800 characters, 256 entries). Said are at most five notes that come to the floor, three of them from elsewhere, and otherwise
nothing. Where there is no reply, or none was read, the prompt stands in for it.

**Where the weights come from.** 300 real prompts of 86 sessions of one person, whose ledger had more than 3,500 notes.
Readers, which were models, said of each note that could be shown how much it would have helped, not knowing who would
show it. 295 of them were used: a logistic fit with nothing set against its sense, the form, the cost and the floor chosen on
sessions left out of the fit. Those prompts stay on the owner's machine; only the weights are here.

**Judged once**, on 114 other prompts of 29 sessions that nobody had looked at, with the bar written down before: quiet up
by at least 10 points with its interval above zero, and right notes not down by more than 3.

| | a right note, of 63 prompts that want one | quiet, of 51 that want none | notes shown that help | notes that mislead | tokens a prompt |
|---|---|---|---|---|---|
| crag before | 32 (50.8%) | 11 (21.6%) | 26 of 255 (10.2%) | 2 | 90 |
| **this rule** | 32 (50.8%) | 36 (70.6%) | 33 of 156 (21.2%) | 6 | 54 |
| change, whole sessions drawn | 0.0 (-17.0 to +16.7) | **+49.0** (+28.3 to +68.8) | | | |

What this does not show:

- **More right notes.** It is the same number at other prompts, 9 won and 9 lost. The interval reaches far to both sides.
  One reader scored the notes that no reader of the test had seen; with all of those counted as wrong it is 30 against 32.
- **Silence in a small ledger.** Asked of other people since, see below. The prompts were asked again of ledgers cut down to 20 to 2,000 notes. For that the floor lies lower with fewer
  notes, or nothing would be said. Then a right note comes at 97.6 of 132 prompts against 92.1 before, and it is quiet at 110.7
  of 163 against 99.8, the mean of all sizes. With fewer than about 1,000 notes there is no gain in silence to speak of.
- **Fewer notes that mislead.** 6 against 2. All of them were old states of work, hand-offs, reports and prices, that
  nobody had replaced. A floor does not tell what is out of date. Saving over an older note does.
- **Other people.** It is one person's work, in English and by one agent for the most part. They were asked next.
- **Other languages.** Notes in English are found less by prompts in another language once there are many. Of 2,500 made-up
  notes, 20 questions in each language brought the right one at 19 in English (20 before), 15 in German (14), 12 in Dutch (14) and 8 in
  Romanian (13). Nothing at all came at 7 Dutch and 4 Romanian prompts, before at 2 and 0. With 200 notes Romanian still lost (12 for 14), with 20 no
  language did. The network was trained for English, German and Dutch. A search with `recall` has no floor and loses nothing.

**In a young ledger the floor lies higher.** Age tells the notes of a week from those of last year. Where all of them are of this week it
takes nothing off any, and with the lower floor for few notes most of them were said. So while the first note of a ledger is under
100 days old the floor is raised by what age takes off a note in that time: 0.4363 times ln(101 / (1 + its days)), which is 2.0 on the
first day and 0.3 after 45. No note comes over the floor by growing older.

Judged on the published coding sessions of seventeen people who are not the owner. A model wrote the notes their agents would have
saved, and readers, which were models too, judged them as before. Nine people were looked at first, and there the rule without this was not
surely quieter with few notes. The other eight were asked once, with the bar written down before: 236 prompts, 139 that want a note.

| | a right note, of 139 | quiet, of 97 | notes shown that help |
|---|---|---|---|
| their own notes, some 55: crag before | 120 (86.3%) | 30 (30.9%) | 17.3% |
| the rule without the higher floor | 130 (93.5%) | 26 (26.8%) | 13.9% |
| **the rule** | 125 (89.9%) | 43 (44.3%) | 16.5% |
| change | +3.6 (-3.1 to +11.2) | **+13.4** (+2.9 to +24.0) | |
| among some 1,360 notes, most of others: crag before | 117 (84.2%) | 20 (20.6%) | 14.8% |
| **the rule** | 123 (88.5%) | 40 (41.2%) | 16.5% |
| change | +4.3 (-2.3 to +11.9) | **+20.6** (+3.1 to +36.7) | |

So it is quieter for people it never saw and loses no right note that shows. That it finds more of them is not shown, and more than half of
the prompts that want nothing still get something. The 71% above are those of a ledger with thousands of its owner's own notes.

**Nothing that was only said comes with a prompt.** Beside the notes stood one quote of another session, with nearly every prompt. Readers
judged it at 443 real prompts, and it helped at 11 (5 of 239, then 6 of 204). A floor of its own was quiet at 57.6% of the others, but lost
2 of the 6 where 1 was allowed. So the quote is gone, with what kept a session from hearing the same one twice, and a prompt no longer
searches what was said. `recall` finds those passages as before. What this gives up is a ledger nobody saves a note in: there a quote
held the evidence for 39.7% of LoCoMo's questions, and now the agent has to ask.

**The code wins.** Beside its notes crag says that the code as it is now wins over a note, and in a search where a file of a note is known to
have changed. A published study (arXiv 2610.30571) found agents that followed the code and not an old note at 4% without such a sentence and at 91% with it, on small made-up
projects and by its authors' own count. It was not measured here. It costs eight tokens where notes are shown, and nothing elsewhere.

**It says what was tested.** The built rule was asked the 2,552 prompts of the sessions it was learned and first tried on: the
same notes in the same order at every one. Four things around it are the program's own:

- Once the context of a session was folded, a note it was shown before may be said again, and so may one it saved or was
  given. The test let only the latter be said again. That changes 105 of the first 1,973 prompts and 3 of the other 579.
- A note the prompt names by its whole subject, or by `#number` with four digits or more, is said whatever it is worth, also where
  the session has it. That does not hold for one that gives up its place as below, nor for a fourth from elsewhere. A shorter number is more often an issue, and
  names nothing that would not have been said to a new session. `[Image #1]`, which a tool writes for a picture, names no note.
- A hand-off that a newer one follows, and a note that names a tool that is no more, give up their place, as before.
- A note nobody has read yet is taken to be as near as the nearest quarter of them begins. As near as they are on average, which is what
  a ranking without a floor can take, would keep half of the fresh notes that belong over the floor under it (992 of 2,051
  said); so it is one in ten (1,864), and for every two that belong there one comes that does not (1,071). It lasts for a second after a save.

**Until most are read** (nine in ten), and in a program without the network, the old weights rank without a floor. Two plain
changes hold there as well: a note the session has by itself gives up its place to the next, and a project nobody knows
a folder for counts as no project. On 44 prompts these two met 27 where crag met 22, with nothing fitted.

**What a session has** is what a hook showed it, what it saved, and what a reply of `recall` gave it the words of: thirty
letters of the headline or forty of the story, not only a number. What a subagent reads in the session of its agent does not count. All of
it counts until the context is folded, which is read from the transcript (Claude Code, Codex). A prompt looks through at most the last
1 MB of what was added to that, and the hook after a reply through 8 MB, and through 8 MB more of what was passed over before, until
nothing is. Where an agent writes no such line, it counts for the whole session.

**What is kept.** `note_meant` has 384 bytes a note, made by `crag tidy` for the notes there were (5,481 in five minutes, four
threads at the lowest priority of a busy laptop, thirteen on another day) and by a process of its own after a save. They go when a
note changes or goes, whichever crag does that: a trigger in the ledger sees to it, since a session that was open during an update keeps
the older program, and what that one saves has to be read too. The vector of a session's last reply lies in the session's row, with a mark that says which reply it is of: the row is
only ever written with a vector of the reply it has. (An older crag that still runs leaves the one before in it. Nobody uses that, and `crag tidy` takes it out
within an hour.) It is made from private talk, so only the newest is kept, it goes with the row, and
after three days without a word from the session. Neither is signed or sent, no core has it, and `crag unpack` leaves both out.

**What it costs.** Measured on the owner's laptop while other work kept a fifth of it busy, the program before and this one by
turns, each on its own copy of a ledger with 5,481 notes:

| | before, median | with the rule | more, pair by pair |
|---|---|---|---|
| a prompt, pages on, 80 and 60 each | 74.5 and 72.9 ms | 77.2 and 71.7 ms | +1.3 and -0.3 ms |
| a prompt, pages paused, 70, 50 and 120 each | 83.3, 75.8 and 58.4 ms | 83.9, 80.4 and 62.9 ms | +1.6, +4.5 and +5.2 ms |
| the hook after a reply, as many | 19.4 to 28.5 ms | 28.2 to 42.2 ms | +8.2 to +13.7 ms |
| a save through `crag mcp`, 10 each | 23 ms | 22 ms | |

With pages paused that is over the 3 ms it was meant to stay under. It is the network: it reads the prompt for the pages
anyway, and with those paused for the notes alone. Without it the new program took 0.6 ms more than the old one, and on one, two or three
threads 3.6 to 4.6 (80 prompts each). The slowest prompt took 540 ms against 404, 589 against 600, 576 against 691, 465 against 410 and 574
against 552, which is the laptop. On an idle one nothing was measured. What a reply costs more is the start of the process that
reads it. That one is done 0.12 to 0.25 s later and takes 0.11 s of a processor. A saved note had its vector by the
time the next call was answered.

It costs more where processors are short, since the network then has nowhere to read beside the rest. On one processor of a Linux machine, with 2,500 made-up notes, a prompt took
15.2 ms against 8.7 with pages paused and 15.0 against 12.9 with pages on. With twenty sessions at once on four
processors it took 21 to 85 ms in the middle and 164 at worst.

**LoCoMo**, the public guard, with the notes read: 630 questions as prompts have the right note among the first three at
74.1%, before at 74.0%, and shown at all at 79.5% against 79.0%. Asked through `recall` they get what they got. Those ledgers are small and every
question is about them, so this says that the rule loses nothing there, and nothing about silence.

**Where it still speaks.** Asked again in the order they came, 23% to 36% of the owner's prompts bring a note. Of the first prompts
of a session 78% to 90% do, and in a folder with many notes even a made-up "go on" got five there, as before. Much of the silence is that
a session has the best notes already. A session that asks one thing again and again is told more than before, since what
it has gives up its place: of ten made-up questions asked four times over, crag was silent at 9 of 40, and had been at 27.

## What step 8 settled before the others are in

The builds, the installers and the tests of every kind of place are written and tried with the program as it
was when the steps began: with its daemon, without the model. All of it ran in Daytona sandboxes (Linux,
4 vCPU). None of the workflows has run on GitHub.

**One program for each target.** `tools/build/build.sh <target>` makes one, on any one Linux machine:

| Target | Bytes | Tried | Result |
|---|---|---|---|
| `x86_64-unknown-linux-musl` | 12,187,376 | the 20 places below | 17 pass |
| `aarch64-unknown-linux-musl` | 11,023,152 | emulated, 7 places | 5 pass |
| `armv7-unknown-linux-musleabihf` | 10,836,336 | emulated, 7 places | 4 pass |
| `riscv64gc-unknown-linux-musl` | 10,812,320 | emulated, 7 places | 5 pass |
| `x86_64-unknown-freebsd` | 12,432,240 | FreeBSD 14.5 in a virtual machine | all pass |
| `x86_64-pc-windows-msvc` | 14,003,200 | under Wine, not on Windows | the same answers; no note lost |
| `aarch64-pc-windows-msvc` | 12,346,368 | built only | |
| `aarch64-apple-darwin` | 11,035,296 | built only | |
| `x86_64-apple-darwin` | 11,688,392 | built only | |

- The four Linux programs give the same 30 answers, byte for byte, and so do FreeBSD's and Windows' under Wine.
- **No program is under 8 MB yet.** All of them still hold the web server. CI refuses them until it is gone.
- Windows programs hold the C runtime. They ask only for DLLs that every Windows has.
- The Linux x64 download is offered under its old name as well, with the same file in it.

**The places** (`tests/devices`), with today's program. It cannot start without a home folder, so it was given
one everywhere but where having none is what is tried; without that help it passes none of the 20.

| Place | Result |
|---|---|
| an empty image, Alpine, Debian 10, CentOS 7, distroless, Amazon Linux 2 and 2023, Lambda's base image | the same answers |
| 64 MB, and 32 MB, each with a tenth of a core | the same answers; a prompt takes 98 ms, p95 104 |
| a processor from before 2008, emulated | the same answers |
| started cold every time; three calls of a Lambda function, frozen in between | each finds the last one's note |
| 10 sessions at once | nothing lost |
| killed again and again for 60 s | of 11,556 processes 2,377 were killed: none of 3,184 acknowledged notes and 3,385 prompts lost |
| the clock at 1970, 2001, 2038 and 2099 | the newest value stays first, but **not on ARMv7**, see below |
| no home and no word where the ledger goes; a home that cannot be written | **fails**: it does not start |
| a full disk | **fails**: a save is refused with its reason, but a prompt is refused too |

Two more faults came to light:

- **Prompts lost in silence.** With 64 MB, a tenth of a core and 10 sessions at once, 6 of 300 prompts were not in
  the ledger, in 4 of 10 runs, though their hooks ended well and said nothing. A hook gives the daemon 0.3 s to take
  what it saw and does not say when that was not enough.
- **ARMv7 stops when its clock passes 2038.** Rust's own library asks for the time in 32 bits there and panics
  ("Value too large for data type"). crag has to ask the kernel itself (`clock_gettime64`) in `store/stamp.rs`, and
  nothing else in it may ask Rust. Done when everything was joined, see below.

Before a release all of these have to pass; most of them are step 5's.

`tests/devices/test_run.py` tries the tests themselves on a stand-in for crag. One that says a note is saved
before it has written it is caught by killing it; one that ignores a busy ledger is caught by the crowd; one
that answers a single question differently is caught by comparing.

**The installers** (`tests/ship`): 32 cases pass on clean machines against a release served locally, among
them ARM64, ARMv7 and RISC-V (emulated), Termux's own image, and refusing a program that was changed. The
PowerShell one ran on Linux, with a stand-in for the program.

**What the build profile could save.** Linux x64, the middle of ten rounds by turns:

| Optimised for size | Bytes | 30 prompts, processor | Saving and reading 42 notes, processor |
|---|---|---|---|
| nothing (as it is) | 12,187,376 | 0.280 s | 0.629 s |
| the libraries but SQLite | 11,499,088 | 0.289 s | 0.642 s |
| those and the crate `crag` | 10,810,384 | 0.282 s | 0.930 s |
| all but SQLite, zstd and `crag-find` | 10,600,912 | 0.281 s | 0.915 s |

Prompts do not notice. The encoder does once the crates that call it are among them. The profile is left as it
is until the whole program can be measured.

**Not tried:** real ARM and RISC-V processors, Windows itself, macOS, a phone, and a loss of power. The
workflows try ARM64, Windows and macOS on GitHub's own machines.

## Where the last session left its work

Built after the steps. The returns were measured on steps 2 to 7 joined, time, size and the public sets on all eight. A new session used to be told that there was a last one and how
to read its record. The record held what the person had said and which files and commands the session had touched,
and left out every answer of the agent: what is done, what still runs and what waits was in none of it. Agents had
to go and search for it, or did not.

A session's first prompt now opens with it:

```text
Last session here: claude-code, until 2026-11-25 18:41; recall(session="718d5a17") has more.
  asked last: "now the booking links, and stop when they are done"
  answered last: "You've hit your limit"
  answered before that: "The meetings page is live. ... Building now: booking links."
  started, no end seen: Booking links; Backend tests
  D:/w/crm-links [feat/links]: 17 files not committed (last changed V174.sql), branch never pushed
  changed outside git: D:/Downloads/offer.docx
```

- **The last answer, and the one before it where the last is only a few words** (under 200 characters). A usage limit or
  an error is known by its length. There is no list of such messages. Both are given, so nothing is hidden.
- **An answer is given by how it begins and how it ends**, a third and two thirds of 480 characters: first what came of
  it, last what is still to do. Where links lead is left out.
- **What was started and not seen to end.** Which call goes on by itself, and how its end is told, is data in each
  agent's record (`Dialect::background`). Only Claude Code was seen to say so; of the others nothing is said. A hook alone
  would be wrong: of 548 runs in the owner's record, 336 have no end that a hook heard of, and for 299 of those the
  transcript has one. So the transcript is read, once, by whoever goes on. Where it cannot be read nothing is said.
- **What is open is asked of git at that moment**: the checkouts the session worked in, then other working trees of the
  repository that git changed something of within a day. Three at most, side by side, 0.3 s at most, while the notes
  are looked for. A place that cannot be read is said to be not readable just now, never to be gone.
- **Every new session gets it.** The rule of step 5 (does the prompt go on with that session?) decides how much of the
  answer is given and whether the agent is told how to read more. In a ledger a few weeks old the rule said no to
  "keep going with it im back".
- **`recall(session)` says the same**, takes the first characters of an id, and with a query searches that session alone.
- **Anything seen has a number**, below zero, and `recall(source_id=-80211)` opens it whole. The best of what was seen
  comes with 600 characters around the answer, the others with 200.

What it does, before (the joined steps) and after. The returns are the 30 of the pilot, the history played into each
build in turn; "resumed" are returns after a break inside one session, where a real agent still has the conversation.

| | n | Before | After |
|---|---|---|---|
| facts a return needed that the first prompt was handed, all returns | 51 | 13 | 38 |
| of those, new sessions / resumed | 23 / 28 | 7 / 6 | 18 / 20 |
| returns handed one of them at least | 21 | 9 | 18 |
| tokens of a first prompt, mean (most) | 30 | 236 (287) | 388 (541) |
| sessions the pilot's agents tried to open, and could not | 9 | 6 | 1 |
| tokens of a recall's reply, the pilot's own searches | 131 | 1,300 | 1,422 |
| `past-tool`: the reply has the turn that answers | 759 | 53.9% | 61.1% (+5.4 to +9.1) |

- The facts were written down by one reader who had already seen what an early build hands over at 14 of the returns.
  They are kind to the new build, and say that something is there, not that an agent does better with it.
- `past-tool` and the other public sets went through the scoreboard in one sandbox (Linux, 4 vCPU): 13 measures, none
  worse, the notes and their order unchanged.
- **A first prompt takes longer**, once a session: 38 ms against 23 in the middle on Linux (45 against 33 at p95), with a
  transcript of 20 MB and two checkouts of 1,500 files. On the owner's Windows laptop, busy with other work, some
  200 ms more in a large repository. Every other prompt is as it was.
- **The program grew by 0.1 MB, over the limit on Linux and Windows x64**, so the core is now built at "z" as the app is.
  No time measured moved for it: a first and a later prompt, a tool hook and a recall, 80 rounds by turns on a made-up
  ledger of 46 MB. Every program is smaller than before the change:

  | Bytes | Before | With it | And the core at "z" |
  |---|---|---|---|
  | Linux x64 | 8,352,480 | 8,440,160 | 8,270,368 |
  | Windows x64 | 8,352,768 | 8,462,336 | 8,239,104 |
  | Linux arm64 | 7,644,112 | | 7,534,432 |
  | macOS arm64 | 7,431,968 | | 7,233,776 |

- **That an agent does better with it is not shown.** Of the 30 returns 28 were run again, one session each before and
  after, with crag's hooks alone (no tools), in rebuilt copies of the folders. A blind judge marked every reply 1 to 5
  against what the owner did next, three times, and the middle counts. Three returns had nothing to be marked against.

  | | n | Mark before | After | Difference | Right (3 or more) |
  |---|---|---|---|---|---|
  | all | 25 | 2.68 | 2.88 | +0.20 (-0.12 to +0.56) | 13, now 15 |
  | new sessions | 16 | 2.94 | 3.25 | +0.31 (-0.12 to +0.88) | 11, now 13 |
  | resumed | 9 | 2.22 | 2.22 | 0 (-0.33 to +0.33) | 2, now 2 |

  Seven got a better mark, four a worse one. The agents looked around as much as before: one call more in the middle,
  and no fewer tokens. So the first prompt says more, and nothing here says that it saves an agent the asking.
- Cursor, Grok Build and Copilot drop what a prompt hook prints. There only `recall(session)` has it.

## What joining everything settled

The numbers of the one program, taken on 23 December 2026. "Linux" is a Daytona sandbox with 4 vCPU and a made-up
ledger in the format of crag 1.0 (150 MB, 5,590 notes, 38,892 things seen). "Laptop" is Windows 11 with a copy of the
owner's ledger (511 MB, 5,590 notes). "Before" is the commit the steps began from.

### The limits

| | Limit | Measured | Met |
|---|---|---|---|
| Largest program (FreeBSD; the others below) | 8,388,608 bytes | 8,360,864 | yes, by 27,744 bytes |
| Fully offline | same answers | all 20, nothing asked of the network | yes |
| When nobody uses it | nothing runs | no process | yes |
| Peak memory of a hook, Linux | 40 MB | 27 at the middle, 35 in 200 prompts; **40.4 to 40.8** in 1,200 hooks amid saves | **no**, by 0.8 |
| Correct in 64 MB | same answers | the same, at 26 MB; in 32 MB too | yes |
| A prompt, own time p95, Linux | 10 ms | **17 to 20** (359 before, without its model) | **no** |
| A prompt, own time p95, laptop | 10 ms | 16 at the middle; no p95 could be told, see below | **no** |
| The other hooks, own time p95, Linux | 10 ms | after a tool 4.6, before one 2.7, turn end 5.5 | yes |
| A prompt with a tenth of a core and 64 MB, p95 | 100 ms | **104 to 106** | **no**, just |
| 10 at once | same order of magnitude | 4 to 5 times one | yes |
| 10 at once with a tenth of a core and 64 MB, p95 | same order of magnitude | **2.0 to 3.7 s** | **no** |
| Tokens a session | 300 | 299 (1,441 before) | yes |
| Tokens a prompt | 150 on average | 133 over all, 150.2 when it speaks (owner's sessions) | yes, just |
| Tokens when nothing is useful | none | speaks on 40 of 40 off-topic prompts, 163 each (782 before) | **no** |
| Ledger | a quarter, nothing lost | owner's: 511.2 to 108.6 MB, **21.2%** | yes |
| Network | none unless shared | 0 attempts | yes |
| Quality | no worse | no guarded measure worse, see below | yes |

The made-up ledger ends at 65%: it never held the model's vectors.

**Nothing lost.** `crag unpack` wrote the owner's ledger back in 14 s. All 229,569 rows of every table that holds what
somebody said, saved or did are the same. Left out are what is worked out from them, as designed: the vectors of notes
and sentences, and the vector column of `passages`.

**Programs, in bytes**, every one built by `tools/build/build.sh` on Linux:

| Linux x64 | ARM64 | ARMv7 | RISC-V | Windows x64 | Windows ARM64 | Mac Intel | Mac Apple | FreeBSD |
|---|---|---|---|---|---|---|---|---|
| 8,350,064 | 7,642,592 | 7,551,280 | 7,546,296 | 8,350,208 | 7,543,296 | 7,904,800 | 7,431,968 | 8,360,864 |

The first merge of all steps was 11,710,032 (Linux x64). What brought it down: libraries built for size and only the
search, zstd and `main` for speed; no regular expressions; parts of SQLite and zstd crag never calls; host names
in ASCII only. The margin is thin: a new dependency will not fit. A release builds the Windows and Mac programs with
the compilers of GitHub's machines, whose sizes are not known yet; `pack.py --size` refuses one that is too large.

### Quality

Against crag 1.0.8 with its neural model. `own`, `seen` and `offtopic` on the laptop, the rest on Linux.

| Guarded measure | n | crag 1.0.8 | Now | 95% interval | |
|---|---|---|---|---|---|
| own+LoCoMo, right note in the first 3 | 981 | 57.3% | 61.8% | +1.9 to +6.9 | better |
| own+LoCoMo, 1/rank | 981 | 52.0% | 53.9% | -0.1 to +4.0 | no worse |
| own, first 3 | 351 | 33.9% | 39.9% | +2.0 to +10.3 | better |
| own, 1/rank | 351 | 28.7% | 31.5% | -0.5 to +6.2 | no worse |
| own-tool, the agent's own searches | 204 | 51.0% | 61.3% | +3.4 to +17.2 | better |
| LoCoMo, first 3 | 630 | 70.3% | 74.0% | +0.5 to +7.0 | better |
| LoCoMo, 1/rank | 630 | 65.0% | 66.4% | -1.1 to +4.1 | no worse |
| locomo-tool | 630 | 76.2% | 79.0% | 0.0 to +5.7 | no worse |
| seen | 150 | 92.0% | 97.3% | +1.3 to +10.0 | better |
| past, a prompt quotes what was said | 759 | 29.4% | 39.7% | +6.1 to +14.5 | better |
| past-tool | 759 | 17.8% | 53.6% | +32.1 to +39.5 | better |
| current | 20 | 70.0% | 100% | +10.0 to +50.0 | better |
| offtopic, silent | 40 | 0% | 0% | | no worse |
| stranger, no note | 80 | 2.5% | 0% | -6.2 to 0.0 | **cannot tell** (2 questions) |

Two measures that are not guarded are worse, as was decided with five notes a prompt instead of eight and a list of
numbers: own, shown or numbered, 53.0 to 43.9%; LoCoMo, shown at all, 82.2 to 79.0%.

Joining changed no search: against steps 2 and 3 alone the first note is the same on all 630 LoCoMo questions, and the
whole reply on 204 of 204 of the agent's own.

**The fit again**, on the owner's prompts with the judge of this tree: 37.3% / 29.0% / 61.3% held out, as the shipped weights
had (37.3 / 28.9 / 61.3). The weights it gives are close and not the same (0.548 for 0.454, 1.392 for 1.515 at the most):
the shipped ones were fitted on the notes as they were read just before `lists.rs` took its last form. They score the same,
so they stay.

### Speed

Five rounds on Linux, own time in ms, p50 and p95 where two numbers stand; ten at once in brackets.

| | Before, no model | Now |
|---|---|---|
| prompt, p95 | 359 (1,517) | 17 (76) |
| after a tool, p95 | 11.6 (24) | 4.3 (8) |
| before a tool, p95 | 8.1 (18) | 1.9 (3) |
| turn end, p95 | 9.7 (26) | 5.5 (27) |
| recall in a new process, p95 | 145 (1,006) | 47 (186) |
| recall in an open bridge, p95 | 164 (1,000) | 49 (176) |
| save in an open bridge, p50 / p95 | 15 / 36 (54 / 160) | **29 / 36 (199 / 302)** |

A save alone is slower at the middle, and ten at once are two to three times slower: the encoder reads the note there and
then, where the daemon left it for later.

**The Windows program on the laptop**, on throwaway copies of the owner's ledger, with the laptop 56% busy with other work.
Starting an empty program took 142 ms at the middle and 510 at the p95, against 10 and 18 when the baseline was taken, so
only the middle says something about crag. Less an empty program, in ms:

| prompt | after a tool | before a tool | turn end | recall, open bridge | save, open bridge |
|---|---|---|---|---|---|
| 16 | 0 | 0 | 0 | 293 | 69 |

(A 0 is less than the noise. crag 1.0.8 took 474, 47, 36, not measured, not measured and 97.) A recall starts git to
say what became of a note's files, and each start costs what an empty program does, which is likely most of its time here. Of 800 hooks ten at once, 2 after a
tool gave up at the 3 seconds a hook may take, in each of two runs. This has to be measured again on a laptop at rest before anybody quotes a p95 for Windows.

Windows gives the same 30 answers as Linux, and loses nothing with ten sessions at once or killed for a minute (203 of 268
processes).

**Many at once and killed at any moment** (Linux). 1,200 hooks, 200 at a time: none failed, all 960 things seen were kept,
the slowest took 1.5 s (before: 448 failed, 175 kept). Of 10,038 processes in a minute 4,984 were killed: 0 of 3,826 answered
saves lost, nothing left running.

### Places

All 41 places on Linux pass with the final programs, all 3 on FreeBSD (a virtual machine) and all 32 cases of the installers.
ARM64, ARMv7 and RISC-V are emulated. Every place gives the same 30 answers. Among them: an empty image, no home folder, a
home that cannot be written, a full disk, 64 and 32 MB with a tenth of a core (p95 97 to 99 ms), AWS Lambda's image, a
processor from before 2008, and a clock between 1970 and 2099. Killed for a minute on x64: 24,829 processes started,
2,494 killed, none of 7,592 acknowledged notes and 7,944 prompts lost. The golden test gives the same bytes on all four
processors.

### What came to light

- **ARMv7 stopped in 2038**, as step 8 had found. crag asks the kernel for the time (`clock_gettime64`), and the clock
  that jumps between 1970 and 2099 passes there too. TLS still asks Rust, so on ARMv7 what needs the network
  (`crag login`, shared cores) will stop then until Rust does better.
- **Any `crag tidy` ended the user's own service.** On Windows one run on a scratch ledger would have ended the scheduled
  task of the crag that is installed. It ends only the one that serves the ledger it was given.
- **A ledger of crag 1.0 is silent at first.** The new tables take some 20 seconds on 511 MB, on a laptop with other work,
  and until then a hook says nothing. A bridge waits for them. From then on every prompt was answered while the ledger moved
  over, also after the move was killed half way. The whole move took 39 minutes of low priority on a laptop that was busy.
- **The scoreboard measured the move** where it meant a ledger at rest, in `weight` and `offline`. It no longer does.
- **`crag mcp --json`** gives scripts whole replies with every number. The benchmarks that spoke HTTP to the daemon use it,
  and all 16 were run to their end on made-up data with a stand-in for the model. Their published scores are crag 1.0's.

**Not done.** Nothing ran on real ARM or RISC-V, on macOS, or on Windows on ARM. The workflows never ran on GitHub. Whether agents save
as well with the shorter tool texts was not measured: that takes a paid model.

## What joining the finding side settled

The accuracy work (three more notes a line each, stories that open with when they are needed), the days and places in
lists, and where the last session left its work, on one branch. Asked once against the lean crag without them, in one
Daytona sandbox (Linux, 4 vCPU), public sets only:

| | n | Before | Joined | 95% interval of the change |
|---|---|---|---|---|
| `locomo`, first 3 and 1/rank; `past`; `current`; `stranger` | 1,489 | | the same, no question moved | 0.0 to 0.0 |
| `locomo-tool` | 630 | 79.0% | 82.1% | +1.7 to +4.4 |
| `past-tool` | 759 | 53.9% | 79.6% | +22.4 to +29.0 |
| tokens of a reply, `locomo-tool` / `past-tool` | | 556 / 302 | 657 / 630 | |
| tokens of a new session's prompt, `past` / `current` | | 96 / 167 | 151 / 204 | |

**Not run: `own`, `own-tool` and `seen`**, which need the owner's ledger.

- **What was seen has one kind of number**, below zero. `recall(source_id=-N)` opens it whole and says how the few before
  and after it in its session begin. `recall(session="@N")`, which one of the branches had for the same, is gone.
- **What was seen is quoted as far as there is room** (`REPLY_CHARS` in `text.rs`). The one quoted at most now takes 600
  characters and talk 400, which after five full notes would pass the limit of 1,700 tokens. The quotes give way, the notes
  do not: a reply fuller than any real one is 1,690 tokens. Who asks for more than five has more room, and from
  `limit=30` on none of this counts.
- **What every session pays stays at 300 tokens.** Nothing was added to the tools' texts.

**What a session was given does not come again** (`crag-core/src/session/given.rs`). (What is said here of quotes was so until
prompts quoted nothing any more.) A note never did. A quote of another
session did, under any prompt that shared a common word with it: some twenty times in one real session. What was quoted
is now kept with the notes shown, and comes again only to a prompt that is about it: it has more of the prompt's words, the
rare ones counting for more, than any of all that was said would have by chance. How rare a word is, is asked of the index,
so there is no list of words and no cutoff on likeness. A note comes again when the prompt has its number or its subject.
Nothing takes the place of what is left out, and a block with nothing in it is not printed.

Five long sessions on LoCoMo's conversations, 60 questions about them each, with 40 prompts about something else between:

| | n | Before | Now |
|---|---|---|---|
| prompts about something else: given a quote | 200 | 200 | 126 |
| of those, one the session had, word for word | | 52 | 2 |
| questions: given a quote the session had | 300 | 38 | 17 |
| questions whose evidence the session was given, then or before | 300 | 169 | 164 |

- The five lost are other parts of a passage that was quoted before, which counts as the same thing said.
- **A quote a session has not had still comes under a prompt about something else.** To be silent there would need the cutoff
  that `AGENTS.md` rules out.
- In a ledger with little in it no word can be told to be rare, and nothing comes again.
- A page is kept the same way, by its path and what it said when it was quoted: one that changed is quoted again.

## What one program settled

The signed record, shared cores, the server, the check, what is left alone and the first notes are in the same program since
23 December 2026. Linux x64 on four shared processors unless it says otherwise.

| Program, as a release makes it | bytes |
|---|---|
| Linux x64, everything | 20,208,432 |
| Linux x64, `build.sh <target> small`: without the server and the network for pages | 14,243,168 |
| Linux ARM64 | 17,665,232 |
| Windows x64 | 23,263,744 |
| crag 1.0.8, Linux x64, with a model of 128 MB beside it | 32,561,416 |

No limit is set on it: the owner decided that the size does not matter at this scale. With the pages of projects, which came
after this table, the network that finds them (13.5 MB) is in all but the small one: 34,177,200 bytes on Linux x64 and 37,373,440 on
Windows x64. The small one for Linux x64 has 14,624,192.

**A memory of crag 1.0**, made up: 6,000 notes, 45,000 things seen, 24,911 passages, 704 MB. The service of 1.0.8 ran on it.

| | |
|---|---|
| `crag init` over 1.0.8: its service ended, its settings in ten tools replaced | 1.5 s |
| packed by the runs that hooks start, a prompt every 3 s meanwhile | 804 s |
| a prompt in that time, whole process | 11 ms in the middle, 154 at most |
| the file afterwards; with its log at the most | 189 MB; 794 MB |
| `crag index` on the same file while another program kept the processors busy | 1,789 s |
| `init` killed 4 times, `tidy` 60 times | every note, word and relation the same, all 6,003 entries verify |
| `crag unpack`, which 1.0.8 then opened | 7.6 s, 591 MB, everything seen the same |

The first try of this found that no ledger of 1.0.8 with a message in it opened: the index of what was seen asked for a table
that a later migration made.

| 200 prompts on it, one after another | time, median and p95 | peak memory |
|---|---|---|
| this program | 20.0 and 26.9 ms | 49 MB |
| crag 1.0.8 | 187 and 247 ms | 23 MB, and 351 MB in its daemon |
| after a tool: this program | 3.7 and 8.2 ms | 15 MB |
| after a tool: crag 1.0.8 | 14.9 and 18.6 ms | 23 MB, and the daemon |

A prompt is over the 40 MB and the 10 ms this design set itself, on a memory this large.

**Public questions**, against 1.0.8: right note among the first three 70.3% to 74.0% (+0.5 to +7.0), in the recall reply 76.2% to
82.1%, a quote of the turn that answers 29.6% to 39.5%, the recall reply on what was only said 17.8% to 79.6%. A right note
anywhere in the block, which is not guarded, went from 82.2% to 79.0%: five notes are shown and not eight. Against the finding
side alone nothing moved but 2 of 2,878 questions.
