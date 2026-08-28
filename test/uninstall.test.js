'use strict';

/**
 * `crag uninstall` — the exact inverse of crag init's machine-level setup.
 * Mirrors test/init.test.js's fixture style: a real subprocess spawn against
 * a FAKE_HOME so these tests never touch the real machine's
 * ~/.claude/settings.json or its real `claude mcp` registrations.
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
    console.log(`  \x1b[31m\u2717\x1b[0m ${name}`);
    console.log(`    ${err.message}`);
    process.exitCode = 1;
  }
}

const CRAG_BIN = path.join(__dirname, '..', 'bin', 'crag.js');

const TMP_DIRS = [];
function tmpdir(prefix) {
  const d = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  TMP_DIRS.push(d);
  return d;
}

function writeFakeClaude(dir, mode) {
  fs.mkdirSync(dir, { recursive: true });
  const logPath = path.join(dir, 'calls.jsonl');
  const jsPath = path.join(dir, 'fake-claude.js');
  // mode 'ok'      — really removes the registry entry (mirrors real `claude`)
  // mode 'absent'  — errors as if crag was never registered
  // mode 'wrapper' — reproduces the exact bug that motivated verify-after-write:
  //                  exit 0, print a banner, but never touch the registry at
  //                  all — an operator's own PATH-shadowing launcher script.
  fs.writeFileSync(jsPath, [
    "const fs = require('fs');",
    "const os = require('os');",
    "const path = require('path');",
    'const argv = process.argv.slice(2);',
    `fs.appendFileSync(${JSON.stringify(logPath)}, JSON.stringify(argv) + '\\n');`,
    `if (${JSON.stringify(mode)} === 'wrapper') {`,
    "  process.stdout.write('Claude Code Launcher\\n1) Custom\\n2) Stock\\nStarting stock Claude Code...\\n');",
    '  process.exit(0);',
    '}',
    `if (${JSON.stringify(mode)} === 'absent') {`,
    "  process.stderr.write('No MCP server found with name: crag\\n');",
    '  process.exit(1);',
    '}',
    "const registryPath = path.join(os.homedir(), '.claude.json');",
    'function readRegistry() { try { return JSON.parse(fs.readFileSync(registryPath, "utf-8")); } catch { return {}; } }',
    "if (argv[0] === 'mcp' && argv[1] === 'remove' && argv.includes('crag')) {",
    '  const r = readRegistry();',
    '  if (r.mcpServers) delete r.mcpServers.crag;',
    '  fs.writeFileSync(registryPath, JSON.stringify(r, null, 2));',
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

// Matches test/init.test.js's own pattern exactly: set BOTH PATH and Path to
// the same value, since Windows env blocks are case-insensitive but JS
// object keys are not, and which casing is already present depends on
// whether the parent process is native Windows or a POSIX shell (git-bash).
function prependPath(dir) {
  const merged = `${dir}${path.delimiter}${process.env.PATH || process.env.Path || ''}`;
  return { PATH: merged, Path: merged };
}

function runUninstall(cwd, home, extraEnv = {}) {
  const r = spawnSync(process.execPath, [CRAG_BIN, 'uninstall', ...(extraEnv._args || [])], {
    encoding: 'utf-8',
    timeout: 30000,
    cwd,
    env: {
      ...process.env,
      CRAG_NO_UPDATE_CHECK: '1',
      NO_COLOR: '1',
      HOME: home,
      USERPROFILE: home,
      ...extraEnv,
    },
  });
  return {
    rc: r.status ?? (r.error ? 1 : 0),
    stdout: (r.stdout || '').toString(),
    stderr: (r.stderr || '').toString(),
  };
}

test('uninstall: removes previously-installed global hooks, leaves unrelated settings.json keys untouched', () => {
  const home = tmpdir('crag-uninstall-fakehome-');
  const cwd = tmpdir('crag-uninstall-cwd-');
  const claudeDir = path.join(home, '.claude');
  fs.mkdirSync(claudeDir, { recursive: true });
  const settingsPath = path.join(claudeDir, 'settings.json');
  fs.writeFileSync(settingsPath, JSON.stringify({
    env: { SOME_VAR: '1' },
    hooks: {
      SessionStart: [{ hooks: [{ type: 'command', command: 'crag session-start --hook' }] }],
      SessionEnd: [{ hooks: [{ type: 'command', command: 'crag session-end --hook' }] }],
      UserPromptSubmit: [{ hooks: [{ type: 'command', command: 'crag recall-inject --hook' }] }],
      Stop: [{ hooks: [{ type: 'command', command: 'some-other-tool.sh' }] }],
    },
  }, null, 2));

  // A real registration to remove — unregisterClaudeMcp now verifies
  // against this file directly rather than trusting the command's exit
  // code (2026-08-28 finding: a PATH-shadowing `claude` wrapper can exit 0
  // without running the subcommand at all).
  fs.writeFileSync(path.join(home, '.claude.json'), JSON.stringify({
    mcpServers: { crag: { command: 'D:/playground/crag/.venv/Scripts/crag-anchor-mcp.exe', args: [], env: {} } },
  }));

  const claudeBinDir = path.join(home, 'fakebin');
  writeFakeClaude(claudeBinDir, 'ok');

  const r = runUninstall(cwd, home, prependPath(claudeBinDir));
  assert.strictEqual(r.rc, 0, `expected exit 0, got ${r.rc}\nstdout: ${r.stdout}\nstderr: ${r.stderr}`);

  const after = JSON.parse(fs.readFileSync(settingsPath, 'utf-8'));
  assert.strictEqual(after.hooks.SessionStart, undefined, 'crag SessionStart removed');
  assert.strictEqual(after.hooks.SessionEnd, undefined, 'crag SessionEnd removed');
  assert.strictEqual(after.hooks.UserPromptSubmit, undefined, 'crag UserPromptSubmit removed');
  assert.ok(after.hooks.Stop, 'unrelated Stop hook preserved');
  assert.strictEqual(after.env.SOME_VAR, '1', 'unrelated env key untouched');

  assert.ok(r.stdout.includes('Hooks'), r.stdout);
  assert.ok(/MCP\s+.*unregistered/.test(r.stdout), r.stdout);

  const mcpLog = fs.readFileSync(path.join(claudeBinDir, 'calls.jsonl'), 'utf-8').trim().split('\n');
  const lastCall = JSON.parse(mcpLog[mcpLog.length - 1]);
  assert.deepStrictEqual(lastCall, ['mcp', 'remove', '--scope', 'user', 'crag']);

  // The actual point: the registry no longer has crag, not just that a
  // command ran and exited 0.
  const registry = JSON.parse(fs.readFileSync(path.join(home, '.claude.json'), 'utf-8'));
  assert.strictEqual(registry.mcpServers.crag, undefined, 'crag actually removed from ~/.claude.json');
});

test('uninstall: REGRESSION — a `claude` PATH wrapper that exits 0 without running the subcommand is caught, not reported as success', () => {
  // Reproduces the exact bug found during verification (2026-08-28): the
  // operator's own `claude` launcher on PATH injects flags before the
  // subcommand, so `claude mcp remove ...` starts the REPL instead and
  // exits 0 — old code took that exit code as proof the registration was
  // gone. unregisterClaudeMcp must now catch this by checking the actual
  // registry file, not the exit code.
  const home = tmpdir('crag-uninstall-wrapper-home-');
  const cwd = tmpdir('crag-uninstall-wrapper-cwd-');
  fs.writeFileSync(path.join(home, '.claude.json'), JSON.stringify({
    mcpServers: { crag: { command: 'D:/playground/crag/.venv/Scripts/crag-anchor-mcp.exe', args: [], env: {} } },
  }));
  const claudeBinDir = path.join(home, 'fakebin');
  writeFakeClaude(claudeBinDir, 'wrapper');

  const r = runUninstall(cwd, home, prependPath(claudeBinDir));
  assert.strictEqual(r.rc, 0, `uninstall itself should not hard-crash, got ${r.rc}`);
  assert.ok(/MCP\s+.*still registered/.test(r.stdout), `should name the still-registered problem, not claim success, got: ${r.stdout}`);
  assert.ok(!/unregistered/.test(r.stdout.match(/MCP\s+.*/)[0]), `must not claim "unregistered" when it wasn't, got: ${r.stdout}`);

  const registry = JSON.parse(fs.readFileSync(path.join(home, '.claude.json'), 'utf-8'));
  assert.ok(registry.mcpServers.crag, 'crag is genuinely still registered (the wrapper never ran the real subcommand)');
});

// REGRESSION (re-verification 2026-08-28): a ~/.claude.json that has NEVER
// existed must report "absent, nothing to remove" — not the same "failed,
// can't verify" message as a CORRUPT file. Folding both into "unknown" made
// a genuinely clean machine (the exact case `crag uninstall` most needs to
// handle gracefully) print a scary red failure on its very first run.
test('uninstall: ~/.claude.json has NEVER existed — reported as absent (not "failed, can\'t verify"), claude never even invoked', () => {
  const home = tmpdir('crag-uninstall-never-registered-');
  const cwd = tmpdir('crag-uninstall-never-registered-cwd-');
  const claudeBinDir = path.join(home, 'fakebin');
  // mode 'wrapper' would make ANY invocation an automatic false-success —
  // using it here proves claude is never even called for the pre-check.
  writeFakeClaude(claudeBinDir, 'wrapper');

  assert.ok(!fs.existsSync(path.join(home, '.claude.json')), 'sanity: genuinely absent, not just empty');

  const r = runUninstall(cwd, home, prependPath(claudeBinDir));
  assert.strictEqual(r.rc, 0, r.stderr);
  assert.ok(/MCP\s+.*not registered.*nothing to remove/.test(r.stdout), `should report absent cleanly, got: ${r.stdout}`);
  assert.ok(!/failed/i.test(r.stdout.match(/MCP\s+.*/)[0]), `must not report "failed" for a machine that was simply never configured, got: ${r.stdout}`);
  assert.ok(!fs.existsSync(path.join(claudeBinDir, 'calls.jsonl')), 'claude should never be invoked when the registry already confirms absence');
});

test('uninstall: nothing installed — reports missing/absent gracefully, exit 0, never throws', () => {
  const home = tmpdir('crag-uninstall-empty-home-');
  const cwd = tmpdir('crag-uninstall-empty-cwd-');
  const claudeBinDir = path.join(home, 'fakebin');
  writeFakeClaude(claudeBinDir, 'absent');

  const r = runUninstall(cwd, home, prependPath(claudeBinDir));
  assert.strictEqual(r.rc, 0, `expected exit 0 even with nothing installed, got ${r.rc}\nstdout: ${r.stdout}\nstderr: ${r.stderr}`);
  assert.ok(r.stdout.includes('not found') || r.stdout.includes('nothing to remove'), r.stdout);
});

test('uninstall: claude CLI missing entirely — MCP step reports skipped, hooks step still runs, exit 0', () => {
  const home = tmpdir('crag-uninstall-noclaude-home-');
  const cwd = tmpdir('crag-uninstall-noclaude-cwd-');
  fs.mkdirSync(path.join(home, '.claude'), { recursive: true });
  fs.writeFileSync(path.join(home, '.claude', 'settings.json'), JSON.stringify({
    hooks: { SessionStart: [{ hooks: [{ type: 'command', command: 'crag session-start --hook' }] }] },
  }));

  // No fake claude on PATH at all for this one.
  const r = runUninstall(cwd, home);
  assert.strictEqual(r.rc, 0, `expected exit 0, got ${r.rc}\nstdout: ${r.stdout}\nstderr: ${r.stderr}`);
  assert.ok(r.stdout.includes('Hooks'), r.stdout);

  const after = JSON.parse(fs.readFileSync(path.join(home, '.claude', 'settings.json'), 'utf-8'));
  // Only entry in the fixture was SessionStart, so removing it empties the
  // event array and (by design) the whole `hooks` key gets dropped.
  assert.ok(!after.hooks || after.hooks.SessionStart === undefined, 'hooks still removed even when MCP step is skipped');
});

test('uninstall: project content (AGENTS.md) is never touched', () => {
  const home = tmpdir('crag-uninstall-project-home-');
  const cwd = tmpdir('crag-uninstall-project-cwd-');
  fs.writeFileSync(path.join(cwd, 'AGENTS.md'), '# project rules\n');
  const claudeBinDir = path.join(home, 'fakebin');
  writeFakeClaude(claudeBinDir, 'absent');

  const before = fs.readFileSync(path.join(cwd, 'AGENTS.md'), 'utf-8');
  const r = runUninstall(cwd, home, prependPath(claudeBinDir));
  assert.strictEqual(r.rc, 0, r.stderr);
  const after = fs.readFileSync(path.join(cwd, 'AGENTS.md'), 'utf-8');
  assert.strictEqual(after, before, 'AGENTS.md must be byte-identical after uninstall');
});

process.on('exit', () => {
  for (const d of TMP_DIRS) { try { fs.rmSync(d, { recursive: true, force: true }); } catch { /* ignore */ } }
});

console.log('\ncommands/uninstall.js (crag uninstall)');
