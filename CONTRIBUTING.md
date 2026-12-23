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
one binary. `crates/crag-find` is how a note is found, from bytes to bytes;
`crates/crag-core` the library: the ledger, recall, refs, files, the signed
record; `crates/crag` all the binary does: hooks, MCP bridge, CLI and `crag
serve`; `crates/program` its `main`; `crates/crag-record` the format of a signed
entry; `crates/crag-crypto` all cryptography. `AGENTS.md` says what is where.
The tests are the specification: a change in behaviour changes a test.

## The gate

Every commit passes all four, in this order:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test --workspace --no-default-features
```

CI runs the first three on Linux, Windows and macOS, then builds the program for
all nine targets and tries each where it has to run
(`tests/devices`). `tools/build/build.sh <target>` makes one the same way, and
`tools/build/build.sh <target> small` one for a very small device, without the
server and without the network that reads a project's pages.

A change to what crag finds or costs is judged by [`bench/perf`](./bench/perf)
against the program before it.

## The ledger and its migrations

Every table and column crag reads is declared in
`crates/crag-core/src/store/schema.rs`. A new table goes in the base batch
there, as `CREATE TABLE IF NOT EXISTS`. Any change to something that already
exists — a column added, a column dropped, rows rewritten — is a **numbered
migration** in `MIGRATIONS`:

- the next unused number; a number is never reused, even one reserved and
  never shipped;
- an entry is never edited or renamed once it has shipped. Which ones a
  ledger has run is kept by name in its `migrations_run`, so of two changes
  made side by side the lower number still runs when it is merged second. It
  must not count on running before the higher one;
- each runs in its own transaction with its name and the version inside it, so
  a migration that fails leaves the ledger where it was;
- it must be safe on a ledger an older engine already widened (use
  `add_column_if_missing`), and it comes with a test that runs it on a
  fixture ledger and checks the rows it touched.

## Rules for tests

- A test never opens a ledger outside a temp directory, and never ends a service
  or binds port 8786: an older crag's daemon there may be someone's live memory.
- Tests of `crag serve` drive the router with `Router::oneshot`; they do not
  start a server.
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
support@crag.sh instead.

## License

crag is licensed under the Functional Source License, Version 1.1, ALv2
Future License (FSL-1.1-ALv2): anyone may use, change and redistribute it for
any purpose except offering it, or something substantially like it, as a
competing commercial product or service; each version becomes Apache 2.0 two
years after its release. By contributing, you agree that your contributions
are licensed under the same terms, and that the maintainer may relicense them
with the rest of the project.
