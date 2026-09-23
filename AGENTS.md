# AGENTS.md

crag verifies the instruction files coding agents read. It reads AGENTS.md,
CLAUDE.md, .cursorrules and .github/copilot-instructions.md, turns each claim
into a check an agent proposes, answers every check itself, and writes the
verdict back into the file. The design is `docs/THE-LOOP.md` — read it first.

## Layout

- One Cargo workspace, two crates, one binary named `crag`.
- `crates/crag-core/` — the library: the ledger, the readers, the verdicts.
- `crates/crag/` — the binary: daemon, harness hooks, MCP bridge, CLI.
- `crates/crag-core/src/files.rs` — the only reader for `path`, `file_contains` and `config_key`; the working tree and a git commit are its two sources.
- `crates/crag-core/src/reply.rs` — `verdict()`, THE-LOOP §3's table.
- `crates/crag-core/src/schema.rs` — every table and column crag reads.
- `crates/crag/src/daemon.rs` — the HTTP daemon, the only writer of the ledger.
- `crates/crag/src/mcp.rs` — the stdio MCP bridge the agent calls.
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
- A new ledger column or table is declared in `crates/crag-core/src/schema.rs`; `crag repair` drops whatever is not.
- Comments state what the code does and why, in the present tense. No dates, incident stories, note numbers or commit hashes in code; the reason a constraint exists belongs in a test.
- Commits follow Conventional Commits (`feat(scope):`, `fix(scope):`, `refactor(scope):`, `docs:`).
- Commits written with an agent carry a `Co-Authored-By:` trailer.
- No secrets in the tree; `.gitleaks.toml` configures the scan.
- Never write an absolute local path into an instruction file or a doc; paths are repository-relative.

<!-- crag:status -->
crag · 28 rules · 0 hold · 0 stale · 0 violated · 20 unproven · 8 judged · checked 2026-09-23T03:10 · HEAD f63ce6e

UNPROVEN — crag cannot yet confirm these read their lines.
  line 3    the instruction files crag reads include .github/copilot-instructions.md
  line 6    docs/THE-LOOP.md exists
  line 10   the workspace's members are crates/crag-core and crates/crag
  line 11   crates/crag-core/ exists
  line 12   crates/crag/ exists
  line 13   crates/crag-core/src/files.rs exists
  line 14   reply.rs defines verdict()
  line 15   crates/crag-core/src/schema.rs exists
  line 16   crates/crag/src/daemon.rs exists
  line 17   crates/crag/src/mcp.rs exists
  line 18   crates/crag/src/check.rs exists
  line 19   study/ exists
  line 20   npm/ exists
  line 24   the workspace declares rust-version 1.90
  line 25   cargo test runs before every git commit
  line 26   CI runs cargo fmt --all -- --check
  line 27   CI runs clippy with -D warnings
  line 28   CI runs cargo test --workspace
  line 29   CI runs on Linux, Windows and macOS
  line 40   .gitleaks.toml exists

JUDGED — last answered by the agent.
  line 33   no test binds port 8786 or opens a ledger outside a temp directory — never answered
  line 34   daemon tests use Router::oneshot and start no server — never answered
  line 35   logic that must agree in two places lives in one function — never answered
  line 36   every table and column the code reads is declared in schema.rs — never answered
  line 37   code comments carry no dates, incident stories, note numbers or commit hashes — never answered
  line 38   recent commits follow Conventional Commits — never answered
  line 39   agent-written commits carry a Co-Authored-By trailer — never answered
  line 41   no instruction file or doc contains an absolute local path — never answered
<!-- crag:end -->
