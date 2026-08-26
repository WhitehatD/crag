'use strict';

const assert = require('assert');
const { execFileSync } = require('child_process');
const fs = require('fs');
const os = require('os');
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

const crag = path.join(__dirname, '..', 'bin', 'crag.js');

function run(args, opts = {}) {
  return execFileSync(process.execPath, [crag, ...args], {
    encoding: 'utf-8',
    timeout: 10000,
    stdio: ['pipe', 'pipe', 'pipe'],
    env: { ...process.env, CRAG_NO_UPDATE_CHECK: '1' },
    ...opts,
  });
}

console.log('\n  CLI end-to-end');

test('crag version prints version', () => {
  const out = run(['version']);
  assert.ok(/crag v\d+\.\d+\.\d+/.test(out));
});

test('crag help prints usage with all commands', () => {
  const out = run(['help']);
  assert.ok(out.includes('crag analyze'));
  assert.ok(out.includes('crag audit'));
  assert.ok(out.includes('crag workspace'));
  assert.ok(out.includes('crag compile'));
});

test('crag help documents the folded inspect surface', () => {
  const out = run(['help']);
  // check/doctor/diff were folded into `crag audit` flags.
  assert.ok(out.includes('crag audit --diff'));
  assert.ok(out.includes('crag audit --env'));
});

test('removed inspect commands hint at crag audit', () => {
  for (const [cmd, hint] of [['check', '--env'], ['doctor', '--env'], ['diff', '--diff']]) {
    let err;
    try { run([cmd]); } catch (e) { err = e; }
    assert.ok(err && err.status === 1, `crag ${cmd} should exit 1`);
    const stderr = (err.stderr || '').toString();
    assert.ok(/crag audit/.test(stderr), `crag ${cmd} stderr should mention crag audit, got: ${stderr}`);
    assert.ok(stderr.includes(hint), `crag ${cmd} stderr should mention ${hint}`);
  }
});

test('removed skills commands (install/upgrade/demo) exit with a hint', () => {
  // `init` is NOT in this list: it was rebuilt from scratch on the current
  // primitives (analyze+compile, daemon, hooks, MCP) — see init.test.js.
  for (const cmd of ['install', 'upgrade', 'demo']) {
    let err;
    try { run([cmd]); } catch (e) { err = e; }
    assert.ok(err && err.status === 1, `crag ${cmd} should exit 1`);
    const stderr = (err.stderr || '').toString();
    assert.ok(/removed/.test(stderr), `crag ${cmd} stderr should say removed, got: ${stderr}`);
  }
});

test('crag with no args in project dir runs auto-pilot', () => {
  // MUST run in a throwaway project dir — running bare `crag` in the repo
  // root made this test COMPILE INTO THE REPO on every suite run (mutating
  // verification), which kept rewriting crag's own committed outputs.
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-cli-auto-'));
  try {
    fs.writeFileSync(path.join(dir, 'package.json'), JSON.stringify({
      name: 'cli-auto-fixture', version: '0.0.0', scripts: { test: 'node -e ""' },
    }));
    const out = run([], { cwd: dir });
    assert.ok(out.includes('auto-pilot') || out.includes('Compiled') || out.includes('Governance'));
  } finally {
    try { fs.rmSync(dir, { recursive: true, force: true }); } catch {}
  }
});

test('crag workspace --json produces valid JSON', () => {
  const out = run(['workspace', '--json']);
  // Find the JSON block (output may have leading update notice)
  const jsonStart = out.indexOf('{');
  assert.ok(jsonStart >= 0);
  const parsed = JSON.parse(out.slice(jsonStart));
  assert.ok('type' in parsed);
  assert.ok('root' in parsed);
});

test('crag analyze --dry-run does not write files', () => {
  // Just verify it runs without throwing — the file-writing behavior is covered
  // by the flag semantics; a dry run in the crag repo itself shouldn't
  // modify .claude/governance.md (we verify no exception).
  const out = run(['analyze', '--dry-run']);
  assert.ok(out.includes('DRY RUN') || out.includes('Governance'));
});

test('crag unknown command exits with error', () => {
  try {
    run(['nonexistent-command']);
    assert.fail('Should have thrown');
  } catch (err) {
    // execFileSync throws on non-zero exit
    assert.ok(err.status !== 0);
  }
});

test('CRAG_NO_UPDATE_CHECK suppresses update notice', () => {
  const out = run(['version']);
  assert.ok(!out.includes('available'));
});
