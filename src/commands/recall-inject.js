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

// ── Rendering budget (THE-LOOP §5/§6) ───────────────────────────────────────
//
// This fires on EVERY user message -- the highest-traffic delivery surface
// in the product, and §6's own line: "a crag message has to stay rare enough
// to mean something." Evidence costs bytes (a check's latest reply, and its
// previous one when it changed), so the ceiling is what keeps the block from
// growing into a wall of text the agent learns to skim past -- at which
// point a `different` buys nothing, however loudly it is rendered.
//
// INJECTION_BYTE_BUDGET is the enforced ceiling on the WHOLE rendered block
// (UTF-8 bytes, matching what actually lands in the model's context). It is
// spent by building one candidate block of lines per insight, sorted so an
// insight carrying a `different` check is never crowded out by unbacked
// prose, then greedily keeping blocks that still fit -- an insight that does
// not fit is dropped WHOLE, never sliced mid-check, because a partially
// rendered check would itself be a story without its full evidence.
const INJECTION_BYTE_BUDGET = 1800;

// Story truncation is boundary-aware (last whitespace, never mid-word) and
// shorter when a check's reply is riding alongside it -- the reply carries
// the fact then; the story is context, not the proof. An unbacked story (no
// checks at all) is the only evidence available, so it keeps more room.
const STORY_TRUNCATE_BACKED = 100;
const STORY_TRUNCATE_UNBACKED = 200;
const REPLY_TRUNCATE = 180; // render-time ceiling; the daemon's own verbatim() already caps at 400
const MAX_DIFFERENT_PER_INSIGHT = 2; // "different" is loud on purpose -- not unbounded

// Bytes alone are not enough of a guard: a topk of unbacked prose comfortably
// fits UNDER budget while still being exactly what this build item replaces
// -- "fewer insights, each with its proof, over many insights with none."
// So unbacked (no-checks) insights get their OWN count cap per section, on
// top of the shared byte budget, applied BEFORE fitBlocks -- a checked
// insight never loses its slot to an unchecked one filling space.
const MAX_UNBACKED_PER_SECTION = 2;

/** Flatten whitespace, then cut at the last word boundary at or before
 * `maxLen` rather than mid-word/mid-clause -- a fixed character cut
 * regularly severs the exact fact a story is asserting. Falls back to a
 * hard cut only when no reasonable boundary exists (a single very long
 * "word", e.g. a URL or path). */
function truncateAtBoundary(content, maxLen) {
  const flat = String(content || '').replace(/\s+/g, ' ').trim();
  if (flat.length <= maxLen) return flat;
  const cut = flat.slice(0, maxLen);
  const lastSpace = cut.lastIndexOf(' ');
  const boundary = lastSpace > maxLen * 0.6 ? cut.slice(0, lastSpace) : cut;
  return `${boundary}\u2026`;
}

/** A check's reply/previous_reply arrives as `{verbatim: "..."}` -- crag's
 * DATA/PROPOSALS separation (checks_store.verbatim()): stored text is
 * untrusted, so it is never interpolated directly, always read out of this
 * one named field. `null`/missing means the reader recorded no reply for
 * that slot (UNREACHABLE/ABSENT outcomes carry no bytes) -- render that as
 * an explicit absence, never as an empty string indistinguishable from "". */
function replyText(replyField) {
  if (!replyField || typeof replyField.verbatim !== 'string') return '(no reply)';
  const v = replyField.verbatim;
  if (!v) return '(empty)';
  return truncateAtBoundary(v, REPLY_TRUNCATE);
}

/** `locations` is a parallel list to `reply`, never folded into it (THE-LOOP
 * §5: a reply is never a location). Rendered as a short suffix -- proof of
 * WHERE beside proof of WHAT -- at most one location plus a "+N more" count
 * so a check with many matches still costs one line. */
function locationSuffix(locations) {
  if (!Array.isArray(locations) || !locations.length) return '';
  const first = locations[0];
  const mark = first && typeof first.line === 'number' ? ` @L${first.line}` : '';
  if (!mark) return '';
  return locations.length > 1 ? `${mark} (+${locations.length - 1} more)` : mark;
}

/**
 * Build the rendered block for ONE insight, or `null` to omit it entirely.
 *
 * THE-LOOP §5: "a story is never rendered apart from its checks' latest
 * replies." `h.checks` (attached by the daemon's latest_for_insight_ids,
 * already present on the hit object -- never fetched separately here) is
 * the ground truth for three cases the daemon deliberately keeps distinct:
 *
 *   undefined         -- no live checks exist on this insight at all. Still
 *                         worth delivering (a story with no evidence is not
 *                         the same as a false one), but visibly marked
 *                         "(no checks)" so it can never be mistaken for
 *                         verified prose.
 *   [] (empty array)  -- live checks exist but none has ever answered
 *                         (birth-run still in flight, or every attached
 *                         check is a judged/command_output kind waiting on
 *                         the agent). Evidence is promised and none is
 *                         ready -- the rule says the story does not render
 *                         without it, so this insight is skipped here (its
 *                         checks may still surface via needs_the_agent).
 *   [item, ...]        -- at least one check has a reply. Rendered with the
 *                         evidence attached: `different` loud and itemized,
 *                         everything else folded into one quiet count.
 *
 * `labelField` picks what the bracketed tag names -- 'type' for project
 * hits ("[decision 12]", matching what you are standing in), 'project' for
 * global hits ("[infra 12]", naming WHICH other project it came from).
 */
function renderInsightBlock(h, labelField = 'type') {
  const tag = labelField === 'project' ? (h.project || 'global') : (h.type || 'note');
  const label = `${tag} ${h.id}`;
  if (!Array.isArray(h.checks)) {
    const text = truncateAtBoundary(h.content, STORY_TRUNCATE_UNBACKED);
    return { priority: 2, lines: [`  [${label}] ${text} (no checks)`] };
  }
  if (h.checks.length === 0) return null; // evidence promised, none ready -- do not render bare

  const different = h.checks.filter((c) => c.state === 'different');
  const confirmed = h.checks.filter((c) => c.state === 'same' || c.state === 'baseline').length;
  const absent = h.checks.length - different.length - confirmed; // gone / not_on_this_machine

  const story = truncateAtBoundary(h.content, STORY_TRUNCATE_BACKED);
  const quietTags = [];
  if (confirmed) quietTags.push(`${confirmed} confirmed`);
  if (absent) quietTags.push(`${absent} absent`);
  const tagSuffix = quietTags.length ? ` [${quietTags.join(', ')}]` : '';
  const lines = [`  [${label}] ${story}${tagSuffix}`];

  const shown = different.slice(0, MAX_DIFFERENT_PER_INSIGHT);
  for (const c of shown) {
    const askText = truncateAtBoundary((c.data && c.data.asks && c.data.asks.verbatim) || c.label || '', 90);
    lines.push(`    !! DIFFERENT [check ${c.id}] ${askText}`);
    lines.push(`       was: ${replyText(c.data && c.data.previous_reply)}${locationSuffix(c.data && c.data.previous_locations)}`);
    lines.push(`       now: ${replyText(c.data && c.data.reply)}${locationSuffix(c.data && c.data.locations)}`);
  }
  if (different.length > shown.length) {
    lines.push(`    (+${different.length - shown.length} more different, not shown)`);
  }

  return { priority: different.length ? 0 : 1, lines };
}

/** Greedy fit under the shared byte budget. Blocks are tried in the order
 * given (caller sorts by priority) but a block that does not fit is
 * SKIPPED, not a hard stop -- a later, smaller block (e.g. a quiet
 * confirmed-only insight) can still land in room a larger one left unused,
 * rather than one big item cutting off every remaining candidate. Returns
 * the joined text of every kept block plus the bytes actually spent, so a
 * caller can account it into ONE shared budget across sections (project
 * hits, global hits, needs_the_agent). */
function fitBlocks(blocks, budgetRemaining) {
  const kept = [];
  let spent = 0;
  for (const b of blocks) {
    const text = b.lines.join('\n');
    const size = Buffer.byteLength(text, 'utf-8') + 1; // +1 for the joining newline
    if (size > budgetRemaining - spent) continue;
    kept.push(text);
    spent += size;
  }
  return { text: kept.join('\n'), spent, count: kept.length };
}

/** Drop unbacked (priority 2, "no checks") blocks past MAX_UNBACKED_PER_SECTION,
 * keeping every checked (priority 0/1) block regardless of count -- the byte
 * budget already bounds those; this only stops prose-with-no-proof from
 * crowding a section on count alone. */
function capUnbacked(blocks, maxUnbacked) {
  let unbackedSeen = 0;
  return blocks.filter((b) => {
    if (b.priority !== 2) return true;
    unbackedSeen += 1;
    return unbackedSeen <= maxUnbacked;
  });
}

/**
 * Render /recall_for_prompt's payload as the plain-text block injected into
 * the model's context. `.principles` are never rendered here because
 * /recall_for_prompt deliberately excludes them (THE-LOOP §13 item 11 has
 * not retired the confidence-scored model yet -- see the endpoint's own
 * docstring in engine_daemon.py).
 *
 * Every insight obeys THE-LOOP §5's delivery invariant (renderInsightBlock's
 * docstring) and the whole block is capped at INJECTION_BYTE_BUDGET bytes,
 * spent in this order: project hits (sorted `different` first), then global
 * hits (same sort), then the needs_the_agent notice -- so on a tight budget,
 * evidence-bearing project memory always wins a slot before anything else.
 */
function renderPromptContext(data) {
  const sections = [];
  let budgetLeft = INJECTION_BYTE_BUDGET;

  // Every section header, and the newline joining sections together, is
  // charged against the SAME budget as the insight blocks -- the ceiling
  // covers the whole rendered string, not just the parts that carry
  // evidence. `spend` accounts a section (header + fitted blocks) plus the
  // one joining newline it will need once it is not the first section.
  const spend = (block) => {
    sections.push(block);
    budgetLeft -= Buffer.byteLength(block, 'utf-8') + (sections.length > 1 ? 1 : 0);
  };

  const project = data.project;
  const projectHits = Array.isArray(data.project_hits) ? data.project_hits : [];
  let projectBlocks = projectHits.map((h) => renderInsightBlock(h, 'type')).filter(Boolean);
  projectBlocks.sort((a, b) => a.priority - b.priority);
  projectBlocks = capUnbacked(projectBlocks, MAX_UNBACKED_PER_SECTION);
  if (project && projectBlocks.length) {
    const header = `[crag/${project}] memory for this prompt:\n`;
    const fitted = fitBlocks(projectBlocks, budgetLeft - Buffer.byteLength(header, 'utf-8'));
    if (fitted.count) spend(`${header}${fitted.text}`);
  }

  const globalHits = Array.isArray(data.global_hits) ? data.global_hits : [];
  let globalBlocks = globalHits.map((h) => renderInsightBlock(h, 'project')).filter(Boolean);
  globalBlocks.sort((a, b) => a.priority - b.priority);
  globalBlocks = capUnbacked(globalBlocks, MAX_UNBACKED_PER_SECTION);
  if (globalBlocks.length && budgetLeft > 0) {
    const header = `[crag/elsewhere] scored above ${data.global_min_score} from other projects:\n`;
    const fitted = fitBlocks(globalBlocks, budgetLeft - Buffer.byteLength(header, 'utf-8'));
    if (fitted.count) spend(`${header}${fitted.text}`);
  }

  // THE-LOOP §5's third non-observation state: a check crag structurally
  // cannot run itself (judged needs a model key; command_output crag never
  // executes). Without this, a check on a recalled insight was invisible
  // to the agent that just recalled it -- excluded from refresh, but never
  // announced either. One line per check, no repeated nagging block --
  // this only ever lists checks tied to insights THIS prompt just recalled.
  const needsAgent = Array.isArray(data.needs_the_agent) ? data.needs_the_agent : [];
  if (needsAgent.length && budgetLeft > 0) {
    const naLines = [`[crag] ${needsAgent.length} check(s) need you to run them:`];
    for (const n of needsAgent) {
      const text = n && (n.claim || n.label);
      naLines.push(`  [check ${n && n.id}, ${n && n.kind}] ${text ? truncateAtBoundary(text, 120) : '(no claim recorded)'}`);
    }
    const naText = naLines.join('\n');
    if (Buffer.byteLength(naText, 'utf-8') <= budgetLeft) spend(naText);
  }

  return sections.join('\n');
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
