'use strict';

/**
 * `crag init` — one-shot setup orchestrator (analyze+compile, daemon,
 * harness detection, real MCP registration, hooks, self-test).
 *
 * These tests isolate from the live dev-machine daemon/claude install by:
 *   - pointing CRAG_ANCHOR_URL at a port nothing listens on (connection
 *     refused, instantly) — `ensureDaemonUp` then fails fast with
 *     reason 'not-installed' since `crag-anchor` is never on this box's PATH,
 *     so the self-test step is deterministically 'skipped'.
 *   - only exercising the REAL `claude mcp add` argv-construction path when
 *     a fake `claude` executable is prepended onto PATH for that one test —
 *     every other test leaves `resolveAnchorMcpBinary` unable to find a
 *     `.venv/crag-anchor-mcp` binary in the fresh temp fixture, so MCP
 *     registration is reported 'skipped' before any subprocess is spawned.
 */

const assert = require('assert');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { spawnSync } = require('child_process');

function test(name, fn) {
  try {
    fn();
    console.log(`  \x1b[32m\u2713\x1b[0m ${name}`);
  } catch (err) {
    console.error(`  \x1b[31m\u2717\x1b[0m ${name}`);
    console.error(`    ${err.stack || err.message}`);
    process.exitCode = 1;
  }
}

console.log('\n  commands/init.js (crag init — one-shot setup)');

const CRAG_BIN = path.join(__dirname, '..', 'bin', 'crag.js');
const DEAD_URL = 'http://127.0.0.1:1'; // connection refused, instantly

// Every mkdtempSync in this file goes through here so ALL of them get
// cleaned up on exit — plain mkdtempSync calls leaked one `crag-init-*` dir
// per test run into the OS temp dir forever (found in adversarial
// verification, 2026-08-26: 160 accumulated on the dev machine).
const TMP_DIRS = [];
function tmpdir(prefix) {
  const d = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  TMP_DIRS.push(d);
  return d;
}
process.on('exit', () => {
  for (const d of TMP_DIRS) {
    try { fs.rmSync(d, { recursive: true, force: true }); } catch { /* best-effort */ }
  }
});

// Isolate the USER-level Codex marker (~/.codex/config.toml): os.homedir()
// honors USERPROFILE on Windows / HOME on POSIX, so point BOTH at an empty
// temp "home" for every init subprocess below — otherwise a real Codex
// install on the dev machine leaks into detectHarness() and makes these
// tests machine-dependent.
const FAKE_HOME = tmpdir('crag-init-fakehome-');

function mkProject(files) {
  const dir = tmpdir('crag-init-');
  for (const [rel, content] of Object.entries(files)) {
    const full = path.join(dir, rel);
    fs.mkdirSync(path.dirname(full), { recursive: true });
    fs.writeFileSync(full, content);
  }
  return dir;
}

function runInit(cwd, env = {}) {
  const r = spawnSync(process.execPath, [CRAG_BIN, 'init'], {
    encoding: 'utf-8',
    timeout: 30000,
    cwd,
    env: {
      ...process.env,
      CRAG_NO_UPDATE_CHECK: '1',
      NO_COLOR: '1',
      CRAG_ANCHOR_URL: DEAD_URL,
      HOME: FAKE_HOME,
      USERPROFILE: FAKE_HOME,
      ...env,
    },
  });
  return {
    rc: r.status ?? (r.error ? 1 : 0),
    stdout: (r.stdout || '').toString(),
    stderr: (r.stderr || '').toString(),
  };
}

const PKG = JSON.stringify({ name: 'init-fixture', version: '0.0.0', scripts: { test: 'node -e ""' } });

// ── fake `claude` executable (for the MCP-registration argv assertions) ────

function writeFakeClaude(dir, mode) {
  fs.mkdirSync(dir, { recursive: true });
  const logPath = path.join(dir, 'calls.jsonl');
  const jsPath = path.join(dir, 'fake-claude.js');
  fs.writeFileSync(jsPath, [
    "const fs = require('fs');",
    'const argv = process.argv.slice(2);',
    `fs.appendFileSync(${JSON.stringify(logPath)}, JSON.stringify(argv) + '\\n');`,
    `if (${JSON.stringify(mode)} === 'exists') {`,
    "  process.stderr.write('MCP server crag already exists in user config\\n');",
    '  process.exit(1);',
    '}',
    'process.exit(0);',
    '',
  ].join('\n'));

  if (process.platform === 'win32') {
    fs.writeFileSync(path.join(dir, 'claude.cmd'), `@echo off\r\nnode "${jsPath}" %*\r\n`);
  } else {
    const shPath = path.join(dir, 'claude');
    fs.writeFileSync(shPath, `#!/usr/bin/env bash\nexec node "${jsPath}" "$@"\n`);
    fs.chmodSync(shPath, 0o755);
  }
  return logPath;
}

/** Stub crag-anchor-mcp binary under <projectDir>/.venv so resolveAnchorMcpBinary finds it. */
function writeStubAnchorMcpBinary(projectDir) {
  const win = process.platform === 'win32';
  const dir = path.join(projectDir, '.venv', win ? 'Scripts' : 'bin');
  fs.mkdirSync(dir, { recursive: true });
  const p = path.join(dir, win ? 'crag-anchor-mcp.exe' : 'crag-anchor-mcp');
  fs.writeFileSync(p, ''); // presence-only stub — resolution never executes it
  return p;
}

function prependPath(dir) {
  return `${dir}${path.delimiter}${process.env.PATH || process.env.Path || ''}`;
}

// ── 1. Fresh project with .claude/ present ─────────────────────────────────

test('init: Claude Code detected — AGENTS.md written, all 3 hooks installed, summary names what happened', () => {
  const dir = mkProject({
    'package.json': PKG,
    '.claude/settings.json': '{}',
  });

  const r = runInit(dir);
  assert.strictEqual(r.rc, 0, `expected exit 0, got ${r.rc}\nstdout: ${r.stdout}\nstderr: ${r.stderr}`);

  assert.ok(fs.existsSync(path.join(dir, 'AGENTS.md')), 'AGENTS.md should be written');

  const settings = JSON.parse(fs.readFileSync(path.join(dir, '.claude', 'settings.json'), 'utf-8'));
  assert.ok(settings.hooks.SessionStart, 'SessionStart hook missing');
  assert.ok(settings.hooks.SessionEnd, 'SessionEnd hook missing');
  assert.ok(settings.hooks.UserPromptSubmit, 'UserPromptSubmit hook missing');
  assert.ok(settings.hooks.SessionStart[0].hooks[0].command.includes('session-start'));
  assert.ok(settings.hooks.SessionEnd[0].hooks[0].command.includes('session-end'));
  assert.ok(settings.hooks.UserPromptSubmit[0].hooks[0].command.includes('recall-inject'));

  // Summary names what happened — never silent about a step.
  assert.ok(r.stdout.includes('AGENTS.md'), r.stdout);
  assert.ok(r.stdout.includes('Hooks'), r.stdout);
  assert.ok(r.stdout.includes('MCP (crag)'), r.stdout);
  assert.ok(r.stdout.includes('Self-test'), r.stdout);
  assert.ok(r.stdout.includes('Claude Code'), 'should report Claude Code detected');
});

// ── 2. No harness present ───────────────────────────────────────────────────

test('init: no harness detected — AGENTS.md still written, hooks step reported skipped, nothing throws', () => {
  const dir = mkProject({ 'package.json': PKG });

  const r = runInit(dir);
  assert.strictEqual(r.rc, 0, `expected exit 0, got ${r.rc}\nstdout: ${r.stdout}\nstderr: ${r.stderr}`);

  assert.ok(fs.existsSync(path.join(dir, 'AGENTS.md')), 'AGENTS.md should be written even with no harness');
  // NOTE: analyze() itself may scaffold .claude/governance.md as the legacy
  // governance source for a project with no prior config — that's the
  // shared analyze+compile step's own behavior (identical to bare `crag`),
  // not init's harness wiring. Harness detection ran BEFORE analyze/compile
  // and correctly saw no .claude/ yet — asserted via the summary line below,
  // not via a post-hoc directory check.
  assert.ok(!fs.existsSync(path.join(dir, '.claude', 'settings.json')), 'no .claude/settings.json (hooks) should be created when Claude Code was never detected');

  assert.ok(r.stdout.includes('none detected'), r.stdout);
  assert.ok(/Hooks\s+.*skipped/.test(r.stdout), `hooks step should report skipped, got: ${r.stdout}`);
  assert.ok(/MCP \(crag\)\s+.*skipped/.test(r.stdout), `MCP step should report skipped, got: ${r.stdout}`);
});

// ── 3. Idempotency ──────────────────────────────────────────────────────────

test('init: running twice is a safe no-op — second run changes nothing on disk, reports already configured', () => {
  const dir = mkProject({
    'package.json': PKG,
    '.claude/settings.json': '{}',
  });

  const r1 = runInit(dir);
  assert.strictEqual(r1.rc, 0, `first run expected exit 0, got ${r1.rc}: ${r1.stderr}`);

  const agentsBefore = fs.readFileSync(path.join(dir, 'AGENTS.md'), 'utf-8');
  const settingsBefore = fs.readFileSync(path.join(dir, '.claude', 'settings.json'), 'utf-8');

  const r2 = runInit(dir);
  assert.strictEqual(r2.rc, 0, `second run expected exit 0, got ${r2.rc}: ${r2.stderr}`);

  const agentsAfter = fs.readFileSync(path.join(dir, 'AGENTS.md'), 'utf-8');
  const settingsAfter = fs.readFileSync(path.join(dir, '.claude', 'settings.json'), 'utf-8');

  assert.strictEqual(agentsAfter, agentsBefore, 'AGENTS.md must not change on a second run');
  assert.strictEqual(settingsAfter, settingsBefore, '.claude/settings.json must not change on a second run');

  assert.ok(/Hooks\s+.*already installed/.test(r2.stdout), `second run should report hooks already installed, got: ${r2.stdout}`);
});

// ── 4. MCP registration: real argv construction + already-exists handling ──

test('init: MCP registration constructs the exact `claude mcp add` argv via a fake claude on PATH', () => {
  const dir = mkProject({
    'package.json': PKG,
    '.claude/settings.json': '{}',
  });
  const binaryPath = writeStubAnchorMcpBinary(dir);

  const fakeDir = tmpdir('crag-init-fakeclaude-');
  const logPath = writeFakeClaude(fakeDir, 'success');

  const r = runInit(dir, { PATH: prependPath(fakeDir), Path: prependPath(fakeDir) });
  assert.strictEqual(r.rc, 0, `expected exit 0, got ${r.rc}\nstdout: ${r.stdout}\nstderr: ${r.stderr}`);

  const calls = fs.readFileSync(logPath, 'utf-8').trim().split('\n').map((l) => JSON.parse(l));
  assert.strictEqual(calls.length, 1, `expected exactly one claude invocation, got: ${JSON.stringify(calls)}`);
  const argv = calls[0];
  assert.deepStrictEqual(argv, ['mcp', 'add', '--scope', 'user', 'crag', binaryPath, '--env', `CRAG_ANCHOR_URL=${DEAD_URL}`]);

  assert.ok(/MCP \(crag\)\s+.*registered/.test(r.stdout), `summary should report MCP wired, got: ${r.stdout}`);
});

test('init: MCP "already exists" from claude is handled without failing the whole run', () => {
  const dir = mkProject({
    'package.json': PKG,
    '.claude/settings.json': '{}',
  });
  writeStubAnchorMcpBinary(dir);

  const fakeDir = tmpdir('crag-init-fakeclaude-exists-');
  writeFakeClaude(fakeDir, 'exists');

  const r = runInit(dir, { PATH: prependPath(fakeDir), Path: prependPath(fakeDir) });
  assert.strictEqual(r.rc, 0, `expected exit 0 even when claude reports already-exists, got ${r.rc}\nstdout: ${r.stdout}\nstderr: ${r.stderr}`);
  assert.ok(/MCP \(crag\)\s+.*already registered/.test(r.stdout), `summary should report already registered, got: ${r.stdout}`);
});

// Regression (2026-08-26 adversarial verification): a repo path containing
// `%SOMENAME%` was silently registered as a DIFFERENT, wrong path under
// `claude mcp add`, with `crag init` printing success — cmd.exe expands
// %VAR% as a pass separate from and prior to quote-parsing, so no amount of
// `"`-quoting protects an interpolated argument from it. With an
// attacker-controlled env var of that name this was arbitrary command
// execution, not just a wrong path. Windows-only: the vulnerable code path
// (a hand-quoted command string through cmd.exe) only exists on win32 —
// POSIX uses execFileSync with a real argv array, never a shell.
if (process.platform === 'win32') {
  test('init: a `%`-containing project path refuses MCP registration instead of silently registering the wrong one', () => {
    const base = tmpdir('crag-init-pct-');
    const dir = path.join(base, 'pct %USERNAME% dir');
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, 'package.json'), PKG);
    fs.mkdirSync(path.join(dir, '.claude'), { recursive: true });
    fs.writeFileSync(path.join(dir, '.claude', 'settings.json'), '{}');
    writeStubAnchorMcpBinary(dir);

    const fakeDir = tmpdir('crag-init-fakeclaude-pct-');
    const logPath = writeFakeClaude(fakeDir, 'success');

    const r = runInit(dir, { PATH: prependPath(fakeDir), Path: prependPath(fakeDir) });
    assert.strictEqual(r.rc, 0, `a refused MCP registration must not abort init, got rc=${r.rc}\nstdout: ${r.stdout}`);
    assert.ok(!fs.existsSync(logPath), 'claude must never be invoked with an unsafe % argument');
    assert.ok(/MCP \(crag\)/.test(r.stdout) && !/registered/.test(r.stdout.match(/MCP \(crag\).*/)[0]),
      `summary must not report MCP as registered, got: ${r.stdout}`);
  });
}

// ── unit: registerClaudeMcp / isCommandNotFound ─────────────────────────────

test('registerClaudeMcp: reports skipped with a reason when no crag-anchor-mcp binary is resolvable', () => {
  const { registerClaudeMcp } = require('../src/commands/init');
  const dir = tmpdir('crag-init-nobinary-');
  const res = registerClaudeMcp(dir);
  assert.strictEqual(res.status, 'skipped');
  assert.ok(/crag-anchor-mcp binary not found/.test(res.reason), res.reason);
});

test('isCommandNotFound: recognizes ENOENT and shell "not recognized" text', () => {
  const { isCommandNotFound } = require('../src/commands/init');
  assert.strictEqual(isCommandNotFound({ code: 'ENOENT' }), true);
  assert.strictEqual(isCommandNotFound({ stderr: "'claude' is not recognized as an internal or external command" }), true);
  assert.strictEqual(isCommandNotFound({ stderr: 'bash: claude: command not found' }), true);
  assert.strictEqual(isCommandNotFound({ stderr: 'some other error' }), false);
});
