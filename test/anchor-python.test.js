'use strict';

// Anchor Python test suite — mirrors .github/workflows/test.yml's `anchor`
// job exactly (same three globs, same "run each file standalone, python
// <file>" invocation), so `node test/all.js` and CI can never diverge on
// which anchor tests are considered passing.
//
// Shells out per-file rather than importing a Python test framework: each
// anchor test file is a standalone `if __name__ == "__main__"` script (see
// any file under anchor/*/tests/), so `python <file>` IS the contract,
// identical to CI.

const assert = require('assert');
const { spawnSync } = require('child_process');
const fs = require('fs');
const path = require('path');

const ROOT = path.join(__dirname, '..');
const ANCHOR = path.join(ROOT, 'anchor');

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

console.log('\n  anchor python test suite (mirrors .github/workflows/test.yml anchor job)');

// Same three globs as test.yml's "Run test suites" step, in the same order.
const GLOB_DIRS = [
  path.join('apps', 'daemon', 'tests'),
  path.join('apps', 'mcp', 'tests'),
  path.join('db', 'tests'),
];

function globTestFiles(relDir) {
  const dir = path.join(ANCHOR, relDir);
  if (!fs.existsSync(dir)) return [];
  return fs
    .readdirSync(dir)
    .filter((f) => f.startsWith('test_') && f.endsWith('.py'))
    .sort()
    .map((f) => path.join(relDir, f));
}

const testFiles = GLOB_DIRS.flatMap(globTestFiles);

if (testFiles.length === 0) {
  // Anchor checkout not present / python not set up locally — this file's
  // job is to mirror CI when the environment CAN run it. Don't hard-fail a
  // contributor who only touched the control plane and has no anchor venv;
  // CI's own path-filter (needs.changes.outputs.anchor) already gates the
  // real enforcement.
  console.log('  (skipped: no anchor/*/tests/test_*.py files found)');
} else {
  // Resolve a python interpreter once, the same way a contributor's shell
  // would (PATH lookup) — mirrors CI's `python "$t"`, not a hardcoded venv
  // path, so this works on whatever interpreter has the anchor package
  // installed (venv, conda, system) exactly like the local dev workflow does.
  const pythonCheck = spawnSync('python', ['--version'], { cwd: ANCHOR });
  const pythonAvailable = pythonCheck.status === 0;

  if (!pythonAvailable) {
    console.log('  (skipped: no `python` on PATH — cannot mirror the anchor CI job locally)');
  } else {
    for (const rel of testFiles) {
      test(`python ${rel}`, () => {
        const result = spawnSync('python', [rel], {
          cwd: ANCHOR,
          encoding: 'utf-8',
          timeout: 120_000,
        });
        if (result.status !== 0) {
          const tail = (result.stdout || '').split('\n').slice(-15).join('\n');
          const errTail = (result.stderr || '').split('\n').slice(-15).join('\n');
          assert.fail(
            `exit ${result.status}\n--- stdout (tail) ---\n${tail}\n--- stderr (tail) ---\n${errTail}`
          );
        }
      });
    }
  }
}
