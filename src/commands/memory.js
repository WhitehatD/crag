'use strict';

/**
 * `crag memory` — lifecycle surface for the crag-anchor memory backend.
 *
 *   crag memory up        Start the engine daemon (crag-anchor, pip/docker
 *                         install) and wire this repo's .crag/mcp.json.
 *   crag memory status    Reachability + corpus stats of the configured backend.
 *   crag memory down      Stop the engine daemon (delegates to crag-anchor).
 *   crag memory register  Write .crag/mcp.json only (no daemon lifecycle).
 *
 * NOT part of the deterministic compile path: like `crag mcp` and
 * `crag distill`, this command is the opt-in bridge layer. Nothing under
 * src/compile/ imports this file, and it imports nothing from src/compile/.
 * The determinism guarantee of `crag compile` / `crag audit` (offline mode)
 * is untouched — the engine is an OPT-IN backend that this command manages.
 *
 * The engine itself (crag Anchor) is a separate install. It is NOT published
 * to PyPI yet — today it is installed from a monorepo checkout:
 *   git clone https://github.com/WhitehatD/crag && pip install -e crag/anchor
 * `crag memory up` shells out to the `crag-anchor` CLI when present and
 * fails with actionable install instructions when not. crag stays
 * zero-dependency — no python, no engine code, is vendored here.
 */

const fs = require('fs');
const path = require('path');
const { spawnSync } = require('child_process');
const { validateFlags } = require('../cli-args');
const { cliError, EXIT_USER } = require('../cli-errors');

const DEFAULT_ENGINE_URL = 'http://127.0.0.1:8786';
const HEALTH_TIMEOUT_MS = 3000;
const UP_WAIT_TOTAL_MS = 90000; // model load on first boot can take ~60s
const UP_POLL_INTERVAL_MS = 1500;

/**
 * Resolve the engine's REST base URL (for /health + /stats probes):
 * env CRAG_ANCHOR_URL > default loopback. NOTE this is the daemon's REST
 * surface, distinct from the MCP config in .crag/mcp.json (which describes
 * how MCP clients — crag-mcp federation, crag distill — reach the backend's
 * MCP server, usually stdio `crag-anchor mcp`).
 */
function engineUrl() {
  return process.env.CRAG_ANCHOR_URL || DEFAULT_ENGINE_URL;
}

/** GET <url><path> with a hard timeout. Returns parsed JSON or null. */
async function getJson(base, p, timeoutMs = HEALTH_TIMEOUT_MS) {
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), timeoutMs);
  try {
    const res = await fetch(base.replace(/\/$/, '') + p, { signal: ctrl.signal });
    if (!res.ok) return null;
    return await res.json();
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
  }
}

/** Is the `crag-anchor` CLI installed and on PATH? Returns its version or null. */
function engineCliVersion() {
  const probe = spawnSync('crag-anchor', ['--version'], {
    encoding: 'utf-8', timeout: 10000, shell: process.platform === 'win32',
  });
  if (probe.error || probe.status !== 0) return null;
  return String(probe.stdout || '').trim() || 'unknown';
}

/**
 * Write .crag/mcp.json in the EXACT shape src/mcp/config.js loadMemoryConfig
 * expects: a top-level `{command, args}` (stdio MCP backend) — the standard
 * wiring for a pip-installed engine is `{"command":"crag-anchor","args":["mcp"]}`.
 * Idempotent; refuses to clobber a DIFFERENT existing config unless --force.
 */
const STDIO_CONFIG = { command: 'crag-anchor', args: ['mcp'] };

function registerConfig(cwd, force) {
  const dir = path.join(cwd, '.crag');
  const cfgPath = path.join(dir, 'mcp.json');
  let existing = null;
  try { existing = JSON.parse(fs.readFileSync(cfgPath, 'utf-8')); } catch { /* absent/invalid */ }

  if (existing && (existing.command || existing.url)) {
    const same = existing.command === STDIO_CONFIG.command
      && JSON.stringify(existing.args || []) === JSON.stringify(STDIO_CONFIG.args);
    if (!same && !force) {
      cliError(
        `.crag/mcp.json already configures a memory backend (` +
        `${existing.command ? `command: ${existing.command}` : `url: ${existing.url}`}) — ` +
        `re-run with --force to overwrite with the crag-anchor stdio config.`, EXIT_USER);
    }
    if (same) return cfgPath; // already correctly wired
  }

  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(cfgPath, JSON.stringify(STDIO_CONFIG, null, 2) + '\n', 'utf-8');
  return cfgPath;
}

const INSTALL_HINT = `crag Anchor is not installed (the \`crag-anchor\` CLI is not on PATH).

  Anchor is not on PyPI yet — install it from source:
    git clone https://github.com/WhitehatD/crag
    cd crag && python3 -m venv .venv && . .venv/bin/activate
    pip install -e "anchor[embeddings]"
  (Windows: .venv\\Scripts\\activate. Docker/systemd/launchd paths are in
  anchor/packaging/README.md.)

  Then re-run: crag memory up`;

/**
 * Daemon-start+poll primitive, factored out of `up()` so `crag init`
 * (src/commands/init.js) can reuse it in-process without going through the
 * `crag memory up` CLI surface. Returns a result object instead of calling
 * cliError/process.exit — callers decide how to report failure.
 *
 * `opts.quiet` suppresses the progress lines (`starting crag-anchor ...`,
 * the `/health` polling dots) — `crag memory up`'s own CLI behavior passes
 * quiet:false and is unchanged; `crag init` passes quiet:true and reports
 * its own summary line instead.
 *
 * @param {string} cwd
 * @param {{ quiet?: boolean }} [opts]
 * @returns {Promise<{ ok: true, url: string, version: string, modelLoaded: boolean, alreadyRunning: boolean }
 *   | { ok: false, url: string, reason: 'not-installed'|'start-failed'|'timeout', detail?: string }>}
 */
async function ensureDaemonUp(cwd, opts = {}) {
  const quiet = !!opts.quiet;
  const url = engineUrl(cwd);

  // Already running? Nothing to start.
  const pre = await getJson(url, '/health');
  if (pre && pre.ok) {
    return { ok: true, url, version: pre.version || '?', modelLoaded: pre.model_loaded === true, alreadyRunning: true };
  }

  const version = engineCliVersion();
  if (!version) return { ok: false, url, reason: 'not-installed' };

  if (!quiet) console.log(`  starting crag-anchor (${version}) ...`);
  const start = spawnSync('crag-anchor', ['up', '--detach'], {
    encoding: 'utf-8', timeout: 60000, shell: process.platform === 'win32',
  });
  if (start.error || start.status !== 0) {
    return {
      ok: false, url, reason: 'start-failed',
      detail: (start.stderr || (start.error && start.error.message) || 'unknown error').trim(),
    };
  }

  // Poll /health until the model is loaded (first boot downloads/loads ~60s).
  const deadline = Date.now() + UP_WAIT_TOTAL_MS;
  if (!quiet) process.stdout.write('  waiting for /health ');
  while (Date.now() < deadline) {
    const h = await getJson(url, '/health');
    if (h && h.ok) {
      if (!quiet) process.stdout.write('\n');
      return { ok: true, url, version: h.version || '?', modelLoaded: h.model_loaded === true, alreadyRunning: false };
    }
    if (!quiet) process.stdout.write('.');
    await new Promise((r) => setTimeout(r, UP_POLL_INTERVAL_MS));
  }
  if (!quiet) process.stdout.write('\n');
  return { ok: false, url, reason: 'timeout' };
}

async function up(cwd, args) {
  const result = await ensureDaemonUp(cwd, { quiet: false });
  if (!result.ok) {
    if (result.reason === 'not-installed') cliError(INSTALL_HINT, EXIT_USER);
    else if (result.reason === 'start-failed') cliError(`crag-anchor up failed: ${result.detail}`, EXIT_USER);
    else cliError(`engine did not become healthy at ${result.url} within ${UP_WAIT_TOTAL_MS / 1000}s — check \`crag-anchor logs\`.`, EXIT_USER);
    return;
  }

  const cfgPath = registerConfig(cwd, args.includes('--force'));
  if (result.alreadyRunning) {
    console.log(`  engine already running at ${result.url} (version ${result.version})`);
  } else {
    console.log(`  engine up at ${result.url} (version ${result.version}, model_loaded=${result.modelLoaded})`);
  }
  console.log(`  wired: ${path.relative(cwd, cfgPath)}`);
  installLifecycleHooks(cwd);
  printMcpHint();
}

/**
 * Scan a single directory for an executable named `name` (+ PATHEXT
 * extensions on Windows). Config-shape presence check only — never spawns
 * anything, so it's safe to use on a binary that would otherwise hang
 * waiting on stdin (crag-anchor-mcp is an MCP stdio server).
 */
function findExecutableInDir(dir, name) {
  const win = process.platform === 'win32';
  const exts = win ? String(process.env.PATHEXT || '.EXE;.CMD;.BAT').split(';') : [''];
  for (const ext of exts) {
    const candidate = ext && !name.toLowerCase().endsWith(ext.toLowerCase()) ? path.join(dir, name + ext) : path.join(dir, name);
    try {
      if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) return candidate;
    } catch { /* ignore */ }
  }
  return null;
}

/** Resolve `name` against every directory on PATH. Returns the first match or null. */
function commandExistsOnPath(name) {
  const dirs = String(process.env.PATH || process.env.Path || '').split(path.delimiter).filter(Boolean);
  for (const dir of dirs) {
    const found = findExecutableInDir(dir, name);
    if (found) return found;
  }
  return null;
}

/**
 * Resolve the `crag-anchor-mcp` binary `crag init` should register with
 * `claude mcp add`. Config-shape resolution only — never executes the
 * candidate (it's an MCP stdio server; probing it with e.g. `--version`
 * would hang waiting on stdin, not exit).
 *
 *   1. <cwd>/.venv/Scripts/crag-anchor-mcp.exe (win) or
 *      <cwd>/.venv/bin/crag-anchor-mcp (posix) — the project-local venv
 *      install, the documented source-checkout dev flow (see INSTALL_HINT).
 *   2. crag-anchor-mcp resolved from PATH (a global/activated install).
 *   3. null — not found; caller reports and skips, never throws.
 *
 * @param {string} cwd
 * @returns {string|null}
 */
function resolveAnchorMcpBinary(cwd) {
  const win = process.platform === 'win32';
  const localName = win ? 'crag-anchor-mcp.exe' : 'crag-anchor-mcp';
  const local = path.join(cwd, '.venv', win ? 'Scripts' : 'bin', localName);
  if (fs.existsSync(local)) return local;
  return commandExistsOnPath('crag-anchor-mcp');
}

async function status(cwd) {
  const url = engineUrl(cwd);
  const cfgPath = path.join(cwd, '.crag', 'mcp.json');
  const wired = fs.existsSync(cfgPath);

  const h = await getJson(url, '/health');
  if (!h || !h.ok) {
    console.log(`  engine: DOWN (${url})`);
    console.log(`  wired:  ${wired ? '.crag/mcp.json present' : 'not wired (run \`crag memory up\`)'}`);
    process.exitCode = 1;
    return;
  }
  const stats = await getJson(url, '/stats');
  console.log(`  engine: UP at ${url}`);
  console.log(`  version: ${h.version || '?'}   model_loaded: ${h.model_loaded === true}`);
  if (stats && typeof stats === 'object') {
    const ic = stats.insight_counts || {};
    const n = (v) => (typeof v === 'number' ? v : '?');
    console.log(`  corpus: ${n(ic.active)} active insights / ${n(ic.principles)} principles`);
  }
  console.log(`  wired:  ${wired ? '.crag/mcp.json present' : 'not wired (run \`crag memory up\`)'}`);
}

function down() {
  const version = engineCliVersion();
  if (!version) cliError(INSTALL_HINT, EXIT_USER);
  const stop = spawnSync('crag-anchor', ['down'], {
    encoding: 'utf-8', timeout: 60000, shell: process.platform === 'win32',
  });
  if (stop.error || stop.status !== 0) {
    cliError(`crag-anchor down failed: ${(stop.stderr || stop.error && stop.error.message || 'unknown error').trim()}`, EXIT_USER);
  }
  console.log('  engine stopped.');
}

function printMcpHint() {
  // Was `claude mcp add crag crag-mcp` -- the Node governance-tools gateway
  // binary. Corrected 2026-08-26: `crag init` registers `crag-anchor-mcp`
  // (Python, the actual memory server) under the SAME server name `crag`.
  // Printing the old command here told users to overwrite a correct
  // registration with the wrong binary under an identical name -- run it
  // and `claude mcp add crag crag-mcp`'s real error was silent, since it
  // just re-registers "crag" pointing somewhere else. `crag init` runs the
  // real command for real (not a printed hint) with the right binary.
  console.log(`
  Memory tools need an MCP registration to reach your harness. Run:
    crag init
  (wires the real crag-anchor-mcp server, hooks, and self-tests the chain)
  Verified principles compile into governance with:
    crag distill`);
}

/**
 * Wire the deterministic session lifecycle hooks (SessionStart/SessionEnd/
 * UserPromptSubmit) into .claude/settings.json once the engine is up.
 * Idempotent + merge-safe. Prints ONE line on success. Best-effort: a
 * hook-install failure must not fail `crag memory up` — the engine is
 * already running, which is the point.
 */
function installLifecycleHooks(cwd) {
  try {
    const { installHooks, printInstalledLine } = require('./hooks');
    installHooks(cwd);
    printInstalledLine();
  } catch { /* non-fatal — install later via `crag hooks install` */ }
}

async function memory(args) {
  validateFlags('memory', args, { boolean: ['--force'], string: ['--url'] });
  const cwd = process.cwd();
  const sub = (args.find((a) => !a.startsWith('-')) || 'status').toLowerCase();

  const urlFlagIdx = args.findIndex((a) => a === '--url' || a.startsWith('--url='));
  if (urlFlagIdx !== -1) {
    const v = args[urlFlagIdx].includes('=')
      ? args[urlFlagIdx].split('=')[1]
      : args[urlFlagIdx + 1];
    if (v) process.env.CRAG_ANCHOR_URL = v;
  }

  if (sub === 'up') return up(cwd, args);
  if (sub === 'status') return status(cwd);
  if (sub === 'down') return down();
  if (sub === 'register') {
    const cfgPath = registerConfig(cwd, args.includes('--force'));
    console.log(`  wired: ${path.relative(cwd, cfgPath)} (stdio: crag-anchor mcp)`);
    return;
  }
  cliError(`unknown subcommand \`${sub}\` — expected up | status | down | register`, EXIT_USER);
}

module.exports = { memory, engineUrl, registerConfig, ensureDaemonUp, resolveAnchorMcpBinary };
