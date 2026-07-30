<!-- crag:auto-start -->
# Claude Code — @whitehatd/crag

> GENERATED MIRROR of AGENTS.md by [crag](https://crag.sh) — **AGENTS.md is the canonical source.** Claude Code auto-loads CLAUDE.md and follows its `@AGENTS.md` import. Regenerate: `crag compile --target claude`.

# AGENTS.md

## Project: @whitehatd/crag

Make every AI agent obey your codebase. One governance.md → compiled to CI, hooks, and every agent. No drift.

Stack: node

## Advisories (informational, not enforced)
- actionlint  # [ADVISORY]

## Branch Strategy
- Feature branches (feat/, fix/, docs/)
- Conventional commits
- Commit trailer: Co-Authored-By: Claude <noreply@anthropic.com>

## Security
- No hardcoded secrets — grep for sk_live, AKIA, password= before commit

## Autonomy
- Auto-commit after gates pass

## Architecture
- Type: cli
- Entry: bin/crag.js, bin/crag-mcp.js

## Planes (naming convention — use this vocabulary)

crag is **one product with three planes**. A plane is named for *when and where
it acts*, not for how it is packaged. Call them **planes** — never "organs"
(retired 2026-07-30), never "sub-packages", never "sub-repos".

| Plane | Path | Acts |
|---|---|---|
| **Control** | `bin/`, `src/` (the `crag` CLI) | at author/compile time — decides what the rules are |
| **Memory** | `anchor/` | continuously, out of band — decides what is still true |
| **Enforcement** | `gate/` | inline, in the request path — decides what reaches the model |

"Module" and "component" are already taken in this codebase (Python/ES/Go
modules; UI components), which is why neither is the term. Full rationale:
`docs/ARCHITECTURE.md` → "Why 'plane'".

Planes are sovereign in code: **no cross-plane imports**, contracts only. CI job
`no-cross-imports` in `.github/workflows/test.yml` enforces it.

## Versioning — one product, one version

**The `version` in the root `package.json` is the only version anyone edits by
hand.** Planes are parts of that version, not products beside it.

- `gate/package.json` — no `version`, `"private": true`.
- `anchor/pyproject.toml` — `dynamic = ["version"]`, resolved from
  `anchor/crag_anchor/_version.py`.
- `anchor/crag_anchor/_version.py` — **generated**. Never hand-edit. Written by
  `scripts/bump-version.js`, which also converts semver → PEP 440
  (`1.0.0-alpha.1` → `1.0.0a1`).
- `anchor/apps/console/package.json` + its lockfile — no `version`.

To bump: `node scripts/bump-version.js <patch|minor|major|prerelease>`. Never
edit a plane's version to "match" — there is nothing to match.
`test/version-cohesion.test.js` fails the build on drift or on any attempt to
reintroduce a per-plane version.

## Key Directories
- `.circleci/` — CI/CD
- `.github/` — CI/CD
- `assets/` — static assets
- `bin/` — executables
- `docs/` — documentation
- `scripts/` — tooling
- `src/` — source
- `test/` — tests

## Code Style
- Indent: 2 spaces

## Dependencies
- Package manager: npm (package-lock.json)
- Node: >=18

## Import Conventions
- Module system: CJS

## Anti-Patterns

Do not:
- Do not write absolute local paths in governance (e.g. `D:/project/src/`) — use relative paths only (e.g. `src/`). Governance files are checked into the repo and must remain portable across machines.
- Do not leave `console.log` in production code — use a proper logger
- Do not use synchronous filesystem APIs in request handlers

<!-- crag:gates:begin sha256:16d63b6586e7 -->
## Quality Gates

<!-- Managed by `crag analyze` — edits here are overwritten. Move rules you want to keep into the human zone above. -->

### Test
- node test/all.js

### Build
- node --check bin/crag.js
- node --check bin/crag-mcp.js

### Ci (inferred from workflow)
- node bin/crag.js help > /dev/null
- node bin/crag.js version
- node bin/crag.js analyze --dry-run > /dev/null
- node bin/crag.js workspace --json > /dev/null
<!-- crag:gates:end -->

<!-- crag:auto-end -->

