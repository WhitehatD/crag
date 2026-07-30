# Changelog

## Unreleased — 2026-07-30

### Added

- **Crons ported into the tree** (`apps/cron/`): groundskeeper + SLO-report
  (and the FP sweep) run from the engine checkout. New `[repo_roots]` config
  block in `db/stack.toml` maps project slugs to local checkouts for
  grep-class falsifiers; cron notifications are opt-in, off by default.
- **MCP spec sync gate**: `packages/mcp-spec/generate.py` +
  `apps/mcp/tests/test_openmcp_spec_sync.py` keep `openmcp.json` byte-exact
  with the live 23-tool `tools/list` surface.

### Changed

- **`mcp>=1.0,<2` pin**: mcp 2.0 removes APIs the stdio server depends on —
  treat a major bump as a migration, not an upgrade.
- **Overlay convention**: private operator modules attach via
  `CRAG_ANCHOR_MODULES` + `PYTHONPATH` from a git-ignored directory (e.g. a
  nested private repo), riding an editable in-repo venv install — never a
  fork, never patched into the engine.

## Unreleased — 2026-07-18

### Changed

- **Rename: crag-engine is now crag Anchor.** The package is `crag-anchor`, the
  binaries are `crag-anchor`, `crag-anchor-mcp`, and `crag-anchor-cli`, the
  import package is `crag_anchor`, the Docker image/service is
  `crag-anchor` / `crag-anchor:local`, the systemd unit is
  `crag-anchor.service`, the launchd label is `sh.crag.anchor`, and env vars
  are `CRAG_ANCHOR_*`. The role is unchanged: crag Anchor — the verified-memory
  engine for crag. No compatibility aliases: the old name was never published
  to PyPI and had no external users.
