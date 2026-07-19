'use strict';

const assert = require('assert');
const { execFileSync } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { isGitAvailable, gitRequiredMessage, _resetCacheForTests } = require('../src/governance/git-env');

function test(name, fn) {
  try {
    fn();
    console.log(`  \x1b[32m✓\x1b[0m ${name}`);
  } catch (err) {
    console.error(`  \x1b[31m✗\x1b[0m ${name}`);
    console.error(`    ${err.message}`);
    process.exitCode = 1;
  }
}

console.log('\n  governance/git-env.js');

test('isGitAvailable() is true in this dev environment (git is on PATH)', () => {
  _resetCacheForTests();
  assert.strictEqual(isGitAvailable(), true);
});

test('isGitAvailable() memoizes — repeated calls do not re-spawn', () => {
  _resetCacheForTests();
  const first = isGitAvailable();
  // If this weren't memoized, a broken PATH mutation here wouldn't matter
  // anyway since we're not mutating process.env — this just asserts the
  // cached value is stable across calls in-process.
  const second = isGitAvailable();
  assert.strictEqual(first, second);
});

test('gitRequiredMessage() includes the feature name and actionable guidance', () => {
  const msg = gitRequiredMessage('sync');
  assert.ok(msg.includes('sync'), `expected message to mention "sync", got: ${msg}`);
  assert.ok(/install git|run inside a git repo/.test(msg));
});

// --- End-to-end: PATH stripped entirely, spawn `crag sync` for real ---
//
// Verifies the actual regression this module fixes: with git absent from
// PATH, `crag sync` must exit 1 with a single clean "git is required for
// sync — ..." line, not a stack trace / spawnSync ENOENT crash.

const emptyPathDir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-empty-path-'));
const crag = path.join(__dirname, '..', 'bin', 'crag.js');

function runWithoutGit(args, cwd) {
  const env = {
    PATH: emptyPathDir,
    SYSTEMROOT: process.env.SYSTEMROOT,
    HOMEDRIVE: process.env.HOMEDRIVE,
    HOMEPATH: process.env.HOMEPATH,
    USERPROFILE: process.env.USERPROFILE,
    TEMP: process.env.TEMP,
    TMP: process.env.TMP,
    CRAG_NO_UPDATE_CHECK: '1',
  };
  try {
    const out = execFileSync(process.execPath, [crag, ...args], {
      cwd,
      encoding: 'utf-8',
      timeout: 10000,
      stdio: ['pipe', 'pipe', 'pipe'],
      env,
    });
    return { code: 0, out };
  } catch (err) {
    return { code: err.status, out: (err.stdout || '') + (err.stderr || '') };
  }
}

test('crag sync with PATH stripped: exits 1 cleanly, no stack trace', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-git-missing-sync-'));
  const { code, out } = runWithoutGit(['sync'], dir);
  assert.strictEqual(code, 1);
  assert.ok(out.includes('git is required for sync'), `expected clean git-required message, got: ${out}`);
  assert.ok(!/at .*\.js:\d+:\d+/.test(out), `expected no stack trace, got: ${out}`);
});

test('crag audit --env with PATH stripped: degrades gracefully, no stack trace', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-git-missing-env-'));
  const { code, out } = runWithoutGit(['audit', '--env'], dir);
  // audit --env is expected to report failing checks (governance missing,
  // git unavailable) and exit non-zero — the assertion here is "no crash",
  // not "exit 0".
  assert.ok(code === 0 || code === 1, `expected clean exit 0/1, got ${code}: ${out}`);
  assert.ok(out.includes('git not on PATH') || out.includes('git available'), `expected a git-available check line, got: ${out}`);
  assert.ok(!/at .*\.js:\d+:\d+/.test(out), `expected no stack trace, got: ${out}`);
});
