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

// --- bumpSemver: prerelease ---

test('bumpSemver: prerelease increments trailing numeric identifier', () => {
  assert.strictEqual(bumpSemver('1.0.0-alpha.1', 'prerelease'), '1.0.0-alpha.2');
});

test('bumpSemver: prerelease increments again from alpha.2', () => {
  assert.strictEqual(bumpSemver('1.0.0-alpha.2', 'prerelease'), '1.0.0-alpha.3');
});

test('bumpSemver: prerelease double-digit rollover', () => {
  assert.strictEqual(bumpSemver('1.0.0-alpha.9', 'prerelease'), '1.0.0-alpha.10');
});

test('bumpSemver: prerelease leaves major.minor.patch untouched', () => {
  assert.strictEqual(bumpSemver('2.3.4-beta.7', 'prerelease'), '2.3.4-beta.8');
});

test('bumpSemver: prerelease with non-numeric suffix appends .1', () => {
  assert.strictEqual(bumpSemver('1.0.0-rc', 'prerelease'), '1.0.0-rc.1');
});

test('bumpSemver: prerelease on a version with no prerelease suffix throws', () => {
  assert.throws(
    () => bumpSemver('1.0.0', 'prerelease'),
    /cannot bump prerelease: 1\.0\.0 has no prerelease suffix/
  );
});
