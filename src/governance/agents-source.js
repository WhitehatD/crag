'use strict';

/**
 * agents-source.js — AGENTS.md is the source (docs/ARCHITECTURE.md).
 *
 * governance.md RETIRED. AGENTS.md is BOTH the single human-edited source AND
 * the canonical artifact. This module owns:
 *
 *   - resolving WHERE the governance source lives (AGENTS.md, falling back to
 *     legacy .claude/governance.md so pre-migration repos keep working);
 *   - rendering the machine-owned bodies for the two managed fences
 *     (gates + memory) from a parsed-governance object;
 *   - scaffolding a fresh minimal AGENTS.md (title + human zone + gates fence)
 *     when a repo has none.
 *
 * The gates-fence body round-trips through the SAME parser (parse.js) as the
 * legacy `## Gates` section, so `crag compile` / `crag audit` see identical
 * structured gates whether they come from a fence or a legacy file.
 *
 * Pure logic (path + string). fs is used read-only for resolution.
 */

const fs = require('fs');
const path = require('path');
const { parseGovernance } = require('./parse');
const { readFence } = require('./fences');

function agentsMdPath(cwd) {
  return path.join(cwd, 'AGENTS.md');
}
function legacyGovernancePath(cwd) {
  return path.join(cwd, '.claude', 'governance.md');
}

/**
 * A legacy fully-GENERATED AGENTS.md: the old model wrapped the whole document
 * in a `crag:auto-start` fence (compiled FROM governance.md). Such a file is a
 * machine artifact, NOT the human source — pre-migration repos must keep
 * compiling from their hand-maintained governance.md until `crag migrate`.
 * A fence-model AGENTS.md (crag:gates markers) is always the source, even if
 * an auto-start marker lingers somewhere.
 */
function isLegacyGeneratedAgentsMd(content) {
  if (typeof content !== 'string') return false;
  return content.includes('<!-- crag:auto-start -->')
    && !content.includes('<!-- crag:gates:begin -->');
}

/**
 * Resolve the effective governance SOURCE for a repo.
 *
 * Precedence:
 *   1. AGENTS.md at repo root (the new canonical source) — if present AND not
 *      a legacy whole-file-generated artifact (see isLegacyGeneratedAgentsMd).
 *   2. legacy .claude/governance.md — backward-compat for un-migrated repos.
 *
 * Returns { kind: 'agents-md'|'governance'|'none', path, content, exists }.
 * `content` is null when nothing was found.
 */
function resolveSource(cwd) {
  const aPath = agentsMdPath(cwd);
  const gPath = legacyGovernancePath(cwd);
  if (fs.existsSync(aPath)) {
    const content = safeRead(aPath);
    if (!isLegacyGeneratedAgentsMd(content) || !fs.existsSync(gPath)) {
      return { kind: 'agents-md', path: aPath, content, exists: true };
    }
    // Legacy generated AGENTS.md + hand-maintained governance.md → the
    // governance.md is still the source until `crag migrate` runs.
  }
  if (fs.existsSync(gPath)) {
    return { kind: 'governance', path: gPath, content: safeRead(gPath), exists: true };
  }
  return { kind: 'none', path: aPath, content: null, exists: false };
}

function safeRead(p) {
  try { return fs.readFileSync(p, 'utf-8'); } catch { return null; }
}

/**
 * Parse a source document into the structured governance object every
 * compile/audit target already consumes.
 *
 * For an AGENTS.md source, the human free-text sections (## Project, ## Coding
 * Standards, ## Security, ...) parse directly; the machine fences (gates,
 * memory) contain the same markdown the parser already understands, so parsing
 * the whole file naturally picks up the gates inside the gates fence.
 */
function parseSource(content) {
  return parseGovernance(content || '');
}

/**
 * Render the machine-owned GATES fence body from parsed governance.
 * Shape mirrors the legacy `## Quality Gates` block so it round-trips through
 * the parser: a `## Quality Gates` heading followed by `### Section` +
 * `- command` bullets. Deterministic ordering (Object insertion order from the
 * parser, which follows file order).
 */
function renderGatesFenceBody(parsed) {
  const gates = parsed.gates || {};
  const lines = [];
  lines.push('## Quality Gates');
  lines.push('');
  lines.push('<!-- Managed by `crag analyze` — edits here are overwritten. Move rules you want to keep into the human zone above. -->');
  lines.push('');

  const sections = Object.entries(gates);
  if (sections.length === 0) {
    lines.push('### Test');
    lines.push('- true  # TODO: crag could not detect a gate — replace with your real test command (e.g. `pytest`, `go test ./...`, `cargo test`, `make test`)');
    return lines.join('\n');
  }

  for (const [section, data] of sections) {
    const cmds = (data && Array.isArray(data.commands)) ? data.commands : [];
    if (cmds.length === 0) continue;
    const title = section.charAt(0).toUpperCase() + section.slice(1);
    const tags = [];
    if (data.path) tags.push(`path: ${data.path}`);
    if (data.condition) tags.push(`if: ${data.condition}`);
    const tagStr = tags.length > 0 ? ` (${tags.join(', ')})` : '';
    lines.push(`### ${title}${tagStr}`);
    for (const c of cmds) {
      const suffix = c.classification && c.classification !== 'MANDATORY' ? `  # [${c.classification}]` : '';
      lines.push(`- ${c.cmd}${suffix}`);
    }
    lines.push('');
  }
  return lines.join('\n').replace(/\n+$/, '');
}

/**
 * Render the machine-owned MEMORY fence body — distilled verified principles.
 * `genBody` is the already-rendered `## Distilled Principles` block produced by
 * src/distill/render.js (verbatim principle bullets with the per-rule
 * `<!-- principle:N confidence:X scope:Y adopted:date -->` annotations). We
 * only wrap it with a managed-content note; crag never rephrases the text.
 */
function renderMemoryFenceBody(genBody) {
  const note = '<!-- Managed by `crag distill` — verified memory principles. Edits here are overwritten. -->';
  const body = (genBody || '## Distilled Principles\n\n(no compile-eligible principles)').trim();
  return `${note}\n\n${body}`;
}

/**
 * Scaffold a fresh minimal AGENTS.md for a repo that has none:
 *   title + a short human-zone placeholder + the gates fence.
 * The memory fence is additive and only appears once `crag distill` runs.
 */
function scaffoldAgentsMd(parsed, opts = {}) {
  const { writeFence } = require('./fences');
  const name = (parsed && parsed.name) || opts.name || 'project';
  const description = (parsed && parsed.description) || '';

  const header = [
    '# AGENTS.md',
    '',
    `## Project: ${name}`,
    '',
    description ? `${description}` : '_Describe this project and its agent rules here. This human zone is yours — crag never rewrites it._',
    '',
    '## Coding Standards',
    '',
    (parsed && parsed.commitConvention === 'conventional')
      ? '- Conventional commits (feat:, fix:, docs:, etc.)'
      : '- Follow project commit conventions',
    (parsed && parsed.commitTrailer) ? `- Commit trailer: ${parsed.commitTrailer}` : null,
    '',
    '## Security',
    '',
    (parsed && parsed.security && parsed.security.trim())
      ? parsed.security.trim()
      : '- No hardcoded secrets — grep for sk_live, AKIA, password= before commit',
    '',
  ].filter((l) => l !== null).join('\n');

  const gatesBody = renderGatesFenceBody(parsed || { gates: {} });
  return writeFence(header, 'gates', gatesBody);
}

module.exports = {
  agentsMdPath,
  legacyGovernancePath,
  isLegacyGeneratedAgentsMd,
  resolveSource,
  parseSource,
  renderGatesFenceBody,
  renderMemoryFenceBody,
  scaffoldAgentsMd,
  readFence,
};
