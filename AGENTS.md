# AGENTS.md

crag verifies the instruction files coding agents read. It reads AGENTS.md,
CLAUDE.md, .cursorrules and .github/copilot-instructions.md, turns each claim
into a check an agent proposes, answers every check itself, and writes the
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
- `crates/crag-core/src/store/schema.rs` — every table and column crag reads, and the numbered migrations above the base batch.
- `crates/crag/src/daemon.rs` — the HTTP daemon, the only writer of the ledger.
- `crates/crag/src/mcp.rs` — the stdio MCP bridge the agent calls; its five tools are the daemon's five calls.
- `crates/crag/src/check.rs` — `crag check`, the CI gate over `.crag/checks.json`.
- `study/` — the rot-rate and extraction-precision measurements and their corpus.
- `npm/` — the download shim that fetches the release binary; it holds no logic.

## Build and test

- Toolchain: Rust 1.90 or newer (`rust-version` in `Cargo.toml`).
- Before every commit, all three must pass:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
- CI (`.github/workflows/test.yml`) runs the same three on Linux, Windows and macOS.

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
crag · 33 rules · 24 hold · 0 stale · 0 violated · 6 unproven · 3 judged · checked 2026-10-01T03:24 · HEAD 49a691e

UNPROVEN — crag cannot yet confirm these read their lines.
  line 3    crag scans AGENTS.md as an instruction file
            did not hold when the line was written: crates/crag-core/src/instruction/mod.rs did not exist at 22ca99f
  line 4    CLAUDE.md, .cursorrules and copilot-instructions.md are instruction files
            did not hold when the line was written: crates/crag-core/src/instruction/mod.rs did not exist at 22ca99f
  line 17   read/file.rs is the file reader
            did not hold when the line was written: crates/crag-core/src/read/file.rs did not match at d770c98
  line 29   cargo test runs before every git commit
  line 37   no test binds port 8786
  line 42   commits follow Conventional Commits

JUDGED — last answered by the agent.
  line 39   one function answers in two places — never answered
  line 41   comments carry no incident stories — never answered
  line 43   agent commits carry a Co-Authored-By trailer — never answered
<!-- crag:end -->
