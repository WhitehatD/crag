'use strict';

const { test } = require('node:test');
const assert = require('node:assert');
const http = require('http');
const { mockUpstream, startGate, request, tmpRulesFile } = require('./helpers');

test('auth headers pass through untouched (Anthropic)', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ content: [], usage: {} })));
  const { gate, baseUrl } = await startGate({ rulesFile: tmpRulesFile('R'), anthropicBase: up.baseUrl() });

  await request(baseUrl, '/v1/messages', {
    headers: {
      'x-api-key': 'sk-ant-SECRET',
      'anthropic-version': '2023-06-01',
      'anthropic-beta': 'tools-2024',
    },
    body: { model: 'claude-3-5-sonnet', messages: [] },
  });
  const h = up.state.requests[0].headers;
  assert.strictEqual(h['x-api-key'], 'sk-ant-SECRET');
  assert.strictEqual(h['anthropic-version'], '2023-06-01');
  assert.strictEqual(h['anthropic-beta'], 'tools-2024');
  assert.strictEqual(h.host.startsWith('127.0.0.1'), true, 'host rewritten to upstream');

  gate.close(); await up.close();
});

test('Authorization header passes through (OpenAI)', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ choices: [{ message: { content: 'x' } }], usage: {} })));
  const { gate, baseUrl } = await startGate({ openaiBase: up.baseUrl() });

  await request(baseUrl, '/v1/chat/completions', {
    headers: { authorization: 'Bearer sk-openai-SECRET' },
    body: { model: 'gpt-4o', messages: [] },
  });
  assert.strictEqual(up.state.requests[0].headers.authorization, 'Bearer sk-openai-SECRET');

  gate.close(); await up.close();
});

test('SSE passthrough is byte-for-byte identical', async () => {
  const SSE = [
    'event: message_start',
    'data: {"type":"message_start","message":{"id":"m","usage":{"input_tokens":10}}}',
    '',
    'event: content_block_delta',
    'data: {"type":"content_block_delta","delta":{"type":"text_delta","text":"hello"}}',
    '',
    'event: message_delta',
    'data: {"type":"message_delta","usage":{"output_tokens":7}}',
    '',
    'event: message_stop',
    'data: {"type":"message_stop"}',
    '',
    '',
  ].join('\n');

  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => {
    res.setHeader('content-type', 'text/event-stream');
    res.end(SSE);
  });
  const { gate, baseUrl } = await startGate({ anthropicBase: up.baseUrl() });

  const r = await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', stream: true, messages: [] } });
  assert.strictEqual(r.text, SSE, 'streamed bytes identical');
  assert.ok(r.headers['content-type'].includes('text/event-stream'));

  gate.close(); await up.close();
});

test('non-governed /v1/* path forwards transparently to OpenAI base', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ data: ['embedding'] })));
  const { gate, baseUrl } = await startGate({ openaiBase: up.baseUrl() });

  const r = await request(baseUrl, '/v1/embeddings', { body: { model: 'text-embedding-3-small', input: 'hi' } });
  assert.deepStrictEqual(r.json, { data: ['embedding'] });
  // body not mutated (no messages array to inject into)
  assert.strictEqual(up.state.requests[0].body.messages, undefined);

  gate.close(); await up.close();
});

test('malformed request JSON passes through untouched (no crash)', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end('{"passed":true}'));
  const { gate, baseUrl } = await startGate({ rulesFile: tmpRulesFile('R'), anthropicBase: up.baseUrl() });

  const r = await request(baseUrl, '/v1/messages', { body: 'this is not json{{{' });
  assert.strictEqual(r.status, 200);
  assert.strictEqual(up.state.requests[0].raw.toString(), 'this is not json{{{');

  gate.close(); await up.close();
});

test('malformed upstream JSON passes through without crashing proxy', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => {
    res.setHeader('content-type', 'application/json');
    res.end('{ broken json ]');
  });
  const { gate, baseUrl } = await startGate({ rulesFile: tmpRulesFile('R'), anthropicBase: up.baseUrl() });

  const r = await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });
  assert.strictEqual(r.status, 200);
  assert.strictEqual(r.text, '{ broken json ]');

  gate.close(); await up.close();
});

test('upstream connection error returns 502 provider-shaped error', async () => {
  const { gate, baseUrl } = await startGate({ anthropicBase: 'http://127.0.0.1:1' });
  const r = await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });
  assert.strictEqual(r.status, 502);
  assert.ok(r.json.error, 'has error object');
  gate.close();
});

test('unknown route → 404', async () => {
  const { gate, baseUrl } = await startGate({});
  const r = await request(baseUrl, '/nope', { method: 'GET' });
  assert.strictEqual(r.status, 404);
  gate.close();
});

test('healthz returns ok + rules version', async () => {
  const { gate, baseUrl } = await startGate({ rulesFile: tmpRulesFile('R') });
  const r = await request(baseUrl, '/healthz', { method: 'GET' });
  assert.strictEqual(r.status, 200);
  assert.strictEqual(r.json.ok, true);
  assert.match(r.headers['x-crag-gate-rules'], /^[0-9a-f]{12}$/);
  gate.close();
});
