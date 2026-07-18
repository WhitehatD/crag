'use strict';

const { test } = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const path = require('node:path');
const http = require('node:http');
const { mockUpstream, startGate, request, tmpRulesFile } = require('./helpers');
const { EventSink } = require('../src/events');

function readEvents(stateDir) {
  const f = path.join(stateDir, 'events.jsonl');
  if (!fs.existsSync(f)) return [];
  return fs.readFileSync(f, 'utf8').trim().split('\n').filter(Boolean).map((l) => JSON.parse(l));
}

test('request + usage events appended to events.jsonl', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ content: [], usage: { input_tokens: 10, output_tokens: 4 } })));
  const { gate, baseUrl, stateDir } = await startGate({ rulesFile: tmpRulesFile('R'), anthropicBase: up.baseUrl() });

  await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });
  const events = readEvents(stateDir);
  const kinds = events.map((e) => e.kind);
  assert.ok(kinds.includes('request'));
  assert.ok(kinds.includes('usage'));
  const usage = events.find((e) => e.kind === 'usage');
  assert.strictEqual(usage.schema, 'gate-events/v1');
  assert.strictEqual(usage.detail.in, 10);
  assert.strictEqual(usage.detail.out, 4);
  assert.match(usage.rulesVersion, /^[0-9a-f]{12}$/);

  gate.close(); await up.close();
});

test('blocked_tool event emitted on deny', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({
    content: [{ type: 'tool_use', id: 't', name: 'shell', input: {} }], stop_reason: 'tool_use', usage: {},
  })));
  const { gate, baseUrl, stateDir } = await startGate({
    anthropicBase: up.baseUrl(),
    toolPolicy: { deny: [{ toolName: 'shell' }], forceNonStreaming: true },
  });

  await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });
  const events = readEvents(stateDir);
  const blocked = events.find((e) => e.kind === 'blocked_tool');
  assert.ok(blocked);
  assert.strictEqual(blocked.detail.name, 'shell');

  gate.close(); await up.close();
});

test('cap_refusal event emitted', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ content: [], usage: { input_tokens: 1000, output_tokens: 0 } })));
  const { gate, baseUrl, stateDir } = await startGate({ anthropicBase: up.baseUrl(), caps: { dailyTokens: 100 } });

  await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });
  await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });
  const events = readEvents(stateDir);
  assert.ok(events.some((e) => e.kind === 'cap_refusal'));

  gate.close(); await up.close();
});

test('webhook receives POSTed event (fire-and-forget)', async () => {
  const received = [];
  const hook = http.createServer((req, res) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => { received.push(JSON.parse(Buffer.concat(chunks).toString())); res.end('ok'); });
  });
  await new Promise((r) => hook.listen(0, '127.0.0.1', r));
  const hookUrl = `http://127.0.0.1:${hook.address().port}/`;

  const sink = new EventSink(require('os').tmpdir(), hookUrl);
  sink.emit({ kind: 'request', model: 'm', route: '/v1/messages', rulesVersion: 'abc', detail: {} });

  // Give the fire-and-forget POST a moment.
  await new Promise((r) => setTimeout(r, 100));
  assert.strictEqual(received.length, 1);
  assert.strictEqual(received[0].kind, 'request');
  assert.strictEqual(received[0].schema, 'gate-events/v1');

  await new Promise((r) => hook.close(r));
});

test('telemetry failure never throws (bad webhook url)', () => {
  const sink = new EventSink(require('os').tmpdir(), 'http://127.0.0.1:1/');
  assert.doesNotThrow(() => sink.emit({ kind: 'request' }));
});
