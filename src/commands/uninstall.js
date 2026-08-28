'use strict';

/**
 * `crag uninstall` — the exact inverse of the machine-level parts of
 * `crag init`: removes the 3 global session-lifecycle hooks from
 * `~/.claude/settings.json` and unregisters the `crag` MCP server. Never
 * touches project content — AGENTS.md files, `.crag/` directories and any
 * project-scoped `.claude/settings.json` a repo carries are left exactly as
 * they are; this command only undoes what `crag init` installs at the
 * machine level, mirroring "install once for the PC, uninstall removes it."
 *
 * Every step is best-effort and independent: a failure in one (e.g. `claude`
 * not on PATH) is reported and does not block the others, matching `crag
 * init`'s own never-abort-the-whole-run design.
 *
 * The daemon itself is left running by default — it is harmless idle
 * infrastructure once nothing points at it, and other things on this
 * machine (crag-cloud sync, the operator's own ops/ scripts) may still use
 * it. Pass `--stop-daemon` to also stop it via `crag-anchor down`.
 */

const fs = require('fs');
const os = require('os');
const path = require('path');
const { execFileSync, execSync } = require('child_process');
const { validateFlags } = require('../cli-args');
const { uninstallHooks, globalSettingsPath } = require('./hooks');
const { engineUrl, getJson } = require('./cockpit-client');
const { G, Y, R, D, B, X } = require('../colors');

const MCP_REMOVE_TIMEOUT_MS = 20000;

/**
 * Is `crag` currently registered as a user-scope MCP server? Reads
 * `~/.claude.json` directly (`mcpServers.crag`) rather than trusting a
 * command's exit code — verified 2026-08-28 that an operator's own
 * `claude` PATH wrapper (a launcher script injecting extra flags before the
 * subcommand) can swallow `claude mcp remove ...` entirely, exit 0, and
 * print the REPL banner instead of running the removal. Exit 0 there means
 * "the wrapper ran", not "the registration is gone" — so this checks the
 * actual file `claude` itself reads, the only ground truth available
 * without trusting the CLI we just proved can silently no-op.
 */
function isMcpRegistered() {
  const registryPath = path.join(os.homedir(), '.claude.json');
  let raw;
  try {
    raw = fs.readFileSync(registryPath, 'utf-8');
  } catch (err) {
    // A registry file that has NEVER existed is a definitive answer, not an
    // unknown: `claude` creates it on first registration, so its absence
    // means nothing is registered. Folding this into "can't verify" made a
    // clean machine report a red "MCP failed" on uninstall instead of an
    // accurate "nothing to remove" — wrong for exactly the fresh-install
    // case this command exists to serve.
    if (err && err.code === 'ENOENT') return false;
    return null; // exists but unreadable — genuinely unknown
  }
  try {
    const parsed = JSON.parse(raw);
    return Boolean(parsed && parsed.mcpServers && Object.prototype.hasOwnProperty.call(parsed.mcpServers, 'crag'));
  } catch {
    // Present but corrupt — cannot claim to know either way. Never report
    // success we didn't actually confirm.
    return null;
  }
}

// Mirrors quoteWinArg in init.js: cmd.exe expands %VAR% before quoting
// applies, so an argument containing `%` cannot be passed safely on a
// runtime `cmd /c` line. Refusing is the correct behavior, not a workaround.
function quoteWinArg(arg) {
  const clean = String(arg).replace(/"/g, '');
  if (clean.includes('%')) {
    throw new Error(`refusing to pass an argument containing '%' to the Windows shell: ${JSON.stringify(arg)}`);
  }
  return /[\s&|<>^()]/.test(clean) ? `"${clean}"` : clean;
}

function runClaude(argv) {
  const opts = { encoding: 'utf-8', timeout: MCP_REMOVE_TIMEOUT_MS, stdio: ['ignore', 'pipe', 'pipe'] };
  if (process.platform !== 'win32') return execFileSync('claude', argv, opts);
  return execSync(['claude', ...argv.map(quoteWinArg)].join(' '), opts);
}

function isCommandNotFound(err) {
  if (err && err.code === 'ENOENT') return true;
  const text = `${(err && err.stderr) || ''}${(err && err.message) || ''}`;
  return /not recognized|command not found|no such file or directory/i.test(text);
}

/**
 * `claude mcp remove --scope user crag`. Never trusts the command's exit
 * code alone — checks `~/.claude.json` before AND after, since exit 0 can
 * mean "a PATH-shadowing wrapper swallowed the subcommand" as easily as
 * "removed" (see isMcpRegistered's doc comment for how this was found).
 * @returns {{ status: 'removed'|'absent'|'skipped'|'failed', reason?: string }}
 */
function unregisterClaudeMcp() {
  const before = isMcpRegistered();
  if (before === false) return { status: 'absent' };

  try {
    runClaude(['mcp', 'remove', '--scope', 'user', 'crag']);
  } catch (err) {
    if (isCommandNotFound(err)) {
      return { status: 'skipped', reason: '`claude` CLI not found on PATH' };
    }
    const text = `${(err && err.stdout) || ''}\n${(err && err.stderr) || ''}\n${(err && err.message) || ''}`;
    if (/no such|not found|does not exist/i.test(text)) {
      return { status: 'absent' };
    }
    // Fall through to the post-check even on a non-zero exit — some
    // `claude` builds report a benign warning on stderr while still
    // succeeding, and the file check is the only thing that matters.
  }

  const after = isMcpRegistered();
  if (after === false) return { status: 'removed' };
  if (after === true) {
    return {
      status: 'failed',
      reason: 'still registered after running `claude mcp remove` — your `claude` on PATH may be a wrapper that did not actually run the subcommand (check `where claude` / `which claude`)',
    };
  }
  // Could not read ~/.claude.json to confirm either way — never claim success
  // we did not verify.
  return { status: 'failed', reason: 'could not verify against ~/.claude.json — ran the remove command but cannot confirm the result' };
}

/** True once the daemon stops answering /health — never throws. */
async function isDaemonUp() {
  const data = await getJson(engineUrl(), '/health', 2000);
  return Boolean(data && data.ok);
}

/**
 * `crag-anchor down`, then CONFIRM it actually stopped by polling /health —
 * same reasoning as the MCP fix above: exit 0 proves the CLI ran, not that
 * the daemon died. Best-effort throughout: a stop failure is reported, not
 * fatal, since the daemon may not be under this machine's supervision (e.g.
 * the operator's own Task Scheduler setup) or may already be down.
 * @returns {Promise<{ status: 'stopped'|'skipped'|'failed', reason?: string }>}
 */
async function stopDaemon() {
  if (!(await isDaemonUp())) return { status: 'stopped', reason: 'already down' };

  const { spawnSync } = require('child_process');
  const res = spawnSync('crag-anchor', ['down'], {
    encoding: 'utf-8', timeout: 60000, shell: process.platform === 'win32',
  });
  if (res.error) {
    return { status: 'skipped', reason: res.error.code === 'ENOENT' ? 'crag-anchor CLI not found on PATH' : res.error.message };
  }
  if (res.status !== 0) {
    return { status: 'failed', reason: (res.stderr || '').trim() || `exit ${res.status}` };
  }

  // Poll briefly instead of trusting exit 0 outright — the daemon can take
  // a moment to release the port.
  for (let i = 0; i < 5; i++) {
    if (!(await isDaemonUp())) return { status: 'stopped' };
    await new Promise((r) => setTimeout(r, 500));
  }
  return { status: 'failed', reason: '`crag-anchor down` exited 0 but the daemon still answers /health — it may be supervised (e.g. a scheduled task) and set to auto-restart' };
}

function statusMark(status) {
  if (status === 'removed' || status === 'stopped') return `${G}\u2713${X}`;
  if (status === 'absent' || status === 'missing') return `${D}\u25cb${X}`;
  if (status === 'skipped') return `${Y}!${X}`;
  return `${R}\u2717${X}`; // failed
}

async function uninstall(args) {
  validateFlags('uninstall', args, { boolean: ['--stop-daemon'] });

  console.log(`\n  ${B}crag uninstall${X} ${D}\u2014 removing machine-level setup${X}\n`);

  const hooksRes = uninstallHooks(process.cwd());
  const hooksStatus = hooksRes.error ? 'failed' : hooksRes.missing ? 'missing' : hooksRes.changed ? 'removed' : 'absent';
  console.log(`  ${statusMark(hooksStatus)} Hooks    ${
    hooksRes.error ? hooksRes.error
    : hooksRes.missing ? `${D}${globalSettingsPath()} not found \u2014 nothing to remove${X}`
    : hooksRes.changed ? `removed from ${globalSettingsPath()}`
    : `${D}no crag entries were present${X}`
  }`);

  const mcpRes = unregisterClaudeMcp();
  console.log(`  ${statusMark(mcpRes.status)} MCP      ${
    mcpRes.status === 'removed' ? 'unregistered `crag` (--scope user)'
    : mcpRes.status === 'absent' ? `${D}not registered \u2014 nothing to remove${X}`
    : `${D}${mcpRes.status} \u2014 ${mcpRes.reason}${X}`
  }`);

  if (args.includes('--stop-daemon')) {
    const daemonRes = await stopDaemon();
    console.log(`  ${statusMark(daemonRes.status)} Daemon   ${
      daemonRes.status === 'stopped' ? (daemonRes.reason ? `${D}${daemonRes.reason}${X}` : 'stopped, confirmed via /health')
      : `${D}${daemonRes.status} \u2014 ${daemonRes.reason}${X}`
    }`);
  } else {
    console.log(`  ${D}\u25cb Daemon   left running \u2014 pass --stop-daemon to also stop it${X}`);
  }

  console.log(`\n  ${D}Project content is untouched: AGENTS.md files, .crag/ directories, and any${X}`);
  console.log(`  ${D}project-scoped .claude/settings.json are left exactly as they are.${X}\n`);
}

module.exports = { uninstall, unregisterClaudeMcp, stopDaemon };
