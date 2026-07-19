'use strict';

/**
 * `crag up` / `crag down` — the loop lifecycle (monorepo source-tree only).
 *
 * "crag = the loop": Anchor (memory) + Gate (enforcement) run as two local
 * background processes. This command starts/stops them from a MONOREPO
 * checkout (this repo, with anchor/ + gate/ subtrees present) — it is NOT
 * how a published `npm install @whitehatd/crag` user gets the loop running,
 * because anchor/ and gate/ are deliberately excluded from the npm tarball
 * (see package.json `files`). Packaged users keep using `crag memory up`
 * (pip-installed crag-anchor CLI) + a separately-installed crag-gate.
 *
 * Design:
 *   - Port-occupied is treated as HEALTHY, never as a failure. A dogfooder
 *     may already be running the daemon under a different supervisor
 *     (Task Scheduler, systemd, another terminal) — `crag up` must not try
 *     to double-start it or report an error in that case.
 *   - Only processes THIS command spawned get a pidfile under
 *     ~/.crag/run/<organ>.json. `crag down` only ever kills a PID it owns
 *     (read from that pidfile) — never "whatever is holding the port".
 *   - Kept deliberately small and dependency-free (built-in http/net/child_process
 *     only), matching the rest of the CLI's zero-dep invariant.
 */

const fs = require('fs');
const net = require('net');
const path = require('path');
const { spawn, spawnSync } = require('child_process');
const { validateFlags } = require('../cli-args');
const { EXIT_USER } = require('../cli-errors');
const { userCragDir } = require('../governance/layer-paths');
const { atomicWrite } = require('../compile/atomic-write');
const { G, R, Y, GRAY, X } = require('../colors');

// ── Ports / URLs ───────────────────────────────────────────────────────────

function anchorUrl() { return process.env.CRAG_ANCHOR_URL || 'http://127.0.0.1:8786'; }
function anchorPort() { try { return Number(new URL(anchorUrl()).port) || 8786; } catch { return 8786; } }
function gatePort() { return Number(process.env.CRAG_GATE_PORT) || 8790; }
function gateUrl() { return process.env.CRAG_GATE_URL || `http://127.0.0.1:${gatePort()}`; }

// ── Repo-root resolution ────────────────────────────────────────────────────
// This file always ships at <repoRoot>/src/commands/up.js (root-as-tool
// sovereignty rule — the CLI's own layout never moves), so the parent-of-
// parent of this file's directory IS the repo root.
function repoRoot() { return path.resolve(__dirname, '..', '..'); }

// ── Pidfiles (~/.crag/run/<organ>.json) ─────────────────────────────────────

function runDir() { return path.join(userCragDir(), 'run'); }
function pidFilePath(organ) { return path.join(runDir(), `${organ}.json`); }

function writePidFile(organ, data) {
  atomicWrite(pidFilePath(organ), JSON.stringify(data, null, 2) + '\n');
}
function readPidFile(organ) {
  try { return JSON.parse(fs.readFileSync(pidFilePath(organ), 'utf-8')); } catch { return null; }
}
function removePidFile(organ) {
  try { fs.unlinkSync(pidFilePath(organ)); } catch { /* already gone */ }
}

/** Signal-0 liveness probe. Works cross-platform (Node emulates it on Windows). */
function isAlive(pid) {
  try { process.kill(pid, 0); return true; } catch (err) { return err.code === 'EPERM'; }
}

/** Cross-platform process termination for a PID we own. */
function killProcess(pid) {
  if (process.platform === 'win32') {
    spawnSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' });
  } else {
    try { process.kill(pid, 'SIGTERM'); } catch { /* already dead */ }
  }
}

// ── Port probing ─────────────────────────────────────────────────────────

/** Is something listening on host:port? Pure TCP connect — no HTTP assumption. */
function isPortOpen(host, port, timeoutMs = 800) {
  return new Promise((resolve) => {
    const sock = new net.Socket();
    let done = false;
    const finish = (result) => {
      if (done) return;
      done = true;
      sock.destroy();
      resolve(result);
    };
    sock.setTimeout(timeoutMs);
    sock.once('connect', () => finish(true));
    sock.once('timeout', () => finish(false));
    sock.once('error', () => finish(false));
    sock.connect(port, host);
  });
}

/** Poll isPortOpen until it returns true or the deadline passes. */
async function waitForPort(host, port, totalMs, intervalMs) {
  const deadline = Date.now() + totalMs;
  while (Date.now() < deadline) {
    if (await isPortOpen(host, port, Math.min(intervalMs, 1000))) return true;
    await new Promise((r) => setTimeout(r, intervalMs));
  }
  return false;
}

/** Best-effort GET <base><path> for a version string; never throws. */
async function getJson(base, p, timeoutMs = 1500) {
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

// ── Python resolution ───────────────────────────────────────────────────

function resolvePython() {
  for (const cmd of ['python', 'python3']) {
    const probe = spawnSync(cmd, ['--version'], { stdio: 'ignore', shell: process.platform === 'win32' });
    if (!probe.error && probe.status === 0) return cmd;
  }
  return null;
}

// ── Organ startup ────────────────────────────────────────────────────────

async function startAnchor(root) {
  const host = '127.0.0.1';
  const port = anchorPort();

  if (await isPortOpen(host, port)) {
    const h = await getJson(anchorUrl(), '/health');
    console.log(`  ${G}\u2713${X} anchor already running on :${port}${h && h.version ? ` (v${h.version})` : ' (port occupied \u2014 assumed healthy)'}`);
    return 'already';
  }

  const anchorDir = path.join(root, 'anchor');
  const daemonScript = path.join(anchorDir, 'apps', 'daemon', 'engine_daemon.py');
  if (!fs.existsSync(daemonScript)) {
    console.log(`  ${Y}!${X} anchor: anchor/ not found in this checkout \u2014 this is likely the`);
    console.log(`      published npm package (anchor/ ships in the monorepo source tree only).`);
    console.log(`      Use \`crag memory up\` (pip-installed crag-anchor) instead.`);
    return 'unavailable';
  }

  const py = resolvePython();
  if (!py) {
    console.log(`  ${R}\u2717${X} anchor: no \`python\` or \`python3\` found on PATH`);
    return 'failed';
  }

  const child = spawn(py, [daemonScript], {
    cwd: anchorDir,
    detached: true,
    stdio: 'ignore',
    shell: process.platform === 'win32',
  });
  child.unref();
  writePidFile('anchor', {
    pid: child.pid, port, cmd: `${py} ${daemonScript}`, startedAt: new Date().toISOString(),
  });

  const healthy = await waitForPort(host, port, 30000, 1000);
  if (healthy) {
    console.log(`  ${G}\u2713${X} anchor started (pid ${child.pid}) on :${port}`);
    return 'started';
  }
  console.log(`  ${Y}!${X} anchor: spawned (pid ${child.pid}) but did not open :${port} within 30s \u2014 check anchor/logs/`);
  return 'unhealthy';
}

async function startGate(root) {
  const host = '127.0.0.1';
  const port = gatePort();

  if (await isPortOpen(host, port)) {
    console.log(`  ${G}\u2713${X} gate already running on :${port} (port occupied \u2014 assumed healthy)`);
    return 'already';
  }

  const gateDir = path.join(root, 'gate');
  const gateBin = path.join(gateDir, 'bin', 'crag-gate.js');
  if (!fs.existsSync(gateBin)) {
    console.log(`  ${Y}!${X} gate: gate/ not found in this checkout \u2014 this is likely the published`);
    console.log(`      npm package. Install \`@whitehatd/crag-gate\` separately instead.`);
    return 'unavailable';
  }

  const child = spawn(process.execPath, [gateBin, 'start', '--port', String(port)], {
    cwd: root, // default config discovery: cwd/crag-gate.json if present
    detached: true,
    stdio: 'ignore',
  });
  child.unref();
  writePidFile('gate', {
    pid: child.pid, port, cmd: `node ${gateBin} start`, startedAt: new Date().toISOString(),
  });

  const healthy = await waitForPort(host, port, 8000, 500);
  if (healthy) {
    console.log(`  ${G}\u2713${X} gate started (pid ${child.pid}) on :${port}`);
    return 'started';
  }
  console.log(`  ${Y}!${X} gate: spawned (pid ${child.pid}) but did not open :${port} within 8s`);
  return 'unhealthy';
}

// ── Onboarding lines ─────────────────────────────────────────────────────
// Deliberately conservative: only harnesses with a CONFIRMED env-var baseURL
// override are listed. Guessing at undocumented integration behavior for the
// other satellite targets would print instructions that might not work.
const ONBOARDING_ENV = {
  claude: { var: 'ANTHROPIC_BASE_URL', label: 'Claude Code' },
};

/** Pure — no fs/network. Testable with a fake target list + platform string. */
function renderOnboardingLines(targetIds, port, platform) {
  const lines = [];
  for (const id of targetIds) {
    const spec = ONBOARDING_ENV[id];
    if (!spec) continue;
    const value = `http://localhost:${port}`;
    const line = platform === 'win32' ? `set ${spec.var}=${value}` : `export ${spec.var}=${value}`;
    lines.push(`  ${spec.label}: ${line}`);
  }
  return lines;
}

function printOnboarding(cwd) {
  let targetIds = [];
  try {
    const { resolveTargets } = require('../compile/detect');
    targetIds = resolveTargets(cwd, { persist: false }).targets;
  } catch { /* detection is best-effort — never block `crag up` on it */ }

  const lines = renderOnboardingLines(targetIds, gatePort(), process.platform);
  if (lines.length === 0) return;
  console.log('');
  console.log('  Point your harness at the loop:');
  for (const l of lines) console.log(l);
}

// ── crag up --status ──────────────────────────────────────────────────────

async function printLoopStatus() {
  const aOpen = await isPortOpen('127.0.0.1', anchorPort());
  const gOpen = await isPortOpen('127.0.0.1', gatePort());
  console.log('');
  console.log(`  ${aOpen ? G + '\u2713' : R + '\u2717'}${X} anchor  ${anchorUrl()}${aOpen ? '' : ' (unreachable)'}`);
  console.log(`  ${gOpen ? G + '\u2713' : R + '\u2717'}${X} gate    ${gateUrl()}${gOpen ? '' : ' (unreachable)'}`);
  console.log('');
  if (!aOpen || !gOpen) process.exitCode = EXIT_USER;
}

// ── crag up / crag down ─────────────────────────────────────────────────

async function up(args) {
  validateFlags('up', args, { boolean: ['--status'] });
  if (args.includes('--status')) return printLoopStatus();

  const root = repoRoot();
  console.log('  starting the loop...');
  const anchorResult = await startAnchor(root);
  const gateResult = await startGate(root);
  printOnboarding(process.cwd());

  const ok = new Set(['already', 'started']);
  if (!ok.has(anchorResult) && !ok.has(gateResult)) process.exitCode = EXIT_USER;
}

async function down(args) {
  validateFlags('down', args, {});
  for (const organ of ['anchor', 'gate']) {
    const data = readPidFile(organ);
    if (!data || !data.pid) {
      console.log(`  ${GRAY}\u00b7${X} ${organ}: no pidfile (not started by \`crag up\`)`);
      continue;
    }
    if (!isAlive(data.pid)) {
      console.log(`  ${GRAY}\u00b7${X} ${organ}: pidfile stale (pid ${data.pid} not running) \u2014 removed`);
      removePidFile(organ);
      continue;
    }
    killProcess(data.pid);
    removePidFile(organ);
    console.log(`  ${G}\u2713${X} ${organ}: stopped (pid ${data.pid})`);
  }
}

module.exports = {
  up, down,
  // exported for unit tests (pure/near-pure pieces only)
  isPortOpen, renderOnboardingLines,
  writePidFile, readPidFile, removePidFile, pidFilePath,
  isAlive, anchorUrl, anchorPort, gateUrl, gatePort, repoRoot,
};
