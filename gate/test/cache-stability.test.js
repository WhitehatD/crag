'use strict';

const { test } = require('node:test');
const assert = require('node:assert');
const { mockUpstream, startGate, request, tmpRulesFile } = require('./helpers');
const { RulesStore } = require('../src/rules');

const RULES = 'Rule one.\nRule two.\nNever embed a timestamp here.';

test('rules block is byte-stable: identical injected block + sha across two requests', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ content: [], usage: {} })));
  const { gate, baseUrl } = await startGate({ rulesFile: tmpRulesFile(RULES), anthropicBase: up.baseUrl() });

  const r1 = await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });
  const r2 = await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });

  const block1 = up.state.requests[0].body.system[0];
  const block2 = up.state.requests[1].body.system[0];
  assert.deepStrictEqual(block1, block2, 'injected block identical byte-for-byte');
  assert.strictEqual(r1.headers['x-crag-gate-rules'], r2.headers['x-crag-gate-rules'], 'sha stable');

  gate.close(); await up.close();
});

test('rules block has NO cache-busting timestamp', () => {
  const store = new RulesStore(tmpRulesFile(RULES));
  const body = { system: undefined };
  store.applyAnthropic(body);
  const text = JSON.stringify(body.system[0]);
  // Should not contain an ISO date or unix-ms-looking number injected by us.
  assert.ok(!/\d{4}-\d{2}-\d{2}T\d{2}:\d{2}/.test(text), 'no ISO timestamp in block');
  store.close();
});

test('same file bytes → identical sha across two independent stores', () => {
  const f = tmpRulesFile(RULES);
  const a = new RulesStore(f);
  const b = new RulesStore(f);
  assert.strictEqual(a.version, b.version);
  assert.strictEqual(a.version.length, 64);
  assert.strictEqual(a.versionShort.length, 12);
  a.close(); b.close();
});

test('cache_control breakpoint is on the LAST (appended) block only', () => {
  // Fixed 2026-08-03 alongside the append-not-prepend fix (rules.js): the
  // existing block keeps its position — and no injected cache_control —
  // at the front; ours is appended last, carrying the one breakpoint.
  const store = new RulesStore(tmpRulesFile(RULES));
  const body = { system: [{ type: 'text', text: 'existing' }] };
  store.applyAnthropic(body);
  assert.strictEqual(body.system[0].cache_control, undefined);
  assert.deepStrictEqual(body.system[1].cache_control, { type: 'ephemeral' });
  store.close();
});
