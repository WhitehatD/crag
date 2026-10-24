<!-- One logical change per pull request. -->

## What this does

<!-- 1-3 sentences. If it fixes an issue: "Fixes #42". -->

## Why

<!-- The problem, and why this is the right fix. -->

## The gate

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] `cargo test --workspace --no-default-features`
- [ ] A change in behaviour changes a test
- [ ] `CHANGELOG.md` and `README.md` updated if what a user sees changed
