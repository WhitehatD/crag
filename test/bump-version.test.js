'use strict';

const assert = require('assert');
const { bumpSemver } = require('../scripts/bump-version');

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

console.log('\n  scripts/bump-version.js');

// --- bumpSemver ---

test('bumpSemver: patch', () => {
  assert.strictEqual(bumpSemver('0.2.7', 'patch'), '0.2.8');
});

test('bumpSemver: minor resets patch', () => {
  assert.strictEqual(bumpSemver('0.2.7', 'minor'), '0.3.0');
});

test('bumpSemver: major resets minor and patch', () => {
  assert.strictEqual(bumpSemver('1.2.3', 'major'), '2.0.0');
});

test('bumpSemver: invalid version throws', () => {
  assert.throws(() => bumpSemver('not-a-version', 'patch'), /invalid current version/);
});

test('bumpSemver: unknown kind throws', () => {
  assert.throws(() => bumpSemver('1.0.0', 'sideways'), /unknown bump kind/);
});
