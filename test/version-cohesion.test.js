'use strict';

// Version cohesion — crag is ONE product with ONE version.
//
// `anchor/` and `gate/` are planes of crag, not independently versioned
// packages. Before 2026-07-30 both carried a hand-written `0.1.0` that had
// never been published anywhere (npm 404 for @whitehatd/crag-gate, PyPI 404
// for crag-anchor) and that nothing kept in step with the real version — a
// number that was wrong the moment it was written and could never be caught.
//
// These tests are the mechanism that keeps that from coming back:
//   - root package.json is the only hand-edited version
//   - anchor's Python version is GENERATED from it (scripts/bump-version.js)
//   - gate declares no version at all and cannot be published by accident
//
// Drift here is a red build, not a stale doc.

const assert = require('assert');
const fs = require('fs');
const path = require('path');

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

console.log('\n  version cohesion (one product, one version)');

const ROOT = path.join(__dirname, '..');
const readJson = (...p) => JSON.parse(fs.readFileSync(path.join(ROOT, ...p), 'utf-8'));

const rootPkg = readJson('package.json');

test('root package.json is the single source of version truth', () => {
  assert.ok(rootPkg.version, 'root package.json must declare a version');
  assert.match(
    rootPkg.version,
    /^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$/,
    'root version must be valid semver'
  );
});

test('gate declares no version and is unpublishable', () => {
  const gate = readJson('gate', 'package.json');
  assert.strictEqual(
    gate.version,
    undefined,
    'gate/package.json must NOT declare a version — Gate is a plane of crag, ' +
      'not a separately versioned package. Bump the root package.json instead.'
  );
  assert.strictEqual(
    gate.private,
    true,
    'gate/package.json must be "private": true so `npm publish` from gate/ ' +
      'cannot ship a package that has no version policy of its own.'
  );
});

test('the release workflow stages exactly what a bump writes', () => {
  // Regression guard. release.yml's auto-bump used to `git add package.json
  // CHANGELOG.md` — a hardcoded list that went stale the moment the bump script
  // also began writing anchor/crag_anchor/_version.py. The pushed bump commit
  // would carry a new package.json and an old _version.py, redlining the
  // cohesion test above on the NEXT push (the bump commit is [skip ci], so the
  // break surfaces on someone else's unrelated change).
  //
  // The fix is structural: the script owns its write set and CI asks for it.
  // This test fails if anyone reintroduces a hand-maintained list.
  const { BUMP_WRITES } = require('../scripts/bump-version.js');

  assert.ok(
    BUMP_WRITES.includes('anchor/crag_anchor/_version.py'),
    'BUMP_WRITES must include the generated anchor version file'
  );
  assert.ok(BUMP_WRITES.includes('package.json'), 'BUMP_WRITES must include package.json');

  const wf = fs.readFileSync(path.join(ROOT, '.github', 'workflows', 'release.yml'), 'utf-8');
  const bumpStep = wf.slice(wf.indexOf('bump-version.js'));

  assert.match(
    bumpStep,
    /bump-version\.js --list-files\s*\|\s*xargs git add/,
    'release.yml must stage the bump via `bump-version.js --list-files | xargs git add` ' +
      'so the file list lives in exactly one place'
  );
  assert.ok(
    !/git add package\.json/.test(wf),
    'release.yml must NOT hardcode a `git add package.json ...` list — that list ' +
      'drifts from BUMP_WRITES silently. Use --list-files.'
  );
});

test('anchor console bundle declares no version and is unpublishable', () => {
  // The console is a build artifact of the memory plane, not a product. It was
  // the third place a stray hand-written 0.1.0 was found on 2026-07-30.
  const consolePkg = readJson('anchor', 'apps', 'console', 'package.json');
  assert.strictEqual(
    consolePkg.version,
    undefined,
    'anchor/apps/console/package.json must NOT declare a version — it is part of ' +
      'the memory plane, versioned by crag.'
  );
  assert.strictEqual(consolePkg.private, true, 'console package must stay private');

  // A version left behind in the lockfile is reintroduced into package.json by
  // the next `npm install`, so the two have to be cleaned together.
  const lock = readJson('anchor', 'apps', 'console', 'package-lock.json');
  assert.strictEqual(lock.version, undefined, 'console package-lock.json must not carry a version');
  assert.strictEqual(
    lock.packages[''].version,
    undefined,
    'console package-lock.json root entry must not carry a version'
  );
});

test('anchor derives its version, never declares one', () => {
  const pyproject = fs.readFileSync(path.join(ROOT, 'anchor', 'pyproject.toml'), 'utf-8');

  // Only inspect the [project] table — [tool.*] tables legitimately mention
  // versions (dependency bounds, the dynamic attr pointer).
  const projectTable = pyproject.split(/^\[/m).find(s => s.startsWith('project]'));
  assert.ok(projectTable, 'anchor/pyproject.toml must have a [project] table');

  assert.ok(
    !/^version\s*=/m.test(projectTable),
    'anchor/pyproject.toml [project] must NOT hard-code a version — Anchor is a ' +
      'plane of crag. Use dynamic = ["version"] sourced from crag_anchor/_version.py.'
  );
  assert.match(
    projectTable,
    /^dynamic\s*=\s*\[\s*"version"\s*\]/m,
    'anchor/pyproject.toml must declare dynamic = ["version"]'
  );
  assert.match(
    pyproject,
    /version\s*=\s*\{\s*attr\s*=\s*"crag_anchor\._version\.__version__"\s*\}/,
    'anchor/pyproject.toml must resolve its dynamic version from crag_anchor._version.__version__'
  );
});

test('anchor generated version matches package.json exactly', () => {
  const verPy = fs.readFileSync(
    path.join(ROOT, 'anchor', 'crag_anchor', '_version.py'),
    'utf-8'
  );

  const semver = verPy.match(/^CRAG_VERSION = "([^"]+)"$/m);
  assert.ok(semver, 'crag_anchor/_version.py must define CRAG_VERSION');
  assert.strictEqual(
    semver[1],
    rootPkg.version,
    `crag_anchor/_version.py is stale (CRAG_VERSION=${semver[1]}, package.json=${rootPkg.version}). ` +
      'Regenerate with: node scripts/bump-version.js <bump>'
  );

  const pep440 = verPy.match(/^__version__ = "([^"]+)"$/m);
  assert.ok(pep440, 'crag_anchor/_version.py must define __version__');

  const { toPep440 } = require('../scripts/bump-version.js');
  assert.strictEqual(
    pep440[1],
    toPep440(rootPkg.version),
    `__version__ must be the PEP 440 normalization of ${rootPkg.version}`
  );
});
