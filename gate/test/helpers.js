'use strict';

// Shared test helpers: an in-process mock upstream + a Gate factory pointed at
// it. No real network.

const http = require('http');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { Gate } = require('../src/proxy');

// A configurable mock upstream. Handlers keyed by "METHOD path-prefix".
// Each handler: (req, body, res) => void. Records last request for assertions.
function mockUpstream() {
  const state = { requests: [] };
  let responder = null;
  const server = http.createServer((req, res) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      const raw = Buffer.concat(chunks);
      let body = null;
      try { body = JSON.parse(raw.toString('utf8')); } catch { body = raw.toString('utf8'); }
      state.requests.push({ method: req.method, url: req.url, headers: req.headers, body, raw });
      if (responder) responder(req, body, res);
      else { res.statusCode = 200; res.end('{}'); }
    });
  });
  return {
    server,
    state,
    setResponder(fn) { responder = fn; },
    listen() {
      return new Promise((resolve) => {
        server.listen(0, '127.0.0.1', () => resolve(server.address().port));
      });
    },
    close() { return new Promise((r) => server.close(r)); },
    baseUrl() { return `http://127.0.0.1:${server.address().port}`; },
  };
}

function tmpStateDir() {
  return fs.mkdtempSync(path.join(os.tmpdir(), 'crag-gate-test-'));
}

function tmpRulesFile(text) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-gate-rules-'));
  const f = path.join(dir, 'AGENTS.md');
  fs.writeFileSync(f, text);
  return f;
}

// Build a Gate + start it on an ephemeral port, upstreams pointed at the mock.
async function startGate(overrides = {}) {
  const stateDir = tmpStateDir();
  const cfg = {
    port: 0,
    stateDir,
    rulesFile: overrides.rulesFile || null,
    anthropic: { baseUrl: overrides.anthropicBase || 'http://127.0.0.1:1' },
    openai: { baseUrl: overrides.openaiBase || 'http://127.0.0.1:1' },
    caps: Object.assign(
      { dailyTokens: null, dailyUSD: null, perRequestMaxTokens: null, prices: {} },
      overrides.caps || {}
    ),
    toolPolicy: Object.assign(
      { deny: [], forceNonStreaming: true },
      overrides.toolPolicy || {}
    ),
    capture: Object.assign({ webhookUrl: null }, overrides.capture || {}),
  };
  // Merge default prices in (mirror loadConfig behavior for tests that need it).
  const { DEFAULT_PRICES, merge } = require('../src/config');
  cfg.caps.prices = merge(DEFAULT_PRICES, cfg.caps.prices);

  const gate = new Gate(cfg);
  const port = await new Promise((resolve) => {
    gate.listen(0, () => resolve(gate.server.address().port));
  });
  return { gate, port, cfg, stateDir, baseUrl: `http://127.0.0.1:${port}` };
}

// Minimal HTTP client returning { status, headers, text, json?, raw }.
function request(baseUrl, pathname, { method = 'POST', headers = {}, body = null } = {}) {
  return new Promise((resolve, reject) => {
    const url = new URL(pathname, baseUrl);
    const opts = {
      hostname: url.hostname,
      port: url.port,
      path: url.pathname + url.search,
      method,
      headers: Object.assign({ 'content-type': 'application/json' }, headers),
    };
    const req = http.request(opts, (res) => {
      const chunks = [];
      res.on('data', (c) => chunks.push(c));
      res.on('end', () => {
        const raw = Buffer.concat(chunks);
        const text = raw.toString('utf8');
        let json;
        try { json = JSON.parse(text); } catch { json = undefined; }
        resolve({ status: res.statusCode, headers: res.headers, text, json, raw });
      });
    });
    req.on('error', reject);
    if (body != null) req.write(typeof body === 'string' ? body : JSON.stringify(body));
    req.end();
  });
}

// Parse a synthesized SSE stream into { events: [{event, data}], done }.
function parseSSE(text) {
  const events = [];
  let done = false;
  const blocks = text.split('\n\n');
  for (const block of blocks) {
    if (!block.trim()) continue;
    let eventName = null;
    let dataStr = null;
    for (const line of block.split('\n')) {
      if (line.startsWith('event:')) eventName = line.slice(6).trim();
      else if (line.startsWith('data:')) {
        const d = line.slice(5).trim();
        if (d === '[DONE]') { done = true; dataStr = '[DONE]'; }
        else dataStr = d;
      }
    }
    if (dataStr === '[DONE]') { done = true; continue; }
    let data;
    try { data = JSON.parse(dataStr); } catch { data = dataStr; }
    events.push({ event: eventName, data });
  }
  return { events, done };
}

module.exports = { mockUpstream, startGate, request, parseSSE, tmpStateDir, tmpRulesFile };
