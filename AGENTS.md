# AGENTS.md

crag is the memory every agent on a machine shares. Notes are dated and never
overwritten. Each names a subject, and the newest note on a subject is its
current value; older ones are delivered under it. Two that were saved without
seeing each other leave their subject open: both are shown until a later note
settles it. Relations between notes are only what an agent declares; files a
note names are compared with git at delivery. crag infers nothing from a note's
words. It also keeps everything sessions saw
(`crates/crag-core/src/observe/mod.rs`): every prompt and tool result, by
folder, never edited. The agent has two tools, `recall` and `save`, and they
are the daemon's only calls.

## Layout

- One Cargo workspace, four crates, one binary named `crag`.
- `crates/crag-core/`: the library (the ledger, recall, refs, files, observations).
- `crates/crag/`: the binary (daemon, harness hooks, MCP bridge, CLI).
- `crates/crag-crypto/`: hashing, signatures and sealing over ring, or over the AWS-LC FIPS module with its `fips` feature. Every other crate takes its cryptography from here; its README has the rules.
- `crates/crag-record/`: the format of the signed record: canonical payloads, headers, ids, signatures and export lines; the rules that say whether an entry counts; the heads of a subject; sealing for a server. Bytes in, bytes out: no SQLite, network, files, clock, threads or environment, and it builds for `wasm32-unknown-unknown`. Its README is the format, whole, and what a check does and does not prove. `tests/vectors/` was made by a separate implementation, and `tests/verify_core.py` checks a core without crag; the tests compare the two. The format changes only with a new version.
- `crates/crag-core/src/source.rs`: a source and its origin; `head()` is the one query that reads a source by id.
- `crates/crag-core/src/record/`: the signed record in this ledger. `accept.rs` takes entries in and says what they are worth; `view.rs` sets the notes tables from them: a signed note's status, what replaces it and what it says about others; `write.rs` saves a note, gives the place this ledger writes at, is the only thing that signs, and declares relations and deletes; `place.rs` says where a note stands on its subject before it is signed, `enter.rs` signs it there and puts notes in another core; `file.rs` exports and imports a core; `verify.rs` is the full check; `who.rs` reads what a person is shown; `server.rs` keeps what the server of a shared core has of it; `key.rs` keeps the ledger's key in `<ledger>.key`. Every write runs in `record::begin`.
- `crates/crag-core/src/store/schema.rs`: every table and column crag reads, and the numbered migrations above the base batch.
- `crates/crag-core/src/refs.rs`: the relations of a saved note (`replaces`, `builds_on`, `see`, `unrelated`) as structured `refs`; stored in `note_refs` with the date they were declared.
- `crates/crag-core/src/files.rs`: the files a note declares, resolved to a repository and a path in it at save and recorded with their hash and commit; what git did to them since is computed at delivery, never stored.
- `crates/crag-core/src/cores.rs`: the cores on this machine by name and id, and `.crag/core`: which core a repository saves to, and what that core calls it.
- `crates/crag/src/core_cmd.rs`: `crag core`, and every text it prints.
- `crates/crag/src/sync.rs`: shared cores from this machine's side: sharing, inviting, joining, one sync, removing a member. The network is used only outside a transaction, and every token is stored before its hash is sent, so a command whose reply was lost goes on when it is run again.
- `crates/crag/src/serve.rs`: `crag serve`, the server shared cores sync through. It keeps sealed entries it cannot read, looks at the token before anything else of a request, and has a database of its own.
- `crates/crag/src/wire.rs`: what the two say to each other, in one place for both ends.
- `crates/crag-core/src/subject.rs`: a note's subject, the key its agent names, and its place on it in a core and a project: the note that is current, the earlier values under it, and every answer when nobody has said which holds. One `Slots` keeps what a recall works out.
- `crates/crag-core/src/recall/sentences.rs`: each note's sentences, embedded with its headline; a hit is delivered by the sentence nearest the query.
- `crates/crag-core/src/later.rs`: what was declared about a note (`replaced by`, `built on by`) and the notes it names, quoted, down a whole chain of replacements.
- `crates/crag-core/src/recall/`: notes, search by words and by meaning.
- `crates/crag-core/src/text.rs`: the plain text an agent reads back from a tool call.
- `crates/crag-core/src/private_file.rs`: files only this account can read. Every token and key is written and read through it, and every new ledger is made through it.
- `crates/crag-core/src/choice.rs`: whether usage counts may leave this computer: the owner's answer, what a yes covers, one report a day. Every rule takes crag's folder and uses no network. `crates/crag/src/telemetry.rs` asks the question and holds `send_due`, the only thing that sends counts, linked to an account or not; what it sends is what `crag telemetry status` prints.
- `crates/crag-core/src/keep/`: what crag leaves alone: folders on a list or with a `.crag/keep-out` file, a pause, sessions that were forgotten, agents it was removed from. `Rules::may` is the one function that decides whether a moment may be recorded and notes handed over in it. Every way in asks it first: the hook (`may_begin`, which also remembers what it means for the rest of the session), the MCP bridge, everything that writes about a session (`keep::writing`, once it holds the ledger's lock), and an import of old transcripts (`Past`). A new way in asks it too, before it opens anything. A `Moment` says who speaks: its session, the sessions it works for or that work for it (`family`), and whether its words are another agent's (`relayed`). `names.rs` finds the folders a command or a text names; where it cannot be sure it says so, and that refuses. The rules are in `~/.crag/privacy.toml`, with `privacy.there` beside it to tell a lost file from none; what a session is refused for the rest of a turn or for good is a small file in `~/.crag/quiet/`, named by a hash. None of it needs the daemon.
- `crates/crag-core/src/forget.rs`: erasing what was recorded of a session or a folder, and getting the words out of the file: indexes made anew, `VACUUM`, the log emptied. Of a folder goes what `keep` would have left out, and a session goes with its subagents (`session_parents`). `note_ties` keeps, as hashes, which session and folder a note that stayed came from, so it is still found later. `take_back` erases a note that a session saved though it is left alone, and `hold_back` marks the notes whose words must not go to a shared core (`words_held`). A new table or column that can name a session or a folder is dealt with there; a test lists them all. `crates/crag/src/forget_cmd.rs` and `keep_cmd.rs` are the commands and their texts.
- `crates/crag/src/daemon.rs`: the HTTP daemon, the only writer of the ledger. What the hooks tell it is written in order on one thread, `crag-writer`, which waits as long as the ledger is held. One task for each ledger signs what no save signed: the notes that were there, once, and those whose session no hook has named after ten seconds. Another syncs its shared cores: at start, every five minutes, and soon after something was written.
- `crates/crag/src/mcp.rs`: the stdio MCP bridge the agent calls; its two tools, `save` and `recall`, are the daemon's two calls.
- `crates/crag/src/hook.rs`: the harness hooks. Before a tool call it refuses crag's own tools to a session that is left alone. At a prompt it recalls with the prompt, the agent's last reply and the session's record, and delivers up to three notes; after a tool call it says which session saved a note, which is then signed, and delivers the note another session saved after editing the file touched (`note_edits`); at a turn's end it records the agent's reply.
- `crates/crag/src/instructions.rs`: the block `crag init` keeps in each harness's instruction file, between its markers.
- `crates/crag/src/opencode/crag.js`: the plugin `crag init` writes for OpenCode, which has hooks only as plugins; one file for both plugin APIs (1.x `server`, 2.x `setup`). It spawns `crag hook` at each moment and passes on what it prints; it decides nothing.
- `bench/`: the blind test on real sessions (`bench/ab`), the replay against Mem0, Graphiti, agentmemory, ai-memory, vector search and BM25, LoCoMo and STALE. Every published number comes from here.
- crag reads nothing from a note's words: no name matching, no similarity cutoff, no inferred links, no checks.
- `npm/`: the download shim that fetches the release binary; it holds no logic.

## Build and test

- Toolchain: Rust 1.90 or newer (`rust-version` in `Cargo.toml`).
- Before every commit, all four must pass:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
  - `cargo test --workspace --no-default-features`
- CI (`.github/workflows/test.yml`) runs the first three on Linux, Windows and macOS. On Linux it also checks that `crag-record` builds for wasm, and runs `.github/e2e/small_machine.py`: save, export, check and import 5,000 notes with 64 MB of memory, a read-only disk and no home folder, and `.github/e2e/counts.py`: no usage report leaves without a yes, and never two in a day. On all three systems it runs `.github/e2e/privacy.py`: for every agent, a folder that is kept out, a pause and a session that was forgotten leave no word in any file of crag's. It takes the names of parts to run only those, and drives OpenCode's plugin with `opencode.mjs` where `node` is there.

## Rules

- A test never binds port 8786 and never opens a ledger outside a temp directory: the daemon on 8786 is someone's live memory.
- Daemon tests drive the router with `Router::oneshot`; they do not start a server.
- Anything that must answer the same way in two places goes through one function, never two kept in step by hand.
- A new ledger column or table is declared in `crates/crag-core/src/store/schema.rs`, and a change to an existing one is a numbered migration there.
- Comments state what the code does and why, in the present tense. No dates, incident stories, note numbers or commit hashes in code; the reason a constraint exists belongs in a test.
- Commits follow Conventional Commits (`feat(scope):`, `fix(scope):`, `refactor(scope):`, `docs:`).
- Commits written with an agent carry a `Co-Authored-By:` trailer.
- No secrets in the tree; `.gitleaks.toml` configures the scan.
- Never write an absolute local path into an instruction file or a doc; paths are repository-relative.
