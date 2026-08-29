'use strict';

/**
 * `crag session-start` / `crag session-end` — the deterministic session
 * lifecycle CLI (design laws 1-2). These are the shims the harness SessionStart
 * / SessionEnd `command` hooks invoke; they are thin clients of the crag-anchor
 * daemon's /session/start and /session/end endpoints (see cockpit-client.js).
 *
 * Two modes each:
 *   plain    — human-readable output for a person running it directly.
 *   --hook   — machine mode for the harness hook. session-start emits the exact
 *              Claude Code SessionStart hook JSON on stdout (additionalContext
 *              injection); session-end is fire-and-forget. In --hook mode a dead
 *              daemon MUST be silent (exit 0, no output) — a broken hook must
 *              never break the user's session. FAIL-OPEN ALWAYS.
 *
 * NOT part of the deterministic compile path — opt-in engine bridge, like the
 * cockpit commands. Nothing under src/compile/ imports this file.
 *
 * EXIT STYLE: once a fetch() to the engine has SUCCEEDED, undici pools a
 * keep-alive socket; a subsequent FORCED process.exit() can race its teardown
 * on Windows (libuv UV_HANDLE_CLOSING assertion — the same class of bug
 * sync.js routes around). So past a successful fetch we set process.exitCode
 * and return, never process.exit(). Pre-fetch exits (bad flags) are unaffected.
 */

const fs = require('fs');
const os = require('os');
const path = require('path');
const { execFileSync } = require('child_process');
const { validateFlags } = require('../cli-args');
const { engineUrl, getJson, postJson, printDownHint } = require('./cockpit-client');
const { G, B, D, GRAY, C, X } = require('../colors');

const HOOK_TIMEOUT_MS = 2000; // hooks can't block — a tight bound, fail-open past it.

// ── token/state telemetry (absorbed from the retired global dotfiles:
// session-snapshot.sh, token-ledger-log.sh, session-state-log.sh) ──────────
//
// Those three bash hooks did this same job by hand-building JSON with
// `printf` and shelling out to jq/curl/git. That printf construction never
// escaped Windows path backslashes, so every real session for weeks posted
// MALFORMED JSON to /ingest/session_tokens — the daemon accepted it and
// silently recorded ZERO tokens (confirmed 2026-08-28: `cost_report`
// showed avg_rtk 0.0 / avg_headroom 0.0 across all 66 sessions, and the
// live transcript this bug was found in parsed correctly in isolation:
// 1124 fresh input tokens, 202416 output). This isn't dead code being
// replaced for tidiness — it was actively lying. `JSON.stringify` here
// makes the whole bug class impossible, and being Node instead of bash
// means it works on any machine crag is installed on, not just this one.

function baselinePath(sessionId) {
  return path.join(os.tmpdir(), `crag-session-baseline-${sessionId}.json`);
}

/** Best-effort, synchronous (must complete before the hook's stdout prints,
 * and there is no reliable async "flush before exit" guarantee in a
 * short-lived hook process). Never throws. */
function writeSessionBaseline(sessionId, cwd) {
  try {
    fs.writeFileSync(baselinePath(sessionId), JSON.stringify({ started: Math.floor(Date.now() / 1000), cwd }));
  } catch { /* best-effort */ }
}

/** git branch + commits/files changed since `sinceEpoch` (if given). Never
 * throws — not being a git repo, or git not being on PATH, degrades to
 * nulls, exactly like the retired bash version's fail-open behavior. */
function gitInfo(cwd, sinceEpoch) {
  const out = { branch: null, commitsCount: null, filesChangedCount: null };
  const opts = { encoding: 'utf-8', timeout: 3000 };
  try {
    out.branch = execFileSync('git', ['-C', cwd, 'branch', '--show-current'], opts).trim() || null;
  } catch { /* not a git repo */ }
  if (sinceEpoch) {
    try {
      const log = execFileSync('git', ['-C', cwd, 'log', `--since=@${sinceEpoch}`, '--oneline'], opts);
      out.commitsCount = log.split('\n').filter(Boolean).length;
    } catch { /* ignore */ }
    try {
      const files = execFileSync('git', ['-C', cwd, 'log', `--since=@${sinceEpoch}`, '--name-only', '--pretty=format:'], opts);
      out.filesChangedCount = new Set(files.split('\n').map((s) => s.trim()).filter(Boolean)).size;
    } catch { /* ignore */ }
  }
  return out;
}

/**
 * Posts /ingest/session_tokens (transcript-derived token counts) and
 * /ingest/session_state (git branch/commits/files/wall-time since
 * session-start). Both best-effort, bounded, never affect the hook's exit
 * code — this mirrors the retired dotfiles' fire-and-forget contract
 * exactly, just correctly encoded and awaited so it actually completes
 * before this short-lived process exits.
 */
async function postTelemetry(url, hookInput, cwd) {
  if (!hookInput || !hookInput.session_id) return;

  let project = 'unknown';
  try {
    const p = await getJson(url, `/project_for_path?path=${encodeURIComponent(cwd)}`, HOOK_TIMEOUT_MS);
    if (p && typeof p.project === 'string' && p.project) project = p.project;
  } catch { /* keep 'unknown' — same degraded value the bash version used */ }

  const jobs = [];

  const transcriptPath = typeof hookInput.transcript_path === 'string' ? hookInput.transcript_path : null;
  if (transcriptPath) {
    jobs.push(postJson(url, '/ingest/session_tokens', {
      session_id: hookInput.session_id, project, transcript_path: transcriptPath,
    }, HOOK_TIMEOUT_MS));
  }

  const bPath = baselinePath(hookInput.session_id);
  let baseline = null;
  try { baseline = JSON.parse(fs.readFileSync(bPath, 'utf-8')); } catch { /* no baseline */ }
  try { fs.unlinkSync(bPath); } catch { /* best-effort cleanup */ }

  const git = gitInfo(cwd, baseline && baseline.started);
  const stateBody = { session_id: hookInput.session_id, project };
  if (git.branch) stateBody.git_branch = git.branch;
  if (baseline && baseline.started) {
    stateBody.wall_time_sec = Math.max(0, Math.floor(Date.now() / 1000) - baseline.started);
    if (git.commitsCount !== null) stateBody.commits_count = git.commitsCount;
    if (git.filesChangedCount !== null) stateBody.files_changed_count = git.filesChangedCount;
  }
  jobs.push(postJson(url, '/ingest/session_state', stateBody, HOOK_TIMEOUT_MS));

  await Promise.allSettled(jobs);
}

function projectFlag(args) {
  const i = args.findIndex((a) => a === '--project' || a.startsWith('--project='));
  if (i === -1) return null;
  const a = args[i];
  return a.includes('=') ? a.split('=').slice(1).join('=') : args[i + 1] || null;
}

// ── context rendering (session-start) ─────────────────────────────────────

/**
 * Render the /session/start payload as a plain markdown block — the SAME text
 * that goes into the hook's additionalContext AND the human plain-mode output,
 * so the two never diverge. No ANSI here: this string may be injected verbatim
 * into an agent's context.
 */
function renderContextMarkdown(data) {
  const ov = data.overview || {};
  // Check counts + red list, not a trust score, so a `different` check is
  // named, never smoothed into an average.
  const verification = ov.verification || {};
  const redList = ov.red_list || {};
  const counts = ov.counts || {};
  const today = ov.today || {};
  const lines = [];
  lines.push('## crag session context');

  lines.push(`- Checks: ${verification.different || 0} different (${verification.confirmed || 0} confirmed / ${verification.unresolved || 0} unresolved)`);
  lines.push(`- Corpus: ${counts.insights || 0} insights · ${counts.principles || 0} principles · ${counts.checks || 0} checks`);
  if (redList.size) lines.push(`- Red list: ${redList.size} check(s) answering \`different\` — run \`crag inbox\``);
  lines.push(`- Today: captured ${today.captured || 0} · verified ${today.verified || 0} · promoted ${today.promoted || 0}`);

  const needs = Array.isArray(data.needs_you_top) ? data.needs_you_top : [];
  if (needs.length > 0) {
    lines.push(`- Needs you (${data.needs_you_total || needs.length} total, top ${needs.length}):`);
    for (const n of needs) lines.push(`  - ${n.title || n.kind}${n.why ? ` — ${n.why}` : ''}`);
  } else {
    lines.push('- Needs you: 0 (all clear)');
  }

  if (data.rules_stale_count) {
    lines.push(`- Rules: ${data.rules_stale_count} compiled rule(s) have stale evidence — run \`crag inbox\``);
  }

  const last = data.last_session;
  if (last) {
    const when = last.date || (last.created_at ? String(last.created_at).slice(0, 10) : '?');
    lines.push(`- Last session (${when}): ${last.accomplished || '—'}`);
    if (last.next_steps) lines.push(`  - Next steps: ${last.next_steps}`);
  }

  // THE-LOOP §5/§13 item 4 — the git trigger's delivery line: "git names
  // what moved since crag last looked... crag then considers only the
  // checks that involve it." Rendered ONLY when there is something to say
  // (§6: "a crag message has to stay rare enough to mean something") — a
  // quiet session (nothing moved, nothing intersected) produces no line at
  // all, same as an unreachable repo produces no feed rather than an error.
  const cf = data.change_feed;
  if (cf && (cf.files_moved > 0 || cf.checks_asked > 0)) {
    const parts = [`${cf.files_moved} files moved`];
    if (cf.checks_asked > 0) {
      parts.push(`${cf.checks_asked} checks asked again`, `${cf.same} same`, `${cf.different} different`);
    }
    lines.push(`- ${parts.join(' · ')}`);
  }

  return lines.join('\n');
}

/** The exact Claude Code SessionStart hook stdout contract. */
function hookJson(markdown) {
  return JSON.stringify({
    hookSpecificOutput: {
      hookEventName: 'SessionStart',
      additionalContext: markdown,
    },
  });
}

async function sessionStart(args) {
  validateFlags('session-start', args, { boolean: ['--hook', '--json'], string: ['--project'] });
  const isHook = args.includes('--hook');
  const url = engineUrl();
  const project = projectFlag(args);
  const q = project ? `?project=${encodeURIComponent(project)}` : '';

  // Tight timeout in hook mode (must not stall the session); normal otherwise.
  const timeout = isHook ? HOOK_TIMEOUT_MS : undefined;
  // Read the hook's own stdin IN PARALLEL with the context fetch, never
  // serially — its 250ms cap is small next to the network call, so this
  // adds no meaningful latency to the budget the harness already tolerates.
  // Used only to drop a tiny baseline file session-end reads back later for
  // its git/wall-time diff (see postTelemetry above).
  const [data, hookInput] = await Promise.all([
    getJson(url, `/session/start${q}`, timeout),
    isHook ? readHookStdin(timeout) : Promise.resolve(null),
  ]);
  if (isHook && hookInput && typeof hookInput.session_id === 'string' && hookInput.session_id) {
    writeSessionBaseline(hookInput.session_id, typeof hookInput.cwd === 'string' ? hookInput.cwd : process.cwd());
  }

  if (!data || !data.ok) {
    if (isHook) {
      // FAIL-OPEN: a down daemon must NEVER break the session. Emit nothing.
      process.exitCode = 0;
      return;
    }
    if (args.includes('--json')) {
      console.log(JSON.stringify({ ok: false, error: 'engine_unreachable' }));
      process.exitCode = 1;
      return;
    }
    printDownHint(url);
    process.exitCode = 1; // safe: getJson swallowed the fetch, nothing pooled on failure
    return;
  }

  const markdown = renderContextMarkdown(data);

  if (isHook) {
    // The one line the harness reads: SessionStart hook JSON on stdout.
    console.log(hookJson(markdown));
    return;
  }
  if (args.includes('--json')) {
    console.log(JSON.stringify(data));
    return;
  }

  // Human plain mode: a compact context block.
  console.log('');
  console.log(`  ${B}crag session${X}${project ? ` ${GRAY}·${X} ${C}${project}${X}` : ''}`);
  console.log(`  ${GRAY}${'─'.repeat(44)}${X}`);
  for (const ln of markdown.split('\n')) {
    if (ln.startsWith('## ')) continue; // header already printed as the title
    console.log(`  ${ln}`);
  }
  console.log('');
}

// ── end capture (session-end) ─────────────────────────────────────────────

function summaryFlag(args) {
  const i = args.findIndex((a) => a === '--summary' || a.startsWith('--summary='));
  if (i === -1) return null;
  const a = args[i];
  return a.includes('=') ? a.split('=').slice(1).join('=') : args[i + 1] || null;
}

/**
 * In --hook mode the harness pipes a JSON payload on stdin (Claude Code hooks:
 * {session_id, transcript_path, ...}). That session_id is the DETERMINISTIC
 * session identity — it keys the ONE canonical row in the engine's sessions
 * table (the anti-fragmentation upsert). Read it fail-open: TTY (manual run)
 * skips immediately; a pipe gets max 250ms; anything malformed → null.
 */
function readHookStdin(timeoutMs = 250) {
  return new Promise((resolve) => {
    if (process.stdin.isTTY) return resolve(null);
    let buf = '';
    const done = (v) => { clearTimeout(timer); resolve(v); };
    const timer = setTimeout(() => done(safeParse(buf)), timeoutMs);
    process.stdin.setEncoding('utf-8');
    process.stdin.on('data', (c) => { buf += c; });
    process.stdin.on('end', () => done(safeParse(buf)));
    process.stdin.on('error', () => done(null));
  });
}

function safeParse(s) {
  try { return JSON.parse(s); } catch { return null; }
}

async function sessionEnd(args) {
  validateFlags('session-end', args, {
    boolean: ['--hook', '--json'], string: ['--project', '--summary'],
  });
  const isHook = args.includes('--hook');
  const url = engineUrl();
  const project = projectFlag(args);
  const summary = summaryFlag(args);

  const body = {};
  if (project) body.project = project;
  if (summary) body.summary = summary;
  // Session identity precedence: hook stdin JSON (the harness's own id) beats
  // the env var; env remains the fallback for non-hook/manual invocations.
  let hookInput = null;
  if (isHook) {
    hookInput = await readHookStdin();
    if (hookInput && typeof hookInput.session_id === 'string' && hookInput.session_id) {
      body.session_id = hookInput.session_id;
    }
  }
  if (!body.session_id && process.env.CLAUDE_SESSION_ID) {
    body.session_id = process.env.CLAUDE_SESSION_ID;
  }

  const timeout = isHook ? HOOK_TIMEOUT_MS : undefined;
  const data = await postJson(url, '/session/end', body, timeout);

  if (isHook) {
    // Token/state telemetry (transcript token counts, git branch/commits/
    // wall-time) — best-effort, bounded, awaited so it completes before this
    // short-lived process exits. Never affects the exit code below.
    try {
      await postTelemetry(url, hookInput, (hookInput && typeof hookInput.cwd === 'string') ? hookInput.cwd : process.cwd());
    } catch { /* best-effort */ }

    // Fire-and-forget: SessionEnd can't block and must never fail the session.
    // Whatever happened (recorded, no-op, daemon down), exit 0 silently.
    process.exitCode = 0;
    return;
  }

  if (!data || !data.ok) {
    if (args.includes('--json')) {
      console.log(JSON.stringify({ ok: false, error: 'engine_unreachable' }));
      process.exitCode = 1;
      return;
    }
    printDownHint(url);
    process.exitCode = 1;
    return;
  }

  if (args.includes('--json')) {
    console.log(JSON.stringify(data));
    return;
  }

  const cap = data.captured_today || 0;
  const ver = data.verified_today || 0;
  const pro = data.promoted_today || 0;
  console.log(
    `  ${G}captured ${cap} lessons${X} ${GRAY}·${X} ${ver} verified ${GRAY}·${X} ${pro} promoted ` +
    `${GRAY}— run \`crag why\`${X}`);
}

module.exports = { sessionStart, sessionEnd, renderContextMarkdown, hookJson };
