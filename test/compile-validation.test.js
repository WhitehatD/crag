'use strict';

/**
 * End-to-end tests for `crag compile` argument validation. Regression test
 * for the stress-test finding:
 *   S-5: unknown --flag silently accepted
 *
 * S-6 (--target value validated AFTER partial work) is gone along with
 * `--target` itself: 2026-08-07's third collapse pass ("no point in having
 * separate targets, literally its only one target" — direct operator
 * instruction) removed src/compile/targets.js and the --target flag
 * entirely. `crag compile --target anything` is now just an unrecognized
 * flag, covered by the generic "rejects unknown --flag" test below.
 *
 * S-13 (0-gate compile produces a broken workflow file) and its regression
 * tests are gone too: every executable target (github/forgejo, then
 * CLAUDE.md/claude-stub.js) was cut earlier the same day. agents-md is
 * reference material, not executable, and always succeeded with 0 gates
 * even before the cut; there is no "broken workflow" class of bug left for
 * this file to guard against.
 */

const assert = require('assert');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { spawnSync } = require('child_process');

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

const CRAG_BIN = path.join(__dirname, '..', 'bin', 'crag.js');

function runCrag(cwd, args) {
  const r = spawnSync('node', [CRAG_BIN, ...args], {
    cwd,
    encoding: 'utf-8',
    stdio: ['ignore', 'pipe', 'pipe'],
    env: { ...process.env, CRAG_NO_UPDATE_CHECK: '1' },
  });
  return {
    rc: r.status ?? (r.error ? 1 : 0),
    stdout: (r.stdout || '').toString(),
    stderr: (r.stderr || '').toString(),
  };
}

function mkProject(gateSection) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-compile-val-'));
  fs.mkdirSync(path.join(dir, '.claude'), { recursive: true });
  fs.writeFileSync(path.join(dir, '.claude', 'governance.md'),
    `# Governance — t\n## Identity\n- Project: t\n## Gates\n${gateSection}\n## Branch Strategy\n- Trunk-based development\n- Free-form commits\n`);
  return dir;
}

console.log('\n  commands/compile (validation + refusal)');

test('compile: rejects unknown positional argument', () => {
  // `compile` accepts NO positional argument at all — there is no target to
  // select, and `scaffold` (the last positional mode) went away with
  // src/compile/scaffold.js on 2026-08-07.
  const dir = mkProject('### Test\n- echo ok');
  const { rc, stdout, stderr } = runCrag(dir, ['compile', 'zzzunknown']);
  assert.strictEqual(rc, 1);
  const combined = stdout + stderr;
  assert.ok(/Unknown argument/.test(combined));
  assert.ok(!/Compiling/.test(combined),
    `expected validation BEFORE compile step, got: ${combined}`);
  fs.rmSync(dir, { recursive: true, force: true });
});

test('compile: `scaffold` is no longer a mode — rejected like any other positional', () => {
  const dir = mkProject('### Test\n- echo ok');
  const { rc, stdout, stderr } = runCrag(dir, ['compile', 'scaffold']);
  assert.strictEqual(rc, 1);
  const combined = stdout + stderr;
  assert.ok(/Unknown argument: scaffold/.test(combined), `got: ${combined}`);
  assert.ok(!fs.existsSync(path.join(dir, '.claude', 'hooks')),
    'must not write any scaffold infrastructure');
  fs.rmSync(dir, { recursive: true, force: true });
});

test('compile: succeeds with 0 gates (AGENTS.md is reference material, not executable)', () => {
  const dir = mkProject('');
  const { rc } = runCrag(dir, ['compile', '--dry-run']);
  assert.strictEqual(rc, 0, 'compile should work with 0 gates');
  fs.rmSync(dir, { recursive: true, force: true });
});

test('compile: rejects unknown --flag', () => {
  const dir = mkProject('### Test\n- echo ok');
  const { rc, stderr } = runCrag(dir, ['compile', '--nonsense']);
  assert.strictEqual(rc, 1);
  assert.ok(/unknown option/.test(stderr));
  fs.rmSync(dir, { recursive: true, force: true });
});

test('compile: --verbose --dry-run prints a byte size', () => {
  const dir = mkProject('### Test\n- npm test\n### Lint\n- npx eslint .');
  const { rc, stdout } = runCrag(dir, ['compile', '--dry-run', '--verbose']);
  assert.strictEqual(rc, 0);
  // Strip ANSI before regex-matching the plan line.
  const clean = stdout.replace(/\x1b\[[0-9;]*m/g, '');
  const planLines = clean.split('\n').filter(l => /^\s*plan\s/.test(l));
  // 1 — AGENTS.md is the only target left (see the removal note atop this
  // file: was 4 pre-CLAUDE.md-collapse, 15 pre-CI-collapse, 23 pre-satellite
  // collapse, all earlier the same day).
  assert.ok(planLines.length === 1, `expected 1 plan line, got ${planLines.length}:\n${clean}`);
  for (const line of planLines) {
    assert.ok(
      /\b\d+(?:\.\d+)?\s*(?:B|KB|MB)\s*$/.test(line.trim()),
      `expected byte size at end of plan line, got: ${line}`
    );
  }
  fs.rmSync(dir, { recursive: true, force: true });
});

test('compile: --verbose write mode prints a size after writing', () => {
  const dir = mkProject('### Test\n- npm test');
  const { rc, stdout } = runCrag(dir, ['compile', '--verbose']);
  assert.strictEqual(rc, 0);
  // "wrote <path> <size>" instead of "plan"
  assert.ok(/wrote\s+.*AGENTS\.md.*\b\d/.test(stdout.replace(/\x1b\[[0-9;]*m/g, '')),
    `expected wrote line with size, got: ${stdout}`);
  fs.rmSync(dir, { recursive: true, force: true });
});

test('analyze: rejects unknown --flag', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-analyze-val-'));
  const { rc, stderr } = runCrag(dir, ['analyze', '--garbage-flag']);
  assert.strictEqual(rc, 1);
  assert.ok(/unknown option/.test(stderr));
  fs.rmSync(dir, { recursive: true, force: true });
});

test('analyze: generates placeholder for empty-gates projects', () => {
  // A bare directory with no recognizable build system — analyze should
  // still produce a governance file with a `- true` placeholder so that
  // downstream doctor/compile don't blow up.
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-analyze-empty-'));
  fs.writeFileSync(path.join(dir, 'README.md'), '# Random notes\n');
  const { rc, stderr } = runCrag(dir, ['analyze']);
  assert.strictEqual(rc, 0);
  const gov = fs.readFileSync(path.join(dir, '.claude', 'governance.md'), 'utf-8');
  assert.ok(gov.includes('## Gates'));
  // Must contain at least one gate under ### Test — the true placeholder
  assert.ok(/### Test[\s\S]*?- true/.test(gov),
    `expected placeholder '- true' in Test section, got:\n${gov}`);
  // Fix 4(a): analyze must WARN clearly that the only gate is a placeholder
  // that enforces nothing — not ship it silently.
  assert.ok(/placeholder/i.test(stderr) && /no gates detected|enforces NOTHING/i.test(stderr),
    `expected a placeholder warning on stderr, got: ${stderr}`);
  fs.rmSync(dir, { recursive: true, force: true });
});

test('analyze: warns when run from an infra subdirectory', () => {
  const parent = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-analyze-subdir-'));
  const infra = path.join(parent, '.claude');
  fs.mkdirSync(infra, { recursive: true });
  const { stderr } = runCrag(infra, ['analyze', '--dry-run']);
  assert.ok(/tooling subdirectory|looks like/i.test(stderr),
    `expected subdir warning, got: ${stderr}`);
  fs.rmSync(parent, { recursive: true, force: true });
});
