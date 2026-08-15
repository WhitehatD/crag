'use strict';

// Gate package test suite — mirrors .github/workflows/test.yml's `gate` job
// (`npm test` inside gate/, which package.json defines as
// `node --test test/*.test.js`), so `node test/all.js` and CI can never
// diverge on which gate tests are considered passing.
//
// Invokes `node --test` directly with the resolved file list rather than
// shelling out to `npm test`: npm ships as npm.cmd on Windows, which
// spawnSync cannot exec without shell:true (a real Node limitation), and
// avoiding a shell here means no argv-escaping caveat at all. This is
// exactly what `npm test` runs under the hood per gate/package.json's
// `test` script — kept in sync with it, not a separate invocation contract.

const assert = require('assert');
const { spawnSync } = require('child_process');
const fs = require('fs');
const path = require('path');

const ROOT = path.join(__dirname, '..');
const GATE = path.join(ROOT, 'gate');
const GATE_TEST_DIR = path.join(GATE, 'test');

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

console.log('\n  gate package test suite (mirrors .github/workflows/test.yml gate job)');

const testFiles = fs.existsSync(GATE_TEST_DIR)
  ? fs.readdirSync(GATE_TEST_DIR).filter((f) => f.endsWith('.test.js')).sort()
  : [];

if (testFiles.length === 0) {
  console.log('  (skipped: no gate/test/*.test.js files found)');
} else {
  test(`node --test ${testFiles.length} gate test file(s)`, () => {
    const result = spawnSync(
      process.execPath,
      ['--test', ...testFiles.map((f) => path.join('test', f))],
      { cwd: GATE, encoding: 'utf-8', timeout: 120_000 }
    );
    if (result.status !== 0) {
      const tail = (result.stdout || '').split('\n').slice(-25).join('\n');
      const errTail = (result.stderr || '').split('\n').slice(-15).join('\n');
      assert.fail(
        `exit ${result.status}\n--- stdout (tail) ---\n${tail}\n--- stderr (tail) ---\n${errTail}`
      );
    }
  });
}
