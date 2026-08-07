'use strict';

const fs = require('fs');
const path = require('path');
const { parseGovernance, flattenGates } = require('../governance/parse');
const { composeGovernance } = require('../compile/compose');
const { artifactPath } = require('../governance/layer-paths');
const { atomicWrite } = require('../compile/atomic-write');
const { generateAgentsMd } = require('../compile/agents-md');
const { compileGlobal } = require('../compile/global');
const { assertMigrateSafe } = require('../compile/migrate-guard');
const { cliError, readFileOrExit, EXIT_USER, EXIT_INTERNAL, requireGovernance } = require('../cli-errors');
const { validateFlags, wantsHelp, printFlagUsage } = require('../cli-args');

// 2026-08-07 (third pass, same day): with only AGENTS.md left to compile,
// a target REGISTRY is pointless indirection over a single hardcoded
// output — src/compile/targets.js is deleted, and so is `--target`/`all`/
// `list`/`--check`. --check (the CI drift gate) is gone too: it can only
// ever report "in sync" now, because generateAgentsMd
// (src/compile/agents-md.js) never rewrites an existing source file —
// there is no derived artifact left that could drift FROM the source, so a
// "compare source against derived output" command has nothing left to
// compare.
//
// 2026-08-07 (fourth pass, same day): `crag compile scaffold` removed with
// src/compile/scaffold.js — it shipped policing infrastructure
// (sandbox-guard/circuit-breaker hooks, agent files, a CI playbook) into
// user repos, the same enforcement shape the product moved away from. The
// `--force` flag went with it (it only ever guarded scaffold overwrites).
// `crag compile` now takes NO positional argument at all: it always writes
// exactly AGENTS.md.
function compile(args) {
  validateFlags('compile', args, {
    boolean: ['--dry-run', '--verbose', '--force-fences', '--global'],
  });
  if (wantsHelp(args)) {
    printFlagUsage('compile', {
      boolean: ['--dry-run', '--verbose', '--force-fences', '--global'],
    });
    return;
  }
  const forceFences = args.includes('--force-fences');
  const dryRun = args.includes('--dry-run');
  const verbose = args.includes('--verbose');

  // --global: compile the machine-global user layer (~/.crag → ~/.agents/AGENTS.md),
  // independent of any project. Fully separate flow.
  if (args.includes('--global')) {
    compileGlobal({ dryRun });
    return;
  }

  // `compile` accepts NO positional argument — there is no target to select
  // and no other mode left.
  const positional = args[1] && !args[1].startsWith('--') ? args[1] : undefined;
  if (positional) {
    console.error(`  Unknown argument: ${positional}`);
    console.error('  crag compile takes no arguments — it always writes AGENTS.md.');
    process.exit(EXIT_USER);
  }

  const cwd = process.cwd();
  const govPath = artifactPath(cwd);

  // Composed governance (docs/closed-loop.md REV 2/3): if ANY of the four
  // split-source files (.crag/governance.{src,gen}.md, user + project
  // layer) exist, compose them into the single governance.md artifact and
  // use that composed content directly — this is what makes .claude/
  // governance.md a PURE build artifact once a project opts in.
  //
  // BACKWARD COMPATIBILITY: composeGovernance() returns null when no split
  // sources exist anywhere, in which case behavior is byte-identical to
  // pre-compose crag — requireGovernance() + a direct file read, exactly
  // as before. The split is additive/opt-in, never assumed.
  // Guard the #3615 footgun: composing over a rich hand-maintained
  // governance.md when a .gen layer exists but no .src seed does would
  // silently gut it. assertMigrateSafe exits with a clear message pointing at
  // `crag distill --migrate` instead of destroying the file.
  // AGENTS.md-as-source (docs/ARCHITECTURE.md): AGENTS.md is BOTH the human
  // source and the canonical artifact. When it exists, it is THE source, and
  // its own managed fences are refreshed by analyze/distill (never the human
  // zone). Legacy `.claude/governance.md` and the composed `.crag/` split
  // remain the fallback for un-migrated repos; the #3615 migrate-guard and
  // compose path only apply to that legacy flow.
  const { resolveSource } = require('../governance/agents-source');
  const source = resolveSource(cwd);

  let content;
  let composed = null;
  if (source.kind === 'agents-md') {
    content = source.content;
    // Opt-in machine-global inlining: .crag/config.json `"inlineGlobal": true`
    // pulls the human zone of ~/.crag/AGENTS.md into a managed `crag:global`
    // fence of THIS repo's AGENTS.md. Precedence: specificity wins locally;
    // safety rules from above win on conflict.
    if (!dryRun) {
      const inlined = maybeInlineGlobal(cwd, content, { forceFences });
      if (inlined !== null) content = inlined;
    }
  } else {
    assertMigrateSafe(cwd);
    composed = composeGovernance(cwd);
    if (composed) {
      content = composed.content;
      if (!dryRun) {
        atomicWrite(govPath, content);
      }
    } else {
      requireGovernance(cwd);
      content = readFileOrExit(fs, govPath, 'governance.md');
    }
  }

  const parsed = parseGovernance(content);
  if (parsed.warnings && parsed.warnings.length > 0) {
    for (const w of parsed.warnings) console.warn(`  \x1b[33m!\x1b[0m ${w}`);
  }
  const flat = flattenGates(parsed.gates);
  const gateCount = Object.values(flat).flat().length;

  if (composed) {
    const writeNote = dryRun ? '(in-memory, --dry-run — not written)' : `→ ${path.relative(cwd, govPath)}`;
    console.log(`  \x1b[36mcompose\x1b[0m .crag/ ${writeNote} \x1b[2m(${composed.genBulletsKept} distilled principle(s), ${composed.genBulletsOverflow} over budget)\x1b[0m`);
  }

  const sourceLabel = source.kind === 'agents-md' ? 'AGENTS.md' : 'governance.md';
  console.log(`\n  Compiling ${sourceLabel} → AGENTS.md`);
  console.log(`  ${gateCount} gates, ${parsed.runtimes.length} runtimes detected${dryRun ? ' (dry-run)' : ''}\n`);

  const outPath = path.join(cwd, 'AGENTS.md');

  // --dry-run: print the planned output without writing. With --verbose,
  // also compute the byte size by running the real generator into a temp
  // scratch directory and stat-ing the result. The scratch dir is cleaned
  // up immediately.
  if (dryRun) {
    if (verbose) {
      const size = computeArtifactSize(parsed);
      console.log(`  \x1b[36mplan\x1b[0m ${'AGENTS.md'.padEnd(44)} \x1b[2m${formatBytes(size)}\x1b[0m`);
    } else {
      console.log('  \x1b[36mplan\x1b[0m AGENTS.md');
    }
    console.log('\n  Dry-run complete — no files written.\n');
    return;
  }

  try {
    generateAgentsMd(cwd, parsed, { forceFences });
    if (verbose && fs.existsSync(outPath)) {
      const size = fs.statSync(outPath).size;
      console.log(`  \x1b[32mwrote\x1b[0m ${'AGENTS.md'.padEnd(44)} \x1b[2m${formatBytes(size)}\x1b[0m`);
    }
  } catch (err) {
    console.error(`  \x1b[31m!\x1b[0m AGENTS.md \x1b[2m(failed: ${err.message.split('\n')[0]})\x1b[0m`);
    process.exit(EXIT_INTERNAL);
  }

  console.log('\n  Done.\n');
}

/**
 * Opt-in inlining of the machine-global layer (~/.crag/AGENTS.md) into this
 * repo's AGENTS.md, inside a managed `crag:global` fence.
 *
 * Gated on .crag/config.json `"inlineGlobal": true`. The inlined body is the
 * HUMAN zone of the global source — its own managed fences (gates/memory) are
 * stripped so gates stay single-sourced per project. Tamper policy matches the
 * other fences: a hand-edited global fence is refused without --force-fences.
 *
 * Returns the updated document (also written to disk when changed), or null
 * when inlining is off / unavailable / refused.
 */
function maybeInlineGlobal(cwd, content, opts = {}) {
  // `.crag/config.json` is no longer the harness-detection persistence file
  // (src/compile/detect.js, deleted 2026-08-03) — this is its one remaining,
  // unrelated use: an explicit opt-in flag a user sets by hand.
  let cfg = null;
  try {
    cfg = JSON.parse(fs.readFileSync(path.join(cwd, '.crag', 'config.json'), 'utf-8'));
  } catch { /* no config file — inlining stays off */ }
  if (!cfg || cfg.inlineGlobal !== true) return null;

  const { userCragDir } = require('../governance/layer-paths');
  const globalSrcPath = path.join(userCragDir(), 'AGENTS.md');
  if (!fs.existsSync(globalSrcPath)) return null;

  const { writeFence, verifyFence, locateFence, diffFenceBodies } = require('../governance/fences');

  // Strip the global source's own managed fences — inline the human zone only.
  let globalHuman = fs.readFileSync(globalSrcPath, 'utf-8');
  for (const kind of ['gates', 'memory', 'global']) {
    const span = locateFence(globalHuman, kind);   // throws on ambiguity (loud)
    if (span) globalHuman = globalHuman.slice(0, span.beginStart) + globalHuman.slice(span.endEnd);
  }
  globalHuman = globalHuman.replace(/^#\s+AGENTS\.md\s*$/m, '').replace(/\n{3,}/g, '\n\n').trim();

  const fenceBody = [
    '<!-- Inlined from ~/.crag/AGENTS.md by `crag compile` (.crag/config.json "inlineGlobal": true).',
    '     Managed by crag — edit ~/.crag/AGENTS.md, not this fence.',
    '     Precedence: specificity wins locally (rules above this fence outrank it for this',
    '     project); safety rules from above win on conflict. -->',
    '',
    globalHuman,
  ].join('\n');

  const integ = verifyFence(content, 'global');   // throws on ambiguity
  if (integ.tampered && !opts.forceFences) {
    console.error('  \x1b[31m✗\x1b[0m AGENTS.md global fence was hand-edited since crag last wrote it.');
    console.error('      Refusing to overwrite. Diff vs what crag would write:');
    const diff = diffFenceBodies(integ.body, fenceBody);
    if (diff) console.error(diff);
    console.error('      Move the edit to the human zone (or ~/.crag/AGENTS.md), or re-run with --force-fences.');
    return null;
  }

  const next = writeFence(content, 'global', fenceBody);
  if (next !== content) {
    atomicWrite(path.join(cwd, 'AGENTS.md'), next);
    console.log('  \x1b[32m✓\x1b[0m AGENTS.md \x1b[2m(global fence inlined from ~/.crag/AGENTS.md)\x1b[0m');
  }
  return next;
}

/**
 * Dry-run helper: run the real generator into a scratch temp directory,
 * stat the produced file, then clean up. Gives `--verbose --dry-run` a
 * real artifact size without leaving any trace on the user's filesystem.
 */
function computeArtifactSize(parsed) {
  const os = require('os');
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-compile-verbose-'));
  try {
    generateAgentsMd(scratch, parsed);
    return fs.statSync(path.join(scratch, 'AGENTS.md')).size;
  } catch {
    return 0;
  } finally {
    try { fs.rmSync(scratch, { recursive: true, force: true }); } catch { /* best effort */ }
  }
}

/**
 * Human-readable byte count: `"1.2 KB"`, `"456 B"`, `"12.8 KB"`. Kept
 * tiny on purpose — this is surface output, not a library function.
 */
function formatBytes(n) {
  if (typeof n !== 'number' || !isFinite(n) || n < 0) return '? B';
  if (n < 1024) return `${n} B`;
  const kb = n / 1024;
  if (kb < 10) return `${kb.toFixed(2)} KB`;
  if (kb < 100) return `${kb.toFixed(1)} KB`;
  if (kb < 1024) return `${Math.round(kb)} KB`;
  return `${(kb / 1024).toFixed(2)} MB`;
}

module.exports = { compile, formatBytes };
