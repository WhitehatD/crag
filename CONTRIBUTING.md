# Contributing to crag

Thanks for wanting to make crag better. This page is short on purpose.

## Start

```bash
git clone https://github.com/WhitehatD/crag.git
cd crag
cargo test --workspace
cargo run -p crag -- --help
```

You need Rust 1.91 or newer and a C compiler. With Python 3.11 and its
`cryptography` package the tests also compare crag with the program that checks a
record without it. When they are not there, that part is skipped.

One workspace has all of it.

| Crate | What it is |
|---|---|
| `crates/crag` | what the program does. The commands, the hooks, the two tools an agent gets and `crag serve` |
| `crates/program` | its `main`, and nothing else |
| `crates/crag-core` | the library. The memory file, search, what sessions saw, the signed record in it, and one reader for each agent's old sessions |
| `crates/crag-find` | how a note is found, from bytes to bytes, with the small networks in it |
| `crates/crag-record` | the format of a signed note, and the rules that say what counts. [Its README](./crates/crag-record/README.md) is the whole format |
| `crates/crag-crypto` | all cryptography. [Its README](./crates/crag-crypto/README.md) has the rules |
| `crates/crag-tlog` | the public list, and how a computer checks it |
| `crates/crag-principal` | who acted, and who vouches for that |
| `crates/crag-mls` | the keys a team's own devices make |
| `crates/crag-keys` | for a server. A company's own key around each entry |
| `crates/crag-audit` | for a server. What may be destroyed, and the log of what happened |
| `crates/crag-aws` | for a server. Signing in to AWS |

[`AGENTS.md`](./AGENTS.md) says what is in each file.

## The gate

Every commit passes all four, in this order.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test --workspace --no-default-features
```

The tests say what crag does. A change in behavior changes a test.

On a pull request GitHub runs these, each only when something it checks has changed.

- Clippy and the tests on Linux, Windows and macOS, and the format and the fourth
  command on Linux.
- On Linux, that `crag-record` and `crag-find` build for a browser, and the scripts in
  `.github/e2e`. They run the real program with 64 MB of memory, with wrong clocks, with
  folders that are kept out, killed while it reads pages, and against something that answers like GitHub.
- On all three systems, that nothing crag starts opens a window or writes to the terminal.
  Start another program with `crag_core::start`; clippy refuses `Command::new`.
- The program for all nine targets, each tried where it has to run (`tests/devices`).
  `tools/build/build.sh <target>` makes one the same way, and
  `tools/build/build.sh <target> small` one for a very small device, without the server
  and without the network that reads a project's pages.
- The installers and the npm package.
- `Author identity guard`, which looks only at the email addresses of the commits. It
  passes for the maintainers alone, so it is red on a pull request from anybody else.
  It says nothing about your change.

## Changing the memory file

Every table and column is declared in `crates/crag-core/src/store/schema.rs`. A new
table, a new column, a column that goes and rows that are written again are each a
numbered migration in `MIGRATIONS`. The base batch above them is what a file starts
from. A file that has been moved over skips it, so nothing new goes in there.

- Take the next number nobody used. A number is never used twice, not even one that
  was set aside and never shipped.
- Never edit or rename a migration that has shipped. A memory file keeps the names of
  those it has run. When two changes are made side by side, the one with the lower
  number still runs if it is merged second, so it must not count on running first.
- Each one runs in its own transaction. When it fails, the memory file is as it was.
- It has to be safe on a file that an older version already widened. Use
  `add_column_if_missing`.
- It comes with a test that runs it on a prepared file and checks the rows it touched.

A change to what crag finds or costs is judged by [`bench/perf`](./bench/perf) against
the program before it.

## Tests

- A test never opens a memory file outside a temporary folder. It never ends a service
  and never uses port 8786, since an older crag there may be somebody's live memory.
- Tests of `crag serve` call the router with `Router::oneshot` and start no server.
- Why a limit exists belongs in a test and not in a comment.
- A test file for an agent's old sessions never holds what a real person wrote.

## Adding or changing an agent

An agent is one `Dialect` in `crates/crag/src/harness.rs`, with its settings files,
its events and the names it uses. Its instruction file is named in
`crates/crag/src/instructions.rs`, and what it has to allow in `gates.rs` beside that.
It also needs a reader in `crates/crag-core/src/import/`, and a test fails while it has
none.

`agents.json` is made from that list, and the website reads it. When you change an
agent, write it again.

```bash
cargo run -p crag -- agents --json > agents.json
```

The table of agents in `README.md` has the same rows, so change it with them.

Then run `tests/install`, which installs crag for each agent on a clean Linux machine and
uses it as that agent does. [Its README](./tests/install/README.md) says how.

## Sending a change

1. For anything that is not small, open an issue first.
2. Fork, make a branch such as `feat/my-improvement`, and make one change.
3. Run the gate.
4. Name the commit the way Conventional Commits does, with `feat(scope):`,
   `fix(scope):`, `refactor(scope):` or `docs:` in front. When an agent wrote it with
   you, end the message with a `Co-Authored-By:` line.
5. Open a pull request against `master`. Say what it does and why.

## Style

- `rustfmt` decides how code looks, and clippy decides the rest.
- A comment says what the code does and why, as it is now. It has no dates, stories of
  what went wrong, note numbers or commit hashes.
- What has to give the same answer in two places is one function, and never two that
  somebody keeps alike by hand.
- Paths in code, in documents and in instruction files start at the repository. None is
  a path on your own computer.
- No secrets in the repository. `.gitleaks.toml` configures the scan for them.

## Releases, for maintainers

The installers always fetch the latest release, and the pages on `master` describe that
one. So text about something new goes to `master` together with the release that has it,
and never before.

1. Set the new version in `Cargo.toml` under `[workspace.package]` and in
   `npm/package.json`. Build once, so that `Cargo.lock` has it too, and write
   `agents.json` again, because it holds the version and a test compares them.
2. In `CHANGELOG.md`, turn `## [Unreleased]` into `## [X.Y.Z] - YYYY-MM-DD`, with the
   date of the release.
   That section becomes the text of the release.
3. Commit, and push a tag `vX.Y.Z`.

`.github/workflows/release.yml` does the rest. It builds the program for Windows, for
Linux and for both kinds of Mac, signs each archive, and publishes a prerelease. Then it
installs that on ten fresh machines and uses it as an agent does. Only when all of them
pass does it become the latest release and go to npm. The image of `crag serve` comes from
`serve-image.yml`, which you can start by hand.

Then anybody can install it, and no crag that is out there takes it yet. That is the last step, and
only the owner can do it, in a terminal of their own.

4. Use the release for a while. Then let it out:
   `python3 tools/release/let_out.py vX.Y.Z --key <the owner's key>`. It checks that GitHub built
   it, has the crag of the release before go to it, and asks for the key. Each crag takes it a
   day after it sees it.

`--take-back` in the place of `--key` stops it. A release that something in it makes a person's
decision raises `FROM` in `tools/build/pack.py`, and those that are older than that are told to
install it by hand. The two keys are made with `tools/release/keys.py`, once.

## Security

Please do not open a public issue for a security problem. Write to support@crag.sh.
[`SECURITY.md`](./SECURITY.md) says what to put in it.

## License

crag is licensed under the Functional Source License, Version 1.1, ALv2 Future
License (FSL-1.1-ALv2). Anyone may use, change and redistribute it for any purpose
except offering it, or something substantially like it, as a competing commercial
product or service. Each version becomes Apache 2.0 two years after its release. By
contributing, you agree that your contributions are licensed under the same terms, and
that the maintainer may relicense them with the rest of the project.
