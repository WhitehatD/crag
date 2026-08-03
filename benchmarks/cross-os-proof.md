# Cross-OS Proof — Local Box Matrix

Date: 2026-07-19 · Commit: `a0508542492f51c86c1662b13e9f25805f50c3a4` (master)
Host: Windows 11, bash (git-bash), Docker Desktop 29.2.0 (linux containers)

Local box proof recorded ahead of the public CI run: real containers + real native runs,
standing in for the GH Actions matrix.

## Result table

| Box | Suite | Result | Duration | Command |
|---|---|---|---|---|
| Ubuntu 22.04 (Docker, Node 20) | root `npm test` (51 files) | PASS | 8.0–10.3s | see below |
| Ubuntu 22.04 (Docker, Node 20) | `gate` `npm test` (58 tests) | PASS (58/58) | 0.7–0.8s | see below |
| Ubuntu 24.04 (Docker, Node 22) | root `npm test` (51 files) | PASS | 9.0–10.5s | see below |
| Ubuntu 24.04 (Docker, Node 22) | `gate` `npm test` (58 tests) | PASS (58/58) | 0.7–0.8s | see below |
| Ubuntu (Docker, python:3.12) | anchor full suite, `pip install -e '.[all]'` | PASS (26/26 files, 0 fail) | install 28.4s + tests | see below |
| Windows native (this machine) | root `npm test` (51 files) | PASS | 24.2s | `npm test` |
| Windows native | `gate` `npm test` (58 tests) | PASS (58/58) | 0.9s | `cd gate && npm test` |
| Windows native | anchor full suite (core deps only, no `[all]` extras) | PASS (26/26 files, 0 fail) | ~2 min | see below |
| Ubuntu 22.04 (Docker) | e2e loop smoke: scaffold → analyze → compile → audit → compile --check | PASS (audit exit 0, check exit 0) | ~10s | see below |
| macOS | no local box | N/A — verified via workflow review | — | see "macOS coverage" below |

All boxes green. No product-code failures found. One real CI/test.yml gap found and fixed
(gate job was ubuntu-only despite being zero-dep).

## Exact commands

**Ubuntu 22.04/24.04 (root + gate), git-bash on Windows, MSYS_NO_PATHCONV=1 to stop path
mangling, source shipped in via `git archive` tar (see quirks):**
```bash
git archive --format=tar HEAD > /tmp/crag-src.tar   # 5.4MB, no .git/node_modules
MSYS_NO_PATHCONV=1 docker run --rm \
  -v /tmp/crag-src.tar:/crag-src.tar:ro \
  ubuntu:22.04 bash -c '
    apt-get update -qq && apt-get install -qq -y curl ca-certificates gnupg git
    curl -fsSL https://deb.nodesource.com/setup_20.x | bash - && apt-get install -qq -y nodejs
    mkdir -p /crag && tar -xf /crag-src.tar -C /crag && cd /crag
    git init -q && git add -A && git -c user.email=t@t -c user.name=t commit -q -m init
    npm test && (cd gate && npm test)
  '
```
(24.04 box: same, `setup_22.x`, `ubuntu:24.04`.)

**Anchor (Docker, matches `.github/workflows/test.yml` "anchor" job exactly — full `[all]`
extras, schema-bootstrap, then `apps/daemon/tests`, `apps/mcp/tests`, `db/tests`):**
```bash
MSYS_NO_PATHCONV=1 docker run --rm -v /tmp/crag-src.tar:/crag-src.tar:ro python:3.12 bash -c '
  mkdir -p /crag && tar -xf /crag-src.tar -C /crag && cd /crag/anchor
  pip install -q -e ".[all]"
  python -c "import sqlite3,pathlib; ..."   # schema.sql + migrations/*.sql bootstrap, same as CI
  for t in apps/daemon/tests/test_*.py apps/mcp/tests/test_*.py db/tests/test_*.py; do python "$t"; done
'
```

**Windows native:**
```bash
npm test                       # root, 51 files
cd gate && npm test             # 58 tests
cd anchor && for t in apps/daemon/tests/test_*.py apps/mcp/tests/test_*.py db/tests/test_*.py; do
  python "$t"; done            # 26 suites, core deps only (fastembed/onnxruntime not installed)
```

**e2e loop smoke (inside the Ubuntu 22.04 box, after Node install):** scaffolded a minimal
node project (`package.json` + `src/index.js` + `.github/workflows/ci.yml` + `.cursor/`),
`git init` + commit, then:
```bash
node /crag/bin/crag.js analyze
node /crag/bin/crag.js compile --target all
node /crag/bin/crag.js audit          # exit 0
node /crag/bin/crag.js compile --check   # exit 0
```
Asserted: `AGENTS.md` exists, `CLAUDE.md` exists and `grep -q "@AGENTS.md" CLAUDE.md`,
`.clinerules` + `.cursor/rules/governance.mdc` satellites generated. All assertions passed.

## Evidence blocks

**Root + gate, Ubuntu 22.04/24.04 (final green run, after fixing the git-missing quirk — see
below):**
```
Running 51 test file(s)...
✓ All tests passed (8045ms)   # 22.04
✓ All tests passed (9005ms)   # 24.04
...
1..58
# tests 58
# pass 58
# fail 0
```

**Anchor Docker (python:3.12, full `[all]` extras):** last lines of the 26-suite loop —
`Results: 35/35 passed, 0 failed` (test_write_gate.py, last file) and script-level
`OVERALL_FAIL=0`.

**Anchor Windows native:** every one of the 26 suite files ended with its own
`All tests passed` / `PASS N FAIL 0` line; no aggregated failures across
`test_a3c1_grounding_pipeline.py` … `test_write_gate.py`.

**e2e smoke, audit + compile --check tail:**
```
✓ All clear — governance and compiled configs are in sync.
audit exit: 0
...
All 11 target(s) in sync.
compile --check exit: 0
AGENTS.md: OK
CLAUDE.md: OK
CLAUDE.md imports AGENTS.md: OK
satellite .clinerules: OK
satellite cursor: OK
```

## Platform quirks found

1. **`.git`-directory bind-mount over Docker Desktop's Windows→Linux bridge is extremely
   slow** (observed: 1.3GB / 12+ min and still copying, uninterruptible-sleep I/O-bound).
   Fix: `git archive --format=tar HEAD` on the host (5.4MB, no history/build-artifacts) and
   `tar -xf` inside the container instead of `cp -r` off a bind mount. This is a Docker
   Desktop-on-Windows quirk, not a crag issue — worth noting for any future Windows-hosted CI
   runner.
2. **`-v /tmp/<file>:...` bind mounts silently created empty directories** instead of mounting
   the file, because git-bash's `/tmp` (`D:\StructuAI\temp\...` here, machine-specific) isn't
   a real drive path Docker Desktop resolves consistently. Fix: stage shared files under a
   real `/d/...` path before mounting. `MSYS_NO_PATHCONV=1` is still required to stop git-bash
   mangling the `owner:group` — style Docker volume args on directory mounts.
3. **Bare `ubuntu:22.04`/`24.04` images have no `git`** — 10 root-suite tests that shell out
   to `git` (`commands/sync.js` `detectRepo`, `audit --diff` branch-strategy detection, and
   two `audit --env --ci` counts that depend on git output) failed with `spawnSync git ENOENT`
   on the first pass. This is **not a product bug** — GitHub-hosted `ubuntu-latest` runners
   ship git preinstalled, and a real dev checkout always has `.git`. Installing `git` +
   `git init && git add -A && git commit` in the box before testing produced a clean 51/51
   pass on both Ubuntu versions. Documented here because it's exactly the kind of gap that
   burns time silently if a future minimal CI image drops git.
4. **Windows native anchor run used core deps only** (no `fastembed`/`onnxruntime` — the
   `[embeddings]`/`[all]` extras were never installed in this environment). All 26 suites
   still passed; the daemon's embedding path is documented as fail-soft (embed model loads
   lazily, `/health` reports 503 until ready). Docker anchor run used the full `[all]` extras
   (matched the monorepo's path-filtered "anchor" job at the time — see note below) and also
   passed — so both the fail-soft-without-embeddings path and the full-embeddings path are
   proven green.
5. **No line-ending issues observed** — root/gate suites are pure Node (no shell scripts
   sensitive to CRLF); one root test (`CRLF governance.md parses identically to LF version`)
   exists specifically to guard this and passed on every box.

## test.yml fix — gate job extended cross-OS

`gate/` has **zero runtime dependencies** (only Node builtins: `fs`, `path`, `http`, `https`,
`crypto`, `url`, confirmed via `grep -rn "require(" gate/src gate/bin`) and its suite is
`node --test` (built into Node ≥18) — cheap to run cross-OS, unlike anchor's Python /
native-wheel install. Extended the path-filtered `gate` job in
`.github/workflows/test.yml` from `runs-on: ubuntu-latest` to a
`matrix: os: [ubuntu-latest, macos-latest, windows-latest]` (single Node version, 20 — the
root CLI's own `gates` job already covers the full 18/20/22 matrix). `anchor` was left
ubuntu-only: full `[all]` extras (`fastembed`/`onnxruntime` native wheels) make cross-OS
install cost non-trivial. (Note, 2026-08-03: `anchor` no longer has a separate dedicated CI
file — the nested `anchor/.github/workflows/ci.yml` this section originally referenced was
invisible to GitHub Actions and was deleted; its checks were migrated into the monorepo
`.github/workflows/test.yml` anchor job, which remains ubuntu-only for the same reason.)

## macOS coverage

No local macOS box available. Reviewed instead: the root CLI's `gates` job already runs
`macos-latest` × node `[18, 20, 22]` (3 of the 9 matrix cells). The one gap — `gate/` running
ubuntu-only — is fixed above. `anchor/` stays ubuntu-only by design (heavy native-wheel
extras; has its own CI). No further test.yml changes made.

## Commits

- `.github/workflows/test.yml`: extended `gate` job to a 3-OS matrix (conventional commit,
  see git log).
- This report (`benchmarks/cross-os-proof.md`).

No product code (`bin/`, `src/`, `gate/src/`, `gate/bin/`, `anchor/`) was modified.
