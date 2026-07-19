'use strict';

// Violation + telemetry capture. Appends JSONL events to <stateDir>/events.jsonl
// and (optionally) POSTs each event to a webhook fire-and-forget.
//
// This is the versioned contract seam to crag Anchor: the schema below is
// `gate-events/v1`. See README.
//
// Event shape (gate-events/v1):
//   { ts, kind, model, route, rulesVersion, detail }
//   kind ∈ request | blocked_tool | cap_refusal | usage

const fs = require('fs');
const path = require('path');
const http = require('http');
const https = require('https');

class EventSink {
  constructor(stateDir, webhookUrl) {
    this.file = path.join(stateDir, 'events.jsonl');
    this.stateDir = stateDir;
    this.webhookUrl = webhookUrl || null;
    this.schema = 'gate-events/v1';
  }

  emit(evt) {
    const record = {
      ts: new Date().toISOString(),
      schema: this.schema,
      kind: evt.kind,
      model: evt.model || null,
      route: evt.route || null,
      rulesVersion: evt.rulesVersion || null,
      detail: evt.detail || null,
    };
    this._append(record);
    if (this.webhookUrl) this._webhook(record);
    return record;
  }

  _append(record) {
    try {
      fs.mkdirSync(this.stateDir, { recursive: true });
      fs.appendFileSync(this.file, JSON.stringify(record) + '\n');
    } catch {
      // Telemetry must never break the proxy path.
    }
  }

  _webhook(record) {
    try {
      const url = new URL(this.webhookUrl);
      const lib = url.protocol === 'https:' ? https : http;
      const body = JSON.stringify(record);
      const req = lib.request(url, {
        method: 'POST',
        headers: { 'content-type': 'application/json', 'content-length': Buffer.byteLength(body) },
        timeout: 1000,
      });
      req.on('error', () => {}); // fire-and-forget
      req.on('timeout', () => req.destroy());
      req.write(body);
      req.end();
    } catch {
      // ignore
    }
  }
}

module.exports = { EventSink };
