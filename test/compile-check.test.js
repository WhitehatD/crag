'use strict';

/**
 * `crag compile --check` — the CI drift gate. Recomputes every compiled
 * target IN-MEMORY (a scratch dir, never the real cwd) and compares
 * byte-for-byte with what's on disk. No writes, ever.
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

function mkProject() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-compile-check-'));
  fs.writeFileSync(path.join(dir, 'AGENTS.md'), [
    '# AGENTS.md',
    '',
    '## Project: t',
    '',
    '<!-- crag:gates:begin -->',
    '## Quality Gates',
    '',
    '### Test',
    "1. `npm test`",
    '<!-- crag:gates:end -->',
    '',
    '## Security',
    '- no secrets',
    '',
  ].join('\n'));
  return dir;
}

console.log('\n  commands/compile --check (CI drift gate)');

test('compile --check: clean repo -> exit 0, "in sync", no writes', () => {
  const dir = mkProject();
  const compileResult = runCrag(dir, ['compile', '--target', 'claude']);
  assert.strictEqual(compileResult.rc, 0, `setup compile failed: ${compileResult.stderr}`);

  const before = fs.readFileSync(path.join(dir, 'CLAUDE.md'), 'utf-8');
  const beforeAgents = fs.readFileSync(path.join(dir, 'AGENTS.md'), 'utf-8');

  const { rc, stdout } = runCrag(dir, ['compile', '--target', 'claude', '--check']);
  assert.strictEqual(rc, 0, `expected clean exit 0, got ${rc}: ${stdout}`);
  assert.ok(/in sync/i.test(stdout));
  assert.ok(/All 1 target\(s\) in sync/i.test(stdout));

  // Zero writes — byte-identical to before --check ran.
  assert.strictEqual(fs.readFileSync(path.join(dir, 'CLAUDE.md'), 'utf-8'), before);
  assert.strictEqual(fs.readFileSync(path.join(dir, 'AGENTS.md'), 'utf-8'), beforeAgents);

  fs.rmSync(dir, { recursive: true, force: true });
});

test('compile --check: drifted (hand-edited) satellite -> exit 1, reports drift, still no writes', () => {
  const dir = mkProject();
  runCrag(dir, ['compile', '--target', 'claude']);

  const claudePath = path.join(dir, 'CLAUDE.md');
  const tampered = fs.readFileSync(claudePath, 'utf-8').replace('no secrets', 'HAND-EDITED no secrets');
  fs.writeFileSync(claudePath, tampered);

  const { rc, stdout } = runCrag(dir, ['compile', '--target', 'claude', '--check']);
  assert.strictEqual(rc, 1, `expected drift exit 1, got ${rc}: ${stdout}`);
  assert.ok(/drift/i.test(stdout));
  assert.ok(/1\/1 target\(s\) drifted/i.test(stdout));

  // Still no writes — the tampered file is untouched by --check itself.
  assert.strictEqual(fs.readFileSync(claudePath, 'utf-8'), tampered);

  fs.rmSync(dir, { recursive: true, force: true });
});

test('compile --check: never touches .crag/config.json (no persisted detection)', () => {
  const dir = mkProject();
  const configPath = path.join(dir, '.crag', 'config.json');
  assert.ok(!fs.existsSync(configPath), 'sanity: no config.json before any compile run');

  runCrag(dir, ['compile', '--check']);
  assert.ok(!fs.existsSync(configPath), '--check must not persist detected targets to .crag/config.json');

  fs.rmSync(dir, { recursive: true, force: true });
});

// Regression coverage: the two tests above only ever exercised `--target
// claude` (a single satellite target, agents-md NOT part of that run). That
// left a real gap — a multi-target run with agents-md IN the run (so
// satellites take their agentsMd-driven branch) including a satellite-MIRROR
// target (goose: agentsMd:'mirror', always renders the sourceAgentsMd-verbatim
// branch) and the structural cursor target (parsed-field renderer, separate
// code path entirely) was never asserted in sync via --check. Add it so any
// future scratch-vs-real seeding regression on these classes fails loudly.
test('compile --check: multi-target run (agents-md + goose satellite-mirror + cursor structural) -> in sync', () => {
  const dir = mkProject();
  // Presence of these dirs makes auto-detection pick up goose + cursor
  // alongside agents-md, mirroring the real crag repo's target mix.
  fs.mkdirSync(path.join(dir, '.goose'), { recursive: true });
  fs.mkdirSync(path.join(dir, '.cursor'), { recursive: true });

  const compileResult = runCrag(dir, ['compile']);
  assert.strictEqual(compileResult.rc, 0, `setup compile failed: ${compileResult.stderr}`);

  const goosePath = path.join(dir, '.goose', 'GOOSEHINTS');
  const cursorPath = path.join(dir, '.cursor', 'rules', 'governance.mdc');
  assert.ok(fs.existsSync(goosePath), 'sanity: goose mirror was written');
  assert.ok(fs.existsSync(cursorPath), 'sanity: cursor rules were written');

  const { rc, stdout } = runCrag(dir, ['compile', '--check']);
  assert.strictEqual(rc, 0, `expected clean exit 0, got ${rc}: ${stdout}`);
  assert.ok(/GOOSEHINTS[^\n]*in sync/i.test(stdout), `goose (satellite-mirror) not reported in sync:\n${stdout}`);
  assert.ok(/governance\.mdc[^\n]*in sync/i.test(stdout), `cursor (structural) not reported in sync:\n${stdout}`);
  assert.ok(/All \d+ target\(s\) in sync/i.test(stdout));

  fs.rmSync(dir, { recursive: true, force: true });
});

test('compile --check: hand-edited satellite-mirror (goose) in a multi-target run -> drift, exit 1', () => {
  const dir = mkProject();
  fs.mkdirSync(path.join(dir, '.goose'), { recursive: true });
  fs.mkdirSync(path.join(dir, '.cursor'), { recursive: true });
  runCrag(dir, ['compile']);

  const goosePath = path.join(dir, '.goose', 'GOOSEHINTS');
  const tampered = fs.readFileSync(goosePath, 'utf-8').replace('no secrets', 'HAND-EDITED no secrets');
  fs.writeFileSync(goosePath, tampered);

  const { rc, stdout } = runCrag(dir, ['compile', '--check']);
  assert.strictEqual(rc, 1, `expected drift exit 1, got ${rc}: ${stdout}`);
  assert.ok(/GOOSEHINTS[^\n]*drift/i.test(stdout), `expected GOOSEHINTS drift reported:\n${stdout}`);

  // No writes from --check itself.
  assert.strictEqual(fs.readFileSync(goosePath, 'utf-8'), tampered);

  fs.rmSync(dir, { recursive: true, force: true });
});
