'use strict';

// crag-gate CLI: start | init | status.

const fs = require('fs');
const path = require('path');
const { loadConfig } = require('./config');
const { Gate } = require('./proxy');
const { SpendStore, todayKey } = require('./spend');

const STARTER_CONFIG = {
  port: 8790,
  stateDir: '.crag-gate',
  rulesFile: 'AGENTS.md',
  anthropic: { baseUrl: 'https://api.anthropic.com' },
  openai: { baseUrl: 'https://api.openai.com' },
  caps: {
    dailyTokens: null,
    dailyUSD: null,
    perRequestMaxTokens: null,
    prices: {},
  },
  toolPolicy: {
    deny: [],
    forceNonStreaming: true,
  },
  capture: {
    webhookUrl: null,
  },
};

function parseArgs(argv) {
  const out = { _: [] };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a.startsWith('--')) {
      const key = a.slice(2);
      const next = argv[i + 1];
      if (next === undefined || next.startsWith('--')) {
        out[key] = true;
      } else {
        out[key] = next;
        i++;
      }
    } else {
      out._.push(a);
    }
  }
  return out;
}

function cmdInit(args) {
  const target = args.config || path.join(process.cwd(), 'crag-gate.json');
  if (fs.existsSync(target) && !args.force) {
    process.stderr.write(`crag-gate: ${target} already exists (use --force to overwrite)\n`);
    return 1;
  }
  fs.writeFileSync(target, JSON.stringify(STARTER_CONFIG, null, 2) + '\n');
  process.stdout.write(`crag-gate: wrote ${target}\n`);
  process.stdout.write('Next: point your harness baseURL at http://localhost:8790, then `crag-gate start`.\n');
  return 0;
}

function cmdStart(args) {
  const cfg = loadConfig(args.config);
  if (args.port) cfg.port = Number(args.port);
  const gate = new Gate(cfg);
  gate.listen(cfg.port, () => {
    process.stdout.write(`crag Gate listening on http://localhost:${cfg.port}\n`);
    process.stdout.write(`  rules: ${cfg.rulesFile || '(none)'} → version ${gate.rulesVersion() || 'none'}\n`);
    process.stdout.write(`  upstreams: anthropic=${cfg.anthropic.baseUrl} openai=${cfg.openai.baseUrl}\n`);
    process.stdout.write(`  stateDir: ${cfg.stateDir}\n`);
  });
  const shutdown = () => gate.close(() => process.exit(0));
  process.on('SIGINT', shutdown);
  process.on('SIGTERM', shutdown);
  return gate;
}

function cmdStatus(args) {
  const cfg = loadConfig(args.config);
  const spend = new SpendStore(cfg.stateDir, cfg.caps);
  const key = todayKey();
  const day = spend.today(key);
  const { RulesStore } = require('./rules');
  const rules = new RulesStore(cfg.rulesFile);
  process.stdout.write(`crag Gate status\n`);
  process.stdout.write(`  rules file:    ${cfg.rulesFile || '(none)'}\n`);
  process.stdout.write(`  rules version: ${rules.versionShort || 'none'}\n`);
  process.stdout.write(`  today (${key} UTC):\n`);
  process.stdout.write(`    tokens:   ${day.tokens}\n`);
  process.stdout.write(`    usd:      $${day.usd.toFixed(4)}\n`);
  process.stdout.write(`    requests: ${day.requests}\n`);
  const caps = cfg.caps || {};
  process.stdout.write(`  caps: dailyTokens=${caps.dailyTokens ?? '-'} dailyUSD=${caps.dailyUSD ?? '-'} perRequestMaxTokens=${caps.perRequestMaxTokens ?? '-'}\n`);
  return 0;
}

function run(argv) {
  const args = parseArgs(argv);
  const cmd = args._[0];
  switch (cmd) {
    case 'init':
      return cmdInit(args);
    case 'start':
      return cmdStart(args);
    case 'status':
      return cmdStatus(args);
    case 'help':
    case undefined:
      process.stdout.write(usage());
      return 0;
    default:
      process.stderr.write(`crag-gate: unknown command '${cmd}'\n\n${usage()}`);
      return 1;
  }
}

function usage() {
  return `crag Gate — the checkpoint every LLM request passes through

Usage:
  crag-gate init [--config <path>] [--force]   Write a starter crag-gate.json
  crag-gate start [--port <n>] [--config <p>]  Start the gateway proxy
  crag-gate status [--config <path>]           Show today's spend + rules version

Point your harness baseURL at http://localhost:8790 (default port).
`;
}

module.exports = { run, parseArgs, STARTER_CONFIG, usage };
