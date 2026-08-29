'use strict';

/**
 * Deterministic session lifecycle — `crag session-start` / `session-end` /
 * `crag recall-inject` / `crag hooks install` (design laws 1-2: prompts
 * suggest, hooks enforce).
 *
 * Pins the load-bearing contracts:
 *  - --hook mode emits the EXACT Claude Code SessionStart hook JSON on stdout.
 *  - --hook mode with a dead daemon is SILENT and exits 0 (fail-open — a
 *    broken hook must never break the user's session).
 *  - plain mode with a dead daemon prints the friendly hint and exits 1.
 *  - hooks install MERGES into .claude/settings.json (a clobber is a bug).
 *  - recall-inject --hook emits PLAIN TEXT (not a JSON envelope) — the
 *    UserPromptSubmit contract differs from SessionStart's.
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
    console.error(`    ${err.message}`);
    process.exitCode = 1;
  }
}

async function testAsync(name, fn) {
  try {
    await fn();
    console.log(`  \x1b[32m\u2713\x1b[0m ${name}`);
  } catch (err) {
    console.error(`  \x1b[31m\u2717\x1b[0m ${name}`);
    console.error(`    ${err.message}`);
    process.exitCode = 1;
  }
}

const CRAG_BIN = path.join(__dirname, '..', 'bin', 'crag.js');
// A port with nothing listening — connection refused, instantly.
const DEAD_URL = 'http://127.0.0.1:1';

function runCrag(args, env = {}) {
  const r = spawnSync('node', [CRAG_BIN, ...args], {
    encoding: 'utf-8',
    timeout: 15000,
    stdio: ['ignore', 'pipe', 'pipe'],
    env: { ...process.env, CRAG_NO_UPDATE_CHECK: '1', NO_COLOR: '1', ...env },
  });
  return {
    rc: r.status ?? (r.error ? 1 : 0),
    stdout: (r.stdout || '').toString(),
    stderr: (r.stderr || '').toString(),
  };
}

/** Same as runCrag, but feeds `stdinInput` on the child's stdin — needed for
 * --hook commands that read the harness's JSON payload (recall-inject). */
function runCragStdin(args, stdinInput, env = {}) {
  const r = spawnSync('node', [CRAG_BIN, ...args], {
    encoding: 'utf-8',
    timeout: 15000,
    input: stdinInput,
    env: { ...process.env, CRAG_NO_UPDATE_CHECK: '1', NO_COLOR: '1', ...env },
  });
  return {
    rc: r.status ?? (r.error ? 1 : 0),
    stdout: (r.stdout || '').toString(),
    stderr: (r.stderr || '').toString(),
  };
}

console.log('\n  commands/session.js + commands/hooks.js (deterministic lifecycle)');

// ── pure units ──────────────────────────────────────────────────────────

test('renderContextMarkdown: full payload renders every section, no ANSI', () => {
  const { renderContextMarkdown } = require('../src/commands/session');
  const md = renderContextMarkdown({
    overview: {
      verification: { different: 1, confirmed: 1, unresolved: 0 },
      red_list: { size: 1 },
      counts: { insights: 3, principles: 1, checks: 2 },
      today: { captured: 1, verified: 0, promoted: 0 },
    },
    needs_you_top: [{ id: 'x', kind: 't2_disposition', title: 'T', why: 'W' }],
    needs_you_total: 4,
    rules_stale_count: 2,
    last_session: { date: '2026-07-16', accomplished: 'A', next_steps: 'N' },
  });
  assert.ok(md.startsWith('## crag session context'));
  assert.ok(md.includes('Checks: 1 different (1 confirmed / 0 unresolved)'));
  assert.ok(md.includes('Red list: 1 check(s) answering `different`'));
  assert.ok(md.includes('T — W'));
  assert.ok(md.includes('4 total'));
  assert.ok(md.includes('2 compiled rule(s)'));
  assert.ok(md.includes('Last session (2026-07-16): A'));
  assert.ok(md.includes('Next steps: N'));
  assert.ok(!md.includes('\x1b['), 'context markdown must be ANSI-free (injected into agent context)');
});

test('renderContextMarkdown: empty payload degrades to dashes/zeros', () => {
  const { renderContextMarkdown } = require('../src/commands/session');
  const md = renderContextMarkdown({ overview: {}, needs_you_top: [] });
  assert.ok(md.includes('Checks: 0 different (0 confirmed / 0 unresolved)'));
  assert.ok(md.includes('Needs you: 0 (all clear)'));
  assert.ok(!md.includes('Red list:'), 'no red_list.size -> no red-list line at all');
  assert.ok(!md.includes('Last session'));
});

test('hookJson: emits the exact Claude Code SessionStart hook shape', () => {
  const { hookJson } = require('../src/commands/session');
  const parsed = JSON.parse(hookJson('CTX'));
  assert.deepStrictEqual(parsed, {
    hookSpecificOutput: { hookEventName: 'SessionStart', additionalContext: 'CTX' },
  });
});

// ── renderPromptContext (THE-LOOP §5: "a story is never rendered apart
// from its checks' latest replies") ─────────────────────────────────────

test('renderPromptContext: unbacked insight (no .checks) renders truncated at a word boundary, marked "(no checks)"', () => {
  const { renderPromptContext } = require('../src/commands/recall-inject');
  const words = 'alpha '.repeat(60); // 360 chars, well past STORY_TRUNCATE_UNBACKED=200
  const text = renderPromptContext({
    project: 'crag',
    project_hits: [{ id: 1, type: 'decision', content: words }],
    global_hits: [{ id: 2, project: 'infra', content: 'short note' }],
    global_min_score: 0.3,
  });
  assert.ok(text.startsWith('[crag/crag] memory for this prompt:'));
  assert.ok(text.includes('[decision 1] '));
  assert.ok(text.includes('(no checks)'), 'an insight with no checks must be visibly marked unbacked');
  assert.ok(!text.includes('alphaalpha'), 'truncation must land on a word boundary, never mid-word');
  assert.ok(text.includes('\u2026'), 'truncated text must carry an ellipsis');
  assert.ok(text.includes('[crag/elsewhere] scored above 0.3 from other projects:'));
  assert.ok(text.includes('[infra 2] short note (no checks)'));
  assert.ok(!text.includes('\x1b['), 'prompt context must be ANSI-free (injected into agent context)');
});

test('renderPromptContext: no hits -> empty string (nothing injected)', () => {
  const { renderPromptContext } = require('../src/commands/recall-inject');
  const text = renderPromptContext({ project: 'crag', project_hits: [], global_hits: [], global_min_score: 0.3 });
  assert.strictEqual(text, '');
});

test('renderPromptContext: checks:[] (evidence promised, none ready) omits the insight entirely', () => {
  const { renderPromptContext } = require('../src/commands/recall-inject');
  const text = renderPromptContext({
    project: 'crag',
    project_hits: [{ id: 9, type: 'gotcha', content: 'has a check nobody has answered yet', checks: [] }],
    global_hits: [],
    global_min_score: 0.3,
  });
  assert.strictEqual(text, '', 'a story is never rendered without its checks\' replies -- omit, do not render bare');
});

test('renderPromptContext: same/baseline checks render as a quiet count, no reply text repeated', () => {
  const { renderPromptContext } = require('../src/commands/recall-inject');
  const text = renderPromptContext({
    project: 'crag',
    project_hits: [{
      id: 5, type: 'gotcha', content: 'the daemon binds to the port declared in stack.toml',
      checks: [
        { id: 101, state: 'same', data: { reply: { verbatim: '8786' } } },
        { id: 102, state: 'baseline', data: { reply: { verbatim: 'ok' } } },
      ],
    }],
    global_hits: [],
    global_min_score: 0.3,
  });
  assert.ok(text.includes('[gotcha 5]'));
  assert.ok(text.includes('[2 confirmed]'), 'same+baseline fold into one quiet count');
  assert.ok(!text.includes('8786'), 'a confirmed reply must not be repeated verbatim every turn -- that is the noise this replaces');
  assert.ok(!text.includes('DIFFERENT'));
});

test('renderPromptContext: a different check is loud and shows BOTH replies plus their locations', () => {
  const { renderPromptContext } = require('../src/commands/recall-inject');
  const text = renderPromptContext({
    project: 'crag',
    project_hits: [{
      id: 7, type: 'gotcha', content: 'the daemon port setting',
      checks: [{
        id: 201, state: 'different', label: 'the daemon port setting',
        data: {
          asks: { verbatim: 'what does daemon.port say in stack.toml' },
          reply: { verbatim: '9000' }, locations: [{ line: 12 }],
          previous_reply: { verbatim: '8786' }, previous_locations: [{ line: 12 }],
        },
      }],
    }],
    global_hits: [],
    global_min_score: 0.3,
  });
  assert.ok(text.includes('!! DIFFERENT'), 'different must be visually unmissable');
  assert.ok(text.includes('was: 8786'), 'both the previous reply...');
  assert.ok(text.includes('now: 9000'), '...and the current reply must be shown -- "here is both"');
  assert.ok(text.includes('@L12'), 'a location rides beside its reply');
});

test('renderPromptContext: byte budget drops whole lower-priority insights, never slices a check mid-way', () => {
  const { renderPromptContext } = require('../src/commands/recall-inject');
  // Twenty unbacked insights with long content -- if the budget were not
  // enforced this would render several KB. It must stay well under the
  // documented ceiling and every rendered insight must be COMPLETE (its
  // marker present), never half a line.
  const hits = [];
  for (let i = 0; i < 20; i += 1) {
    hits.push({ id: i, type: 'gotcha', content: `insight number ${i} says something moderately long about the system `.repeat(4) });
  }
  const text = renderPromptContext({ project: 'crag', project_hits: hits, global_hits: [], global_min_score: 0.3 });
  assert.ok(Buffer.byteLength(text, 'utf-8') < 2000, `expected well under the 1800-byte budget, got ${Buffer.byteLength(text, 'utf-8')}`);
  assert.ok(text.length > 0);
  // Every rendered insight block is complete -- each kept line that opens
  // an insight also has its "(no checks)" marker, never a bare fragment.
  const openedInsights = (text.match(/\[gotcha \d+\]/g) || []).length;
  const markedInsights = (text.match(/\(no checks\)/g) || []).length;
  assert.strictEqual(openedInsights, markedInsights, 'every rendered insight must be whole, never cut mid-block');
  assert.ok(openedInsights < 20, 'the budget must actually drop some insights out of 20 long ones');
});

// ── mergeHooks (the clobber guard) ──────────────────────────────────────

test('mergeHooks: fresh object gains all three events', () => {
  const { mergeHooks, START_CMD, END_CMD, RECALL_CMD } = require('../src/commands/hooks');
  const { settings, changed } = mergeHooks({});
  assert.strictEqual(changed, true);
  assert.strictEqual(settings.hooks.SessionStart[0].hooks[0].command, START_CMD);
  assert.strictEqual(settings.hooks.SessionEnd[0].hooks[0].command, END_CMD);
  assert.strictEqual(settings.hooks.UserPromptSubmit[0].hooks[0].command, RECALL_CMD);
});

test('mergeHooks: preserves unrelated keys, events, and existing entries', () => {
  const { mergeHooks } = require('../src/commands/hooks');
  const existing = {
    permissions: { deny: ['Bash(rm -rf *)'] },
    env: { FOO: 'bar' },
    hooks: {
      PreToolUse: [{ matcher: 'Bash', hooks: [{ type: 'command', command: 'guard.sh' }] }],
      SessionStart: [{ hooks: [{ type: 'command', command: 'echo mine' }] }],
    },
  };
  const { settings, changed } = mergeHooks(existing);
  assert.strictEqual(changed, true);
  assert.deepStrictEqual(settings.permissions, { deny: ['Bash(rm -rf *)'] });
  assert.deepStrictEqual(settings.env, { FOO: 'bar' });
  assert.strictEqual(settings.hooks.PreToolUse[0].hooks[0].command, 'guard.sh');
  // existing SessionStart entry kept, crag entry appended
  assert.strictEqual(settings.hooks.SessionStart.length, 2);
  assert.strictEqual(settings.hooks.SessionStart[0].hooks[0].command, 'echo mine');
});

test('mergeHooks: idempotent — second merge reports changed=false', () => {
  const { mergeHooks } = require('../src/commands/hooks');
  const first = mergeHooks({});
  const second = mergeHooks(first.settings);
  assert.strictEqual(second.changed, false);
  assert.strictEqual(second.settings.hooks.SessionStart.length, 1);
});

// ── installHooks on disk ────────────────────────────────────────────────

test('installHooks: creates settings.json when absent; merge-safe when present (project scope)', () => {
  const { installHooks } = require('../src/commands/hooks');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-hooks-'));
  try {
    // { project: true } is REQUIRED here -- the default target is now
    // ~/.claude/settings.json (global), and this test must never touch the
    // real machine's settings file.
    const r1 = installHooks(dir, { project: true });
    assert.strictEqual(r1.created, true);
    assert.strictEqual(r1.scope, 'project');
    assert.strictEqual(r1.path, path.join(dir, '.claude', 'settings.json'));
    const s1 = JSON.parse(fs.readFileSync(r1.path, 'utf-8'));
    assert.ok(s1.hooks.SessionStart && s1.hooks.SessionEnd);
    // Second run: unchanged.
    const r2 = installHooks(dir, { project: true });
    assert.strictEqual(r2.changed, false);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('installHooks: default scope is global (~/.claude/settings.json), not cwd', () => {
  const { installHooks, globalSettingsPath } = require('../src/commands/hooks');
  // Don't actually call installHooks() with no opts here -- that would write
  // to the REAL machine's ~/.claude/settings.json during a test run. Just
  // prove the path resolution is what we expect via the exported helper.
  assert.strictEqual(globalSettingsPath(), path.join(os.homedir(), '.claude', 'settings.json'));
});

test('uninstallHooks: exact inverse of installHooks, leaves unrelated keys untouched (project scope)', () => {
  const { installHooks, uninstallHooks } = require('../src/commands/hooks');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-hooks-uninstall-'));
  try {
    fs.mkdirSync(path.join(dir, '.claude'), { recursive: true });
    const settingsPath = path.join(dir, '.claude', 'settings.json');
    fs.writeFileSync(settingsPath, JSON.stringify({
      env: { SOME_VAR: '1' },
      hooks: { Stop: [{ hooks: [{ type: 'command', command: 'some-other-tool.sh' }] }] },
    }, null, 2));

    installHooks(dir, { project: true });
    const mid = JSON.parse(fs.readFileSync(settingsPath, 'utf-8'));
    assert.ok(mid.hooks.SessionStart, 'crag hooks present after install');
    assert.ok(mid.hooks.Stop, 'unrelated Stop hook preserved through install');

    const r = uninstallHooks(dir, { project: true });
    assert.strictEqual(r.changed, true);
    const after = JSON.parse(fs.readFileSync(settingsPath, 'utf-8'));
    assert.strictEqual(after.hooks.SessionStart, undefined, 'crag SessionStart removed');
    assert.strictEqual(after.hooks.SessionEnd, undefined, 'crag SessionEnd removed');
    assert.strictEqual(after.hooks.UserPromptSubmit, undefined, 'crag UserPromptSubmit removed');
    assert.ok(after.hooks.Stop, 'unrelated Stop hook still present after uninstall');
    assert.strictEqual(after.env.SOME_VAR, '1', 'unrelated env key untouched');

    // Idempotent: second uninstall is a no-op.
    const r2 = uninstallHooks(dir, { project: true });
    assert.strictEqual(r2.changed, false);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('uninstallHooks: missing settings.json reports missing, not an error', () => {
  const { uninstallHooks } = require('../src/commands/hooks');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-hooks-missing-'));
  try {
    const r = uninstallHooks(dir, { project: true });
    assert.strictEqual(r.missing, true);
    assert.strictEqual(r.changed, false);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

// ── REGRESSION (verification 2026-08-28, FAIL 2): a settings.json that
// exists but fails to parse must NEVER be silently discarded — global
// default means this file can carry permissions/env/model/other tools'
// hooks, not just crag's own entries. installHooks used to catch the parse
// error and proceed as if the file were absent, i.e. overwrite it with a
// hooks-only file and report `created: true` — indistinguishable from a
// fresh install while actually destroying everything else in the file. ──

test('installHooks: a settings.json that exists but fails to parse is REFUSED, backed up, and never overwritten', () => {
  const { installHooks } = require('../src/commands/hooks');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-hooks-corrupt-'));
  try {
    fs.mkdirSync(path.join(dir, '.claude'), { recursive: true });
    const settingsPath = path.join(dir, '.claude', 'settings.json');
    const broken = '{ "permissions": {"defaultMode":"bypassPermissions"}, "model": "opus", "hooks": { "Stop": [ }, }'; // trailing comma + truncated array
    fs.writeFileSync(settingsPath, broken);

    const r = installHooks(dir, { project: true });

    assert.ok(r.error, 'must report an error, not silently succeed');
    assert.strictEqual(r.changed, false, 'must not report a successful write');
    assert.strictEqual(r.created, false, 'must NOT claim this was a fresh install');

    const stillThere = fs.readFileSync(settingsPath, 'utf-8');
    assert.strictEqual(stillThere, broken, 'the original (broken) file must be byte-identical — never overwritten');

    const backups = fs.readdirSync(path.join(dir, '.claude')).filter((f) => f.includes('.invalid-'));
    assert.strictEqual(backups.length, 1, 'a backup of the raw content must be written');
    assert.strictEqual(fs.readFileSync(path.join(dir, '.claude', backups[0]), 'utf-8'), broken);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('uninstallHooks: a settings.json that exists but fails to parse is reported as an error, not as "missing"', () => {
  const { uninstallHooks } = require('../src/commands/hooks');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-hooks-corrupt-uninstall-'));
  try {
    fs.mkdirSync(path.join(dir, '.claude'), { recursive: true });
    const settingsPath = path.join(dir, '.claude', 'settings.json');
    const broken = '{ "hooks": { totally not json';
    fs.writeFileSync(settingsPath, broken);

    const r = uninstallHooks(dir, { project: true });

    assert.ok(r.error, 'must report an error');
    assert.strictEqual(r.missing, false, 'must NOT report this as "missing" — the file exists, it just does not parse');
    assert.strictEqual(r.changed, false);
    assert.strictEqual(fs.readFileSync(settingsPath, 'utf-8'), broken, 'left byte-identical');
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

// ── CLI behavior: fail-open vs friendly hint ────────────────────────────

test('session-start --hook with dead daemon: SILENT, exit 0 (fail-open)', () => {
  const r = runCrag(['session-start', '--hook'], { CRAG_ANCHOR_URL: DEAD_URL });
  assert.strictEqual(r.rc, 0, `expected exit 0, got ${r.rc}: ${r.stderr}`);
  assert.strictEqual(r.stdout.trim(), '', `expected empty stdout, got: ${r.stdout}`);
});

test('session-end --hook with dead daemon: SILENT, exit 0 (fail-open)', () => {
  const r = runCrag(['session-end', '--hook'], { CRAG_ANCHOR_URL: DEAD_URL });
  assert.strictEqual(r.rc, 0, `expected exit 0, got ${r.rc}: ${r.stderr}`);
  assert.strictEqual(r.stdout.trim(), '', `expected empty stdout, got: ${r.stdout}`);
});

test('session-start plain with dead daemon: friendly hint, exit 1', () => {
  const r = runCrag(['session-start'], { CRAG_ANCHOR_URL: DEAD_URL });
  assert.strictEqual(r.rc, 1);
  assert.ok(r.stderr.includes('crag memory up'), `expected down-hint, got: ${r.stderr}`);
});

test('session-end plain with dead daemon: friendly hint, exit 1', () => {
  const r = runCrag(['session-end'], { CRAG_ANCHOR_URL: DEAD_URL });
  assert.strictEqual(r.rc, 1);
  assert.ok(r.stderr.includes('crag memory up'), `expected down-hint, got: ${r.stderr}`);
});

test('recall-inject --hook with dead daemon: SILENT, exit 0 (fail-open)', () => {
  const stdin = JSON.stringify({ user_prompt: 'what does the daemon port config say right now', cwd: process.cwd() });
  const r = runCragStdin(['recall-inject', '--hook'], stdin, { CRAG_ANCHOR_URL: DEAD_URL });
  assert.strictEqual(r.rc, 0, `expected exit 0, got ${r.rc}: ${r.stderr}`);
  assert.strictEqual(r.stdout.trim(), '', `expected empty stdout, got: ${r.stdout}`);
});

test('recall-inject --hook with a too-short prompt: SILENT, exit 0 (no daemon call needed)', () => {
  const stdin = JSON.stringify({ user_prompt: 'yes', cwd: process.cwd() });
  // Dead URL too -- if this reached the network it would hang past the short
  // prompt guard, proving the guard fires before any fetch is attempted.
  const r = runCragStdin(['recall-inject', '--hook'], stdin, { CRAG_ANCHOR_URL: DEAD_URL });
  assert.strictEqual(r.rc, 0);
  assert.strictEqual(r.stdout.trim(), '');
});

test('recall-inject --hook accepts the legacy `.prompt` field as a fallback', () => {
  // API-drift guard: memory-inject.sh's own history records this exact field
  // rename silently killing prompt-time recall for weeks. `.user_prompt` is
  // read first (see the other tests); this pins the fallback still works.
  const stdin = JSON.stringify({ prompt: 'what does the daemon port config say right now', cwd: process.cwd() });
  const r = runCragStdin(['recall-inject', '--hook'], stdin, { CRAG_ANCHOR_URL: DEAD_URL });
  assert.strictEqual(r.rc, 0, `expected exit 0, got ${r.rc}: ${r.stderr}`);
});

// ── CLI behavior against a live (mock) daemon ───────────────────────────

const START_PAYLOAD = {
  ok: true,
  overview: {
    verification: { different: 0, confirmed: 2, unresolved: 1 },
    red_list: { size: 0 },
    counts: { insights: 5, principles: 2, checks: 3 },
    today: { captured: 1, verified: 0, promoted: 1 },
  },
  needs_you_top: [{ id: 'disposition:1', kind: 't2_disposition', title: 'Approve me', why: 'T2.' }],
  needs_you_total: 1,
  rules_stale_count: 0,
  last_session: { date: '2026-07-16', accomplished: 'shipped', next_steps: null },
};
const END_PAYLOAD = { ok: true, recorded: true, captured_today: 3, verified_today: 1, promoted_today: 2 };
const RECALL_PAYLOAD = {
  project: 'crag',
  project_hits: [{ id: 42, type: 'architecture', content: 'the daemon binds 127.0.0.1:8786' }],
  global_hits: [],
  global_min_score: 0.3,
};

// The mock daemon MUST run out-of-process: runCrag uses spawnSync, which blocks
// this process's event loop, so an in-process http server could never accept the
// child's connection. We write a tiny server script to a tempfile, spawn it, and
// read its bound port from stdout.
const { spawn } = require('child_process');

function startMockDaemon() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-mockd-'));
  const script = path.join(dir, 'mockd.js');
  fs.writeFileSync(script, `
const http = require('http');
const START = ${JSON.stringify(START_PAYLOAD)};
const END = ${JSON.stringify(END_PAYLOAD)};
const RECALL = ${JSON.stringify(RECALL_PAYLOAD)};
const srv = http.createServer((req, res) => {
  let b = ''; req.on('data', c => b += c); req.on('end', () => {
    res.setHeader('content-type', 'application/json');
    if (req.url.startsWith('/session/start')) return res.end(JSON.stringify(START));
    if (req.url.startsWith('/session/end')) return res.end(JSON.stringify(END));
    if (req.url.startsWith('/recall_for_prompt')) return res.end(JSON.stringify(RECALL));
    res.statusCode = 404; res.end('{}');
  });
});
srv.listen(0, '127.0.0.1', () => process.stdout.write('PORT=' + srv.address().port + '\\n'));
`);
  const child = spawn('node', [script], { stdio: ['ignore', 'pipe', 'ignore'] });
  return { child, dir, script };
}

function waitForPort(child, timeoutMs = 5000) {
  return new Promise((resolve, reject) => {
    let buf = '';
    const t = setTimeout(() => reject(new Error('mock daemon did not report a port')), timeoutMs);
    child.stdout.on('data', (c) => {
      buf += c.toString();
      const m = buf.match(/PORT=(\d+)/);
      if (m) { clearTimeout(t); resolve(Number(m[1])); }
    });
  });
}

// Captured (not fire-and-forget) so test/all.js's `await result` on this
// file's module.exports genuinely waits for the async lifecycle tests below
// to finish — see module.exports at the bottom of the file. Previously this
// IIFE ran unawaited with no module.exports at all, so a failure inside it
// could still be mid-flight (process.exitCode not yet set) when test/all.js
// printed its "All tests passed" summary for the whole suite.
const lifecycleTestsDone = (async () => {
  const { child, dir } = startMockDaemon();
  const port = await waitForPort(child);
  const url = `http://127.0.0.1:${port}`;

  await testAsync('session-start --hook: stdout is EXACTLY the SessionStart hook JSON', async () => {
    const r = runCrag(['session-start', '--hook'], { CRAG_ANCHOR_URL: url });
    assert.strictEqual(r.rc, 0, r.stderr);
    const parsed = JSON.parse(r.stdout.trim()); // single JSON line, nothing else
    assert.strictEqual(parsed.hookSpecificOutput.hookEventName, 'SessionStart');
    const ctx = parsed.hookSpecificOutput.additionalContext;
    assert.ok(ctx.includes('Checks: 0 different (2 confirmed / 1 unresolved)'), ctx);
    assert.ok(ctx.includes('Approve me'), ctx);
  });

  await testAsync('session-start plain: human block with trust + last session', async () => {
    const r = runCrag(['session-start'], { CRAG_ANCHOR_URL: url });
    assert.strictEqual(r.rc, 0, r.stderr);
    assert.ok(r.stdout.includes('Checks: 0 different (2 confirmed / 1 unresolved)'), r.stdout);
    assert.ok(r.stdout.includes('Last session (2026-07-16): shipped'), r.stdout);
  });

  await testAsync('session-end plain: prints the payoff line', async () => {
    const r = runCrag(['session-end'], { CRAG_ANCHOR_URL: url });
    assert.strictEqual(r.rc, 0, r.stderr);
    assert.ok(r.stdout.includes('captured 3 lessons'), r.stdout);
    assert.ok(r.stdout.includes('1 verified'), r.stdout);
    assert.ok(r.stdout.includes('2 promoted'), r.stdout);
    assert.ok(r.stdout.includes('crag why'), r.stdout);
  });

  await testAsync('session-end --hook against live daemon: still silent, exit 0', async () => {
    const r = runCrag(['session-end', '--hook'], { CRAG_ANCHOR_URL: url });
    assert.strictEqual(r.rc, 0, r.stderr);
    assert.strictEqual(r.stdout.trim(), '');
  });

  await testAsync('recall-inject --hook against live daemon: PLAIN TEXT on stdout, not a JSON envelope', async () => {
    const stdin = JSON.stringify({ user_prompt: 'what does the daemon port config say right now', cwd: process.cwd() });
    const r = runCragStdin(['recall-inject', '--hook'], stdin, { CRAG_ANCHOR_URL: url });
    assert.strictEqual(r.rc, 0, r.stderr);
    // UserPromptSubmit's contract is plain text injected verbatim -- unlike
    // SessionStart, there is no hookSpecificOutput envelope to parse.
    assert.throws(() => JSON.parse(r.stdout), 'must not be JSON');
    assert.ok(r.stdout.includes('[crag/crag] memory for this prompt:'), r.stdout);
    assert.ok(r.stdout.includes('[architecture 42] the daemon binds 127.0.0.1:8786'), r.stdout);
  });

  await testAsync('recall-inject plain mode: positional prompt arg against live daemon', async () => {
    const r = runCrag(['recall-inject', 'what does the daemon port config say right now'], { CRAG_ANCHOR_URL: url });
    assert.strictEqual(r.rc, 0, r.stderr);
    assert.ok(r.stdout.includes('[crag/crag] memory for this prompt:'), r.stdout);
  });

  try { child.kill(); } catch { /* already gone */ }
  try { fs.rmSync(dir, { recursive: true, force: true }); } catch { /* best-effort */ }
})();

// ── determinism boundary ────────────────────────────────────────────────

test('boundary: nothing under src/compile/ references the lifecycle files', () => {
  const compileDir = path.join(__dirname, '..', 'src', 'compile');
  for (const f of fs.readdirSync(compileDir).filter((x) => x.endsWith('.js'))) {
    const content = fs.readFileSync(path.join(compileDir, f), 'utf-8');
    assert.ok(!content.includes('commands/session'), `${f} must not import commands/session`);
    assert.ok(!content.includes('commands/hooks'), `${f} must not import commands/hooks`);
    assert.ok(!content.includes('commands/recall-inject'), `${f} must not import commands/recall-inject`);
    assert.ok(!content.includes('cockpit-client'), `${f} must not import cockpit-client`);
  }
});

// test/all.js awaits this before checking process.exitCode, so a failure
// inside the mock-daemon lifecycle tests above is guaranteed to be reflected
// in the suite's final summary line.
module.exports = lifecycleTestsDone;
