<!-- One logical change per pull request. -->

## What this does

<!-- One to three sentences. If it fixes an issue, write "Fixes #42". -->

## Why

<!-- The problem, and why this is the right fix. -->

## The gate

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] `cargo test --workspace --no-default-features`
- [ ] A change in behaviour changes a test
- [ ] `CHANGELOG.md` and `README.md` are updated if what a person sees changed
- [ ] `SECURITY.md` is updated if what crag keeps, signs, seals or sends changed
