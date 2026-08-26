'use strict';

/**
 * Harness/fork detection for `crag init` — config-SHAPE presence checks
 * only (fs.existsSync on the marker paths/dirs), never by asking the user
 * which tool they use and never a hardcoded name list. Matches THE-LOOP's
 * "forks are detected by config shape, not by name" principle.
 *
 * A small, separately-testable pure function so both `commands/init.js` and
 * (potentially later) `commands/hooks.js` can depend on it without a
 * circular require.
 */

const fs = require('fs');
const os = require('os');
const path = require('path');

/**
 * Detect which harness config shapes are present for `cwd`.
 *
 * - claudeCode: `.claude/` directory present in the project (the shape
 *   `commands/hooks.js` already wires SessionStart/SessionEnd/UserPromptSubmit
 *   into, via `.claude/settings.json`).
 * - codex: `.codex/config.toml` (project-scoped) OR `~/.codex/config.toml`
 *   (user-level) present. Detection only — no hook/MCP shape is invented
 *   for Codex in this pass (its config.toml schema is not documented in
 *   local evidence).
 * - cursor: `.cursor/` directory present — the same marker already used by
 *   `commands/analyze.js` and `commands/audit.js` for directory-skip
 *   purposes. Cursor has no session-hook mechanism to wire even once
 *   detected.
 *
 * @param {string} cwd
 * @returns {{ claudeCode: boolean, codex: boolean, cursor: boolean }}
 */
function detectHarness(cwd) {
  const claudeCode = fs.existsSync(path.join(cwd, '.claude'));

  const codexProject = fs.existsSync(path.join(cwd, '.codex', 'config.toml'));
  let codexUser = false;
  try {
    codexUser = fs.existsSync(path.join(os.homedir(), '.codex', 'config.toml'));
  } catch {
    codexUser = false;
  }

  const cursor = fs.existsSync(path.join(cwd, '.cursor'));

  return { claudeCode, codex: codexProject || codexUser, cursor };
}

module.exports = { detectHarness };
