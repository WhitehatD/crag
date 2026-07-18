'use strict';

// Config loading + defaults for crag Gate.
// Config file is JSON (crag-gate.json). All fields optional; sane defaults below.

const fs = require('fs');
const path = require('path');

// Default per-model price table (USD per 1M tokens). Overridable via config.caps.prices.
// Values are approximate list prices; users SHOULD override to their negotiated rates.
const DEFAULT_PRICES = {
  // Anthropic
  'claude-3-5-sonnet': { in: 3.0, out: 15.0 },
  'claude-3-5-haiku': { in: 0.8, out: 4.0 },
  'claude-3-opus': { in: 15.0, out: 75.0 },
  'claude-sonnet-4': { in: 3.0, out: 15.0 },
  'claude-opus-4': { in: 15.0, out: 75.0 },
  // OpenAI
  'gpt-4o': { in: 2.5, out: 10.0 },
  'gpt-4o-mini': { in: 0.15, out: 0.6 },
  'gpt-4.1': { in: 2.0, out: 8.0 },
  'gpt-4.1-mini': { in: 0.4, out: 1.6 },
  'o3': { in: 2.0, out: 8.0 },
};

function defaults() {
  return {
    port: 8790,
    stateDir: '.crag-gate',
    rulesFile: null, // path to rules text (AGENTS.md / compiled block)
    anthropic: { baseUrl: 'https://api.anthropic.com' },
    openai: { baseUrl: 'https://api.openai.com' },
    caps: {
      dailyTokens: null, // number | null (disabled)
      dailyUSD: null, // number | null (disabled)
      perRequestMaxTokens: null, // number | null (disabled)
      prices: {}, // model -> {in, out} overrides, merged over DEFAULT_PRICES
    },
    toolPolicy: {
      deny: [], // [{ toolName: "exact-or-/regex/", paramPattern?: "regex" }]
      forceNonStreaming: true,
    },
    capture: {
      webhookUrl: null, // POST each event fire-and-forget
    },
  };
}

// Deep merge plain objects (arrays replaced, not merged).
function merge(base, over) {
  if (over === undefined || over === null) return base;
  if (Array.isArray(base) || Array.isArray(over)) return over;
  if (typeof base !== 'object' || typeof over !== 'object') return over;
  const out = { ...base };
  for (const k of Object.keys(over)) {
    out[k] = k in base ? merge(base[k], over[k]) : over[k];
  }
  return out;
}

// Load config from a file path (or cwd/crag-gate.json). Returns merged config.
function loadConfig(configPath) {
  const d = defaults();
  let filePath = configPath || path.join(process.cwd(), 'crag-gate.json');
  let raw = null;
  if (fs.existsSync(filePath)) {
    raw = JSON.parse(fs.readFileSync(filePath, 'utf8'));
  } else if (configPath) {
    throw new Error(`config file not found: ${configPath}`);
  }
  const cfg = raw ? merge(d, raw) : d;
  cfg._configPath = fs.existsSync(filePath) ? filePath : null;
  // Resolve stateDir relative to cwd.
  cfg.stateDir = path.resolve(process.cwd(), cfg.stateDir);
  if (cfg.rulesFile) cfg.rulesFile = path.resolve(process.cwd(), cfg.rulesFile);
  // Merged price table.
  cfg.caps.prices = merge(DEFAULT_PRICES, cfg.caps.prices || {});
  return cfg;
}

module.exports = { loadConfig, defaults, DEFAULT_PRICES, merge };
