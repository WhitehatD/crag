'use strict';

const { test } = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const path = require('node:path');
const { mockUpstream, startGate, request, tmpRulesFile } = require('./helpers');
const { SpendStore, extractUsage, usdCost, priceFor } = require('../src/spend');
const { DEFAULT_PRICES } = require('../src/config');

test('extractUsage handles both provider shapes', () => {
  assert.deepStrictEqual(extractUsage({ input_tokens: 10, output_tokens: 4 }), { in: 10, out: 4 });
  assert.deepStrictEqual(extractUsage({ prompt_tokens: 7, completion_tokens: 2 }), { in: 7, out: 2 });
  assert.deepStrictEqual(extractUsage(null), { in: 0, out: 0 });
  assert.deepStrictEqual(extractUsage({}), { in: 0, out: 0 });
});

test('priceFor longest-prefix match on model ids', () => {
  const p = priceFor('claude-3-5-sonnet-20241022', DEFAULT_PRICES);
  assert.strictEqual(p.in, 3.0);
  assert.strictEqual(priceFor('gpt-4o-mini-2024', DEFAULT_PRICES).in, 0.15);
  assert.strictEqual(priceFor('unknown-model', DEFAULT_PRICES), null);
});

test('usdCost computes from price table', () => {
  const cost = usdCost('gpt-4o', 1e6, 1e6, DEFAULT_PRICES);
  assert.strictEqual(cost, 2.5 + 10.0);
});

test('spend counter accumulates across requests (Anthropic)', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => {
    res.setHeader('content-type', 'application/json');
    res.end(JSON.stringify({ content: [{ type: 'text', text: 'x' }], usage: { input_tokens: 100, output_tokens: 50 } }));
  });
  const { gate, baseUrl, stateDir } = await startGate({ anthropicBase: up.baseUrl() });

  await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });
  await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });

  const spendFile = path.join(stateDir, 'spend.json');
  const data = JSON.parse(fs.readFileSync(spendFile, 'utf8'));
  const day = Object.values(data.days)[0];
  assert.strictEqual(day.tokens, 300);
  assert.strictEqual(day.requests, 2);
  assert.ok(day.usd > 0);

  gate.close(); await up.close();
});

test('daily token cap refusal — Anthropic shape', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ content: [], usage: { input_tokens: 1000, output_tokens: 0 } })));
  const { gate, baseUrl } = await startGate({ anthropicBase: up.baseUrl(), caps: { dailyTokens: 500 } });

  // First request consumes 1000 tokens; second must be refused.
  await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });
  const r = await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });

  assert.strictEqual(r.status, 429);
  assert.strictEqual(r.json.type, 'error');
  assert.strictEqual(r.json.error.type, 'rate_limit_error');
  assert.match(r.json.error.message, /crag Gate spend cap exceeded/);

  gate.close(); await up.close();
});

test('daily USD cap refusal — OpenAI shape', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ choices: [{ message: { content: 'x' } }], usage: { prompt_tokens: 1e6, completion_tokens: 1e6 } })));
  const { gate, baseUrl } = await startGate({ openaiBase: up.baseUrl(), caps: { dailyUSD: 1.0 } });

  await request(baseUrl, '/v1/chat/completions', { body: { model: 'gpt-4o', messages: [] } });
  const r = await request(baseUrl, '/v1/chat/completions', { body: { model: 'gpt-4o', messages: [] } });

  assert.strictEqual(r.status, 429);
  assert.strictEqual(r.json.error.type, 'insufficient_quota');
  assert.strictEqual(r.json.error.code, 'crag_gate_spend_cap');

  gate.close(); await up.close();
});

test('perRequestMaxTokens cap refuses before forwarding', async () => {
  const up = mockUpstream();
  await up.listen();
  let forwarded = false;
  up.setResponder((req, body, res) => { forwarded = true; res.end('{}'); });
  const { gate, baseUrl } = await startGate({ anthropicBase: up.baseUrl(), caps: { perRequestMaxTokens: 100 } });

  const r = await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', max_tokens: 5000, messages: [] } });
  assert.strictEqual(r.status, 429);
  assert.strictEqual(forwarded, false, 'never forwarded upstream');

  gate.close(); await up.close();
});

test('spend.json persists atomically across store restart', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ content: [], usage: { input_tokens: 42, output_tokens: 8 } })));
  const { gate, baseUrl, stateDir, cfg } = await startGate({ anthropicBase: up.baseUrl() });

  await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });
  gate.close(); await up.close();

  // New store instance reads persisted counters.
  const store2 = new SpendStore(stateDir, cfg.caps);
  const day = store2.today();
  assert.strictEqual(day.tokens, 50);
});

test('atomic write leaves no .tmp file behind', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ content: [], usage: { input_tokens: 1, output_tokens: 1 } })));
  const { gate, baseUrl, stateDir } = await startGate({ anthropicBase: up.baseUrl() });

  await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });
  const files = fs.readdirSync(stateDir);
  assert.ok(files.includes('spend.json'));
  assert.ok(!files.some((f) => f.endsWith('.tmp')), 'no leftover tmp files');

  gate.close(); await up.close();
});
