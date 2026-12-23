# AGENTS.md

crag is the memory every agent on a machine shares. Notes are dated and never
overwritten. Each names a subject, and the newest note on a subject is its
current value; older ones are delivered under it. Two that were saved without
seeing each other leave their subject open: both are shown until a later note
settles it. Relations between notes are only what an agent declares; files a
note names are compared with git at delivery. crag infers nothing from a note's
words. It also keeps everything sessions saw
(`crates/crag-core/src/observe/mod.rs`): every prompt and tool result, by
folder, never edited. The agent has two tools, `recall` and `save`.

No process of crag stays alive. A hook opens the ledger, answers, keeps what it saw and
ends; `crag mcp` lives as long as its agent session; `crag tidy` is started by either when
enough has gathered, and ends. No model runs when something is asked: an encoder in the
program reads a note once, after it is saved. `docs/design/footprint.md` says why, and what it costs.

## Layout

- One Cargo workspace, twelve crates, one binary named `crag`. `crates/program` is only its `main`, a crate of its own so that the last pass over the whole program is made at the highest level.
- `crates/crag-find/`: how a note is found: its stemmed words (`words.rs`), word pieces (`wordpiece.rs`), the encoder that says at save which pieces a question about it would use (`encoder.rs`, `model/`), the byte format of a note and of the lists of many (`lists.rs`), and the ranking (`rank.rs`). Bytes in, bytes out: no SQLite, files, clock, threads or environment, and it builds for `wasm32-unknown-unknown`. The same input gives the same bytes on every processor: no `exp`, `ln` or the like from the system (`maths.rs`), no fused multiply-add, sums in one fixed order. `tests/golden.rs` holds it to that; `.github/e2e/same_bytes.sh` runs it on x86-64 without AVX2, ARM64, ARMv7 and RISC-V.
- `tools/encoder/`: trains, exports and judges that encoder. Its README lists every text it was trained on with the licence, and `sources.json` pins them; nothing else may be trained on. LoCoMo judges and is never fitted to.
- `crates/crag-core/`: the library (the ledger, recall, refs, files, observations).
  - `store/schema.rs`: every table and column crag reads, and the numbered migrations above the base batch. `store/open.rs`: how a hook and a bridge open the ledger, wait for it and empty its log. `store/pack.rs`: bytes packed and unpacked.
  - `index/`: what notes (`notes.rs`), and what was seen and said (`seen.rs`), are found by, kept in the ledger and worked out from it. Triggers on `insights` mark what changed; `settle` indexes it in the same transaction. Old rows of `observations` are packed into blocks: only `index/seen` and `observe/` name that table, or any `seen_` one.
  - `recall/`: the notes a question finds, and which part of each is shown (`sentences.rs`).
  - `subject.rs`: a note's subject, the key its agent names, and its place on it in a core and a project: the note that is current, the earlier values under it, and every answer when nobody has said which holds. One `Slots` keeps what a recall works out.
  - `refs.rs`: the relations of a saved note (`replaces`, `builds_on`, `see`, `unrelated`) as structured `refs`; stored in `note_refs` with the date they were declared. `later.rs`: what was declared about a note, quoted, down a whole chain of replacements.
  - `files.rs`: the files a note declares, resolved to a repository and a path in it at save and recorded with their hash and commit; what git did to them since is computed at delivery, never stored. `files/named.rs`: which files a command was about.
  - `session.rs`: what each session is doing, in one row. `session/goes_on.rs` says whether a session's first prompt goes on with what the last session in the folder did: it names a file that session touched, shares a word with it that is not common, or has no subject of its own. That is counted (in how many notes and passages a word is), in any language: no list of phrases, no score of likeness.
  - `source.rs`: a source and its origin; `head()` is the one query that reads a source by id.
  - `moving.rs`: an older ledger moved over, and `crag unpack`, the way back. A test packs a ledger, unpacks it and compares every row.
  - `text.rs`: the plain text an agent reads back from a tool call.
  - `private_file.rs`: files only this account can read. Every token and key is written and read through it, and every new ledger is made through it.
  - `record/`: the signed record in this ledger. `accept.rs` takes entries in and says what they are worth; `view.rs` sets the notes tables from them: a signed note's status, what replaces it and what it says about others; `write.rs` saves a note, gives the place this ledger writes at, is the only thing that signs, and declares relations and deletes; `place.rs` says where a note stands on its subject before it is signed, `enter.rs` signs it there and puts notes in another core; `file.rs` exports and imports a core; `verify.rs` is the full check; `past.rs` is a core as it was on a date; `who.rs` reads what a person is shown; `server.rs` keeps what the server of a shared core has of it; `key.rs` keeps the ledger's key in `<ledger>.key`. Every write runs in `record::begin`.
  - `cores.rs`: the cores on this machine by name and id, and `.crag/core`: which core a repository saves to, and what that core calls it.
  - `import/`: sessions agents kept from before crag. One reader per agent behind the `Reader` trait, every one in `READERS`; `talk.rs` turns what a reader says into the entries live recording would have made; `ledger.rs` records each once under an import that is undone whole, and decides between two records of one session (`Record`); like everything a session saw, none of it is signed or leaves this machine: the record is of notes; `store.rs` opens an agent's database without touching it. `fixtures/<agent>/` is a home folder as that agent lays it out, with every word replaced.
- `crates/crag-crypto/`: hashing, signatures and sealing over ring, or over the AWS-LC FIPS module with its `fips` feature. New code takes its cryptography from here; its README has the rules. A key, whatever its algorithm, is its `PublicKey`, and what signs is its `KeyStore`: a device has one key, the ledger's.
- `crates/crag-record/`: the format of the signed record: canonical payloads, headers, ids, signatures and export lines; the rules that say whether an entry counts; the heads of a subject; sealing for a server. Bytes in, bytes out: no SQLite, network, files, clock, threads or environment, and it builds for `wasm32-unknown-unknown`. Its README is the format, whole, and what a check does and does not prove. `tests/vectors/` was made by a separate implementation, and `tests/verify_core.py` checks a core without crag; the tests compare the two. The format changes only with a new version.
- `crates/crag-aws/`: AWS request signing (SigV4) and the AWS credential chain, over a transport trait. Its `Http` is the one HTTPS client of a server; for an address a customer chose, `public_only`.
- `crates/crag-tlog/`: a transparency log in the C2SP formats. A device checks checkpoints and proofs with it; keeping a log is the `log` feature, for a server's build only.
- `crates/crag-principal/`: who acted, as a chain of links with who vouches for each: a person, their device by its key, an agent. Its `server` feature checks platforms' tokens (OIDC, JWT-SVID) and never goes into a device's program.
- `crates/crag-mls/`: a core's keys, decided by its members' devices: a new one at every change of members, over MLS (RFC 9420), with the earlier ones sealed under it. Runs on the device; the server stores its messages and links none of it.
- `crates/crag-keys/`: for a server: a key for each entry under one the customer holds in AWS KMS, Google Cloud KMS, Azure Key Vault or Vault, and the signed record of destroying one.
- `crates/crag-audit/`: for a server: what retention and legal holds allow it to destroy, and its log as an OCSF feed. `tests/together.rs` takes a core through all of the crates above.
- `crates/crag/`: all the binary does (package `crag-app`: hooks, MCP bridge, CLI; and `crag serve`, behind the feature `server`).
  - `calls/`: what a save, a recall and each moment of a session do, as plain functions on an open ledger with a deadline. They know nothing of who calls, and print nothing.
  - `hook.rs`: the harness hooks. At a prompt it recalls with the prompt, the agent's last reply and the session's record, and delivers up to five notes, a line each, and one quote from another session; a session's first prompt is also pointed to where the last one stopped, when it goes on with it; after a tool call it says which session saved a note, which is then signed, and delivers the note another session saved after editing the file touched (`note_edits`); at a turn's end it records the agent's reply. It prints first, then keeps everything in one transaction.
  - `mcp.rs`: the stdio MCP bridge the agent calls. `crag mcp --json` is the same for a script: any field of a call, answered in JSON. While it is open it signs what no hook spoke for after ten seconds, and brings shared cores in step every five minutes and soon after something was written.
  - `say.rs`: every word crag puts in front of an agent unasked. Each is paid for in every session: its tests hold them to 300 tokens a session, 150 a prompt and 1,700 a recall reply.
  - `instructions.rs`: the block `crag init` keeps in each harness's instruction file, between its markers.
  - `core_cmd.rs`: `crag core`, and every text it prints.
  - `sync.rs`: shared cores from this machine's side: sharing, inviting, joining, one sync, removing a member. The network is used only outside a transaction, and every token is stored before its hash is sent, so a command whose reply was lost goes on when it is run again.
  - `serve.rs`: `crag serve`, the server shared cores sync through. It keeps sealed entries it cannot read, looks at the token before anything else of a request, limits what a connection can take before that, and has a database of its own.
  - `wire.rs`: what the two say to each other, in one place for both ends.
  - `load.rs`: how many requests `crag serve` takes on at a time.
  - `import.rs`: `crag import` and the question `crag init` asks: it reads at idle priority and writes small batches, so that hooks are never held up.
  - `tidy.rs`: the work nobody waits for: the encoder's reading, packing, signing what no save signed, bringing shared cores in step, moving an older ledger over, reports. One at a time, by a lock on a file.
  - `harness.rs`: what is known of each agent, as data. `opencode/crag.js`: the plugin `crag init` writes for OpenCode, which has hooks only as plugins; one file for both plugin APIs (1.x `server`, 2.x `setup`). It spawns `crag hook` at each moment and passes on what it prints; it decides nothing.
  - `service.rs`, `moving.rs`: the background service an older crag registered, found and ended.
  - `heap.rs`: the memory of static Linux builds; musl's own is slow.
- `crates/crag/src/serve/`, `crates/crag/src/sync/` and `crates/crag/src/wire/`: the parts of the two that reach past passing entries on, with what each says over the network, and with its tables of the ledger in the file of the same name in `crates/crag-core/src/record/`: `public_log` (the public list: the server puts a code for every entry on it, a device checks that it only grows and keeps a proof for each entry it has, and `sync/public_log/proof.rs` makes the page of `crag core prove` and the proof beside `crag core export --at`), `identity` (whose computer it is, and who says so), `team` (a core's keys from its team: the device follows it, an owner's device lets in whoever has a seat and takes off whoever lost it, and the server passes the messages on), and for a server alone `company` (a company's own key), `audit` (the one log of what happened, which is the feed of a company and `crag core log` of an owner, and legal holds) and `account` (the account service). `serve.rs` and `sync.rs` call each at fixed places and know nothing of what it does. A part hears what happened to a core in `heard`, in the transaction it happens in, and does what takes long in `keep_up`, woken by `Parts::changed`. `crates/crag/src/sync/whole.rs` tests all of them at once: a company's core with two people, three computers and, for a part of the way, a server that is not honest. `crates/crag/src/sync/hostile.rs` is that server together with somebody who had a place in the core once: every way in that was found is a test there.
- One person's computers: each has a key and a seat of its own, and what makes them one person's is that each names the other in its signed identity (`crates/crag-core/src/record/identity.rs`), or that the core's server vouches for the same account, which is shown as that server's word. `crates/crag/src/sync/devices.rs` adds one, takes one out and gives one a new key, in every core at once; `crates/crag/src/core_cmd/device.rs` is `crag device`. What an agent is told of who wrote a note is `record::told`: the agent, and in a shared core the person too, unless an owner says no. A second computer of an owner owns the core too. No removal can name the computer that made a core, so another one of the same person takes it out by saying so in its own identity (the link `out`, section 3.3 of the format), and every copy counts its entries only as far as that says.
- The feature `server` of `crates/crag` is `crag serve` with what a server alone needs. The program that is released has it, so a company runs what everybody else does. One built without it has none of that in it, which CI checks.
- What looks like a key or a password in a note is replaced in `record::save`, before it is signed (`read::redact::hide`): nobody can take it out of a signed note. Words that are not the ones signed are never given to an agent (`record::is_changed`).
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
- A change to the server or to sync also passes clippy for `crates/crag` without default features: a crag without the server.
- What people download is made by `tools/build/build.sh <target>`, never by a bare `cargo build`: it leaves out what crag does not use of the libraries. It is one program for everybody, with the server in it.
- CI (`.github/workflows/test.yml`) runs the first three on Linux, Windows and macOS. On Linux it also checks that `crag-record` and `crag-find` build for wasm, and runs `.github/e2e/same_bytes.sh`; `.github/e2e/small_machine.py`: save, export, check and import 5,000 notes with 64 MB of memory, a read-only disk and no home folder, and sign a ledger from before the record beside more transcripts than that; and `.github/e2e/clocks.py`: a shared core whose computers have the wrong date, with real programs under `faketime`. `.github/workflows/programs.yml` builds every target and runs `tests/devices` and `tests/ship` on them; a release is made from the programs that passed it.

## Rules

- The crates for teams and companies (crag-tlog, crag-principal, crag-mls, crag-keys, crag-audit) know a core by its id, which no other core gets later, and never by its name. To crag-mls that is the id with the number of the team's first key (`wire::team::name`). In JSON, bytes are `crag_crypto::encoding::bytes`.
- Who has a seat in a core is what owners signed in its record (`record::team::seats`), and never what a server says. An owner signs and sends that first, and changes the team after it.
- A test never opens a ledger outside a temp directory, and never ends a service or binds port 8786: an older crag's daemon there may be someone's live memory.
- Tests of `crag serve` drive the router with `Router::oneshot`; they do not start a server.
- A function that reads the ledger writes nothing. One that writes joins the transaction its caller has open (`store::together`). Everything slow (git, the encoder, packing) happens before the writer's place is asked for.
- Every call has a deadline, and no wait is without a limit.
- Anything that must answer the same way in two places goes through one function, never two kept in step by hand.
- A new ledger column or table is declared in `crates/crag-core/src/store/schema.rs`, and a change to an existing one is a numbered migration there.
- Comments state what the code does and why, in the present tense. No dates, incident stories, note numbers or commit hashes in code; the reason a constraint exists belongs in a test.
- Commits follow Conventional Commits (`feat(scope):`, `fix(scope):`, `refactor(scope):`, `docs:`).
- Commits written with an agent carry a `Co-Authored-By:` trailer.
- An agent crag attaches to has a reader in `import::READERS` (a test fails when one is missing), and a fixture never holds a person's real text.
- No secrets in the tree; `.gitleaks.toml` configures the scan.
- Never write an absolute local path into an instruction file or a doc; paths are repository-relative.
