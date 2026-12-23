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

- One Cargo workspace, ten crates, one binary named `crag`.
- `crates/crag-core/`: the library (the ledger, recall, refs, files, observations).
- `crates/crag/`: the binary (daemon, harness hooks, MCP bridge, CLI).
- `crates/crag-crypto/`: hashing, signatures and sealing over ring, or over the AWS-LC FIPS module with its `fips` feature. New code takes its cryptography from here; its README has the rules. A key, whatever its algorithm, is its `PublicKey`, and what signs is its `KeyStore`: a device has one key, the ledger's.
- `crates/crag-record/`: the format of the signed record: canonical payloads, headers, ids, signatures and export lines; the rules that say whether an entry counts; the heads of a subject; sealing for a server. Bytes in, bytes out: no SQLite, network, files, clock, threads or environment, and it builds for `wasm32-unknown-unknown`. Its README is the format, whole, and what a check does and does not prove. `tests/vectors/` was made by a separate implementation, and `tests/verify_core.py` checks a core without crag; the tests compare the two. The format changes only with a new version.
- `crates/crag-aws/`: AWS request signing (SigV4) and the AWS credential chain, over a transport trait. Its `Http` is the one HTTPS client of a server; for an address a customer chose, `public_only`.
- `crates/crag-tlog/`: a transparency log in the C2SP formats. A device checks checkpoints and proofs with it; keeping a log is the `log` feature, for a server's build only.
- `crates/crag-principal/`: who acted, as a chain of links with who vouches for each: a person, their device by its key, an agent. Its `server` feature checks platforms' tokens (OIDC, JWT-SVID) and never goes into a device's program.
- `crates/crag-mls/`: a core's keys, decided by its members' devices: a new one at every change of members, over MLS (RFC 9420), with the earlier ones sealed under it. Runs on the device; the server stores its messages and links none of it.
- `crates/crag-keys/`: for a server: a key for each entry under one the customer holds in AWS KMS, Google Cloud KMS, Azure Key Vault or Vault, and the signed record of destroying one.
- `crates/crag-audit/`: for a server: what retention and legal holds allow it to destroy, and its log as an OCSF feed. `tests/together.rs` takes a core through all of the crates above.
- `crates/crag-core/src/source.rs`: a source and its origin; `head()` is the one query that reads a source by id.
- `crates/crag-core/src/record/`: the signed record in this ledger. `accept.rs` takes entries in and says what they are worth; `view.rs` sets the notes tables from them: a signed note's status, what replaces it and what it says about others; `write.rs` saves a note, gives the place this ledger writes at, is the only thing that signs, and declares relations and deletes; `place.rs` says where a note stands on its subject before it is signed, `enter.rs` signs it there and puts notes in another core; `file.rs` exports and imports a core; `verify.rs` is the full check; `past.rs` is a core as it was on a date; `who.rs` reads what a person is shown; `server.rs` keeps what the server of a shared core has of it; `key.rs` keeps the ledger's key in `<ledger>.key`. Every write runs in `record::begin`.
- `crates/crag-core/src/store/schema.rs`: every table and column crag reads, and the numbered migrations above the base batch.
- `crates/crag-core/src/refs.rs`: the relations of a saved note (`replaces`, `builds_on`, `see`, `unrelated`) as structured `refs`; stored in `note_refs` with the date they were declared.
- `crates/crag-core/src/files.rs`: the files a note declares, resolved to a repository and a path in it at save and recorded with their hash and commit; what git did to them since is computed at delivery, never stored.
- `crates/crag-core/src/cores.rs`: the cores on this machine by name and id, and `.crag/core`: which core a repository saves to, and what that core calls it.
- `crates/crag/src/core_cmd.rs`: `crag core`, and every text it prints.
- `crates/crag/src/sync.rs`: shared cores from this machine's side: sharing, inviting, joining, one sync, removing a member. The network is used only outside a transaction, and every token is stored before its hash is sent, so a command whose reply was lost goes on when it is run again.
- `crates/crag/src/serve.rs`: `crag serve`, the server shared cores sync through. It keeps sealed entries it cannot read, looks at the token before anything else of a request, limits what a connection can take before that, and has a database of its own.
- `crates/crag/src/serve/`, `crates/crag/src/sync/` and `crates/crag/src/wire/`: the parts of the two that reach past passing entries on, with what each says over the network, and with its tables of the ledger in the file of the same name in `crates/crag-core/src/record/`: `public_log` (the public list: the server puts a code for every entry on it, a device checks that it only grows and keeps a proof for each entry it has, and `sync/public_log/proof.rs` makes the page of `crag core prove` and the proof beside `crag core export --at`), `identity` (whose computer it is, and who says so), `team` (a core's keys from its team: the device follows it, an owner's device lets in whoever has a seat and takes off whoever lost it, and the server passes the messages on), and for a server alone `company` (a company's own key), `audit` (the one log of what happened, which is the feed of a company and `crag core log` of an owner, and legal holds) and `account` (the account service). `serve.rs` and `sync.rs` call each at fixed places and know nothing of what it does. A part hears what happened to a core in `heard`, in the transaction it happens in, and does what takes long in `keep_up`, woken by `Parts::changed`. `crates/crag/src/sync/whole.rs` tests all of them at once: a company's core with two people, three computers and, for a part of the way, a server that is not honest. `crates/crag/src/sync/hostile.rs` is that server together with somebody who had a place in the core once: every way in that was found is a test there.
- One person's computers: each has a key and a seat of its own, and what makes them one person's is that each names the other in its signed identity (`crates/crag-core/src/record/identity.rs`), or that the core's server vouches for the same account, which is shown as that server's word. `crates/crag/src/sync/devices.rs` adds one, takes one out and gives one a new key, in every core at once; `crates/crag/src/core_cmd/device.rs` is `crag device`. What an agent is told of who wrote a note is `record::told`: the agent, and in a shared core the person too, unless an owner says no. A second computer of an owner owns the core too. No removal can name the computer that made a core, so another one of the same person takes it out by saying so in its own identity (the link `out`, section 3.3 of the format), and every copy counts its entries only as far as that says.
- The feature `server` of `crates/crag` is `crag serve` with what a server alone needs. The program that is released has it, so a company runs what everybody else does. One built without it has none of that in it, which CI checks.
- What looks like a key or a password in a note is replaced in `record::save`, before it is signed (`read::redact::hide`): nobody can take it out of a signed note. Words that are not the ones signed are never given to an agent (`record::is_changed`).
- `crates/crag/src/wire.rs`: what the two say to each other, in one place for both ends.
- `crates/crag-core/src/subject.rs`: a note's subject, the key its agent names, and its place on it in a core and a project: the note that is current, the earlier values under it, and every answer when nobody has said which holds. One `Slots` keeps what a recall works out.
- `crates/crag-core/src/recall/sentences.rs`: each note's sentences, embedded with its headline; a hit is delivered by the sentence nearest the query.
- `crates/crag-core/src/later.rs`: what was declared about a note (`replaced by`, `built on by`) and the notes it names, quoted, down a whole chain of replacements.
- `crates/crag-core/src/import/`: sessions agents kept from before crag. One reader per agent behind the `Reader` trait, every one in `READERS`; `talk.rs` turns what a reader says into the entries live recording would have made; `ledger.rs` records each once under an import that is undone whole, and decides between two records of one session (`Record`); like everything a session saw, none of it is signed or leaves this machine: the record is of notes; `store.rs` opens an agent's database without touching it. `fixtures/<agent>/` is a home folder as that agent lays it out, with every word replaced.
- `crates/crag-core/src/recall/`: notes, search by words and by meaning.
- `crates/crag-core/src/text.rs`: the plain text an agent reads back from a tool call.
- `crates/crag-core/src/private_file.rs`: files only this account can read. Every token and key is written and read through it, and every new ledger is made through it.
- `crates/crag/src/daemon.rs`: the HTTP daemon, the only writer of the ledger. One task for each ledger signs what no save signed: the notes that were there, once, and those whose session no hook has named after ten seconds. Another syncs its shared cores: at start, every five minutes, and soon after something was written.
- `crates/crag/src/load.rs`: how a request waits. No handler blocks an async worker: a read, a write and a hook's record each go through `Engine::read`, `write` or `record`, which queue them within a bound, end them at a deadline and answer `busy` past either. A write and a record are each one transaction of `record::begin`, opened there: a handler never opens its own.
- `crates/crag/src/import.rs`: `crag import` and the question `crag init` asks: it reads at idle priority and sends small batches to the daemon, which writes.
- `crates/crag/src/mcp.rs`: the stdio MCP bridge the agent calls; its two tools, `save` and `recall`, are the daemon's two calls.
- `crates/crag/src/hook.rs`: the harness hooks. At a prompt it recalls with the prompt, the agent's last reply and the session's record, and delivers up to three notes; after a tool call it says which session saved a note, which is then signed, and delivers the note another session saved after editing the file touched (`note_edits`); at a turn's end it records the agent's reply.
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
- A change to the server or to sync also passes clippy for `crates/crag` alone without default features, and with only the feature `server`: the program of a device and that of a server.
- CI (`.github/workflows/test.yml`) runs the first three on Linux, Windows and macOS. On Linux it also checks that `crag-record` builds for wasm, and runs `.github/e2e/small_machine.py`: save, export, check and import 5,000 notes with 64 MB of memory, a read-only disk and no home folder, and sign a ledger from before the record beside more transcripts than that. Then `.github/e2e/clocks.py`: a shared core whose computers have the wrong date, with real programs under `faketime`.

## Rules

- The crates for teams and companies (crag-tlog, crag-principal, crag-mls, crag-keys, crag-audit) know a core by its id, which no other core gets later, and never by its name. To crag-mls that is the id with the number of the team's first key (`wire::team::name`). In JSON, bytes are `crag_crypto::encoding::bytes`.
- Who has a seat in a core is what owners signed in its record (`record::team::seats`), and never what a server says. An owner signs and sends that first, and changes the team after it.
- A test never binds port 8786 and never opens a ledger outside a temp directory: the daemon on 8786 is someone's live memory.
- Daemon tests drive the router with `Router::oneshot`; they do not start a server.
- Anything that must answer the same way in two places goes through one function, never two kept in step by hand.
- A new ledger column or table is declared in `crates/crag-core/src/store/schema.rs`, and a change to an existing one is a numbered migration there.
- Comments state what the code does and why, in the present tense. No dates, incident stories, note numbers or commit hashes in code; the reason a constraint exists belongs in a test.
- Commits follow Conventional Commits (`feat(scope):`, `fix(scope):`, `refactor(scope):`, `docs:`).
- Commits written with an agent carry a `Co-Authored-By:` trailer.
- An agent crag attaches to has a reader in `import::READERS` (a test fails when one is missing), and a fixture never holds a person's real text.
- No secrets in the tree; `.gitleaks.toml` configures the scan.
- Never write an absolute local path into an instruction file or a doc; paths are repository-relative.
