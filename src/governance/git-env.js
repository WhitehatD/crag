'use strict';

const { execSync } = require('child_process');

/**
 * Centralized git-availability detection.
 *
 * Most git call sites in src/commands/{sync,audit-env,diff,analyze,auto}.js
 * already wrap execSync/execFileSync in try/catch and degrade gracefully
 * (return null/'unknown', skip a check, etc.) when git is missing from PATH
 * — verified empirically with a PATH-stripped spawn against a fixture repo
 * (audit --env, audit --diff, audit --diff --ci, sync all exit cleanly with
 * no stack trace when git is absent). This module exists so that:
 *
 *   1. Every command asks the SAME question ("is git available?") instead of
 *      re-probing `git --version` per call site.
 *   2. Commands that CANNOT do anything useful without git (e.g. `sync`,
 *      which requires a git remote to detect the GitHub repo) can produce a
 *      single, consistent, actionable message instead of a generic
 *      lower-level error ("could not detect GitHub repo from git remote")
 *      that reads as a config problem when the real issue is "git isn't
 *      installed".
 *
 * Pure detection logic — no process.exit() here. Callers decide whether
 * missing git is fatal (sync) or a skippable check (audit --env/--diff).
 */

let cached = null;

/**
 * Returns true if `git` is runnable on PATH. Result is memoized for the
 * lifetime of the process (git availability doesn't change mid-run).
 */
function isGitAvailable() {
  if (cached !== null) return cached;
  try {
    execSync('git --version', { stdio: ['pipe', 'pipe', 'pipe'], timeout: 2000 });
    cached = true;
  } catch {
    cached = false;
  }
  return cached;
}

/**
 * Reset the memoized result. Test-only — production code never needs to
 * re-probe within a single process lifetime.
 */
function _resetCacheForTests() {
  cached = null;
}

/**
 * Standard, user-actionable message for a command that cannot proceed
 * without git. Callers combine this with their own exit-1 handling
 * (cliError from ../cli-errors, or a plain console.error + process.exit(1))
 * so the message format stays consistent with the rest of the CLI's error
 * conventions without this module owning process.exit().
 */
function gitRequiredMessage(feature) {
  return `git is required for ${feature} — install git or run inside a git repo`;
}

module.exports = { isGitAvailable, gitRequiredMessage, _resetCacheForTests };
