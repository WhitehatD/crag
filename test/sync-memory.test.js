'use strict';

// Tests for `crag sync push` / `crag sync pull` — the Memory Sync v1
// device<->cloud relay (anchor/docs/memory-sync-v1.md §7), implemented in
// src/commands/sync.js (syncPushMemory / syncPullMemory).
//
// Both HTTP sides are mocked IN-PROCESS with real node `http` servers (no
// mocking library, zero new deps — same idiom as test/cloud-client.test.js):
// one server stands in for the crag-anchor ENGINE (GET /sync/export,
// POST /sync/import), one stands in for the crag-cloud RELAY
// (POST /api/memory/sync-push, GET /api/memory/sync-pull).
//
// Two exit styles are exercised deliberately:
//   - "soft" failures (not logged in) just set process.exitCode and RETURN —
//     safe to call in-process directly, no subprocess needed.
//   - "hard" failures (engine unreachable) call process.exit() directly —
//     calling that in-process would kill the whole test runner, so that one
//     path is exercised through a real `crag` subprocess instead (same
//     pattern test/memory-seam.test.js uses for "memory status exits 1 when
//     engine is down").

const assert = require('assert');
const fs = require('fs');
const os = require('os');
const path = require('path');
const http = require('http');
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

// Sequenced (not fire-and-forget): every test in this file mutates GLOBAL
// process state (process.chdir(), process.env.HOME/USERPROFILE/CRAG_API_URL/
// CRAG_ANCHOR_URL) because syncPushMemory/syncPullMemory resolve cwd and
// creds from those globals. Running asyncTests concurrently (as the sibling
// cloud-client.test.js idiom does — safe there because it never touches cwd)
// would let two tests' chdir/env calls interleave and corrupt each other's
// tmpdirs. Chain each test onto the previous one's completion instead.
let testChain = Promise.resolve();
function asyncTest(name, fn) {
  testChain = testChain
    .then(() => fn())
    .then(() => console.log(`  \x1b[32m\u2713\x1b[0m ${name}`))
    .catch((err) => {
      console.error(`  \x1b[31m\u2717\x1b[0m ${name}`);
      console.error(`    ${err.stack || err.message}`);
      process.exitCode = 1;
    });
  return testChain;
}

console.log('\n  commands/sync.js — sync push / sync pull (Memory Sync v1)');

/** Real in-process HTTP mock server. Returns { url, calls, close }. */
function mockServer(handler) {
  return new Promise((resolve) => {
    const calls = [];
    const server = http.createServer((req, res) => {
      let body = '';
      req.on('data', (c) => { body += c; });
      req.on('end', () => {
        let parsed = null;
        try { parsed = body ? JSON.parse(body) : null; } catch { /* not JSON */ }
        calls.push({ method: req.method, url: req.url, body: parsed });
        handler(req, res, parsed);
      });
    });
    server.listen(0, '127.0.0.1', () => {
      const port = server.address().port;
      resolve({ url: `http://127.0.0.1:${port}`, calls, close: () => server.close() });
    });
  });
}

function tmpdir(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

function writeCreds(homeDir, token = 'test-token-123') {
  const dir = path.join(homeDir, '.crag');
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, 'credentials.json'), JSON.stringify({ token, user: 'tester', created: new Date().toISOString() }), 'utf-8');
}

function readState(cwd) {
  try { return JSON.parse(fs.readFileSync(path.join(cwd, '.crag', 'sync-state.json'), 'utf-8')); } catch { return null; }
}

/**
 * Fresh-require commands/sync.js and its cloud dependency chain so the
 * CRAG_API_URL / HOME env vars set just before calling take effect — those
 * modules read env at REQUIRE time (see cloud/config.js), not call time.
 */
function freshSync() {
  for (const m of ['../src/cloud/config', '../src/cloud/auth', '../src/cloud/client', '../src/commands/sync']) {
    delete require.cache[require.resolve(m)];
  }
  return require('../src/commands/sync');
}

/** Capture console.log lines emitted during fn(); always restores console.log. */
async function captureLog(fn) {
  const lines = [];
  const orig = console.log;
  console.log = (...a) => lines.push(a.join(' '));
  try {
    await fn();
  } finally {
    console.log = orig;
  }
  return lines.join('\n');
}

const ORIG_CWD = process.cwd();
const ORIG_ENV = { HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE, CRAG_API_URL: process.env.CRAG_API_URL, CRAG_ANCHOR_URL: process.env.CRAG_ANCHOR_URL };

function restoreEnv() {
  process.chdir(ORIG_CWD);
  for (const [k, v] of Object.entries(ORIG_ENV)) {
    if (v === undefined) delete process.env[k]; else process.env[k] = v;
  }
  for (const m of ['../src/cloud/config', '../src/cloud/auth', '../src/cloud/client', '../src/commands/sync']) {
    delete require.cache[require.resolve(m)];
  }
}

const ENVELOPE = {
  schema: 'memory-sync/v1',
  origin: { device_id: 'origindeviceid01', hostname: 'origin-host' },
  generated_at: '2026-07-19T03:00:00+00:00',
  cursor: '2026-07-19T03:00:00+00:00|5',
  count: 2,
  principles: [
    { remote_id: 1, content_hash: 'abc', content: 'Rule one', project: 'infra', confidence: 0.9, tags: '', updated_at: '2026-07-19T02:00:00Z', claims: [] },
    { remote_id: 2, content_hash: 'def', content: 'Rule two', project: 'infra', confidence: 0.85, tags: '', updated_at: '2026-07-19T02:30:00Z', claims: [] },
  ],
};

// ── push: happy path ────────────────────────────────────────────────────

asyncTest('sync push: happy path pushes envelope, persists exportCursor', async () => {
  const cwd = tmpdir('crag-syncpush-');
  const home = tmpdir('crag-synchome-');
  writeCreds(home);

  const engine = await mockServer((req, res) => {
    assert.ok(req.url.startsWith('/sync/export'));
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify(ENVELOPE));
  });
  const cloud = await mockServer((req, res, body) => {
    assert.strictEqual(req.method, 'POST');
    assert.strictEqual(req.url, '/api/memory/sync-push');
    assert.ok(body.device_id, 'expected device_id in push body');
    assert.deepStrictEqual(body.payload, ENVELOPE);
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ ok: true, id: 42, pushed_at: '2026-07-19T03:00:05Z' }));
  });

  try {
    process.chdir(cwd);
    process.env.HOME = home;
    process.env.USERPROFILE = home;
    process.env.CRAG_API_URL = cloud.url;
    process.env.CRAG_ANCHOR_URL = engine.url;
    const { syncPushMemory } = freshSync();

    const out = await captureLog(() => syncPushMemory([]));
    assert.match(out, /pushed 2 principle/);

    assert.strictEqual(cloud.calls.length, 1);
    const state = readState(cwd);
    assert.ok(state, 'expected .crag/sync-state.json to be written');
    assert.strictEqual(state.exportCursor, ENVELOPE.cursor);
    assert.strictEqual(process.exitCode, undefined);
  } finally {
    engine.close(); cloud.close();
    restoreEnv();
    fs.rmSync(cwd, { recursive: true, force: true });
    fs.rmSync(home, { recursive: true, force: true });
  }
});

// ── pull: happy path with candidate counts ─────────────────────────────

asyncTest('sync pull: happy path imports payloads, reports imported/linked/candidates', async () => {
  const cwd = tmpdir('crag-syncpull-');
  const home = tmpdir('crag-synchome-');
  writeCreds(home);

  const pulledPayload = { ...ENVELOPE, origin: { device_id: 'other-device', hostname: 'other-host' } };
  const engine = await mockServer((req, res, body) => {
    assert.strictEqual(req.method, 'POST');
    assert.strictEqual(req.url, '/sync/import');
    assert.deepStrictEqual(body, pulledPayload);
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ imported: 1, linked: 0, candidates: 2 }));
  });
  const cloud = await mockServer((req, res) => {
    assert.ok(req.url.startsWith('/api/memory/sync-pull'));
    assert.ok(req.url.includes('device_id='));
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({
      payloads: [{ id: 7, device_id: 'other-device', pushed_at: '2026-07-19T03:01:00Z', payload: pulledPayload }],
      next_since: 7,
    }));
  });

  try {
    process.chdir(cwd);
    process.env.HOME = home;
    process.env.USERPROFILE = home;
    process.env.CRAG_API_URL = cloud.url;
    process.env.CRAG_ANCHOR_URL = engine.url;
    const { syncPullMemory } = freshSync();

    const out = await captureLog(() => syncPullMemory(['--json']));
    const parsed = JSON.parse(out);
    assert.strictEqual(parsed.ok, true);
    assert.strictEqual(parsed.payloads, 1);
    assert.strictEqual(parsed.imported, 1);
    assert.strictEqual(parsed.linked, 0);
    assert.strictEqual(parsed.candidates, 2);
    assert.strictEqual(parsed.cursor, 7);

    const state = readState(cwd);
    assert.strictEqual(state.pullCursor, 7);
    assert.strictEqual(process.exitCode, undefined);
  } finally {
    engine.close(); cloud.close();
    restoreEnv();
    fs.rmSync(cwd, { recursive: true, force: true });
    fs.rmSync(home, { recursive: true, force: true });
  }
});

// ── cursor persistence roundtrip ────────────────────────────────────────

asyncTest('sync push/pull: second call sends the cursor persisted by the first', async () => {
  const cwd = tmpdir('crag-synccursor-');
  const home = tmpdir('crag-synchome-');
  writeCreds(home);

  const seenExportSince = [];
  let exportCall = 0;
  const engine = await mockServer((req, res, body) => {
    if (req.url.startsWith('/sync/export')) {
      const since = new URL(req.url, 'http://x').searchParams.get('since');
      seenExportSince.push(since);
      exportCall += 1;
      const envelope = exportCall === 1
        ? ENVELOPE
        : { ...ENVELOPE, cursor: '2026-07-19T04:00:00+00:00|9', count: 0, principles: [] };
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify(envelope));
      return;
    }
    if (req.url === '/sync/import') {
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ imported: 0, linked: 0, candidates: 0 }));
      return;
    }
    res.writeHead(404); res.end('{}');
  });

  const seenPullSince = [];
  let pullCall = 0;
  const cloud = await mockServer((req, res) => {
    if (req.url.startsWith('/api/memory/sync-pull')) {
      const since = new URL(req.url, 'http://x').searchParams.get('since');
      seenPullSince.push(since);
      pullCall += 1;
      const resp = pullCall === 1
        ? { payloads: [{ id: 3, device_id: 'other', pushed_at: 'x', payload: ENVELOPE }], next_since: 3 }
        : { payloads: [], next_since: 3 };
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify(resp));
      return;
    }
    if (req.url === '/api/memory/sync-push') {
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ ok: true, id: 1 }));
      return;
    }
    res.writeHead(404); res.end('{}');
  });

  try {
    process.chdir(cwd);
    process.env.HOME = home;
    process.env.USERPROFILE = home;
    process.env.CRAG_API_URL = cloud.url;
    process.env.CRAG_ANCHOR_URL = engine.url;
    let mod = freshSync();

    await captureLog(() => mod.syncPushMemory([]));
    let state = readState(cwd);
    assert.strictEqual(state.exportCursor, ENVELOPE.cursor);

    mod = freshSync();
    await captureLog(() => mod.syncPushMemory([]));
    // Second export request must carry the FIRST call's persisted cursor.
    assert.strictEqual(seenExportSince[1], ENVELOPE.cursor);
    state = readState(cwd);
    assert.strictEqual(state.exportCursor, '2026-07-19T04:00:00+00:00|9');

    mod = freshSync();
    await captureLog(() => mod.syncPullMemory([]));
    state = readState(cwd);
    assert.strictEqual(state.pullCursor, 3);

    mod = freshSync();
    await captureLog(() => mod.syncPullMemory([]));
    // Second pull request must carry the FIRST call's persisted relay cursor.
    assert.strictEqual(seenPullSince[1], '3');
    assert.strictEqual(process.exitCode, undefined);
  } finally {
    engine.close(); cloud.close();
    restoreEnv();
    fs.rmSync(cwd, { recursive: true, force: true });
    fs.rmSync(home, { recursive: true, force: true });
  }
});

// ── unauthenticated error (soft-exit path — safe in-process) ───────────

asyncTest('sync pull: not logged in -> exitCode 1, message points at `crag login`', async () => {
  const cwd = tmpdir('crag-syncauth-');
  const home = tmpdir('crag-synchome-'); // no credentials.json written

  const savedExitCode = process.exitCode;
  process.exitCode = undefined;
  try {
    process.chdir(cwd);
    process.env.HOME = home;
    process.env.USERPROFILE = home;
    process.env.CRAG_API_URL = 'http://127.0.0.1:1'; // must never be reached
    process.env.CRAG_ANCHOR_URL = 'http://127.0.0.1:1';
    const { syncPullMemory } = freshSync();

    let stderr = '';
    const origErr = console.error;
    console.error = (...a) => { stderr += a.join(' ') + '\n'; };
    try {
      await syncPullMemory([]);
    } finally {
      console.error = origErr;
    }

    assert.strictEqual(process.exitCode, 1);
    assert.match(stderr, /not logged in/);
    assert.match(stderr, /crag login/);
  } finally {
    process.exitCode = savedExitCode;
    restoreEnv();
    fs.rmSync(cwd, { recursive: true, force: true });
    fs.rmSync(home, { recursive: true, force: true });
  }
});

// ── engine-down error (hard process.exit — must run as a real subprocess) ─

test('sync push: engine down -> subprocess exits 1 with `crag memory up` hint', () => {
  const cwd = tmpdir('crag-syncengdown-');
  const home = tmpdir('crag-synchome-');
  try {
    const cragBin = path.join(__dirname, '..', 'bin', 'crag.js');
    const r = spawnSync(process.execPath, [cragBin, 'sync', 'push'], {
      encoding: 'utf-8',
      timeout: 10000,
      cwd,
      env: {
        ...process.env,
        HOME: home,
        USERPROFILE: home,
        CRAG_NO_UPDATE_CHECK: '1',
        CRAG_ANCHOR_URL: 'http://127.0.0.1:1', // nothing listens here
      },
    });
    assert.strictEqual(r.status, 1, `stdout: ${r.stdout}\nstderr: ${r.stderr}`);
    assert.match(r.stderr + r.stdout, /crag memory up/);
  } finally {
    fs.rmSync(cwd, { recursive: true, force: true });
    fs.rmSync(home, { recursive: true, force: true });
  }
});

// test/all.js require()s each file without awaiting, so a purely
// fire-and-forget async chain here would keep running WHILE the next test
// file (e.g. distill.test.js, which also serializes chdir/env-mutating
// tests) starts executing — the two files' process.chdir()/HOME mutations
// then interleave and corrupt both. Exporting the chain lets a
// runner-level await (test/all.js) block on it before moving on.
module.exports = testChain;
