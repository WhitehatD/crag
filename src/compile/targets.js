'use strict';

/**
 * targets.js — THE TARGET REGISTRY (data, not code).
 *
 * 2026-08-03: collapsed further. crag used to treat AI-assistant "satellite"
 * targets (claude/gemini/cline/zed/amazonq/aider/junie/goose/kiro) as a set
 * worth auto-detecting and multiplying — 9 near-identical mirrors of the
 * same governance text under 9 filenames. AGENTS.md WON as the cross-tool
 * standard (Linux Foundation / Agentic AI Foundation; read natively by
 * Codex, Cursor, Copilot, Gemini CLI, Windsurf, Aider, Zed, Factory, Jules,
 * Devin, Amp, RooCode, Warp, JetBrains Junie, and more) — so 8 of those 9
 * satellites are now genuinely nothing (the tool reads AGENTS.md itself,
 * full stop). Claude Code is the sole holdout (reads CLAUDE.md, follows an
 * `@AGENTS.md` import) and is handled directly by claude-stub.js — one
 * tool, one behavior, no shared multi-mode renderer needed anymore.
 *
 * What remains in this registry:
 *
 *   canonical   — AGENTS.md itself.
 *   satellite   — CLAUDE.md only (the one real delta AGENTS.md can't cover).
 *   structural  — bespoke generators kept because the FORMAT carries real
 *                 value AGENTS.md can't express: Cursor/Windsurf/Continue/
 *                 Copilot path-scoped glob rules, and CI/hook targets
 *                 (executable gates). None of this is "gates to agents"
 *                 duplication — it's genuinely different content serving a
 *                 genuinely different purpose, unrelated to the satellite
 *                 collapse above.
 *
 * `crag compile` (bare) now always emits exactly AGENTS.md + CLAUDE.md — no
 * detection, no `.crag/config.json` persistence, no "detected: cursor,
 * windsurf, zed…" ceremony. Structural targets remain reachable only via an
 * explicit `--target <id>`, same as before.
 *
 * This file must stay PURE DATA — it requires nothing from src/compile/ or
 * src/commands/ so it can be consumed by the compiler, tests, and (later)
 * the docs without import cycles.
 */

// The canonical machine-global AGENTS.md location (design doc: "Machine-global
// = ~/.agents/AGENTS.md + compiled links into each tool's global path").
const GLOBAL_CANONICAL = '~/.agents/AGENTS.md';

const TARGETS = [
  // ── Canonical ──────────────────────────────────────────────────────────
  {
    id: 'agents-md', file: 'AGENTS.md', class: 'canonical',
    label: 'AGENTS.md', detect: ['AGENTS.md'], bins: [],
    globalPath: GLOBAL_CANONICAL,
  },

  // ── Satellite (the one survivor) ─────────────────────────────────────
  {
    id: 'claude', file: 'CLAUDE.md', class: 'satellite',
    label: 'Claude Code',
    howReads: 'Claude Code auto-loads CLAUDE.md and follows its `@AGENTS.md` import.',
    detect: ['CLAUDE.md', '.claude/'], bins: ['claude'],
    globalPath: '~/.claude/CLAUDE.md',
  },

  // ── Structural (bespoke generators kept — real format value) ────────────
  {
    id: 'cursor', file: '.cursor/rules/governance.mdc', class: 'structural',
    label: 'Cursor',
    detect: ['.cursor/', '.cursorrules'], bins: ['cursor'], globalPath: null,
  },
  {
    id: 'windsurf', file: '.windsurf/rules/governance.md', class: 'structural',
    label: 'Windsurf',
    detect: ['.windsurf/', '.windsurfrules'], bins: ['windsurf'], globalPath: null,
  },
  {
    id: 'continue', file: '.continuerules', class: 'structural',
    label: 'Continue',
    detect: ['.continue/', '.continuerules'], bins: [], globalPath: null,
  },
  {
    id: 'copilot', file: '.github/copilot-instructions.md', class: 'structural',
    label: 'GitHub Copilot',
    detect: ['.github/copilot-instructions.md'], bins: [], globalPath: null,
  },

  // ── Structural — CI / git hooks (executable gates) ──────────────────────
  { id: 'github',     file: '.github/workflows/gates.yml', class: 'structural', label: 'GitHub Actions', detect: ['.github/workflows/'], bins: [], globalPath: null },
  { id: 'forgejo',    file: '.forgejo/workflows/gates.yml', class: 'structural', label: 'Forgejo Actions', detect: ['.forgejo/'], bins: [], globalPath: null },
  { id: 'husky',      file: '.husky/pre-commit', class: 'structural', label: 'Husky', detect: ['.husky/'], bins: [], globalPath: null },
  { id: 'pre-commit', file: '.pre-commit-config.yaml', class: 'structural', label: 'pre-commit', detect: ['.pre-commit-config.yaml'], bins: [], globalPath: null },
  { id: 'lefthook',   file: 'lefthook.yml', class: 'structural', label: 'Lefthook', detect: ['lefthook.yml', 'lefthook.yaml'], bins: [], globalPath: null },
  { id: 'gitlab',     file: '.gitlab-ci.yml', class: 'structural', label: 'GitLab CI', detect: ['.gitlab-ci.yml'], bins: [], globalPath: null },
  { id: 'coderabbit', file: '.coderabbit.yaml', class: 'structural', label: 'CodeRabbit', detect: ['.coderabbit.yaml', '.coderabbit.yml'], bins: [], globalPath: null },
  { id: 'circleci',   file: '.circleci/config.yml', class: 'structural', label: 'CircleCI', detect: ['.circleci/'], bins: [], globalPath: null },
  { id: 'azuredevops', file: 'azure-pipelines.yml', class: 'structural', label: 'Azure Pipelines', detect: ['azure-pipelines.yml'], bins: [], globalPath: null },
];

const BY_ID = new Map(TARGETS.map((t) => [t.id, t]));

function getTarget(id) {
  return BY_ID.get(id) || null;
}

function allTargetIds() {
  return TARGETS.map((t) => t.id);
}

function targetsOfClass(cls) {
  return TARGETS.filter((t) => t.class === cls);
}

module.exports = {
  TARGETS,
  GLOBAL_CANONICAL,
  getTarget,
  allTargetIds,
  targetsOfClass,
};
