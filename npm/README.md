# @whitehatd/crag

This package is a download shim, not an implementation. `npm install` runs
`postinstall` → `install.js`, which fetches the matching native binary for
your platform from [GitHub Releases](https://github.com/WhitehatD/crag/releases)
and verifies its checksum. `bin/crag.js` execs that binary, passing your
arguments straight through.

There is no governance/compile/audit logic in this package — that all lives
in the Rust binary at `crates/crag` in the main repo. If you are reading this
file's source rather than running the package, you are in the wrong place;
see the [repo root README](../README.md).

```bash
npx @whitehatd/crag --help
```

Supported platforms: `win32-x64`, `linux-x64`, `darwin-x64`, `darwin-arm64`
(whatever `.github/workflows/release.yml` currently builds). Anything else
fails `postinstall` with a message pointing at `cargo install` instead of
silently installing a package with no binary in it.
