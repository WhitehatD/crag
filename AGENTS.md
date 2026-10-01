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
- A new ledger column or table is declared in `crates/crag-core/src/store/schema.rs`; `crag repair` drops whatever is not.
- Comments state what the code does and why, in the present tense. No dates, incident stories, note numbers or commit hashes in code; the reason a constraint exists belongs in a test.
- Commits follow Conventional Commits (`feat(scope):`, `fix(scope):`, `refactor(scope):`, `docs:`).
- Commits written with an agent carry a `Co-Authored-By:` trailer.
- No secrets in the tree; `.gitleaks.toml` configures the scan.
- Never write an absolute local path into an instruction file or a doc; paths are repository-relative.

<!-- crag:status -->
crag · 28 rules · 19 hold · 0 stale · 0 violated · 1 unproven · 8 judged · checked 2026-09-23T03:12 · HEAD 22ca99f

UNPROVEN — crag cannot yet confirm these read their lines.
  line 25   cargo test runs before every git commit

JUDGED — last answered by the agent.
  line 33   no test binds port 8786 or opens a ledger outside a temp directory — holds, answered 2026-09-23
  line 34   daemon tests use Router::oneshot and start no server — holds, answered 2026-09-23
  line 35   logic that must agree in two places lives in one function — holds, answered 2026-09-23
  line 36   every table and column the code reads is declared in schema.rs — holds, answered 2026-09-23
  line 37   code comments carry no dates, incident stories, note numbers or commit hashes — holds, answered 2026-09-23
  line 38   recent commits follow Conventional Commits — holds, answered 2026-09-23
  line 39   agent-written commits carry a Co-Authored-By trailer — holds, answered 2026-09-23
  line 41   no instruction file or doc contains an absolute local path — holds, answered 2026-09-23
<!-- crag:end -->
