'use strict';

/**
 * `crag init` — one-shot setup: orchestrates the existing pieces
 * (analyze+compile, the crag-anchor daemon, hooks, real MCP registration)
 * behind real harness/fork detection, instead of the fragmented manual
 * flow (`crag`, `crag memory up`, a hand-run `claude mcp add`, `crag hooks
 * install`) with zero detection that came before it.
 *
 * This is a ground-up rebuild on top of the CURRENT primitives — NOT a
 * restoration of the old skills-subsystem `crag init` (removed; see
 * CHANGELOG 1.0.0-alpha.1 "Skills subsystem removed end-to-end"). That
 * command scaffolded `.claude/skills/`; this one wires hooks + MCP.
 *
 * Explicitly OUT of scope for this command: AGENTS.md/CLAUDE.md
 * import-as-notes (a separate, bigger subsystem).
 *
 * Every orchestrated step is idempotent or made idempotent-safe:
 *   - analyze+compile: `crag analyze`/`crag compile` are already idempotent
 *     (deterministic output; analyze only scaffolds when nothing exists).
 *   - daemon start: `ensureDaemonUp` no-ops when /health already answers.
 *   - hooks: `installHooks` merges by command string, never duplicates.
 *   - MCP: `claude mcp add` errors "already exists" on a second run, which
 *     is caught and reported as `already` rather than a failure.
 * Re-running `crag init` in the same repo is a safe no-op that reports
 * "already configured" per step where nothing changed — it never errors or
 * duplicates.
 */

const fs = require('fs');
const os = require('os');
const path = require('path');
const { execFileSync, execSync } = require('child_process');
const { validateFlags, wantsHelp, printFlagUsage } = require('../cli-args');
const { looksLikeProject, analyzeAndCompile } = require('./auto');
const { detectHarness } = require('../harness-detect');
const { installHooks, uninstallHooks } = require('./hooks');
const { ensureDaemonUp, engineUrl, resolveAnchorMcpBinary } = require('./memory');
const { postJson } = require('./cockpit-client');
const { renderPromptContext } = require('./recall-inject');
const { G, Y, R, B, D, C, X } = require('../colors');

// The prompt the self-test sends through the exact `/recall_for_prompt`
// path recall-inject.js's plain mode uses — long enough to clear
// recall-inject's MIN_PROMPT_LEN guard.
const SELF_TEST_PROMPT = 'crag init self-test: what does this project already remember?';
const MCP_ADD_TIMEOUT_MS = 20000;

/** True when `err` means "the command itself could not be found/run". */
function isCommandNotFound(err) {
  if (err && err.code === 'ENOENT') return true;
  const text = `${(err && err.stderr) || ''}${(err && err.message) || ''}`;
  return /is not recognized as an internal or external command|command not found|no such file or directory/i.test(text);
}

/** cmd.exe-safe quoting for one argument of the Windows command string below.
 *
 * Rejects `%` outright rather than trying to escape it. cmd.exe expands
 * `%VAR%` as a SEPARATE parsing pass BEFORE it ever looks at quotes — no
 * amount of `"`-quoting prevents `%CRAGPOC%`-shaped text in an argument
 * from being replaced by that environment variable's value first, and only
 * then re-parsed as command text. That is a real, adversarially-verified
 * hole (2026-08-26 verification): a path containing `%SOMENAME%` got
 * silently registered as a DIFFERENT, wrong path while `crag init` printed
 * success, and with an attacker-controlled env var of that name, arbitrary
 * command execution. `%%`-doubling (the usual advice) only escapes `%` in
 * a .bat/.cmd SCRIPT file being parsed line-by-line, not in a single
 * `cmd /c "..."` command line built at runtime, so it is not a safe fix
 * here. Refusing is: paths containing `%` are rare, and a clear "failed"
 * status the caller reports is a correct outcome — MCP registration
 * failing was already a designed, non-aborting path (see registerClaudeMcp).
 */
function quoteWinArg(arg) {
  // Windows filenames cannot contain `"`, so stripping it is lossless here
  // and removes one of the two characters that could break out of the quotes.
  const clean = String(arg).replace(/"/g, '');
  if (clean.includes('%')) {
    throw new Error(
      `refusing to pass an argument containing '%' to the Windows shell (cmd.exe expands %VAR% before quoting applies -- see quoteWinArg): ${JSON.stringify(arg)}`
    );
  }
  return /[\s&|<>^()]/.test(clean) ? `"${clean}"` : clean;
}

/**
 * Run `claude <argv...>` and return its stdout.
 *
 * POSIX: a plain argv exec — no shell, nothing to quote.
 * Windows: `claude` is a `.cmd` shim, which Node refuses to spawn without a
 * shell; and passing an args ARRAY together with `shell: true` is deprecated
 * (DEP0190 — Node concatenates them unescaped and warns on stderr, which
 * would print into `crag init`'s output). So we build one properly quoted
 * command string instead: no args array, no deprecation warning, and the
 * quoting is explicit rather than Node's.
 */
function runClaude(argv) {
  const opts = { encoding: 'utf-8', timeout: MCP_ADD_TIMEOUT_MS, stdio: ['ignore', 'pipe', 'pipe'] };
  if (process.platform !== 'win32') return execFileSync('claude', argv, opts);
  return execSync(['claude', ...argv.map(quoteWinArg)].join(' '), opts);
}

/**
 * `claude mcp add --scope user crag <binary> --env CRAG_ANCHOR_URL=...` for
 * real (mirrors the working precedent already used once for `brain`:
 * `claude mcp add --scope user brain <path>`, same argv shape, different
 * name/path). Never hardcodes tool names/counts served by the binary — this
 * only wires a connection (binary path + CRAG_ANCHOR_URL), mirroring
 * `.crag/mcp.json`'s STDIO_CONFIG shape.
 *
 * MCP registration failing (claude missing, call errors, already
 * registered) must NEVER abort the rest of init — every path here returns a
 * status object instead of throwing.
 *
 * @returns {{ status: 'wired'|'already'|'skipped'|'failed', reason?: string, binary?: string, argv?: string[] }}
 */
/**
 * The binary `claude` itself currently has registered for the `crag` MCP
 * server, read directly from `~/.claude.json` — not inferred from a
 * command's exit code. Verified 2026-08-28 (crag uninstall's mirror bug):
 * an operator's own `claude` PATH wrapper can inject flags that make the
 * real CLI start its REPL instead of running the subcommand, exit 0, and
 * print a banner — indistinguishable from success by exit code alone.
 * Returns the registered command string, `null` if `crag` isn't registered
 * at all, or `undefined` if the registry file couldn't be read/parsed
 * (distinct from "confirmed absent" — never claim to know what we didn't
 * verify).
 */
function readRegisteredMcpBinary() {
  try {
    const raw = fs.readFileSync(path.join(os.homedir(), '.claude.json'), 'utf-8');
    const parsed = JSON.parse(raw);
    const entry = parsed && parsed.mcpServers && parsed.mcpServers.crag;
    return entry && typeof entry.command === 'string' ? entry.command : null;
  } catch {
    return undefined;
  }
}

function registerClaudeMcp(cwd) {
  const binary = resolveAnchorMcpBinary(cwd);
  if (!binary) {
    return {
      status: 'skipped',
      reason: 'crag-anchor-mcp binary not found (checked <repo>/.venv and PATH) — install the engine first, see `crag memory up`\'s install hint',
    };
  }

  const argv = ['mcp', 'add', '--scope', 'user', 'crag', binary, '--env', `CRAG_ANCHOR_URL=${engineUrl(cwd)}`];
  try {
    runClaude(argv);
  } catch (err) {
    if (isCommandNotFound(err)) {
      return { status: 'skipped', reason: '`claude` CLI not found on PATH', binary, argv };
    }
    const text = `${(err && err.stdout) || ''}\n${(err && err.stderr) || ''}\n${(err && err.message) || ''}`;
    if (!/already exists/i.test(text)) {
      // Fall through to the post-check below even here — some `claude`
      // builds report a benign warning on stderr while still succeeding,
      // and the registry file is the only thing that actually matters.
    }
  }

  // Never trust the exit code (or an "already exists" message) alone —
  // confirm what's ACTUALLY registered, and that it points at the binary
  // we intended. A stale/wrong registration silently reported as fine is
  // exactly the class of bug item 9 was built to catch in the first place.
  const registered = readRegisteredMcpBinary();
  if (registered === binary) return { status: 'wired', binary, argv };
  if (registered === undefined) {
    return { status: 'failed', reason: 'could not verify against ~/.claude.json — ran `claude mcp add` but cannot confirm the result', binary, argv };
  }
  if (registered === null) {
    return {
      status: 'failed',
      reason: 'still not registered after running `claude mcp add` — your `claude` on PATH may be a wrapper that did not actually run the subcommand (check `where claude` / `which claude`)',
      binary, argv,
    };
  }
  return { status: 'failed', reason: `registered but pointing at a different binary (${registered}) than intended (${binary}) — run \`claude mcp remove --scope user crag\` then re-run \`crag init\``, binary, argv };
}

/**
 * Prove the install end-to-end: reuse the SAME code path
 * `src/commands/recall-inject.js` uses in its non-hook/plain mode (POST
 * `/recall_for_prompt`, render with `renderPromptContext`) instead of
 * reimplementing the HTTP call. Calls the daemon's plain HTTP endpoint only
 * — never a named MCP tool (the tool surface behind crag-anchor-mcp is
 * expected to change shape later; this self-test must not couple to it).
 *
 * @returns {Promise<{ status: 'ok'|'skipped'|'failed', text?: string, reason?: string }>}
 */
async function runSelfTest(cwd, daemonOk) {
  if (!daemonOk) return { status: 'skipped', reason: 'daemon not reachable' };

  const url = engineUrl(cwd);
  const data = await postJson(url, '/recall_for_prompt', {
    prompt: SELF_TEST_PROMPT, cwd, project_topk: 3, global_topk: 5,
  }, 5000);
  if (!data) return { status: 'failed', reason: 'daemon did not respond to /recall_for_prompt' };

  const text = renderPromptContext(data);
  return { status: 'ok', text: text || '(no hits for this query — daemon answered, corpus just has nothing relevant yet)' };
}

function statusMark(status) {
  if (status === 'wired' || status === 'installed' || status === 'ok' || status === 'generated' || status === 'compiled') return `${G}\u2713${X}`;
  if (status === 'already') return `${D}\u25cb${X}`;
  if (status === 'skipped') return `${Y}!${X}`;
  return `${R}\u2717${X}`; // failed
}

/** `~/...` for the global settings path, cwd-relative for the (legacy) project one. */
function displayHooksPath(cwd, hooksResult) {
  if (hooksResult.scope === 'project') return path.relative(cwd, hooksResult.path);
  const home = os.homedir();
  return hooksResult.path.startsWith(home) ? `~${hooksResult.path.slice(home.length).replace(/\\/g, '/')}` : hooksResult.path;
}

function printSummary({ cwd, harness, compileResult, daemon, mcp, hooksResult, hooksMigrated, selfTest }) {
  console.log(`\n  ${B}crag init${X} ${D}\u2014 summary${X}\n`);

  const detected = [];
  if (harness.claudeCode) detected.push('Claude Code (.claude/)');
  if (harness.codex) detected.push('Codex CLI (.codex/config.toml)');
  if (harness.cursor) detected.push('Cursor (.cursor/)');
  console.log(`  Harness       ${detected.length ? detected.join(' \u00b7 ') : `${D}none detected${X}`}`);

  console.log(`  ${statusMark('generated')} AGENTS.md    ${D}${compileResult.written.length ? compileResult.written.join(', ') : 'no changes'} (${compileResult.gateCount} gate(s))${X}`);

  if (daemon.ok) {
    const daemonStatus = daemon.alreadyRunning ? 'already' : 'wired';
    console.log(`  ${statusMark(daemonStatus)} Daemon       ${daemon.url} ${D}(v${daemon.version}${daemon.alreadyRunning ? ', already running' : ''})${X}`);
  } else {
    console.log(`  ${statusMark('failed')} Daemon       ${D}unreachable at ${daemon.url} \u2014 ${daemon.reason}${daemon.detail ? `: ${daemon.detail}` : ''}${X}`);
  }

  if (harness.claudeCode) {
    if (mcp.status === 'wired') {
      console.log(`  ${statusMark(mcp.status)} MCP (crag)   registered via \`claude mcp add\` \u2014 ${mcp.binary}`);
    } else if (mcp.status === 'already') {
      console.log(`  ${statusMark(mcp.status)} MCP (crag)   ${D}already registered \u2014 unchanged${X}`);
    } else {
      console.log(`  ${statusMark(mcp.status)} MCP (crag)   ${D}${mcp.status} \u2014 ${mcp.reason}${X}`);
    }
  } else {
    console.log(`  ${statusMark('skipped')} MCP (crag)   ${D}skipped \u2014 Claude Code not detected${X}`);
  }

  if (harness.claudeCode) {
    const hooksLine = hooksResult.status === 'failed'
      ? hooksResult.reason
      : hooksResult.status === 'already'
        ? `${D}already installed \u2014 ${displayHooksPath(cwd, hooksResult)} unchanged${X}`
        : `wired \u2014 ${displayHooksPath(cwd, hooksResult)} (machine-wide)`;
    console.log(`  ${statusMark(hooksResult.status)} Hooks        ${hooksLine}`);
    if (hooksMigrated) {
      console.log(`               ${D}\u2192 removed this repo's older per-project hook entries (superseded by the global ones)${X}`);
    }
  } else {
    console.log(`  ${statusMark('skipped')} Hooks        ${D}skipped \u2014 no harness with a hook mechanism detected${X}`);
  }
  if (harness.codex) {
    console.log(`  ${statusMark('skipped')} Codex hooks  ${D}Codex detected \u2014 hook/MCP wiring not yet implemented${X}`);
  }

  if (selfTest.status === 'ok') {
    console.log(`  ${statusMark('ok')} Self-test    ${C}${selfTest.text}${X}`);
  } else {
    console.log(`  ${statusMark(selfTest.status)} Self-test    ${D}${selfTest.status} \u2014 ${selfTest.reason}${X}`);
  }

  console.log('');
}

async function init(args) {
  validateFlags('init', args, {});
  if (wantsHelp(args)) {
    printFlagUsage('init', {});
    return;
  }

  const cwd = process.cwd();
  console.log(`\n  ${B}crag init${X} ${D}\u2014 one-shot setup${X}`);
  if (!looksLikeProject(cwd)) {
    console.log(`  ${Y}!${X} ${cwd} does not look like a project root (no package.json/Cargo.toml/etc.) \u2014 continuing anyway.`);
  }

  // Step 2: detect harness(es) by config shape.
  const harness = detectHarness(cwd);

  // Step 3: analyze + compile (harness-agnostic, always runs, always for
  // real — every other step here has real side effects too) — same helper
  // bare `crag` uses; auto()'s own contract is untouched.
  const compileResult = analyzeAndCompile(cwd, { dryRun: false });

  // Step 4: start the daemon (quiet — init reports its own summary line).
  const daemon = await ensureDaemonUp(cwd, { quiet: true });

  // Step 5: register MCP for real (Claude Code only). This only wires a
  // CONNECTION (binary path + CRAG_ANCHOR_URL) — it does not require the
  // daemon to already be live (it may come up later, or under a different
  // supervisor). Never abort init on failure — every branch below returns,
  // none throws past this point.
  let mcp = { status: 'skipped', reason: 'Claude Code not detected' };
  if (harness.claudeCode) {
    mcp = registerClaudeMcp(cwd);
  }

  // Step 6: install hooks for every detected harness with a hook mechanism
  // (today: Claude Code only). GLOBAL by default (~/.claude/settings.json,
  // machine-wide) — memory now works in any project the moment Claude Code
  // opens there, zero per-repo setup. If THIS repo still carries hook
  // entries from an older per-project `crag init`/`crag hooks install` run,
  // remove them here too — once the global entry exists they'd otherwise
  // double-fire every SessionStart/UserPromptSubmit.
  let hooksResult = { status: 'skipped', path: null, scope: null };
  let hooksMigrated = false;
  if (harness.claudeCode) {
    const r = installHooks(cwd);
    hooksResult = r.error
      ? { status: 'failed', path: r.path, scope: r.scope, reason: r.error }
      : { status: (r.created || r.changed) ? 'installed' : 'already', path: r.path, scope: r.scope };

    // Only attempt the stale-per-project migration cleanup once the primary
    // (global) install actually succeeded — no point reporting a migration
    // on top of a hooks step that just failed.
    if (!r.error) {
      const stale = uninstallHooks(cwd, { project: true });
      hooksMigrated = !stale.error && stale.changed;
    }
  }

  // Step 7: self-test — prove the chain end-to-end.
  const selfTest = await runSelfTest(cwd, daemon.ok);

  // Step 8: summary. Never silent about a skip.
  printSummary({ cwd, harness, compileResult, daemon, mcp, hooksResult, hooksMigrated, selfTest });
}

module.exports = { init, registerClaudeMcp, runSelfTest, isCommandNotFound };
