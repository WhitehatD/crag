# Contributing to crag

Thanks for wanting to make crag better. This document is short on purpose.

## Quick start

```bash
git clone https://github.com/WhitehatD/crag.git
cd crag
cargo test --workspace
cargo run -p crag -- --help
```

Rust 1.90 or newer (`rust-version` in `Cargo.toml`). One Cargo workspace,
two crates: `crates/crag-core` (the library — the ledger, the readers, the
verdicts) and `crates/crag` (the binary — daemon, hooks, MCP bridge, CLI).
Read [`docs/THE-LOOP.md`](./docs/THE-LOOP.md) before changing behaviour; it
is the design, and a change that disagrees with it changes it too.

## The gate

Every commit passes all four, in this order:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test --workspace --no-default-features
```

The last builds crag without the embedding model, where recall is full-text
only. CI runs the first three on Linux, Windows and macOS.

## The ledger and its migrations

Every table and column crag reads is declared in
`crates/crag-core/src/store/schema.rs`. A new table goes in the base batch
there, as `CREATE TABLE IF NOT EXISTS`. Any change to something that already
exists — a column added, a column dropped, rows rewritten — is a **numbered
migration** in `MIGRATIONS`:

- the next unused number; a number is never reused, even one reserved and
  never shipped;
- an entry is never edited once it has shipped — a ledger at version N has
  run exactly entries 1..=N, as they were;
- each runs in its own transaction with the version bump inside it, so a
  migration that fails leaves the ledger where it was;
- it must be safe on a ledger an older engine already widened (use
  `add_column_if_missing`), and it comes with a test that runs it on a
  fixture ledger and checks the rows it touched.

## Rules for tests

- A test never binds port 8786 and never opens a ledger outside a temp
  directory: the daemon on 8786 is someone's live memory.
- Daemon tests drive the router with `Router::oneshot`; they do not start a
  server.
- The reason a constraint exists belongs in a test, not in a comment.

## How to contribute

1. **Open an issue first** for anything non-trivial.
2. Fork, branch (`git checkout -b feat/my-improvement`), make one focused
   change.
3. Run the gate.
4. Commit with Conventional Commits: `feat(scope):`, `fix(scope):`,
   `refactor(scope):`, `docs:`. A commit written with an agent carries a
   `Co-Authored-By:` trailer.
5. Open a pull request against `master` saying what and why.

## The `crag check` gate

CI builds the binary and runs `crag check --root .` on Linux, Windows and macOS. It reads the committed `.crag/checks.json` — the checks `AGENTS.md`'s lines yielded, each a repository-relative path, a pattern or key read in it, and whether the check has earned trust — answers each against the pull request's checkout, and fails when a trusted check is stale (the line names something the tree no longer has) or violated (the tree does what the line forbids). Run it locally with `cargo run -p crag --no-default-features -- check --root .`. When it fails, the line it names in `AGENTS.md` and the tree disagree: fix whichever is wrong — edit the line, or restore what the change removed — and if the line itself changed, re-propose its section so crag rewrites `.crag/checks.json`; never edit that file by hand. A rule whose line was rewritten or deleted is no longer gated, an unproven check never fails the gate, and a `judged` or `session` check is never answered by it, so neither can fail CI.

## Code style

- `rustfmt` decides formatting; clippy with `-D warnings` decides the rest.
- Comments say what the code does and why, in the present tense — no dates,
  incident stories, note numbers or commit hashes.
- Anything that must answer the same way in two places goes through one
  function, never two kept in step by hand.
- No absolute local paths in code, docs or instruction files; paths are
  repository-relative.
- No secrets in the tree; `.gitleaks.toml` configures the scan.

## Releases (maintainers)

Bump `version` under `[workspace.package]` in `Cargo.toml` (and
`npm/package.json`), add the matching `## [X.Y.Z]` section to
`CHANGELOG.md`, commit, and push a `vX.Y.Z` tag. `.github/workflows/release.yml`
builds the binary for every target, publishes a GitHub release with
checksums, and uses that changelog section as the release notes.

## Security

If you find a security issue, **do not open a public issue**. Email
alexc.forbusiness@gmail.com instead.

## License

By contributing, you agree that your contributions will be licensed under
the Apache License, Version 2.0.
