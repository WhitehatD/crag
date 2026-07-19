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
