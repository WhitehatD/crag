'use strict';

/**
 * `crag recall-inject` — the deterministic prompt-time recall CLI (design
 * laws 1-2). This is the shim the harness UserPromptSubmit `command` hook
 * invokes; it is a thin client of the crag-anchor daemon's
 * /recall_for_prompt endpoint (see cockpit-client.js), the same way
 * session.js's session-start is a thin client of /session/start.
 *
 * WHY THIS FILE EXISTS: the actual prompt-time recall logic (two pulls --
 * project-as-a-floor, global-as-a-gate; see engine_daemon.py's
 * /recall_for_prompt) was proven out first as a personal dotfile
 * (~/.claude/hooks/memory-inject.sh, 2026-08-25) before this file existed.
 * That script is operator-local and ships with nobody else's install. This
 * command is the portable equivalent -- `crag hooks install` wires it for
 * ANY user the same way it already wires SessionStart/SessionEnd, so
 * automatic recall is not something only this machine's dotfile does.
 *
 * CONTRACT (Claude Code UserPromptSubmit, matching memory-inject.sh's own
 * verified contract):
 *   stdin : JSON with .user_prompt (current field), .cwd, .session_id.
 *           `.prompt` is accepted as a fallback -- the payload shape has
 *           renamed this field before, and silently reading the wrong one
 *           is exactly how the dotfile predecessor of this hook died
 *           silently for weeks (see docs/THE-LOOP.md session history).
 *   stdout: PLAIN TEXT -- for UserPromptSubmit, unlike SessionStart, stdout
 *           itself is injected as context the model sees (no JSON
 *           envelope). Emitting the SessionStart-style hookSpecificOutput
 *           JSON here would inject the raw JSON as if it were prose.
 *   exit 0: ALWAYS. This hook must never block a prompt -- a down daemon,
 *           a timeout, an empty prompt, all fall through to silent exit 0.
 *
 * EXIT STYLE: mirrors session.js -- process.exitCode, never a forced
 * process.exit(), because a successful fetch pools a keep-alive socket that
 * can race teardown on Windows.
 */

const { engineUrl, postJson } = require('./cockpit-client');

const HOOK_TIMEOUT_MS = 2000; // hooks can't block -- fail-open past it.
const STDIN_TIMEOUT_MS = 250;
const MIN_PROMPT_LEN = 12; // "yes"/"go"/"continue" carry no retrievable signal.
const CONTENT_TRUNCATE = 150;

/** Read the harness's UserPromptSubmit stdin JSON, fail-open on any shape. */
function readHookStdin(timeoutMs = STDIN_TIMEOUT_MS) {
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

function truncate(content) {
  const flat = String(content || '').replace(/\n/g, ' ');
  return flat.length > CONTENT_TRUNCATE ? `${flat.slice(0, CONTENT_TRUNCATE)}...` : flat;
}

/**
 * Render /recall_for_prompt's payload as the plain-text block injected into
 * the model's context. Mirrors memory-inject.sh's format exactly so the
 * portable and dotfile versions read identically. `.principles` are never
 * rendered here because /recall_for_prompt deliberately excludes them
 * (THE-LOOP §13 item 11 has not retired the confidence-scored model yet --
 * see the endpoint's own docstring in engine_daemon.py).
 */
function renderPromptContext(data) {
  const lines = [];
  const project = data.project;
  const projectHits = Array.isArray(data.project_hits) ? data.project_hits : [];
  if (project && projectHits.length) {
    lines.push(`[crag/${project}] memory for this prompt:`);
    for (const h of projectHits) {
      lines.push(`  [${h.type || 'note'} ${h.id}] ${truncate(h.content)}`);
    }
  }

  const globalHits = Array.isArray(data.global_hits) ? data.global_hits : [];
  if (globalHits.length) {
    lines.push(`[crag/elsewhere] scored above ${data.global_min_score} from other projects:`);
    for (const h of globalHits) {
      lines.push(`  [${h.project || 'global'} ${h.id}] ${truncate(h.content)}`);
    }
  }

  // THE-LOOP §5's third non-observation state: a check crag structurally
  // cannot run itself (judged needs a model key; command_output crag never
  // executes). Without this, a check on a recalled insight was invisible
  // to the agent that just recalled it — excluded from refresh, but never
  // announced either. One line per check, no repeated nagging block —
  // this only ever lists checks tied to insights THIS prompt just recalled.
  const needsAgent = Array.isArray(data.needs_the_agent) ? data.needs_the_agent : [];
  if (needsAgent.length) {
    lines.push(`[crag] ${needsAgent.length} check(s) need you to run them:`);
    for (const n of needsAgent) {
      const text = n && (n.claim || n.label);
      lines.push(`  [check ${n && n.id}, ${n && n.kind}] ${text ? truncate(text) : '(no claim recorded)'}`);
    }
  }

  return lines.join('\n');
}

async function recallInject(args) {
  const isHook = args.includes('--hook');

  // Plain-mode is a manual smoke-test path: `crag recall-inject "some prompt"`.
  let prompt = null;
  let cwd = null;

  if (isHook) {
    const hookInput = await readHookStdin();
    if (hookInput && typeof hookInput === 'object') {
      // `.user_prompt` first -- see the field-drift warning above.
      prompt = typeof hookInput.user_prompt === 'string' ? hookInput.user_prompt
        : (typeof hookInput.prompt === 'string' ? hookInput.prompt : null);
      cwd = typeof hookInput.cwd === 'string' ? hookInput.cwd : null;
    }
    // CLAUDE_PROJECT_DIR, when set, is the harness's own answer to "where is
    // this session rooted" -- prefer it over a hook-JSON cwd that may lag a
    // `cd` inside the session. Mirrors memory-inject.sh's exact precedence.
    cwd = process.env.CLAUDE_PROJECT_DIR || cwd || process.cwd();
  } else {
    prompt = args.find((a) => !a.startsWith('--')) || null;
    cwd = process.cwd();
  }

  if (!prompt || prompt.length < MIN_PROMPT_LEN) {
    process.exitCode = 0;
    return;
  }

  const url = engineUrl();
  const timeout = isHook ? HOOK_TIMEOUT_MS : undefined;
  const data = await postJson(url, '/recall_for_prompt', {
    prompt, cwd, project_topk: 3, global_topk: 5,
  }, timeout);

  if (!data) {
    // FAIL-OPEN: a down daemon, a timeout, a malformed response must never
    // block or pollute a prompt. Silent exit 0, matching session-start's
    // hook-mode contract.
    process.exitCode = 0;
    return;
  }

  const text = renderPromptContext(data);
  if (text) console.log(text);
  process.exitCode = 0;
}

module.exports = { recallInject, renderPromptContext, readHookStdin };
