'use strict';

// Tests for `crag up` / `crag down` (src/commands/up.js) — the loop lifecycle.
// Deliberately unit-level: no real daemon/gate spawned. Covers the pieces the
// task calls out as testable without real processes:
//   - onboarding-line rendering from a fake target list
//   - pidfile write/read/remove round-trip
//   - already-running detection against a real mock listener on an ephemeral port

const assert = require('assert');
const fs = require('fs');
const net = require('net');
const os = require('os');
const path = require('path');

function test(name, fn) {
  const result = fn();
  if (result && typeof result.then === 'function') {
    return result.then(
      () => console.log(`  \x1b[32m\u2713\x1b[0m ${name}`),
      (err) => { console.error(`  \x1b[31m\u2717\x1b[0m ${name}`); console.error(`    ${err.message}`); process.exitCode = 1; }
    );
  }
  console.log(`  \x1b[32m\u2713\x1b[0m ${name}`);
}

function tmpdir() {
  return fs.mkdtempSync(path.join(os.tmpdir(), 'crag-up-'));
}

const {
  renderOnboardingLines, isPortOpen,
  writePidFile, readPidFile, removePidFile, pidFilePath,
  isAlive,
} = require('../src/commands/up');

// ── onboarding lines ─────────────────────────────────────────────────────

test('renderOnboardingLines: claude on win32 emits `set`', () => {
  const lines = renderOnboardingLines(['claude'], 8790, 'win32');
  assert.deepStrictEqual(lines, ['  Claude Code: set ANTHROPIC_BASE_URL=http://localhost:8790']);
});

test('renderOnboardingLines: claude on posix emits `export`', () => {
  const lines = renderOnboardingLines(['claude'], 8790, 'linux');
  assert.deepStrictEqual(lines, ['  Claude Code: export ANTHROPIC_BASE_URL=http://localhost:8790']);
});

test('renderOnboardingLines: unknown/unconfirmed targets are silently skipped (no fabricated instructions)', () => {
  const lines = renderOnboardingLines(['cursor', 'gemini', 'github'], 8790, 'linux');
  assert.deepStrictEqual(lines, []);
});

test('renderOnboardingLines: empty target list -> empty lines', () => {
  assert.deepStrictEqual(renderOnboardingLines([], 8790, 'linux'), []);
});

test('renderOnboardingLines: mixed known + unknown only renders the known one', () => {
  const lines = renderOnboardingLines(['cursor', 'claude'], 9999, 'linux');
  assert.deepStrictEqual(lines, ['  Claude Code: export ANTHROPIC_BASE_URL=http://localhost:9999']);
});

// ── pidfile write/read/remove (isolated via fake HOME) ──────────────────

function withFakeHome(fn) {
  const fakeHome = tmpdir();
  const prevHome = process.env.HOME;
  const prevUserProfile = process.env.USERPROFILE;
  process.env.HOME = fakeHome;
  process.env.USERPROFILE = fakeHome;
  try {
    return fn(fakeHome);
  } finally {
    if (prevHome === undefined) delete process.env.HOME; else process.env.HOME = prevHome;
    if (prevUserProfile === undefined) delete process.env.USERPROFILE; else process.env.USERPROFILE = prevUserProfile;
  }
}

test('pidfile: write then read round-trips the exact data', () => {
  withFakeHome((fakeHome) => {
    const data = { pid: 12345, port: 8790, cmd: 'node gate.js start', startedAt: '2026-07-19T00:00:00.000Z' };
    writePidFile('gate', data);
    const loaded = readPidFile('gate');
    assert.deepStrictEqual(loaded, data);
    // Confirm it actually landed under the fake HOME's ~/.crag/run/, not the real one.
    assert.ok(pidFilePath('gate').startsWith(fakeHome));
    assert.ok(fs.existsSync(pidFilePath('gate')));
  });
});

test('pidfile: readPidFile returns null when the file does not exist', () => {
  withFakeHome(() => {
    assert.strictEqual(readPidFile('anchor'), null);
  });
});

test('pidfile: removePidFile deletes the file and is idempotent (no throw on second call)', () => {
  withFakeHome(() => {
    writePidFile('anchor', { pid: 1, port: 8786 });
    assert.ok(fs.existsSync(pidFilePath('anchor')));
    removePidFile('anchor');
    assert.ok(!fs.existsSync(pidFilePath('anchor')));
    removePidFile('anchor'); // second call must not throw
    assert.strictEqual(readPidFile('anchor'), null);
  });
});

test('pidfile: anchor and gate pidfiles are independent', () => {
  withFakeHome(() => {
    writePidFile('anchor', { pid: 1 });
    writePidFile('gate', { pid: 2 });
    assert.strictEqual(readPidFile('anchor').pid, 1);
    assert.strictEqual(readPidFile('gate').pid, 2);
    removePidFile('anchor');
    assert.strictEqual(readPidFile('anchor'), null);
    assert.strictEqual(readPidFile('gate').pid, 2); // untouched
  });
});

// ── isAlive ───────────────────────────────────────────────────────────────

test('isAlive: the current process pid is alive', () => {
  assert.strictEqual(isAlive(process.pid), true);
});

test('isAlive: an implausibly large pid is not alive', () => {
  // Large PID unlikely to exist on any platform; best-effort negative case.
  assert.strictEqual(isAlive(999999999), false);
});

// ── isPortOpen against a real mock listener on an ephemeral port ────────

function listenEphemeral() {
  return new Promise((resolve, reject) => {
    const server = net.createServer((sock) => sock.end());
    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => resolve(server));
  });
}

const isPortOpenTest1 = test('isPortOpen: detects a real listener on an ephemeral port (already-running case)', async () => {
  const server = await listenEphemeral();
  try {
    const port = server.address().port;
    const open = await isPortOpen('127.0.0.1', port, 1000);
    assert.strictEqual(open, true);
  } finally {
    server.close();
  }
});

const isPortOpenTest2 = test('isPortOpen: returns false for a port nothing is listening on', async () => {
  // Bind an ephemeral port, close it immediately, then probe the now-free port —
  // avoids hardcoding a port number that might collide with something real.
  const server = await listenEphemeral();
  const port = server.address().port;
  await new Promise((resolve) => server.close(resolve));
  const open = await isPortOpen('127.0.0.1', port, 500);
  assert.strictEqual(open, false);
});

// Previously `module.exports = Promise.resolve()` was a stub that resolved
// immediately and never actually waited for the two async isPortOpen tests
// above (test() returns their real promise but nothing captured/awaited it).
// test/all.js's `await result` on this file's export was a no-op — a
// failure in either isPortOpen test could still be mid-flight when the
// suite printed its final "All tests passed" summary. Now the export is the
// real Promise.all of both async tests' completion.
module.exports = Promise.all([isPortOpenTest1, isPortOpenTest2]);
