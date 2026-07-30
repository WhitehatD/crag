'use strict';

const assert = require('assert');
const { bumpSemver, toPep440 } = require('../scripts/bump-version');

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

// --- toPep440 -------------------------------------------------------------
// The bump has to write the same version into two ecosystems that spell
// prereleases differently: `1.0.0-alpha.1` is valid semver and invalid PEP 440.
// setuptools would normalize it at build time anyway; converting here means the
// version in installed Python metadata is one we chose and can assert on.

test('toPep440: release versions pass through unchanged', () => {
  assert.strictEqual(toPep440('1.0.0'), '1.0.0');
  assert.strictEqual(toPep440('0.6.8'), '0.6.8');
  assert.strictEqual(toPep440('12.34.56'), '12.34.56');
});

test('toPep440: alpha/beta/rc channels map to a/b/rc', () => {
  assert.strictEqual(toPep440('1.0.0-alpha.1'), '1.0.0a1');
  assert.strictEqual(toPep440('1.0.0-beta.2'), '1.0.0b2');
  assert.strictEqual(toPep440('1.0.0-rc.3'), '1.0.0rc3');
});

test('toPep440: channel with no ordinal implies 0', () => {
  assert.strictEqual(toPep440('2.4.7-alpha'), '2.4.7a0');
  assert.strictEqual(toPep440('2.4.7-rc'), '2.4.7rc0');
});

test('toPep440: unmappable prerelease channel throws instead of guessing', () => {
  // Shipping Python metadata that silently disagrees with package.json is worse
  // than refusing the bump — fail at release time, not at install time.
  assert.throws(() => toPep440('1.0.0-nightly'), /PEP 440/);
});
