'use strict';

const { test } = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { loadConfig, defaults, merge } = require('../src/config');
const { parseArgs, STARTER_CONFIG, run } = require('../src/cli');
const { pickUpstream } = require('../src/proxy');

test('defaults have expected shape', () => {
  const d = defaults();
  assert.strictEqual(d.port, 8790);
  assert.strictEqual(d.anthropic.baseUrl, 'https://api.anthropic.com');
  assert.strictEqual(d.openai.baseUrl, 'https://api.openai.com');
  assert.strictEqual(d.toolPolicy.forceNonStreaming, true);
});

test('merge replaces arrays, deep-merges objects', () => {
  const out = merge({ a: { b: 1, c: 2 }, list: [1, 2] }, { a: { c: 9 }, list: [3] });
  assert.deepStrictEqual(out, { a: { b: 1, c: 9 }, list: [3] });
});

test('loadConfig with a file overrides defaults + merges prices', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-gate-cfg-'));
  const cfgPath = path.join(dir, 'crag-gate.json');
  fs.writeFileSync(cfgPath, JSON.stringify({
    port: 9999,
    caps: { dailyUSD: 5, prices: { 'my-model': { in: 1, out: 2 } } },
    anthropic: { baseUrl: 'http://x' },
  }));
  const cfg = loadConfig(cfgPath);
  assert.strictEqual(cfg.port, 9999);
  assert.strictEqual(cfg.caps.dailyUSD, 5);
  assert.strictEqual(cfg.caps.prices['my-model'].in, 1);
  assert.strictEqual(cfg.caps.prices['gpt-4o'].in, 2.5, 'default prices still present');
  assert.strictEqual(cfg.anthropic.baseUrl, 'http://x');
});

test('loadConfig missing explicit path throws', () => {
  assert.throws(() => loadConfig('/nonexistent/crag-gate.json'), /config file not found/);
});

test('parseArgs handles flags with and without values', () => {
  const a = parseArgs(['start', '--port', '8080', '--force']);
  assert.strictEqual(a._[0], 'start');
  assert.strictEqual(a.port, '8080');
  assert.strictEqual(a.force, true);
});

test('pickUpstream routes by path', () => {
  const cfg = defaults();
  assert.strictEqual(pickUpstream('/v1/messages', cfg).provider, 'anthropic');
  assert.strictEqual(pickUpstream('/v1/chat/completions', cfg).provider, 'openai');
  assert.strictEqual(pickUpstream('/v1/embeddings', cfg).provider, 'openai');
  assert.strictEqual(pickUpstream('/random', cfg), null);
});

test('cli init writes a starter config', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-gate-init-'));
  const target = path.join(dir, 'crag-gate.json');
  const code = run(['init', '--config', target]);
  assert.strictEqual(code, 0);
  const written = JSON.parse(fs.readFileSync(target, 'utf8'));
  assert.strictEqual(written.port, STARTER_CONFIG.port);
  assert.strictEqual(written.toolPolicy.forceNonStreaming, true);
});

test('cli init refuses to overwrite without --force', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-gate-init2-'));
  const target = path.join(dir, 'crag-gate.json');
  run(['init', '--config', target]);
  const code = run(['init', '--config', target]);
  assert.strictEqual(code, 1);
});

test('cli status reads spend + rules version', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-gate-status-'));
  const stateDir = path.join(dir, '.crag-gate');
  fs.mkdirSync(stateDir, { recursive: true });
  fs.writeFileSync(path.join(stateDir, 'spend.json'), JSON.stringify({ days: {} }));
  const cfgPath = path.join(dir, 'crag-gate.json');
  fs.writeFileSync(cfgPath, JSON.stringify({ stateDir: '.crag-gate' }));

  const origCwd = process.cwd();
  process.chdir(dir);
  try {
    const code = run(['status', '--config', cfgPath]);
    assert.strictEqual(code, 0);
  } finally {
    process.chdir(origCwd);
  }
});

test('cli unknown command returns 1', () => {
  assert.strictEqual(run(['frobnicate']), 1);
});

test('cli help returns 0', () => {
  assert.strictEqual(run(['help']), 0);
});
