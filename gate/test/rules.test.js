'use strict';

const { test } = require('node:test');
const assert = require('node:assert');
const { mockUpstream, startGate, request, tmpRulesFile } = require('./helpers');

const RULES = 'ALWAYS obey the compiled governance. Never delete data.';

test('rules append — Anthropic, no existing system', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => {
    res.setHeader('content-type', 'application/json');
    res.end(JSON.stringify({ id: 'm1', content: [{ type: 'text', text: 'ok' }], usage: { input_tokens: 5, output_tokens: 3 } }));
  });
  const { gate, baseUrl } = await startGate({ rulesFile: tmpRulesFile(RULES), anthropicBase: up.baseUrl() });

  await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [{ role: 'user', content: 'hi' }] } });
  const sysent = up.state.requests[0].body.system;
  assert.ok(Array.isArray(sysent), 'system becomes array');
  assert.strictEqual(sysent[0].type, 'text');
  assert.strictEqual(sysent[0].text, RULES);
  assert.deepStrictEqual(sysent[0].cache_control, { type: 'ephemeral' });

  gate.close(); await up.close();
});

test('rules append — Anthropic, string system preserved as first block', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ content: [], usage: {} })));
  const { gate, baseUrl } = await startGate({ rulesFile: tmpRulesFile(RULES), anthropicBase: up.baseUrl() });

  await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', system: 'You are terse.', messages: [] } });
  const sys = up.state.requests[0].body.system;
  // Original prompt keeps its position at the front — its cache prefix is
  // never disturbed. Our block is appended last with its own breakpoint.
  assert.strictEqual(sys[0].text, 'You are terse.');
  assert.strictEqual(sys[0].cache_control, undefined, 'original block keeps no injected cache_control');
  assert.strictEqual(sys[1].text, RULES);
  assert.strictEqual(sys[1].cache_control.type, 'ephemeral');

  gate.close(); await up.close();
});

test('rules append — Anthropic, array system keeps its order, ours last', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ content: [], usage: {} })));
  const { gate, baseUrl } = await startGate({ rulesFile: tmpRulesFile(RULES), anthropicBase: up.baseUrl() });

  const existing = [{ type: 'text', text: 'A' }, { type: 'text', text: 'B' }];
  await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', system: existing, messages: [] } });
  const sys = up.state.requests[0].body.system;
  assert.strictEqual(sys.length, 3);
  assert.strictEqual(sys[0].text, 'A');
  assert.strictEqual(sys[1].text, 'B');
  assert.strictEqual(sys[2].text, RULES);

  gate.close(); await up.close();
});

test('rules append — OpenAI, no existing system', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ choices: [{ message: { content: 'ok' } }], usage: {} })));
  const { gate, baseUrl } = await startGate({ rulesFile: tmpRulesFile(RULES), openaiBase: up.baseUrl() });

  await request(baseUrl, '/v1/chat/completions', { body: { model: 'gpt-4o', messages: [{ role: 'user', content: 'hi' }] } });
  const msgs = up.state.requests[0].body.messages;
  assert.strictEqual(msgs[0].role, 'system');
  assert.strictEqual(msgs[0].content, RULES);
  assert.strictEqual(msgs[1].role, 'user');

  gate.close(); await up.close();
});

test('rules append — OpenAI, after existing leading system messages, before conversation', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ choices: [{ message: { content: 'ok' } }], usage: {} })));
  const { gate, baseUrl } = await startGate({ rulesFile: tmpRulesFile(RULES), openaiBase: up.baseUrl() });

  await request(baseUrl, '/v1/chat/completions', {
    body: { model: 'gpt-4o', messages: [{ role: 'system', content: 'Be nice.' }, { role: 'user', content: 'hi' }] },
  });
  const msgs = up.state.requests[0].body.messages;
  // The existing system message keeps its position at the front (its cache
  // prefix untouched); ours is inserted right after it, before the
  // conversation turns — never at the true head, never after user/assistant.
  assert.strictEqual(msgs[0].content, 'Be nice.');
  assert.strictEqual(msgs[1].content, RULES);
  assert.strictEqual(msgs[2].role, 'user');

  gate.close(); await up.close();
});

test('rules append — OpenAI, malformed (null) messages entry does not throw / still forwards', async () => {
  // Regression: the leading-system scan used to dereference body.messages[i]
  // without a null check, throwing mid-proxy on malformed client input and
  // turning it into a 502 instead of forwarding to the upstream (which can
  // give its own descriptive rejection). A null entry must stop the scan and
  // pass the request through untouched.
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ choices: [{ message: { content: 'ok' } }], usage: {} })));
  const { gate, baseUrl } = await startGate({ rulesFile: tmpRulesFile(RULES), openaiBase: up.baseUrl() });

  const r = await request(baseUrl, '/v1/chat/completions', {
    body: { model: 'gpt-4o', messages: [null, { role: 'user', content: 'hi' }] },
  });
  // Forwarded (200), not turned into a 502 by an internal TypeError.
  assert.strictEqual(r.status, 200);
  assert.strictEqual(up.state.requests.length, 1);
  const msgs = up.state.requests[0].body.messages;
  // The scan stops at the malformed entry, so our block lands at the head and
  // the malformed entry itself is passed through untouched for the upstream
  // to reject on its own terms.
  assert.strictEqual(msgs[0].role, 'system');
  assert.strictEqual(msgs[0].content, RULES);
  assert.strictEqual(msgs[1], null);
  assert.strictEqual(msgs[2].role, 'user');

  gate.close(); await up.close();
});

test('no rules file → no injection, x-crag-gate-rules: none', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ content: [], usage: {} })));
  const { gate, baseUrl } = await startGate({ anthropicBase: up.baseUrl() });

  const r = await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });
  assert.strictEqual(up.state.requests[0].body.system, undefined);
  assert.strictEqual(r.headers['x-crag-gate-rules'], 'none');

  gate.close(); await up.close();
});

test('rules version header present + is 12-char sha prefix', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => res.end(JSON.stringify({ content: [], usage: {} })));
  const { gate, baseUrl } = await startGate({ rulesFile: tmpRulesFile(RULES), anthropicBase: up.baseUrl() });

  const r = await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });
  assert.match(r.headers['x-crag-gate-rules'], /^[0-9a-f]{12}$/);

  gate.close(); await up.close();
});
