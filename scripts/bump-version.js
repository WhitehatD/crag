#!/usr/bin/env node
'use strict';

// Single-command version bump.
// Usage:
//   node scripts/bump-version.js patch        # 0.2.1 → 0.2.2
//   node scripts/bump-version.js minor        # 0.2.1 → 0.3.0
//   node scripts/bump-version.js major        # 0.2.1 → 1.0.0
//   node scripts/bump-version.js prerelease   # 1.0.0-alpha.1 → 1.0.0-alpha.2
//   node scripts/bump-version.js 1.2.3        # explicit version
//
// What it does:
//   1. Bumps package.json version — the single version of crag. Planes
//      (anchor/, gate/) are never versioned independently; anchor's Python
//      version file is regenerated from this number in the same run.
//   2. Updates CHANGELOG.md: converts [Unreleased] → [X.Y.Z] — YYYY-MM-DD
//      and inserts a new empty [Unreleased] section above
//   3. Prints next steps (commit + push)
//
// It does NOT commit or push. You review the diff, then commit yourself.
// The release.yml workflow handles everything else automatically on push.

const fs = require('fs');
const path = require('path');

const VALID_BUMPS = new Set(['patch', 'minor', 'major', 'prerelease']);
const SEMVER_RE = /^(\d+)\.(\d+)\.(\d+)(?:-([a-zA-Z0-9.]+))?$/;

function bumpSemver(current, kind) {
  const m = current.match(SEMVER_RE);
  if (!m) throw new Error(`invalid current version: ${current}`);
  let [, major, minor, patch, pre] = m;
  major = Number(major);
  minor = Number(minor);
  patch = Number(patch);

  switch (kind) {
    case 'patch': return `${major}.${minor}.${patch + 1}`;
    case 'minor': return `${major}.${minor + 1}.0`;
    case 'major': return `${major + 1}.0.0`;
    case 'prerelease': {
      // Bump the trailing numeric identifier of the prerelease suffix
      // (alpha.1 → alpha.2). Auto-release uses this instead of patch/minor
      // whenever the current version already carries a prerelease tag, so
      // a 1.0.0-alpha.N series never accidentally jumps to 1.0.1 or 1.1.0.
      if (!pre) {
        throw new Error(`cannot bump prerelease: ${current} has no prerelease suffix`);
      }
      const parts = pre.split('.');
      const last = parts[parts.length - 1];
      if (/^\d+$/.test(last)) {
        parts[parts.length - 1] = String(Number(last) + 1);
      } else {
        parts.push('1');
      }
      return `${major}.${minor}.${patch}-${parts.join('.')}`;
    }
    default: throw new Error(`unknown bump kind: ${kind}`);
  }
}

function validateSemver(v) {
  if (!SEMVER_RE.test(v)) {
    throw new Error(`not a valid semver: ${v}`);
  }
}

function bumpPackageJson(newVersion) {
  const pkgPath = path.join(__dirname, '..', 'package.json');
  const raw = fs.readFileSync(pkgPath, 'utf-8');
  // Preserve formatting by doing a surgical replace on the version line
  const updated = raw.replace(
    /"version":\s*"[^"]+"/,
    `"version": "${newVersion}"`
  );
  if (updated === raw) {
    throw new Error('could not find version field in package.json');
  }
  fs.writeFileSync(pkgPath, updated);
}

// Semver prerelease syntax is not PEP 440 syntax: `1.0.0-alpha.1` is invalid on
// PyPI, whose normalization of the same release is `1.0.0a1`. Do the conversion
// here rather than letting setuptools silently normalize at build time, so the
// version recorded in installed metadata is one we chose and can assert on.
function toPep440(semver) {
  const m = semver.match(SEMVER_RE);
  if (!m) throw new Error(`invalid version: ${semver}`);
  const [, major, minor, patch, pre] = m;
  const base = `${major}.${minor}.${patch}`;
  if (!pre) return base;

  const KINDS = { alpha: 'a', a: 'a', beta: 'b', b: 'b', rc: 'rc', c: 'rc', pre: 'rc', preview: 'rc' };
  const parts = pre.split('.');
  const kind = KINDS[parts[0].toLowerCase()];
  if (!kind) {
    // Not a prerelease channel we can map (e.g. `1.0.0-nightly`). PEP 440 has
    // no equivalent; refuse rather than guess and ship a mislabelled artifact.
    throw new Error(
      `cannot express prerelease "${pre}" as PEP 440 — use alpha/beta/rc so ` +
      `anchor's Python metadata can carry the same version as package.json`
    );
  }
  const num = parts.length > 1 && /^\d+$/.test(parts[1]) ? parts[1] : '0';
  return `${base}${kind}${num}`;
}

// crag is one product with one version. Anchor is a plane of it, not a
// separately versioned package — so its Python version is written from here
// instead of being maintained by hand in anchor/pyproject.toml.
function bumpAnchorVersion(newVersion) {
  const verPath = path.join(__dirname, '..', 'anchor', 'crag_anchor', '_version.py');
  if (!fs.existsSync(verPath)) {
    throw new Error(`missing generated version file: ${verPath}`);
  }
  const raw = fs.readFileSync(verPath, 'utf-8');
  let updated = raw.replace(/^CRAG_VERSION = "[^"]*"$/m, `CRAG_VERSION = "${newVersion}"`);
  updated = updated.replace(/^__version__ = "[^"]*"$/m, `__version__ = "${toPep440(newVersion)}"`);
  if (updated === raw) {
    throw new Error(`could not rewrite version constants in ${verPath}`);
  }
  fs.writeFileSync(verPath, updated);
}

function bumpChangelog(newVersion) {
  const clPath = path.join(__dirname, '..', 'CHANGELOG.md');
  if (!fs.existsSync(clPath)) {
    console.warn('  warning: no CHANGELOG.md found — skipping');
    return false;
  }

  const raw = fs.readFileSync(clPath, 'utf-8');
  // Use local date (not UTC) so the entry matches the maintainer's wall-clock day
  const d = new Date();
  const today = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;

  // Find the [Unreleased] section and convert it to the new version.
  // Insert a trailing blank line so the new section is separated from the next one.
  const unreleasedRe = /^## \[Unreleased\]\s*$/m;
  if (!unreleasedRe.test(raw)) {
    console.warn('  warning: no "## [Unreleased]" section in CHANGELOG.md');
    console.warn('  add a "## [Unreleased]" section above the latest version and re-run');
    return false;
  }

  const replacement = `## [Unreleased]\n\n## [${newVersion}] — ${today}\n`;
  const updated = raw.replace(unreleasedRe, replacement);

  // Also update the compare links at the bottom (if present)
  // Format: [Unreleased]: https://github.com/.../compare/vX.Y.Z...HEAD
  const compareRe = /^\[Unreleased\]:\s*https:\/\/github\.com\/([^/]+\/[^/]+)\/compare\/(v[\d.]+)\.\.\.HEAD\s*$/m;
  let final = updated;
  const compareMatch = updated.match(compareRe);
  if (compareMatch) {
    const [, repo, prevTag] = compareMatch;
    final = updated.replace(
      compareRe,
      `[Unreleased]: https://github.com/${repo}/compare/v${newVersion}...HEAD\n[${newVersion}]: https://github.com/${repo}/compare/${prevTag}...v${newVersion}`
    );
  }

  fs.writeFileSync(clPath, final);
  return true;
}

// Every file a bump writes, repo-relative. This is the SINGLE source of truth
// for the write set: `--list-files` prints it so CI can `git add` exactly what
// the bump touched instead of maintaining a second copy of this list.
//
// Why it exists: release.yml's auto-bump used to `git add package.json
// CHANGELOG.md` — a hardcoded list that was correct until this script started
// writing anchor/crag_anchor/_version.py too. The bump commit would then land
// with a bumped package.json and a stale _version.py, redlining the very
// cohesion gate the version work added — on the NEXT push, because the bump
// commit is [skip ci]. Adding a file below now propagates to CI for free, and
// version-cohesion.test.js asserts CI still derives its list from here.
const BUMP_WRITES = ['package.json', 'CHANGELOG.md', 'anchor/crag_anchor/_version.py'];

function main() {
  const arg = process.argv[2];

  // Machine-readable write set for CI. Must stay side-effect free.
  if (arg === '--list-files') {
    console.log(BUMP_WRITES.join('\n'));
    return;
  }

  if (!arg) {
    console.error('usage: node scripts/bump-version.js <patch|minor|major|prerelease|X.Y.Z>');
    console.error('       node scripts/bump-version.js --list-files');
    process.exit(2);
  }

  const pkgPath = path.join(__dirname, '..', 'package.json');
  const pkg = JSON.parse(fs.readFileSync(pkgPath, 'utf-8'));
  const currentVersion = pkg.version;

  let newVersion;
  if (VALID_BUMPS.has(arg)) {
    newVersion = bumpSemver(currentVersion, arg);
  } else {
    validateSemver(arg);
    newVersion = arg;
  }

  // Pre-flight BEFORE any write: a version that cannot be expressed in PEP 440
  // must fail with every file still untouched, not halfway through the bump.
  const pep440 = toPep440(newVersion);

  console.log(`\n  crag version bump: ${currentVersion} → ${newVersion}\n`);

  bumpPackageJson(newVersion);
  console.log('  ✓ package.json updated');

  bumpAnchorVersion(newVersion);
  console.log(`  ✓ anchor/crag_anchor/_version.py updated (PEP 440: ${pep440})`);

  const clUpdated = bumpChangelog(newVersion);
  if (clUpdated) console.log('  ✓ CHANGELOG.md updated');

  console.log('');
  console.log('  Next steps:');
  console.log(`    1. Review the diff:      git diff`);
  console.log(`    2. Commit:               git add -A && git commit -m "release: v${newVersion}"`);
  console.log(`    3. Push:                 git push`);
  console.log('');
  console.log('  The release.yml workflow will auto-publish to npm, create the tag,');
  console.log('  and create the GitHub release. No manual npm publish needed.\n');
}

if (require.main === module) {
  try {
    main();
  } catch (err) {
    console.error(`  error: ${err.message}`);
    process.exit(1);
  }
}

module.exports = { bumpSemver, bumpPackageJson, bumpChangelog, bumpAnchorVersion, toPep440, BUMP_WRITES };
