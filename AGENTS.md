# AGENTS.md

crag verifies the instruction files coding agents read. It reads AGENTS.md,
CLAUDE.md, .cursorrules and .github/copilot-instructions.md, turns each claim
into a check an agent proposes, reads every check it can, and writes the
verdict back into the file. The design is `docs/THE-LOOP.md` — read it first.
A check belongs to a source — a note crag holds (`save`, `recall`) or an
instruction file the repository holds (`propose`) — and the agent has five
tools: `save`, `recall`, `propose`, `report`, `retire`.

## Layout

- One Cargo workspace, two crates, one binary named `crag`.
- `crates/crag-core/` — the library: the ledger, the readers, the verdicts.
- `crates/crag/` — the binary: daemon, harness hooks, MCP bridge, CLI.
- `crates/crag-core/src/source.rs` — a source and its origin; `head()` is the one query that reads a source by id.
- `crates/crag-core/src/read/file.rs` — the only reader for `path`, `file_contains` and `config_key`; the working tree and a git commit are its two sources.
- `crates/crag-core/src/verdict.rs` — `verdict()`, THE-LOOP §3's table.
- `crates/crag-core/src/instruction/statement.rs` — reads a section into statements, the unit a `propose` verdict is owed for.
- `crates/crag-core/src/store/schema.rs` — every table and column crag reads, and the numbered migrations above the base batch.
- `crates/crag/src/daemon.rs` — the HTTP daemon, the only writer of the ledger.
- `crates/crag/src/mcp.rs` — the stdio MCP bridge the agent calls; its five tools are the daemon's five calls.
- `crates/crag/src/check.rs` — `crag check`, the CI gate over `.crag/checks.json`.
- `study/` — the rot-rate and extraction-precision measurements and their corpus.
- `npm/` — the download shim that fetches the release binary; it holds no logic.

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
crag · 34 rules · 30 hold · 0 stale · 0 violated · 0 unproven · 4 judged · checked 2026-10-01T23:20 · HEAD 31fc9f3

JUDGED — last answered by the agent.
  line 38   no test binds port 8786 — holds, answered 2026-10-01 · holds
  line 40   one function answers in two places — holds, answered 2026-10-01 · holds
  line 42   comments carry no incident stories — holds, answered 2026-10-01 · holds
  line 44   agent commits carry a Co-Authored-By trailer — holds, answered 2026-10-01 · holds
<!-- crag:end -->
