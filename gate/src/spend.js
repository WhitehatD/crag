'use strict';

// Spend tracking + caps. Day-keyed counters persisted to <stateDir>/spend.json
// via atomic write (temp file + rename). Caps are checked BEFORE forwarding
// (pre-flight, using the request's declared max_tokens where available) and
// counters are updated AFTER a response yields usage.

const fs = require('fs');
const path = require('path');

function todayKey(d = new Date()) {
  // UTC day key: YYYY-MM-DD.
  return d.toISOString().slice(0, 10);
}

// Normalize a model id to a price-table key (best-effort prefix match).
function priceFor(model, prices) {
  if (!model) return null;
  if (prices[model]) return prices[model];
  // Longest-prefix match so "claude-3-5-sonnet-20241022" hits "claude-3-5-sonnet".
  let best = null;
  let bestLen = -1;
  for (const key of Object.keys(prices)) {
    if (model.startsWith(key) && key.length > bestLen) {
      best = prices[key];
      bestLen = key.length;
    }
  }
  return best;
}

function usdCost(model, inTokens, outTokens, prices) {
  const p = priceFor(model, prices);
  if (!p) return 0;
  return (inTokens / 1e6) * (p.in || 0) + (outTokens / 1e6) * (p.out || 0);
}

class SpendStore {
  constructor(stateDir, caps) {
    this.file = path.join(stateDir, 'spend.json');
    this.caps = caps || {};
    this.stateDir = stateDir;
    this.data = { days: {} };
    this._load();
  }

  _load() {
    try {
      this.data = JSON.parse(fs.readFileSync(this.file, 'utf8'));
      if (!this.data.days) this.data.days = {};
    } catch {
      this.data = { days: {} };
    }
  }

  _day(key = todayKey()) {
    if (!this.data.days[key]) {
      this.data.days[key] = { tokens: 0, usd: 0, requests: 0 };
    }
    return this.data.days[key];
  }

  // Atomic persist: write temp, fsync-ish via rename.
  _persist() {
    fs.mkdirSync(this.stateDir, { recursive: true });
    const tmp = this.file + '.' + process.pid + '.tmp';
    fs.writeFileSync(tmp, JSON.stringify(this.data, null, 2));
    fs.renameSync(tmp, this.file);
  }

  today(key = todayKey()) {
    return this._day(key);
  }

  // Pre-flight cap check. `requestedMaxTokens` is the request's declared
  // max_tokens (may be undefined). Returns { ok, reason?, detail? }.
  checkBeforeForward(requestedMaxTokens) {
    const day = this._day();
    const c = this.caps;
    if (c.perRequestMaxTokens != null && requestedMaxTokens != null &&
        requestedMaxTokens > c.perRequestMaxTokens) {
      return {
        ok: false,
        reason: 'per_request_max_tokens',
        detail: `requested max_tokens ${requestedMaxTokens} exceeds perRequestMaxTokens ${c.perRequestMaxTokens}`,
      };
    }
    if (c.dailyTokens != null && day.tokens >= c.dailyTokens) {
      return {
        ok: false,
        reason: 'daily_tokens',
        detail: `daily token cap ${c.dailyTokens} reached (used ${day.tokens})`,
      };
    }
    if (c.dailyUSD != null && day.usd >= c.dailyUSD) {
      return {
        ok: false,
        reason: 'daily_usd',
        detail: `daily USD cap ${c.dailyUSD} reached (used ${day.usd.toFixed(4)})`,
      };
    }
    return { ok: true };
  }

  // Record usage after a response. tokens = in+out. Persists atomically.
  record(model, inTokens, outTokens, prices) {
    const day = this._day();
    const total = (inTokens || 0) + (outTokens || 0);
    day.tokens += total;
    day.usd += usdCost(model, inTokens || 0, outTokens || 0, prices);
    day.requests += 1;
    this._persist();
    return day;
  }
}

// Extract {inTokens, outTokens} from a provider usage object (both shapes).
function extractUsage(usage) {
  if (!usage || typeof usage !== 'object') return { in: 0, out: 0 };
  // Anthropic: input_tokens / output_tokens.
  // OpenAI: prompt_tokens / completion_tokens.
  const inTok = usage.input_tokens != null ? usage.input_tokens
    : (usage.prompt_tokens != null ? usage.prompt_tokens : 0);
  const outTok = usage.output_tokens != null ? usage.output_tokens
    : (usage.completion_tokens != null ? usage.completion_tokens : 0);
  return { in: inTok || 0, out: outTok || 0 };
}

module.exports = { SpendStore, extractUsage, usdCost, priceFor, todayKey };
