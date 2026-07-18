'use strict';

/**
 * `crag migrate` — one-shot migration to the AGENTS.md-as-source model.
 *
 * The operator decision (2026-07): governance.md RETIRES. AGENTS.md becomes
 * BOTH the single human-edited source AND the canonical artifact. This command
 * folds a legacy repo's governance content into a new AGENTS.md:
 *
 *   .claude/governance.md        → human zone + gates fence of the NEW AGENTS.md
 *   .crag/governance.src.md      → folded the same way (if present)
 *   .crag/governance.gen.md      → Distilled Principles → the memory fence
 *   old fully-generated AGENTS.md (whole-file `crag:auto-start` fence)
 *                                → recognized as machine-only, safely replaced
 *
 * GUARANTEES (crag #3615 — never silently lose human content):
 *   - Text that cannot be cleanly placed goes VERBATIM into the human zone
 *     under `## Migrated from governance.md`. Nothing is ever dropped.
 *   - A hand-authored AGENTS.md (one WITHOUT the whole-file generated fence)
 *     is never replaced — migrate refuses and explains.
 *   - .claude/governance.md is left in place with a deprecation banner
 *     PREPENDED — never deleted automatically.
 *   - Prints exactly what happened, file by file.
 */

const fs = require('fs');
const path = require('path');
const { validateFlags } = require('../cli-args');
const { atomicWrite } = require('../compile/atomic-write');
const { layerPaths } = require('../governance/layer-paths');
const { parseGovernance, extractSection } = require('../governance/parse');
const { agentsMdPath, legacyGovernancePath, renderGatesFenceBody, renderMemoryFenceBody } = require('../governance/agents-source');
const { writeFence } = require('../governance/fences');
const { cliError, EXIT_USER } = require('../cli-errors');
const { G, D, Y, X } = require('../colors');

const DEPRECATION_BANNER = `<!-- DEPRECATED by \`crag migrate\` — governance.md is retired.
     AGENTS.md (repo root) is now the single human-edited source AND the
     canonical artifact. Edit AGENTS.md; machine content lives in its managed
     crag:gates / crag:memory fences. This file is kept for reference only and
     is no longer read by crag compile/audit while AGENTS.md exists. -->

`;

/**
 * Split a legacy governance.md into placement buckets:
 *   - identity  → `## Project:` heading + description in the human zone
 *   - gates     → the managed gates fence
 *   - memory    → the managed memory fence (Distilled Principles)
 *   - human     → every other `## Section`, copied VERBATIM
 *   - leftovers → preamble text that is not crag boilerplate → `## Migrated
 *                 from governance.md`, VERBATIM (never drop text)
 */
function partitionLegacy(content) {
  const parsed = parseGovernance(content);

  const humanSections = [];
  const leftovers = [];

  const lines = content.split('\n');
  let i = 0;

  // Preamble: everything before the first `## ` heading.
  const preamble = [];
  while (i < lines.length && !/^##\s/.test(lines[i])) {
    preamble.push(lines[i]);
    i++;
  }
  for (const line of preamble) {
    const t = line.trim();
    if (t === '') continue;
    // Known crag boilerplate that carries no human meaning of its own: the H1
    // title (name survives as `## Project:`), generated-by notes, HTML banners.
    if (/^#\s+Governance\b/.test(t)) continue;
    if (/^#\s+Inferred by crag analyze\b/.test(t)) continue;
    if (/^<!--/.test(t) || /-->$/.test(t)) continue;
    if (/^>\s*Generated/i.test(t)) continue;
    leftovers.push(line);
  }

  // Sections: chunk by `## ` headings.
  while (i < lines.length) {
    const heading = lines[i];
    const body = [];
    i++;
    while (i < lines.length && !/^##\s/.test(lines[i])) {
      body.push(lines[i]);
      i++;
    }
    const name = heading.replace(/^##\s+/, '').replace(/\s*\(.*\)\s*$/, '').trim().toLowerCase();
    if (name === 'identity' || name === 'gates' || name === 'quality gates' || name === 'distilled principles') {
      continue; // placed structurally (identity → header, gates/memory → fences)
    }
    humanSections.push([heading, ...body].join('\n').replace(/\n+$/, ''));
  }

  return { parsed, humanSections, leftovers };
}

/**
 * Build the new AGENTS.md from the partitioned legacy content.
 */
function buildMigratedAgentsMd(sources) {
  const { parsed, humanSections, leftovers } = sources.primary;

  const parts = [];
  parts.push('# AGENTS.md');
  parts.push('');
  parts.push(`## Project: ${parsed.name || 'project'}`);
  if (parsed.description) {
    parts.push('');
    parts.push(parsed.description);
  }
  if (Array.isArray(parsed.stack) && parsed.stack.length > 0) {
    parts.push('');
    parts.push(`Stack: ${parsed.stack.join(', ')}`);
  }
  parts.push('');

  for (const sec of humanSections) {
    parts.push(sec);
    parts.push('');
  }

  // Fold .crag/governance.src.md human sections too (dedup by exact text).
  if (sources.src) {
    const seen = new Set(humanSections.map((s) => s.trim()));
    for (const sec of sources.src.humanSections) {
      if (seen.has(sec.trim())) continue;
      parts.push(sec);
      parts.push('');
    }
    for (const l of sources.src.leftovers) leftovers.push(l);
  }

  if (leftovers.length > 0) {
    parts.push('## Migrated from governance.md');
    parts.push('');
    parts.push('<!-- Verbatim content crag could not place cleanly — review and reorganize freely. -->');
    parts.push('');
    for (const l of leftovers) parts.push(l);
    parts.push('');
  }

  let doc = parts.join('\n').replace(/\n{3,}/g, '\n\n');

  // Gates fence: merged gates from primary + src (parser order preserved;
  // src gates only add sections/commands not already present).
  const mergedParsed = mergeGatesParsed(sources.primary.parsed, sources.src ? sources.src.parsed : null);
  doc = writeFence(doc, 'gates', renderGatesFenceBody(mergedParsed));

  // Memory fence: Distilled Principles from the .gen file (annotated bullets,
  // verbatim) — only when a .gen exists and has content.
  if (sources.genPrinciples) {
    doc = writeFence(doc, 'memory', renderMemoryFenceBody(sources.genPrinciples));
  }

  return doc;
}

/** Merge gates from two parsed governance objects (primary wins per command). */
function mergeGatesParsed(primary, secondary) {
  if (!secondary) return primary;
  const gates = JSON.parse(JSON.stringify(primary.gates || {}));
  for (const [section, data] of Object.entries(secondary.gates || {})) {
    if (!gates[section]) {
      gates[section] = data;
      continue;
    }
    const have = new Set(gates[section].commands.map((c) => c.cmd));
    for (const c of data.commands || []) {
      if (!have.has(c.cmd)) gates[section].commands.push(c);
    }
  }
  return { ...primary, gates };
}

function migrate(args) {
  validateFlags('migrate', args, { boolean: ['--dry-run'] });
  const dryRun = args.includes('--dry-run');
  const cwd = process.cwd();

  const govPath = legacyGovernancePath(cwd);
  const outPath = agentsMdPath(cwd);
  const paths = layerPaths(cwd);

  console.log('\n  crag migrate — governance.md → AGENTS.md-as-source\n');

  if (!fs.existsSync(govPath) && !fs.existsSync(paths.projectSrc)) {
    cliError('nothing to migrate — no .claude/governance.md or .crag/governance.src.md found.\n' +
      '  A fresh repo starts directly on the new model: run `crag analyze` (scaffolds AGENTS.md).', EXIT_USER);
  }

  // An existing AGENTS.md is only replaceable when it is machine-only: the old
  // fully-generated shape (whole-file crag:auto-start fence) or already
  // fence-model (re-migration is refused to avoid clobbering hand edits).
  let existingAgents = null;
  if (fs.existsSync(outPath)) {
    existingAgents = fs.readFileSync(outPath, 'utf-8');
    const isWholeFileGenerated = existingAgents.includes('<!-- crag:auto-start -->');
    const isFenceModel = existingAgents.includes('<!-- crag:gates:begin -->');
    if (isFenceModel) {
      cliError('AGENTS.md is already on the fence model — this repo is migrated.\n' +
        '  Edit AGENTS.md directly; `crag analyze` refreshes the gates fence.', EXIT_USER);
    }
    if (!isWholeFileGenerated) {
      cliError('AGENTS.md exists and is hand-authored (no crag markers) — refusing to replace it.\n' +
        '  Fold your governance.md content into it manually, or move AGENTS.md aside and re-run.', EXIT_USER);
    }
  }

  // Partition sources.
  const sources = { primary: null, src: null, genPrinciples: null };

  if (fs.existsSync(govPath)) {
    sources.primary = partitionLegacy(fs.readFileSync(govPath, 'utf-8'));
  }
  if (fs.existsSync(paths.projectSrc)) {
    const srcPart = partitionLegacy(fs.readFileSync(paths.projectSrc, 'utf-8'));
    if (sources.primary) sources.src = srcPart;
    else sources.primary = srcPart;   // src-only repos migrate from .crag/governance.src.md
  }
  if (fs.existsSync(paths.projectGen)) {
    const gen = fs.readFileSync(paths.projectGen, 'utf-8');
    const principles = extractSection(gen, 'Distilled Principles');
    if (principles && principles.trim()) {
      sources.genPrinciples = `## Distilled Principles\n\n${principles.trim()}`;
    }
  }

  const newAgents = buildMigratedAgentsMd(sources);

  if (dryRun) {
    console.log(`  ${D}dry-run — would write:${X}\n`);
    console.log(newAgents.split('\n').map((l) => `    ${l}`).join('\n'));
    console.log(`\n  ${D}…and prepend a deprecation banner to the legacy source files.${X}\n`);
    return;
  }

  // 1. Write the new AGENTS.md.
  atomicWrite(outPath, newAgents);
  console.log(`  ${G}\u2713${X} wrote AGENTS.md ${existingAgents !== null
    ? '(replaced the old fully-generated AGENTS.md — it was machine-only)'
    : '(new)'}`);

  // 2. Deprecation banner on legacy hand-maintained sources (never deleted).
  for (const p of [govPath, paths.projectSrc]) {
    if (!fs.existsSync(p)) continue;
    const cur = fs.readFileSync(p, 'utf-8');
    if (cur.startsWith('<!-- DEPRECATED by `crag migrate`')) {
      console.log(`  ${D}\u25cb${X} ${path.relative(cwd, p)} already carries the deprecation banner`);
      continue;
    }
    atomicWrite(p, DEPRECATION_BANNER + cur);
    console.log(`  ${G}\u2713${X} ${path.relative(cwd, p)} — deprecation banner prepended (file kept, never deleted)`);
  }
  if (fs.existsSync(paths.projectGen)) {
    console.log(`  ${D}\u25cb${X} ${path.relative(cwd, paths.projectGen)} — superseded by the AGENTS.md memory fence (regenerable via \`crag distill\`; left untouched)`);
  }

  console.log(`\n  ${Y}Review AGENTS.md${X} — your governance content is now its human zone;`);
  console.log('  machine content lives in the crag:gates / crag:memory fences.');
  console.log('  Next: `crag compile` to re-derive satellites from AGENTS.md.\n');
}

module.exports = { migrate, partitionLegacy, buildMigratedAgentsMd, DEPRECATION_BANNER };
