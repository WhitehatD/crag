# AGENTS.md

crag verifies the instruction files coding agents read. It reads AGENTS.md,
CLAUDE.md, .cursorrules and .github/copilot-instructions.md, turns each claim
into a check an agent proposes, reads every check it can, and writes the
verdict back into the file.
It also keeps everything sessions saw (`crates/crag-core/src/observe/mod.rs`):
every prompt and tool result, by folder, never edited. The agent has two
tools, `recall` and `save`; the daemon still serves `propose`, `report` and
`retire` for `crag check` and the operator CLI.

## Layout

- One Cargo workspace, two crates, one binary named `crag`.
- `crates/crag-core/`: the library (the ledger, the readers, the verdicts).
- `crates/crag/`: the binary (daemon, harness hooks, MCP bridge, CLI).
- `crates/crag-core/src/source.rs`: a source and its origin; `head()` is the one query that reads a source by id.
- `crates/crag-core/src/read/file.rs`: the only reader for `path`, `file_contains` and `config_key`; the working tree and a git commit are its two sources.
- `crates/crag-core/src/verdict.rs`: `verdict()`, the one table of facts.
- `crates/crag-core/src/instruction/statement.rs`: reads a section into statements, the unit a `propose` verdict is owed for.
- `crates/crag-core/src/store/schema.rs`: every table and column crag reads, and the numbered migrations above the base batch.
- `crates/crag/src/daemon.rs`: the HTTP daemon, the only writer of the ledger.
- `crates/crag/src/mcp.rs`: the stdio MCP bridge the agent calls; its two tools, `save` and `recall`, are two of the daemon's calls.
- `crates/crag-core/src/refs.rs`: the refs line every saved note ends in (`refs: supersedes #N · builds on #N · see #N` or `refs: none`); a save without it is refused, and its refs are stored as edges in `note_refs`.
- `crates/crag/src/check.rs`: `crag check`, the CI gate over `.crag/checks.json`.
- `npm/`: the download shim that fetches the release binary; it holds no logic.

## Build and test

- Toolchain: Rust 1.90 or newer (`rust-version` in `Cargo.toml`).
- Before every commit, all four must pass:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
  - `cargo test --workspace --no-default-features`
- CI (`.github/workflows/test.yml`) runs the first three on Linux, Windows and macOS.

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

<!-- crag:status -->
crag · 15 rules · 14 hold · 1 changed · 0 violated · 0 to answer · 0 unknown · 3 uncheckable · 7 partly covered · checked 2026-11-26T02:45 · HEAD b80aa72
1 section edited since their checks were written: propose "# AGENTS.md"

CHANGED: what these lines name is no longer as they say. Check each line.
  line 1    the MCP bridge names the retire tool · partly covered: `save`; `recall`; `propose`; `save`; `recall`; `propose`; `report` · statement changed, propose # AGENTS.md again

UNCHECKABLE: stated, but nothing crag can read answers it.
  line 18   the working tree and a git commit are its two sources.: how the reader is built
  line 23   its five tools are the daemon's five calls.: a design property of the bridge
  line 25   it holds no logic.: absence of logic is a judgement
<!-- crag:end -->
