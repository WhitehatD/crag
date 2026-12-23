# AGENTS.md

crag is the memory every agent on a machine shares. Notes are dated and
never overwritten. Each names a subject, and the newest note on a subject is
its current value; older ones are delivered under it. Relations between notes
are only what an agent declares; files a note names are compared with git at
delivery. crag infers nothing from a note's words. It also keeps everything sessions saw
(`crates/crag-core/src/observe/mod.rs`): every prompt and tool result, by
folder, never edited. The agent has two tools, `recall` and `save`.

No process of crag stays alive. A hook opens the ledger, answers, keeps what it saw and
ends; `crag mcp` lives as long as its agent session; `crag tidy` is started by either when
enough has gathered, and ends. No model runs when something is asked: an encoder in the
program reads a note once, after it is saved. `docs/design/footprint.md` says why, and what it costs.

## Layout

- One Cargo workspace, one binary named `crag`. `crates/program` is only its `main`, a crate of its own so that the last pass over the whole program is made at the highest level.
- `crates/crag-find/`: how a note is found: its stemmed words (`words.rs`), word pieces (`wordpiece.rs`), the encoder that says at save which pieces a question about it would use (`encoder.rs`, `model/`), the byte format of a note and of the lists of many (`lists.rs`), the ranking (`rank.rs`), and what a question says of days and of places in a list (`when.rs`). Bytes in, bytes out: no SQLite, files, clock, threads or environment, and it builds for `wasm32-unknown-unknown`. The same input gives the same bytes on every processor: no `exp`, `ln` or the like from the system (`maths.rs`), no fused multiply-add, sums in one fixed order. `tests/golden.rs` holds it to that; `.github/e2e/same_bytes.sh` runs it on x86-64 without AVX2, ARM64, ARMv7 and RISC-V.
- `tools/encoder/`: trains, exports and judges that encoder. Its README lists every text it was trained on with the licence, and `sources.json` pins them; nothing else may be trained on. LoCoMo judges and is never fitted to.
- `crates/crag-core/`: the library (the ledger, recall, refs, files, observations).
  - `store/schema.rs`: every table and column crag reads, and the numbered migrations above the base batch. `store/open.rs`: how a hook and a bridge open the ledger, wait for it and empty its log. `store/pack.rs`: bytes packed and unpacked.
  - `index/`: what notes (`notes.rs`), and what was seen and said (`seen.rs`), are found by, kept in the ledger and worked out from it. Triggers on `insights` mark what changed; `settle` indexes it in the same transaction. Old rows of `observations` are packed into blocks: only `index/seen` and `observe/` name that table, or any `seen_` one.
  - `recall/`: the notes a question finds, and which part of each is shown (`sentences.rs`).
  - `subject.rs`: a note's subject, the key its agent names; the newest live note on a (project, subject) is current, and what it follows is said under it.
  - `refs.rs`: the relations of a saved note (`replaces`, `builds_on`, `see`, `unrelated`) as structured `refs`; stored in `note_refs` with the date they were declared. `later.rs`: what was declared about a note, quoted, down a whole chain of replacements.
  - `files.rs`: the files a note declares, resolved to a repository and a path in it at save and recorded with their hash and commit; what git did to them since is computed at delivery, never stored. `files/named.rs`: which files a command was about.
  - `session.rs`: what each session is doing, in one row. What it left running in the background is kept there until it is heard to end. `session/goes_on.rs` says whether a session's first prompt goes on with what the last session in the folder did: it names a file that session touched, shares a word with it that is not common, or has no subject of its own. That is counted (in how many notes and passages a word is), in any language: no list of phrases, no score of likeness.
  - `observe/left.rs`: one session's record: what it was asked, what it last answered (and, where that is only a few words, the answer before it), what it did, and the files and folders it worked in.
  - `read/checkout.rs`: what is not committed, not pushed or not finished in a checkout, asked of git when it is needed, side by side, with a time limit.
  - `source.rs`: a source and its origin; `head()` is the one query that reads a source by id.
  - `moving.rs`: an older ledger moved over, and `crag unpack`, the way back. A test packs a ledger, unpacks it and compares every row.
  - `text.rs`: the plain text an agent reads back from a tool call.
- `crates/crag/`: all the binary does (package `crag-app`: hooks, MCP bridge, CLI, and `crag serve` behind the feature `server`).
  - `calls/`: what a save, a recall and each moment of a session do, as plain functions on an open ledger with a deadline. They know nothing of who calls, and print nothing.
  - `hook.rs`: the harness hooks. At a prompt it recalls with the prompt, the agent's last reply and the session's record, and delivers up to five notes, a line each, and one quote from another session; a session's first prompt also opens with where the last one in the folder left its work, and with how to read more of it when it goes on with it; after a tool call it delivers the note another session saved after editing the file touched (`note_edits`); at a turn's end it records the agent's reply. It prints first, then keeps everything in one transaction.
  - `left_off.rs`: where a session left its work, put together from its record, from the runs nobody saw end, and from git. A first prompt and `recall(session)` say the same (`crag_core::text::left_off`). A place that cannot be read is said to be not readable now, never to be gone.
  - `mcp.rs`: the stdio MCP bridge the agent calls. `crag mcp --json` is the same for a script: any field of a call, answered in JSON.
  - `say.rs`: every word crag puts in front of an agent unasked. Each is paid for in every session: its tests hold them to 300 tokens a session, 150 a prompt and 1,700 a recall reply.
  - `instructions.rs`: the block `crag init` keeps in each harness's instruction file, between its markers.
  - `tidy.rs`: the work nobody waits for: the encoder's reading, packing, moving an older ledger over, reports. One at a time, by a lock on a file.
  - `harness.rs`: what is known of each agent, as data. `opencode/crag.js`: the plugin `crag init` writes for OpenCode, which has hooks only as plugins; one file for both plugin APIs (1.x `server`, 2.x `setup`). It spawns `crag hook` at each moment and passes on what it prints; it decides nothing.
  - `service.rs`, `moving.rs`: the background service an older crag registered, found and ended.
  - `heap.rs`: the memory of static Linux builds; musl's own is slow.
- `tools/build/`: how a program is made for a device. `build.sh` makes one for one target, `pack.py` packs them as a release offers them; its `TARGETS` is the one list of what crag is built for, and `tests/ship/names.py` holds the installers, the npm package and the workflow to it.
- `tests/devices/`: every kind of place crag has to run in (an empty image, old distributions, AWS Lambda's image, 64 and 32 MB, a tenth of a core, no home, a full disk, a wrong clock, other processors, killed in the middle of writes). `run.py` tries a built program in each. `probe/` is what uses crag there: a program of its own, no part of crag. `test_run.py` tries both on a fake crag with one fault at a time.
- `tests/ship/installers.py`: the installers and the npm package on clean machines, against a release served locally.
- `bench/`: the blind test on real sessions (`bench/ab`), the replay against Mem0, Graphiti, agentmemory, ai-memory, vector search and BM25, LoCoMo and STALE. Every published number comes from here. `bench/perf` is the scoreboard every change to what crag costs or finds is judged by; `bench/crag.py` is how the others reach crag.
- crag reads nothing from a note's words: no name matching, no similarity cutoff, no inferred links, no checks.
- `npm/`: the download shim that fetches the release binary; it holds no logic.

## Build and test

- Toolchain: Rust 1.90 or newer (`rust-version` in `Cargo.toml`).
- Before every commit, all four must pass:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
  - `cargo test --workspace --no-default-features`
- What a device downloads is made by `tools/build/build.sh <target>`, never by a bare `cargo build`: it leaves out what crag does not use of the libraries.
- CI (`.github/workflows/test.yml`) runs the first three on Linux, Windows and macOS, and on Linux `.github/e2e/same_bytes.sh`. `.github/workflows/programs.yml` builds every target, refuses a program over 8 MB, and runs `tests/devices` and `tests/ship` on them; a release is made from the programs that passed it.

## Rules

- A test never opens a ledger outside a temp directory, and never ends a service or binds port 8786: an older crag's daemon there may be someone's live memory.
- Tests of `crag serve` drive the router with `Router::oneshot`; they do not start a server.
- A function that reads the ledger writes nothing. One that writes joins the transaction its caller has open (`store::together`). Everything slow (git, the encoder, packing) happens before the writer's place is asked for.
- Every call has a deadline, and no wait is without a limit.
- Anything that must answer the same way in two places goes through one function, never two kept in step by hand.
- A new ledger column or table is declared in `crates/crag-core/src/store/schema.rs`, and a change to an existing one is a numbered migration there.
- Comments state what the code does and why, in the present tense. No dates, incident stories, note numbers or commit hashes in code; the reason a constraint exists belongs in a test.
- Commits follow Conventional Commits (`feat(scope):`, `fix(scope):`, `refactor(scope):`, `docs:`).
- Commits written with an agent carry a `Co-Authored-By:` trailer.
- No secrets in the tree; `.gitleaks.toml` configures the scan.
- Never write an absolute local path into an instruction file or a doc; paths are repository-relative.
