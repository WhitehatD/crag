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
- `crates/crag-core/src/record/`: the signed record in this ledger. `accept.rs` takes entries in and says what they are worth; `view.rs` sets the notes tables from them: a signed note's status, what replaces it and what it says about others; `write.rs` saves a note, gives the place this ledger writes at, is the only thing that signs, and declares relations and deletes; `place.rs` says where a note stands on its subject before it is signed, `enter.rs` signs it there and puts notes in another core; `file.rs` exports and imports a core; `verify.rs` is the full check; `who.rs` reads what a person is shown; `asks.rs` signs "ask me first" on a note, says who asks beside any note, and keeps in `asks_waiting` what a person has yet to say yes to. A mark is an entry of its own (kind 7) and holds over every later note that stands over the marked one, whoever saved it, until its own writer takes it back. It has the files of its note, so it holds after somebody else deletes that; `decisions.rs` finds the notes about files somebody changes and, apart from them, who wants to be asked first about what, and `topics` all of a project with what stood before each. A note that names no file is about those of the note before it; `server.rs` keeps what the server of a shared core has of it; `key.rs` keeps the ledger's key in `<ledger>.key`. Every write runs in `record::begin`.
- `crates/crag-core/src/store/schema.rs`: every table and column crag reads, and the numbered migrations above the base batch.
- `crates/crag-core/src/refs.rs`: the relations of a saved note (`replaces`, `builds_on`, `see`, `unrelated`) as structured `refs`; stored in `note_refs` with the date they were declared.
- `crates/crag-core/src/files.rs`: the files a note declares, resolved to a repository and a path in it at save and recorded with their hash and commit; what git did to them since is computed at delivery, never stored.
- `crates/crag-core/src/cores.rs`: the cores on this machine by name and id, and `.crag/core`: which core a repository saves to, and what that core calls it.
- `crates/crag-core/src/check.rs`: the rules of `crag check`, each once: who has to be asked, who may answer, and the line beside the check. A note nobody marked never waits. A marked one waits for whoever marked it, who answers by approving, or for somebody `.crag/check.toml` names to stand in, and for nobody with their own work. A newer note answers nothing. It opens no file and runs no git. `.crag/check.toml` is read here. A name in it that is only a guess counts for nothing.
- `crates/crag/src/check/`: `crag check`. `mod.rs` is the command and where it takes the record and the settings from; `compare.rs` asks git what changed and what a file is called now, reads what git prints record by record, and says so when it cannot tell what became of a file; `print.rs` is every text it prints, for a terminal, a program and a pull request. It only reads, needs no daemon, and never says whether a change fits what was decided. `github.rs` does the same for the pull requests an event on GitHub is about, and is the only part that writes: one comment, one status and a request for a review. A status stays until another one is written, so a scheduled look goes to those that passed as well. `api.rs` has the calls. `app.rs` gets a token of the crag app for the run, which writes and reads nothing; without one everything is written with the workflow's own token, and what is read is read with that one either way. Whatever a pull request can change is data there, and nothing of it is checked out. `setup.rs` writes the workflows and a first `.crag/check.toml` into a repository, changes no file that is there, and says what a person has to do. The rule it prints goes to `gh` as JSON: `-f rules[]...` makes several rules of one. `page.rs` and `page.css` make the page of `crag check --page`: no script, no address, a policy that lets the browser load nothing, and every word of a note through `text_of`.
- `check/`: the GitHub Action around that, with its guide and the two workflows people copy. `get.sh` fetches the release of its own version and has GitHub vouch for it, `run.sh` starts it, and neither decides anything. `app.json` is the crag app as GitHub knows it. It is empty until the app is registered, and until then nobody is asked for a token and setup names no app. The version in the example has to be the one of `Cargo.toml`; a test compares them. `crag check setup` has the two workflows and the app built in, so the image of `crag serve` copies them too.
- `crates/crag/src/core_cmd.rs`: `crag core`, and every text it prints. `core_cmd/ask_first.rs` is `crag ask-first`, which marks nothing without a terminal and a typed yes.
- `crates/crag/src/sync.rs`: shared cores from this machine's side: sharing, inviting, joining, one sync, removing a member. The network is used only outside a transaction, and every token is stored before its hash is sent, so a command whose reply was lost goes on when it is run again. `ReadKey` reads a core where nobody writes, into a ledger that is only in memory.
- `crates/crag/src/serve.rs`: `crag serve`, the server shared cores sync through. It keeps sealed entries it cannot read, looks at the token before anything else of a request, limits what a connection can take before that, and has a database of its own. A member can be one that only reads (`members.reads`).
- `crates/crag/src/wire.rs`: what the two say to each other, in one place for both ends.
- `crates/crag-core/src/subject.rs`: a note's subject, the key its agent names, and its place on it in a core and a project: the note that is current, the earlier values under it, and every answer when nobody has said which holds. One `Slots` keeps what a recall works out.
- `crates/crag-core/src/recall/sentences.rs`: each note's sentences, embedded with its headline; a hit is delivered by the sentence nearest the query.
- `crates/crag-core/src/later.rs`: what was declared about a note (`replaced by`, `built on by`) and the notes it names, quoted, down a whole chain of replacements.
- `crates/crag-core/src/recall/`: notes, search by words and by meaning.
- `crates/crag-core/src/text.rs`: the plain text an agent reads back from a tool call. `ask_lines` is the one place that says who wants to be asked first, for every tool and every moment.
- `crates/crag-core/src/private_file.rs`: files only this account can read. Every token and key is written and read through it, and every new ledger is made through it.
- `crates/crag/src/daemon.rs`: the HTTP daemon, the only writer of the ledger. One task for each ledger signs what no save signed: the notes that were there, once, and those whose session no hook has named after ten seconds. Another syncs its shared cores: at start, every five minutes, and soon after something was written. A save with `ask_first` counts when one of the last two messages a person typed says so (`words::asks_in`), in the words for setting or for ending it, and for one note unless it names more (`asks_said`): the save looks in every session of the tool, and the hook that names the session settles it. Where a tool does not record who typed (`Author::Unrecorded`), the mark waits for `crag ask-first`.
- `crates/crag/src/mcp.rs`: the stdio MCP bridge the agent calls; its two tools, `save` and `recall`, are the daemon's two calls.
- `crates/crag/src/hook.rs`: the harness hooks. At a prompt it recalls with the prompt, the agent's last reply and the session's record, and delivers up to three notes; after a tool call it says which session saved a note, which is then signed, and delivers the note another session saved after editing the file touched (`note_edits`); before a tool changes a file, and after one touched it, it delivers a note about that file that somebody marked "ask me first", also one that came from another computer, once in a session; at a turn's end it records the agent's reply.
- `crates/crag/src/instructions.rs`: the block `crag init` keeps in each harness's instruction file, between its markers.
- `crates/crag/src/opencode/crag.js`: the plugin `crag init` writes for OpenCode, which has hooks only as plugins; one file for both plugin APIs (1.x `server`, 2.x `setup`). It spawns `crag hook` at each moment and passes on what it prints; it decides nothing.
- `bench/`: the blind test on real sessions (`bench/ab`), the replay against Mem0, Graphiti, agentmemory, ai-memory, vector search and BM25, LoCoMo and STALE. Every published number comes from here.
- crag reads nothing from a note's words: no name matching, no similarity cutoff, no inferred links, no checks of what it claims.
- `npm/`: the download shim that fetches the release binary; it holds no logic.

## Build and test

- Toolchain: Rust 1.90 or newer (`rust-version` in `Cargo.toml`).
- Before every commit, all four must pass:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
  - `cargo test --workspace --no-default-features`
- CI (`.github/workflows/test.yml`) runs the first three on Linux, Windows and macOS. On Linux it also checks that `crag-record` builds for wasm, and runs `.github/e2e/small_machine.py`: save, export, check and import 5,000 notes with 64 MB of memory, a read-only disk and no home folder, and sign a ledger from before the record beside more transcripts than that. `.github/e2e/pull_request.py` follows "ask me first" from one person's agent to another's in three tools and to a pull request, with the real program, server and git, as `github-actions` and as the crag app, and looks for the key in every argument and file.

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
