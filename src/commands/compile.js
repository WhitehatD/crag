'use strict';

const fs = require('fs');
const path = require('path');
const { parseGovernance, flattenGates } = require('../governance/parse');
const { composeGovernance } = require('../compile/compose');
const { artifactPath } = require('../governance/layer-paths');
const { atomicWrite } = require('../compile/atomic-write');
const { generateGitHubActions } = require('../compile/github-actions');
const { generateForgejo } = require('../compile/forgejo');
const { generateHusky } = require('../compile/husky');
const { generatePreCommitConfig } = require('../compile/pre-commit');
const { generateAgentsMd } = require('../compile/agents-md');
const { generateCursorRules } = require('../compile/cursor-rules');
const { generateCopilot } = require('../compile/copilot');
const { generateContinue } = require('../compile/continue');
const { generateWindsurf } = require('../compile/windsurf');
const { generateLefthook } = require('../compile/lefthook');
const { generateGitlabCI } = require('../compile/gitlab-ci');
const { generateCoderabbit } = require('../compile/coderabbit');
const { generateCircleCI } = require('../compile/circleci');
const { generateAzureDevOps } = require('../compile/azuredevops');
const { generateScaffold } = require('../compile/scaffold');
const { renderSatellite } = require('../compile/satellite');
const { getTarget, allTargetIds } = require('../compile/targets');
const { resolveTargets, readConfig } = require('../compile/detect');
const { compileGlobal } = require('../compile/global');
const { assertMigrateSafe } = require('../compile/migrate-guard');
const { cliError, readFileOrExit, EXIT_USER, EXIT_INTERNAL, requireGovernance } = require('../cli-errors');
const { validateFlags } = require('../cli-args');

// All supported compile targets, in dispatch order — sourced from the target
// REGISTRY (src/compile/targets.js), the single source of truth for what each
// target is (canonical / satellite / structural), where it writes, and how it
// relates to AGENTS.md. The old hand-maintained array here WAS the
// "no hand-maintained compiled-shape files" rot the registry removes.
const ALL_TARGETS = allTargetIds();

function compile(args) {
  validateFlags('compile', args, {
    boolean: ['--dry-run', '--verbose', '--force', '--force-fences', '--global', '--refresh', '--check'],
    string: ['--target'],
  });
  const forceFences = args.includes('--force-fences');
  const dryRun = args.includes('--dry-run');
  const verbose = args.includes('--verbose');
  const check = args.includes('--check');
  // --check is the CI drift gate: recompute everything in-memory (a scratch
  // dir, never the real cwd) and compare with what's on disk. Like --dry-run,
  // it must never write to the real project.
  const noWrite = dryRun || check;

  // --global: compile the machine-global user layer (~/.crag → ~/.agents/AGENTS.md
  // + per-tool global paths), independent of any project. Fully separate flow.
  if (args.includes('--global')) {
    compileGlobal({ dryRun });
    return;
  }

  const targetIdx = args.indexOf('--target');
  const target = targetIdx !== -1 ? args[targetIdx + 1] : (args[1] && !args[1].startsWith('--') ? args[1] : undefined);

  // Validate the target BEFORE reading governance.md or doing any work. A
  // previous bug had target validation buried inside the compile loop, so
  // `crag compile --target zzzunknown` would print "Compiling → zzzunknown"
  // and "0 gates, 0 runtimes" before finally erroring. Fail fast.
  const KNOWN_TARGETS = new Set([...ALL_TARGETS, 'all', 'list', 'scaffold']);
  if (target && !KNOWN_TARGETS.has(target)) {
    console.error(`  Unknown target: ${target}`);
    console.error(`  Valid targets: ${ALL_TARGETS.join(', ')}, scaffold, all, list`);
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
  // source and the canonical artifact. When it exists, it is THE source —
  // satellites/CI derive from it, and its own managed fences are refreshed by
  // analyze/distill (never the human zone). Legacy `.claude/governance.md`
  // and the composed `.crag/` split remain the fallback for un-migrated repos;
  // the #3615 migrate-guard and compose path only apply to that legacy flow.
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
    if (!args.includes('--dry-run') && !check) {
      const inlined = maybeInlineGlobal(cwd, content, { forceFences });
      if (inlined !== null) content = inlined;
    }
  } else {
    assertMigrateSafe(cwd);
    composed = composeGovernance(cwd);
    if (composed) {
      content = composed.content;
      if (!args.includes('--dry-run') && !check) {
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
    const writeNote = noWrite ? `(in-memory, --${check ? 'check' : 'dry-run'} — not written)` : `→ ${path.relative(cwd, govPath)}`;
    console.log(`  \x1b[36mcompose\x1b[0m .crag/ ${writeNote} \x1b[2m(${composed.genBulletsKept} distilled principle(s), ${composed.genBulletsOverflow} over budget)\x1b[0m`);
  }

  if (target === 'list') {
    console.log(`\n  crag compile — ${parsed.name || 'unnamed project'}`);
    console.log(`  ${gateCount} gate(s) in ${Object.keys(parsed.gates).length} section(s), ${parsed.runtimes.length} runtime(s) detected\n`);
    console.log('  AGENTS.md is the canonical agent file (the Linux-Foundation standard,');
    console.log('  read natively by Codex, Cursor, Copilot, Gemini, Windsurf, Aider, Zed …).');
    console.log('  Bare `crag compile` DETECTS the harnesses in this repo and writes only');
    console.log('  AGENTS.md + the deltas each one needs — not all 23 files.\n');
    console.log('  Canonical:');
    console.log('    agents-md     AGENTS.md  (the source every native tool reads)');
    console.log('  Satellites (only the deltas):');
    console.log('    claude        CLAUDE.md  (@AGENTS.md import — the one holdout)');
    console.log('    cline/amazonq/goose/kiro   labeled mirrors (tools that read neither)');
    console.log('    gemini/zed/aider/junie     native — skipped when AGENTS.md is present\n');
    console.log('  Structural (real per-tool value):');
    console.log('    cursor · windsurf · continue · copilot   (path-scoped rule formats)');
    console.log('    github · forgejo · husky · pre-commit · lefthook · gitlab · circleci · azuredevops · coderabbit   (executable gates)\n');
    console.log('  Infrastructure:');
    console.log('    crag compile --target scaffold     Hooks, settings, agents, CI playbook\n');
    console.log('  Escape hatches:');
    console.log('    crag compile                       Detect + compile this repo\'s harnesses');
    console.log('    crag compile --refresh             Re-detect (ignore .crag/config.json)');
    console.log('    crag compile --target <id>         Force one target');
    console.log(`    crag compile --target all          All ${ALL_TARGETS.length} targets`);
    console.log('    crag compile --global              Machine-global user layer → ~/.agents\n');
    return;
  }

  // Scaffold is separate from `all` — it generates infrastructure, not AI configs
  if (target === 'scaffold') {
    const force = args.includes('--force');
    if (dryRun) {
      const scaffoldFiles = [
        '.claude/hooks/sandbox-guard.sh',
        '.claude/hooks/drift-detector.sh',
        '.claude/hooks/circuit-breaker.sh',
        '.claude/settings.local.json',
        '.claude/agents/test-runner.md',
        '.claude/agents/security-reviewer.md',
        '.claude/ci-playbook.md',
        '.claude/rules/memstack.md',
      ];
      for (const f of scaffoldFiles) {
        console.log(`  \x1b[36mplan\x1b[0m ${f}`);
      }
      console.log('\n  Dry-run complete — no files written.\n');
      return;
    }
    generateScaffold(cwd, parsed, { force });
    console.log('\n  Done. Infrastructure scaffolded.\n');
    return;
  }

  // Target resolution:
  //   --target all   → every registry target (explicit escape hatch)
  //   --target <id>  → exactly that one
  //   (no target)    → DETECT this repo's harnesses and compile only those
  //                    (AGENTS.md canonical + the deltas each needs). The
  //                    resolved set persists to .crag/config.json.
  let targets;
  if (target === 'all') {
    targets = ALL_TARGETS;
  } else if (!target) {
    const res = resolveTargets(cwd, { refresh: args.includes('--refresh'), persist: !noWrite });
    targets = res.targets;
    console.log(`\n  \x1b[36mdetected\x1b[0m (${res.source === 'config' ? '.crag/config.json' : (noWrite ? `repo scan, ${check ? '--check' : 'dry-run'} — config not written` : 'repo scan → .crag/config.json')}): ${targets.join(', ')}`);
  } else {
    targets = [target];
  }

  // Whether the canonical AGENTS.md is part of this run — drives satellite
  // behavior (import/skip vs self-contained mirror).
  const agentsMdInRun = targets.includes('agents-md');

  // Refuse to emit a workflow / hook / CI file when there are 0 gates —
  // these targets produce broken artifacts (empty workflows, hooks with
  // no checks). The user should either fix governance.md or run analyze
  // again. Doc-only targets (cursor, agents-md, gemini, ...) still work
  // because they're reference material, not executable.
  const EXECUTABLE_TARGETS = new Set(['github', 'forgejo', 'husky', 'pre-commit']);
  const wantsExecutable = targets.some(t => EXECUTABLE_TARGETS.has(t));
  if (gateCount === 0 && wantsExecutable) {
    console.error(`  \x1b[31m✗\x1b[0m Refusing to compile executable targets with 0 gates.`);
    console.error(`    Targets affected: ${targets.filter(t => EXECUTABLE_TARGETS.has(t)).join(', ')}`);
    console.error(`    This would generate a broken workflow/hook with no quality checks.`);
    console.error(`    Fix: edit .claude/governance.md and add real gate commands under ### Test / ### Lint.`);
    process.exit(EXIT_USER);
  }

  const sourceLabel = source.kind === 'agents-md' ? 'AGENTS.md' : 'governance.md';
  console.log(`\n  Compiling ${sourceLabel} → ${targets.join(', ')}`);
  console.log(`  ${gateCount} gates, ${parsed.runtimes.length} runtimes detected${dryRun ? ' (dry-run)' : ''}\n`);

  // --check: the CI drift gate. Recompute the gates fence (agents-md target)
  // and every compiled satellite output IN-MEMORY (a scratch dir, never the
  // real cwd) and compare byte-for-byte with what's on disk. Zero writes,
  // ever — exit 0 when everything is in sync, exit 1 on any drift.
  if (check) {
    const results = computeCheckDiff(cwd, targets, parsed, {
      agentsMdInRun,
      forceFences,
      sourceAgentsMd: source.kind === 'agents-md' ? content : null,
    });
    console.log(`  crag compile --check — ${parsed.name || 'unnamed project'}\n`);
    let drift = 0;
    for (const r of results) {
      if (r.status === 'in-sync') {
        console.log(`  \x1b[32m✓\x1b[0m ${r.path} \x1b[2min sync\x1b[0m`);
      } else if (r.status === 'error') {
        console.log(`  \x1b[31m✗\x1b[0m ${r.path} \x1b[2m(generator error: ${r.detail})\x1b[0m`);
        drift++;
      } else {
        console.log(`  \x1b[33m≠\x1b[0m ${r.path} \x1b[2mdrift — run \`crag compile\` to resync\x1b[0m`);
        drift++;
      }
    }
    console.log(drift > 0
      ? `\n  ${drift}/${results.length} target(s) drifted — not written (--check is read-only).\n`
      : `\n  All ${results.length} target(s) in sync.\n`);
    process.exit(drift > 0 ? EXIT_USER : 0);
  }

  // --dry-run: print the planned output paths without writing files.
  // With --verbose, also compute the byte size of each generated artifact
  // by running the real generators into a temp scratch directory and
  // stat-ing the results. The scratch dir is cleaned up immediately.
  if (dryRun) {
    const sizes = verbose ? computeArtifactSizes(parsed, targets) : null;
    for (const t of targets) {
      const outPath = planOutputPath(cwd, t);
      if (outPath) {
        const rel = path.relative(cwd, outPath);
        if (verbose && sizes && sizes[t] !== undefined) {
          const sizeLabel = formatBytes(sizes[t]);
          console.log(`  \x1b[36mplan\x1b[0m ${rel.padEnd(44)} \x1b[2m${sizeLabel}\x1b[0m`);
        } else {
          console.log(`  \x1b[36mplan\x1b[0m ${rel}`);
        }
      } else {
        console.error(`  Unknown target: ${t}`);
        console.error(`  Valid targets: ${ALL_TARGETS.join(', ')}, all, list`);
        process.exit(EXIT_USER);
      }
    }
    if (verbose && sizes) {
      const total = Object.values(sizes).reduce((a, b) => a + b, 0);
      console.log(`\n  \x1b[2mTotal: ${formatBytes(total)} across ${Object.keys(sizes).length} target(s)\x1b[0m`);
    }
    console.log('\n  Dry-run complete — no files written.\n');
    return;
  }

  let failures = 0;
  for (const t of targets) {
    try {
      runGenerator(t, cwd, parsed, {
        agentsMdInRun,
        forceFences,
        sourceAgentsMd: source.kind === 'agents-md' ? content : null,
      });
      if (verbose) {
        const outPath = planOutputPath(cwd, t);
        // A native satellite that read AGENTS.md writes no file — skip the
        // (misleading) "wrote 0 B" line; renderSatellite already logged it.
        if (outPath && fs.existsSync(outPath)) {
          const size = fs.statSync(outPath).size;
          const rel = path.relative(cwd, outPath);
          console.log(`  \x1b[32mwrote\x1b[0m ${rel.padEnd(44)} \x1b[2m${formatBytes(size)}\x1b[0m`);
        }
      }
    } catch (err) {
      // Per-target failure: warn and continue so one broken target
      // doesn't prevent the remaining targets from compiling.
      const outPath = planOutputPath(cwd, t);
      const rel = outPath ? path.relative(cwd, outPath) : t;
      console.error(`  \x1b[33m!\x1b[0m ${rel} \x1b[2m(skipped: ${err.message.split('\n')[0]})\x1b[0m`);
      failures++;
    }
  }
  if (failures > 0 && targets.length === 1) {
    // Single-target compile should still fail hard
    process.exit(EXIT_INTERNAL);
  }

  console.log('\n  Done. Governance is now executable infrastructure.\n');
}

/**
 * Dispatch to the right generator for a given target name. Shared by the
 * real compile path and by `computeArtifactSizes` (which runs the same
 * generators against a scratch dir for dry-run byte counts).
 */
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
  const cfg = readConfig(cwd);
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

function runGenerator(target, cwd, parsed, opts = {}) {
  // Satellite-class targets (claude/gemini/cline/zed/amazonq/aider/junie/goose/
  // kiro) route through the ONE shared renderer, which decides import-stub /
  // native-skip / labeled-mirror from the registry entry + whether AGENTS.md is
  // part of this run. `opts.importRef` lets --global pass an absolute import.
  const entry = getTarget(target);
  if (entry && entry.class === 'satellite') {
    renderSatellite(entry, parsed, {
      cwd,
      agentsMdInRun: !!opts.agentsMdInRun,
      importRef: opts.importRef,
      // AGENTS.md-as-source: mirrors carry the AGENTS.md content VERBATIM
      // (byte-deterministic; a re-render from parsed fields would drop
      // human-zone text that only exists in the source).
      sourceAgentsMd: opts.sourceAgentsMd || null,
    });
    return;
  }

  switch (target) {
    case 'github':     generateGitHubActions(cwd, parsed); break;
    case 'forgejo':    generateForgejo(cwd, parsed); break;
    case 'husky':      generateHusky(cwd, parsed); break;
    case 'pre-commit': generatePreCommitConfig(cwd, parsed); break;
    case 'agents-md':  generateAgentsMd(cwd, parsed, { forceFences: !!opts.forceFences }); break;
    case 'cursor':     generateCursorRules(cwd, parsed); break;
    case 'copilot':    generateCopilot(cwd, parsed); break;
    case 'continue':   generateContinue(cwd, parsed); break;
    case 'windsurf':   generateWindsurf(cwd, parsed); break;
    case 'lefthook':   generateLefthook(cwd, parsed); break;
    case 'gitlab':     generateGitlabCI(cwd, parsed); break;
    case 'coderabbit': generateCoderabbit(cwd, parsed); break;
    case 'circleci':   generateCircleCI(cwd, parsed); break;
    case 'azuredevops': generateAzureDevOps(cwd, parsed); break;
    default:
      console.error(`  Unknown target: ${target}`);
      console.error(`  Valid targets: ${ALL_TARGETS.join(', ')}, all, list`);
      process.exit(EXIT_USER);
  }
}

/**
 * Dry-run helper: run every generator into a scratch temp directory, stat
 * the produced files, then clean up. Returns `{ [target]: byteSize }`.
 * This gives `--verbose --dry-run` real artifact sizes without leaving any
 * trace on the user's filesystem.
 */
function computeArtifactSizes(parsed, targets) {
  const os = require('os');
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-compile-verbose-'));
  const sizes = {};
  try {
    for (const t of targets) {
      try {
        runGenerator(t, scratch, parsed);
        const outPath = planOutputPath(scratch, t);
        const stat = fs.statSync(outPath);
        sizes[t] = stat.size;
      } catch {
        // If a single target fails to generate in the scratch dir, record
        // size as 0 and keep going. The real compile path will re-raise.
        sizes[t] = 0;
      }
    }
  } finally {
    try { fs.rmSync(scratch, { recursive: true, force: true }); } catch { /* best effort */ }
  }
  return sizes;
}

/**
 * `crag compile --check` — the CI drift gate. Runs every real generator into
 * a scratch temp directory (never the real cwd), pre-seeding it with the
 * CURRENT on-disk copy of AGENTS.md and each target's current output so
 * merge-aware generators (generateAgentsMd's fence-preserving branch,
 * preserveCustomSections on structural targets) see the same baseline a real
 * `crag compile` run would. The scratch output is then compared byte-for-byte
 * against what's actually on disk. Zero writes to the real project, ever.
 *
 * Returns [{ target, path (relative), status: 'in-sync'|'drift'|'error', detail }].
 */
function computeCheckDiff(cwd, targets, parsed, opts = {}) {
  const os = require('os');
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-compile-check-'));
  const results = [];
  // Silence generator console output during --check — only our own
  // in-sync/drift summary should reach the terminal.
  const realLog = console.log;
  try {
    const realAgentsMd = path.join(cwd, 'AGENTS.md');
    if (fs.existsSync(realAgentsMd)) {
      fs.copyFileSync(realAgentsMd, path.join(scratch, 'AGENTS.md'));
    }
    // Seed the runtime-detection manifests generators read from cwd
    // (detectNodeVersion/detectPythonVersion/detectJavaVersion/... in the
    // CI generators). Without these, scratch generation detects no runtime
    // versions and reports false drift against the real compile output.
    const DETECTION_MANIFESTS = [
      'package.json', 'pyproject.toml', 'build.gradle.kts', 'build.gradle',
      'pom.xml', 'go.mod', 'Cargo.toml', '.nvmrc', '.python-version',
    ];
    for (const m of DETECTION_MANIFESTS) {
      const src = path.join(cwd, m);
      if (fs.existsSync(src)) fs.copyFileSync(src, path.join(scratch, m));
    }
    for (const t of targets) {
      const outPath = planOutputPath(cwd, t);
      if (outPath && fs.existsSync(outPath)) {
        const dest = path.join(scratch, path.relative(cwd, outPath));
        fs.mkdirSync(path.dirname(dest), { recursive: true });
        fs.copyFileSync(outPath, dest);
      }
    }

    console.log = () => {};
    for (const t of targets) {
      const outPath = planOutputPath(cwd, t);
      const rel = outPath ? path.relative(cwd, outPath) : t;
      const scratchPath = outPath ? path.join(scratch, path.relative(cwd, outPath)) : null;
      let detail = null;
      let status;
      try {
        runGenerator(t, scratch, parsed, {
          agentsMdInRun: opts.agentsMdInRun,
          forceFences: opts.forceFences,
          sourceAgentsMd: opts.sourceAgentsMd,
        });
        const realExists = outPath ? fs.existsSync(outPath) : false;
        const scratchExists = scratchPath ? fs.existsSync(scratchPath) : false;
        if (!realExists && !scratchExists) {
          status = 'in-sync'; // both correctly absent (e.g. a native-satellite skip)
        } else if (realExists !== scratchExists) {
          status = 'drift';
          detail = realExists ? 'present on disk, would not be written' : 'missing on disk, would be written';
        } else {
          const real = fs.readFileSync(outPath);
          const gen = fs.readFileSync(scratchPath);
          status = real.equals(gen) ? 'in-sync' : 'drift';
        }
      } catch (err) {
        status = 'error';
        detail = err.message.split('\n')[0];
      }
      results.push({ target: t, path: rel, status, detail });
    }
  } finally {
    console.log = realLog;
    try { fs.rmSync(scratch, { recursive: true, force: true }); } catch { /* best effort */ }
  }
  return results;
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

/**
 * Map a target name to its destination path relative to cwd.
 * Used by --dry-run to show what would be written.
 */
function planOutputPath(cwd, target) {
  const entry = getTarget(target);
  if (!entry) return null;
  // entry.file is a posix-style relative path (e.g. ".github/workflows/gates.yml")
  return path.join(cwd, ...entry.file.split('/'));
}

module.exports = { compile, ALL_TARGETS, planOutputPath, formatBytes, computeArtifactSizes, computeCheckDiff, runGenerator };
