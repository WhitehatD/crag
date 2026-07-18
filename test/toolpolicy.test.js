'use strict';

const { test } = require('node:test');
const assert = require('node:assert');
const { mockUpstream, startGate, request, parseSSE } = require('./helpers');
const { compileDeny, rewriteAnthropic, rewriteOpenAI } = require('../src/toolpolicy');

test('compileDeny — exact name match', () => {
  const m = compileDeny([{ toolName: 'delete_file' }]);
  assert.ok(m('delete_file', {}));
  assert.strictEqual(m('read_file', {}), null);
});

test('compileDeny — regex name match', () => {
  const m = compileDeny([{ toolName: '/^bash|shell$/' }]);
  assert.ok(m('bash', {}));
  assert.ok(m('shell', {}));
  assert.strictEqual(m('python', {}), null);
});

test('compileDeny — paramPattern constrains match', () => {
  const m = compileDeny([{ toolName: 'run', paramPattern: 'rm -rf' }]);
  assert.ok(m('run', { command: 'rm -rf /' }));
  assert.strictEqual(m('run', { command: 'ls' }), null);
});

test('rewriteAnthropic replaces tool_use with text block', () => {
  const body = {
    content: [
      { type: 'text', text: 'let me run this' },
      { type: 'tool_use', id: 't1', name: 'delete_file', input: { path: '/x' } },
    ],
    stop_reason: 'tool_use',
  };
  const result = rewriteAnthropic(body, compileDeny([{ toolName: 'delete_file' }]));
  assert.strictEqual(result.rewritten, true);
  assert.strictEqual(body.content.length, 2);
  assert.strictEqual(body.content[1].type, 'text');
  assert.match(body.content[1].text, /crag Gate blocked tool call delete_file/);
  assert.strictEqual(body.stop_reason, 'end_turn');
});

test('rewriteOpenAI removes denied tool_call, sets finish_reason stop', () => {
  const body = {
    choices: [{
      message: { role: 'assistant', content: null, tool_calls: [
        { id: 'c1', type: 'function', function: { name: 'delete_file', arguments: '{"path":"/x"}' } },
      ] },
      finish_reason: 'tool_calls',
    }],
  };
  const result = rewriteOpenAI(body, compileDeny([{ toolName: 'delete_file' }]));
  assert.strictEqual(result.rewritten, true);
  const msg = body.choices[0].message;
  assert.strictEqual(msg.tool_calls, undefined);
  assert.match(msg.content, /crag Gate blocked tool call delete_file/);
  assert.strictEqual(body.choices[0].finish_reason, 'stop');
});

test('rewriteOpenAI keeps non-denied tool_calls', () => {
  const body = {
    choices: [{
      message: { tool_calls: [
        { id: 'c1', type: 'function', function: { name: 'read_file', arguments: '{}' } },
        { id: 'c2', type: 'function', function: { name: 'delete_file', arguments: '{}' } },
      ] },
      finish_reason: 'tool_calls',
    }],
  };
  rewriteOpenAI(body, compileDeny([{ toolName: 'delete_file' }]));
  const msg = body.choices[0].message;
  assert.strictEqual(msg.tool_calls.length, 1);
  assert.strictEqual(msg.tool_calls[0].function.name, 'read_file');
  assert.strictEqual(body.choices[0].finish_reason, 'tool_calls');
});

test('end-to-end tool deny rewrite — Anthropic non-streaming', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => {
    res.setHeader('content-type', 'application/json');
    res.end(JSON.stringify({
      id: 'm', content: [{ type: 'tool_use', id: 't1', name: 'shell', input: { cmd: 'rm -rf /' } }],
      stop_reason: 'tool_use', usage: { input_tokens: 5, output_tokens: 3 },
    }));
  });
  const { gate, baseUrl } = await startGate({
    anthropicBase: up.baseUrl(),
    toolPolicy: { deny: [{ toolName: 'shell', paramPattern: 'rm -rf' }], forceNonStreaming: true },
  });

  const r = await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });
  assert.strictEqual(r.json.content[0].type, 'text');
  assert.match(r.json.content[0].text, /crag Gate blocked tool call shell/);
  assert.strictEqual(r.json.stop_reason, 'end_turn');

  gate.close(); await up.close();
});

test('paramPattern non-match lets the tool_use through', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => {
    res.end(JSON.stringify({
      content: [{ type: 'tool_use', id: 't1', name: 'shell', input: { cmd: 'ls -la' } }],
      stop_reason: 'tool_use', usage: {},
    }));
  });
  const { gate, baseUrl } = await startGate({
    anthropicBase: up.baseUrl(),
    toolPolicy: { deny: [{ toolName: 'shell', paramPattern: 'rm -rf' }], forceNonStreaming: true },
  });

  const r = await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', messages: [] } });
  assert.strictEqual(r.json.content[0].type, 'tool_use', 'safe command not blocked');

  gate.close(); await up.close();
});

test('end-to-end tool deny — OpenAI non-streaming', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => {
    res.end(JSON.stringify({
      id: 'c', model: 'gpt-4o', choices: [{
        index: 0,
        message: { role: 'assistant', content: null, tool_calls: [
          { id: 'c1', type: 'function', function: { name: 'delete_file', arguments: '{"p":"/x"}' } },
        ] },
        finish_reason: 'tool_calls',
      }],
      usage: { prompt_tokens: 5, completion_tokens: 3 },
    }));
  });
  const { gate, baseUrl } = await startGate({
    openaiBase: up.baseUrl(),
    toolPolicy: { deny: [{ toolName: 'delete_file' }], forceNonStreaming: true },
  });

  const r = await request(baseUrl, '/v1/chat/completions', { body: { model: 'gpt-4o', messages: [] } });
  const msg = r.json.choices[0].message;
  assert.match(msg.content, /crag Gate blocked tool call delete_file/);
  assert.strictEqual(r.json.choices[0].finish_reason, 'stop');

  gate.close(); await up.close();
});

test('forceNonStreaming: client stream:true → upstream non-stream → synthesized SSE (Anthropic)', async () => {
  const up = mockUpstream();
  await up.listen();
  let upstreamSawStream = null;
  up.setResponder((req, body, res) => {
    upstreamSawStream = body.stream;
    res.setHeader('content-type', 'application/json');
    res.end(JSON.stringify({
      id: 'm', type: 'message', role: 'assistant', model: 'claude-3-5-sonnet',
      content: [{ type: 'text', text: 'Hello world' }],
      stop_reason: 'end_turn', usage: { input_tokens: 10, output_tokens: 5 },
    }));
  });
  const { gate, baseUrl } = await startGate({
    anthropicBase: up.baseUrl(),
    toolPolicy: { deny: [{ toolName: 'never' }], forceNonStreaming: true },
  });

  const r = await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', stream: true, messages: [] } });
  assert.strictEqual(upstreamSawStream, undefined, 'stream flag stripped upstream');
  assert.ok(r.headers['content-type'].includes('text/event-stream'));

  const { events } = parseSSE(r.text);
  const names = events.map((e) => e.event);
  assert.ok(names.includes('message_start'));
  assert.ok(names.includes('content_block_start'));
  assert.ok(names.includes('content_block_delta'));
  assert.ok(names.includes('message_stop'));
  const delta = events.find((e) => e.event === 'content_block_delta');
  assert.strictEqual(delta.data.delta.text, 'Hello world');

  gate.close(); await up.close();
});

test('forceNonStreaming synthesized SSE is client-parseable (OpenAI) and ends with [DONE]', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => {
    res.setHeader('content-type', 'application/json');
    res.end(JSON.stringify({
      id: 'c', object: 'chat.completion', created: 1, model: 'gpt-4o',
      choices: [{ index: 0, message: { role: 'assistant', content: 'Hi there' }, finish_reason: 'stop' }],
      usage: { prompt_tokens: 3, completion_tokens: 2 },
    }));
  });
  const { gate, baseUrl } = await startGate({
    openaiBase: up.baseUrl(),
    toolPolicy: { deny: [{ toolName: 'never' }], forceNonStreaming: true },
  });

  const r = await request(baseUrl, '/v1/chat/completions', { body: { model: 'gpt-4o', stream: true, messages: [] } });
  const { events, done } = parseSSE(r.text);
  assert.strictEqual(done, true, 'stream ends with [DONE]');
  const contentChunk = events.find((e) => e.data && e.data.choices && e.data.choices[0].delta.content);
  assert.strictEqual(contentChunk.data.choices[0].delta.content, 'Hi there');
  const finish = events.find((e) => e.data && e.data.choices && e.data.choices[0].finish_reason === 'stop');
  assert.ok(finish, 'has finish chunk');

  gate.close(); await up.close();
});

test('forceNonStreaming synthesized SSE preserves a blocked tool as text (Anthropic)', async () => {
  const up = mockUpstream();
  await up.listen();
  up.setResponder((req, body, res) => {
    res.end(JSON.stringify({
      id: 'm', type: 'message', role: 'assistant', model: 'claude-3-5-sonnet',
      content: [{ type: 'tool_use', id: 't1', name: 'shell', input: { cmd: 'rm -rf /' } }],
      stop_reason: 'tool_use', usage: { input_tokens: 4, output_tokens: 2 },
    }));
  });
  const { gate, baseUrl } = await startGate({
    anthropicBase: up.baseUrl(),
    toolPolicy: { deny: [{ toolName: 'shell' }], forceNonStreaming: true },
  });

  const r = await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', stream: true, messages: [] } });
  const { events } = parseSSE(r.text);
  const delta = events.find((e) => e.event === 'content_block_delta');
  assert.match(delta.data.delta.text, /crag Gate blocked tool call shell/);

  gate.close(); await up.close();
});

test('no deny rules + client stream:true → upstream stream passes through (not forced)', async () => {
  const SSE = 'event: message_stop\ndata: {"type":"message_stop"}\n\n';
  const up = mockUpstream();
  await up.listen();
  let sawStream = null;
  up.setResponder((req, body, res) => {
    sawStream = body.stream;
    res.setHeader('content-type', 'text/event-stream');
    res.end(SSE);
  });
  const { gate, baseUrl } = await startGate({ anthropicBase: up.baseUrl() });

  const r = await request(baseUrl, '/v1/messages', { body: { model: 'claude-3-5-sonnet', stream: true, messages: [] } });
  assert.strictEqual(sawStream, true, 'stream flag forwarded (no deny → no force)');
  assert.strictEqual(r.text, SSE);

  gate.close(); await up.close();
});
