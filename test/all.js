#!/usr/bin/env node
'use strict';

// Test runner — loads all test files and reports pass/fail.
// Uses Node's built-in assert, no dependencies.
//
// Usage:
//   node test/all.js            # run all test files
//   node test/all.js parse      # run only test files whose names contain "parse"
//   node test/all.js parse diff # multiple filters (OR)

const fs = require('fs');
const path = require('path');

// Sanitize git-hook environment. When the suite runs from a pre-commit hook,
// git exports GIT_DIR / GIT_INDEX_FILE / GIT_WORK_TREE pointing at the crag
// repo itself. Tests that create throwaway git fixtures (detectRepo, drift,
// branch-strategy) inherit those vars and silently operate on the crag repo
// instead of their tmpdir fixture, producing bogus failures. Strip them so
// the suite behaves identically under hooks and direct invocation.
for (const v of ['GIT_DIR', 'GIT_INDEX_FILE', 'GIT_WORK_TREE', 'GIT_PREFIX']) {
  delete process.env[v];
}

const testDir = __dirname;
const filters = process.argv.slice(2);

let testFiles = fs.readdirSync(testDir)
  .filter(f => f.endsWith('.test.js'))
  .sort();

if (filters.length > 0) {
  testFiles = testFiles.filter(f => filters.some(q => f.includes(q)));
  if (testFiles.length === 0) {
    console.error(`\n\x1b[31m✗ No test files match filter(s): ${filters.join(', ')}\x1b[0m\n`);
    process.exit(1);
  }
  console.log(`\nFilter: ${filters.join(', ')} — matched ${testFiles.length} file(s)`);
}

console.log(`\nRunning ${testFiles.length} test file(s)...`);

async function main() {
  const start = Date.now();
  for (const file of testFiles) {
    // Most test files run fully synchronously (or fire-and-forget async
    // tests that don't touch shared global state, e.g. process.env/cwd).
    // A few files serialize env-mutating async tests internally and export
    // the completion promise (see distill.test.js / sync-memory.test.js) —
    // await it here so those files' process.chdir()/env mutations can never
    // interleave with the NEXT required file's.
    const result = require(path.join(testDir, file));
    if (result && typeof result.then === 'function') {
      await result;
    }
  }
  const elapsed = Date.now() - start;

  // Summary
  if (process.exitCode === 1) {
    console.error(`\n\x1b[31m✗ Some tests failed\x1b[0m (${elapsed}ms)\n`);
    process.exit(1);
  } else {
    console.log(`\n\x1b[32m✓ All tests passed\x1b[0m (${elapsed}ms)\n`);
  }
}

main();
