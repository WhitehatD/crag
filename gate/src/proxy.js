'use strict';

// The reverse proxy. node:http only, zero runtime deps.
//
// Routes:
//   POST /v1/messages           → Anthropic (rules block + tool_use handling)
//   POST /v1/chat/completions   → OpenAI-compatible (rules message + tool_calls)
//   GET  /healthz               → liveness
//
// Everything else is transparently forwarded to the matching upstream (route
// chosen by path prefix). Auth headers are passed through untouched.

const http = require('http');
const https = require('https');
const { URL } = require('url');

const { RulesStore } = require('./rules');
const { SpendStore, extractUsage } = require('./spend');
const { compileDeny, rewriteAnthropic, rewriteOpenAI } = require('./toolpolicy');
const { synthAnthropicSSE, synthOpenAISSE } = require('./sse');
const { EventSink } = require('./events');

// Headers we must NOT forward upstream (hop-by-hop / host).
const STRIP_REQ_HEADERS = new Set(['host', 'content-length', 'connection']);
// Headers we must NOT copy back to the client verbatim.
const STRIP_RES_HEADERS = new Set(['content-length', 'connection', 'transfer-encoding']);

function pickUpstream(pathname, cfg) {
  if (pathname.startsWith('/v1/messages')) {
    return { provider: 'anthropic', base: cfg.anthropic.baseUrl };
  }
  if (pathname.startsWith('/v1/chat/completions')) {
    return { provider: 'openai', base: cfg.openai.baseUrl };
  }
  // Default: infer by path family. Anthropic paths start /v1/messages only;
  // OpenAI covers the rest of /v1/*. Fall back to OpenAI base.
  if (pathname.startsWith('/v1/')) {
    return { provider: 'openai', base: cfg.openai.baseUrl };
  }
  return null;
}

function readBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => resolve(Buffer.concat(chunks)));
    req.on('error', reject);
  });
}

function forwardHeaders(reqHeaders) {
  const out = {};
  for (const [k, v] of Object.entries(reqHeaders)) {
    if (STRIP_REQ_HEADERS.has(k.toLowerCase())) continue;
    out[k] = v;
  }
  return out;
}

// Perform an upstream request. Returns a Promise resolving to the raw
// http.IncomingMessage (streamed) — caller decides to pipe or buffer.
function upstreamRequest(base, pathname, search, method, headers, bodyBuf) {
  return new Promise((resolve, reject) => {
    const target = new URL(base);
    const lib = target.protocol === 'https:' ? https : http;
    const opts = {
      protocol: target.protocol,
      hostname: target.hostname,
      port: target.port || (target.protocol === 'https:' ? 443 : 80),
      method,
      path: (target.pathname.replace(/\/$/, '')) + pathname + (search || ''),
      headers: { ...headers, host: target.host },
    };
    const req = lib.request(opts, (res) => resolve(res));
    req.on('error', reject);
    if (bodyBuf && bodyBuf.length) req.write(bodyBuf);
    req.end();
  });
}

function collect(stream) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    stream.on('data', (c) => chunks.push(c));
    stream.on('end', () => resolve(Buffer.concat(chunks)));
    stream.on('error', reject);
  });
}

function copyResHeaders(clientRes, upstreamRes, extra) {
  for (const [k, v] of Object.entries(upstreamRes.headers)) {
    if (STRIP_RES_HEADERS.has(k.toLowerCase())) continue;
    clientRes.setHeader(k, v);
  }
  if (extra) for (const [k, v] of Object.entries(extra)) clientRes.setHeader(k, v);
}

// Well-formed provider-shaped cap-refusal bodies.
function capRefusalBody(provider, detail) {
  if (provider === 'anthropic') {
    return { type: 'error', error: { type: 'rate_limit_error', message: `crag Gate spend cap exceeded: ${detail}` } };
  }
  return { error: { message: `crag Gate spend cap exceeded: ${detail}`, type: 'insufficient_quota', code: 'crag_gate_spend_cap' } };
}

class Gate {
  constructor(cfg) {
    this.cfg = cfg;
    this.rules = new RulesStore(cfg.rulesFile);
    this.spend = new SpendStore(cfg.stateDir, cfg.caps);
    this.events = new EventSink(cfg.stateDir, cfg.capture && cfg.capture.webhookUrl);
    this.denyMatcher = compileDeny(cfg.toolPolicy && cfg.toolPolicy.deny);
    this.hasDeny = !!(cfg.toolPolicy && cfg.toolPolicy.deny && cfg.toolPolicy.deny.length);
    this.server = null;
    this.rules.watch(() => {
      // Rules reloaded; nothing else to do — next request picks up new version.
    });
  }

  rulesVersion() {
    return this.rules.versionShort || null;
  }

  handler() {
    return (req, res) => {
      this._route(req, res).catch((err) => {
        // Never leak a stack; return a generic 502.
        try {
          res.statusCode = 502;
          res.setHeader('content-type', 'application/json');
          res.end(JSON.stringify({ error: { message: `crag Gate upstream error: ${err.message}`, type: 'upstream_error' } }));
        } catch { /* client gone */ }
      });
    };
  }

  async _route(req, res) {
    const url = new URL(req.url, 'http://localhost');
    const pathname = url.pathname;

    if (pathname === '/healthz' && req.method === 'GET') {
      res.setHeader('content-type', 'application/json');
      res.setHeader('x-crag-gate-rules', this.rulesVersion() || 'none');
      res.end(JSON.stringify({ ok: true, rulesVersion: this.rulesVersion() }));
      return;
    }

    const up = pickUpstream(pathname, this.cfg);
    if (!up) {
      res.statusCode = 404;
      res.setHeader('content-type', 'application/json');
      res.end(JSON.stringify({ error: { message: 'crag Gate: no route', type: 'not_found' } }));
      return;
    }

    const isAnthropic = up.provider === 'anthropic';
    const isOpenAI = up.provider === 'openai';
    const isChatOrMessages =
      pathname.startsWith('/v1/messages') || pathname.startsWith('/v1/chat/completions');

    const rawBody = await readBody(req);
    const headers = forwardHeaders(req.headers);

    // Non-governed POSTs (e.g. other /v1/* on the OpenAI base) and non-POST:
    // transparent forward, no body mutation.
    if (req.method !== 'POST' || !isChatOrMessages) {
      return this._transparentForward(req, res, up, url, headers, rawBody);
    }

    // Parse JSON body. Malformed → pass through untouched (don't crash).
    let body;
    try {
      body = JSON.parse(rawBody.toString('utf8'));
    } catch {
      this.events.emit({ kind: 'request', route: pathname, detail: { malformed: true } });
      return this._transparentForward(req, res, up, url, headers, rawBody);
    }

    const model = body.model || null;
    const clientWantsStream = body.stream === true;

    // Spend pre-flight cap check.
    const requestedMax = isAnthropic ? body.max_tokens : (body.max_tokens || body.max_completion_tokens);
    const capCheck = this.spend.checkBeforeForward(requestedMax);
    if (!capCheck.ok) {
      const refusal = capRefusalBody(up.provider, capCheck.detail);
      this.events.emit({ kind: 'cap_refusal', model, route: pathname, rulesVersion: this.rulesVersion(), detail: capCheck });
      res.statusCode = 429;
      res.setHeader('content-type', 'application/json');
      res.setHeader('x-crag-gate-rules', this.rulesVersion() || 'none');
      res.end(JSON.stringify(refusal));
      return;
    }

    // Rules prepend.
    if (isAnthropic) this.rules.applyAnthropic(body);
    else this.rules.applyOpenAI(body);

    this.events.emit({ kind: 'request', model, route: pathname, rulesVersion: this.rulesVersion(), detail: { stream: clientWantsStream } });

    // Decide streaming strategy.
    const forceNonStream =
      clientWantsStream && this.hasDeny && this.cfg.toolPolicy.forceNonStreaming;

    const outBody = { ...body };
    if (forceNonStream) delete outBody.stream;
    const outBuf = Buffer.from(JSON.stringify(outBody));
    headers['content-type'] = 'application/json';

    const upstreamRes = await upstreamRequest(
      up.base, pathname, url.search, 'POST', headers, outBuf
    );

    const upstreamIsStream = (upstreamRes.headers['content-type'] || '').includes('text/event-stream');
    const extraHeaders = { 'x-crag-gate-rules': this.rulesVersion() || 'none' };

    // Case A: upstream streamed (client wanted stream, no forceNonStream, or
    // no deny). v1: pass text deltas through untouched.
    if (upstreamIsStream) {
      copyResHeaders(res, upstreamRes, extraHeaders);
      res.statusCode = upstreamRes.statusCode;
      // Tap usage from SSE without buffering: accumulate but still pipe.
      this._pipeAndTapUsage(upstreamRes, res, up.provider, model);
      return;
    }

    // Case B: non-streaming upstream JSON. Buffer, maybe rewrite tool calls,
    // record usage, then either synthesize SSE (forceNonStream) or return JSON.
    const buf = await collect(upstreamRes);
    let parsed;
    try {
      parsed = JSON.parse(buf.toString('utf8'));
    } catch {
      // Malformed upstream JSON — pass through untouched.
      copyResHeaders(res, upstreamRes, extraHeaders);
      res.statusCode = upstreamRes.statusCode;
      res.end(buf);
      return;
    }

    // Tool deny rewrite (non-streaming only).
    if (this.hasDeny) {
      const result = isAnthropic
        ? rewriteAnthropic(parsed, this.denyMatcher)
        : rewriteOpenAI(parsed, this.denyMatcher);
      if (result.rewritten) {
        for (const b of result.blocks) {
          this.events.emit({ kind: 'blocked_tool', model, route: pathname, rulesVersion: this.rulesVersion(), detail: b });
        }
      }
    }

    // Record usage.
    this._recordUsage(parsed, model);

    const finalBuf = Buffer.from(JSON.stringify(parsed));

    if (forceNonStream) {
      // Synthesize an SSE stream back to the client (it sent stream:true).
      const sse = isAnthropic ? synthAnthropicSSE(parsed) : synthOpenAISSE(parsed);
      res.statusCode = upstreamRes.statusCode;
      res.setHeader('content-type', 'text/event-stream');
      res.setHeader('cache-control', 'no-cache');
      res.setHeader('x-crag-gate-rules', this.rulesVersion() || 'none');
      res.end(sse);
      return;
    }

    // Plain JSON return.
    copyResHeaders(res, upstreamRes, extraHeaders);
    res.setHeader('content-type', 'application/json');
    res.statusCode = upstreamRes.statusCode;
    res.end(finalBuf);
  }

  _recordUsage(parsed, model) {
    let usage = null;
    if (parsed && parsed.usage) usage = parsed.usage;
    const { in: inTok, out: outTok } = extractUsage(usage);
    if (inTok || outTok) {
      this.spend.record(model, inTok, outTok, this.cfg.caps.prices);
      this.events.emit({ kind: 'usage', model, rulesVersion: this.rulesVersion(), detail: { in: inTok, out: outTok } });
    }
  }

  // Pipe an SSE stream through untouched while tapping usage numbers from the
  // events (Anthropic message_start/message_delta; OpenAI final usage chunk).
  _pipeAndTapUsage(upstreamRes, res, provider, model) {
    let acc = '';
    let inTok = 0;
    let outTok = 0;
    upstreamRes.on('data', (chunk) => {
      res.write(chunk); // pass through unbuffered
      acc += chunk.toString('utf8');
      // Parse complete events (separated by blank line).
      let idx;
      while ((idx = acc.indexOf('\n\n')) !== -1) {
        const raw = acc.slice(0, idx);
        acc = acc.slice(idx + 2);
        const dataLine = raw.split('\n').find((l) => l.startsWith('data:'));
        if (!dataLine) continue;
        const payload = dataLine.slice(5).trim();
        if (payload === '[DONE]') continue;
        let evt;
        try { evt = JSON.parse(payload); } catch { continue; }
        const u = evt.usage || (evt.message && evt.message.usage);
        if (u) {
          const ex = extractUsage(u);
          if (ex.in) inTok = ex.in;
          if (ex.out) outTok = Math.max(outTok, ex.out);
        }
      }
    });
    upstreamRes.on('end', () => {
      res.end();
      if (inTok || outTok) {
        this.spend.record(model, inTok, outTok, this.cfg.caps.prices);
        this.events.emit({ kind: 'usage', model, rulesVersion: this.rulesVersion(), detail: { in: inTok, out: outTok, streamed: true } });
      }
    });
    upstreamRes.on('error', () => { try { res.end(); } catch {} });
  }

  async _transparentForward(req, res, up, url, headers, rawBody) {
    const upstreamRes = await upstreamRequest(
      up.base, url.pathname, url.search, req.method, headers, rawBody
    );
    copyResHeaders(res, upstreamRes, { 'x-crag-gate-rules': this.rulesVersion() || 'none' });
    res.statusCode = upstreamRes.statusCode;
    upstreamRes.pipe(res);
  }

  listen(port, cb) {
    this.server = http.createServer(this.handler());
    this.server.listen(port, cb);
    return this.server;
  }

  close(cb) {
    this.rules.close();
    if (this.server) this.server.close(cb);
    else if (cb) cb();
  }
}

module.exports = { Gate, pickUpstream, capRefusalBody };
