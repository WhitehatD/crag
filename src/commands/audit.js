'use strict';

const fs = require('fs');
const path = require('path');
const { parseGovernance, flattenGates, flattenGatesRich } = require('../governance/parse');
const { cliError, readFileOrExit, EXIT_USER, safeMtime, requireGovernance } = require('../cli-errors');
const { validateFlags } = require('../cli-args');
const { planOutputPath, ALL_TARGETS } = require('./compile');
const { checkGateReality, extractCIGateCommands, extractUnmanagedCIFiles, normalizeCmd } = require('./diff');

/**
 * Detect whether the repo has ANY AI governance artifacts. If none exist,
 * Axis 2 (drift) findings are semantically meaningless — crag is inferring
 * governance from CI commands and flagging them against a baseline that
 * doesn't exist. In that case we skip Axis 2.
 */
/**
 * Detect ambiguous managed fences (nested/unclosed/duplicated/inverted) in an
 * AGENTS.md source. Each is a hard finding — a malformed source cannot be
 * compiled safely and must be fixed by hand (crag #3615: never guess). Returns
 * [{ kind, code, message }] (empty when every fence is well-formed or absent).
 */
function auditFenceIntegrity(content) {
  const { FENCE_KINDS, verifyFence, FenceError } = require('../governance/fences');
  const findings = [];
  for (const kind of FENCE_KINDS) {
    try {
      const integ = verifyFence(content, kind);
      if (integ.tampered) {
        findings.push({
          kind,
          code: 'fence-tampered',
          message: `${kind} fence was hand-edited since crag last wrote it (sha256 ${integ.recordedHash} → ${integ.currentHash}).\n` +
            `  Promote the edit to the human zone, or discard it: re-run the fence's writer with --force-fences\n` +
            `  (gates → \`crag analyze --force-fences\`, memory → \`crag distill --force-fences\`).`,
        });
      }
    } catch (err) {
      if (err instanceof FenceError) {
        findings.push({ kind, code: err.code, message: err.message });
      } else {
        throw err;
      }
    }
  }
  return findings;
}

function hasAnyAIConfig(cwd) {
  const fileTargets = [
    'CLAUDE.md',
    'AGENTS.md',
    'GEMINI.md',
    '.github/copilot-instructions.md',
    '.clinerules',
    '.continuerules',
    '.rules',
    'CONVENTIONS.md',        // aider
    '.coderabbit.yaml',      // coderabbit
    '.junie/guidelines.md',  // junie
    '.kiro/steering/quality-gates.md', // kiro
    '.goose/GOOSEHINTS',     // goose
    // '.pre-commit-config.yaml' — excluded: pre-commit is a hook system, not AI governance
    // 'lefthook.yml' — excluded: hook system, not AI governance
    // '.gitlab-ci.yml' — excluded: CI system, not AI governance
    // '.circleci/config.yml' — excluded: CI system, not AI governance
    // 'azure-pipelines.yml' — excluded: CI system, not AI governance
  ];
  const dirTargets = [
    '.cursor',
    '.windsurf',
    '.amazonq',
    '.husky',
  ];
  for (const rel of fileTargets) {
    const p = path.join(cwd, rel);
    try {
      if (fs.existsSync(p) && fs.statSync(p).isFile()) return true;
    } catch (_) { /* ignore */ }
  }
  for (const rel of dirTargets) {
    const p = path.join(cwd, rel);
    try {
      if (fs.existsSync(p) && fs.statSync(p).isDirectory()) return true;
    } catch (_) { /* ignore */ }
  }
  return false;
}

/**
 * crag audit — drift detection across governance, compiled configs, and reality.
 *
 * Four detection axes:
 *   1. Staleness:  compiled configs older than governance.md
 *   2. Reality:    governance references tools/deps that don't exist
 *   3. Missing:    AI tool dirs exist but no compiled config for them
 *   4. Memory:     managed .gen rules (from `crag distill`) — adoption-age
 *                  census, offline + deterministic. With `--memory`, ALSO
 *                  re-checks each rendered principle against the backend's
 *                  current compile-eligible set (opt-in network edge, same
 *                  fetch seam as distill). Axis 4 is ADVISORY — it never
 *                  drives a non-zero exit, mirroring unmanagedCI/advisory.
 */
async function audit(args) {
  validateFlags('audit', args, {
    boolean: ['--json', '--fix', '--memory', '--diff', '--env', '--ci', '--strict', '--workspace'],
  });
  const json = args.includes('--json');
  const fix = args.includes('--fix');
  const liveMemory = args.includes('--memory');
  const ci = args.includes('--ci');

  // --env: environment + infrastructure + hook + governance-integrity health.
  // Folds in the former `crag doctor` (deep diagnostic) and `crag check`
  // (file-presence). Delegated to the env module so this file stays focused
  // on drift.
  if (args.includes('--env')) {
    const { auditEnv } = require('./audit-env');
    return auditEnv(args);
  }

  // --diff: detailed gate-vs-reality view (former `crag diff`). Shares the
  // gate-reality helpers with the drift axes below, but renders per-gate
  // MATCH/DRIFT/MISSING lines instead of the summary drift report.
  if (args.includes('--diff')) {
    const { renderGateDiff } = require('./diff');
    const out = renderGateDiff(args);
    if (ci && out && out.issues > 0) process.exit(EXIT_USER);
    return;
  }

  const cwd = process.cwd();

  // AGENTS.md-as-source: prefer AGENTS.md as the governance source; fall back
  // to legacy .claude/governance.md for un-migrated repos.
  const { resolveSource } = require('../governance/agents-source');
  const source = resolveSource(cwd);
  const govPath = source.exists ? source.path : path.join(cwd, '.claude', 'governance.md');

  if (!source.exists) {
    if (json) {
      console.log(JSON.stringify({ error: 'no AGENTS.md or governance.md found' }));
      process.exit(EXIT_USER);
    }
    requireGovernance(cwd); // exits with consistent error message
  }

  const content = source.content != null ? source.content : readFileOrExit(fs, govPath, 'governance.md');
  const parsed = parseGovernance(content);
  const flat = flattenGates(parsed.gates);

  // Fence integrity: an ambiguous managed fence (nested/unclosed/duplicated) is
  // reported LOUDLY as a hard finding, never guessed at (crag #3615).
  const fenceFindings = auditFenceIntegrity(content);

  const report = {
    stale: [],
    current: [],
    missing: [],
    drift: [],
    extra: [],
    unmanagedCI: [],
    // ADVISORY gates (doc-mined, marked `# [ADVISORY]`) that fail their reality
    // check are reported here — informational, never counted toward issues or
    // a non-zero exit (mirrors how unmanagedCI is treated).
    advisory: [],
    // True when governance's only gate is the `- true  # TODO...` placeholder
    // that analyze writes when it can infer nothing. Non-blocking notice.
    placeholderOnly: false,
    // Ambiguous managed fences in AGENTS.md (nested/unclosed/duplicated). Hard
    // findings — they COUNT toward issues (a malformed source must be fixed).
    fenceErrors: fenceFindings,
  };

  // --- Axis 1: Compiled file staleness ---
  const govMtime = safeMtime(govPath);
  for (const target of ALL_TARGETS) {
    const outPath = planOutputPath(cwd, target);
    if (!outPath) continue;
    if (!fs.existsSync(outPath)) {
      // Not compiled yet — check if the tool is in use (Axis 3 handles)
      continue;
    }
    const outMtime = safeMtime(outPath);
    if (govMtime > outMtime) {
      report.stale.push({
        target,
        path: path.relative(cwd, outPath),
        govAge: govMtime,
        fileAge: outMtime,
      });
    } else {
      report.current.push({
        target,
        path: path.relative(cwd, outPath),
      });
    }
  }

  // --- Axis 2: Governance vs reality ---
  // Use flattenGatesRich to preserve path-scoping. When a gate section has
  // `path: frontend/`, we resolve tools against that subdirectory instead
  // of the project root. This prevents false-positive drift in monorepos
  // where e.g. `npx tsc` lives in frontend/node_modules, not root.
  //
  // Skip this axis entirely when the repo has NO authoritative AI config.
  // Without a governance source on disk (CLAUDE.md, AGENTS.md, husky,
  // pre-commit, etc.), drift findings are spurious — crag is just flagging
  // CI commands against a baseline that doesn't exist.
  const richGates = flattenGatesRich(parsed.gates);
  // Placeholder-only detection: `crag analyze` writes `- true  # TODO: crag
  // could not detect a gate...` when it can infer nothing. That placeholder
  // passes checkGateReality forever, so governance silently "has gates" while
  // enforcing nothing. Flag it as a distinct non-blocking notice (never an
  // issue, for backward compat) so operators know to add a real gate.
  const isPlaceholderGate = (cmd) => /^true\b/.test(cmd) && /TODO:\s*crag could not detect a gate/i.test(cmd);
  report.placeholderOnly = richGates.length > 0 && richGates.every(g => isPlaceholderGate(g.cmd));
  const aiConfigPresent = hasAnyAIConfig(cwd);
  if (aiConfigPresent) {
    for (const gate of richGates) {
      const checkDir = gate.path ? path.join(cwd, gate.path) : cwd;
      const check = checkGateReality(checkDir, gate.cmd);
      if (check.status === 'drift' || check.status === 'missing') {
        // ADVISORY gates (doc-mined, marked `# [ADVISORY]`) must NOT count as
        // enforced drift — report them separately so they never drive the
        // issue count or a non-zero exit (same treatment as unmanagedCI).
        if (gate.classification === 'ADVISORY') {
          report.advisory.push({ command: gate.cmd, detail: check.detail });
        } else {
          report.drift.push({ command: gate.cmd, detail: check.detail });
        }
      }
    }
  }

  // CI extras: gates in CI but not in governance
  const govCommands = richGates.map(g => g.cmd);
  const ciGates = extractCIGateCommands(cwd);
  const reportedExtras = new Set();
  for (const ciGate of ciGates) {
    const normalized = normalizeCmd(ciGate);
    if (reportedExtras.has(normalized)) continue;
    if (!govCommands.some(g => normalizeCmd(g) === normalized)) {
      report.extra.push({ command: ciGate, detail: 'In CI workflow but not in governance' });
      reportedExtras.add(normalized);
    }
  }

  // Unmanaged CI: companion workflows without # crag:auto-start (informational only)
  report.unmanagedCI = extractUnmanagedCIFiles(cwd);

  // --- Axis 3: Missing compile targets ---
  const toolIndicators = [
    { dir: '.cursor', target: 'cursor', label: 'Cursor' },
    { file: '.github/copilot-instructions.md', target: 'copilot', label: 'GitHub Copilot', checkFile: true },
    { dir: '.windsurf', target: 'windsurf', label: 'Windsurf' },
    { dir: '.amazonq', target: 'amazonq', label: 'Amazon Q' },
    { file: '.clinerules', target: 'cline', label: 'Cline', checkFile: true },
    { file: '.continuerules', target: 'continue', label: 'Continue', checkFile: true },
    { file: '.rules', target: 'zed', label: 'Zed', checkFile: true },
    { file: 'GEMINI.md', target: 'gemini', label: 'Gemini', checkFile: true },
    { file: 'AGENTS.md', target: 'agents-md', label: 'AGENTS.md', checkFile: true },
    { dir: '.github/workflows', target: 'github', label: 'GitHub Actions' },
    { dir: '.forgejo/workflows', target: 'forgejo', label: 'Forgejo Actions' },
    { dir: '.husky', target: 'husky', label: 'Husky' },
  ];

  for (const indicator of toolIndicators) {
    const indicatorPath = indicator.dir
      ? path.join(cwd, indicator.dir)
      : path.join(cwd, indicator.file);
    const indicatorExists = indicator.dir
      ? fs.existsSync(indicatorPath) && fs.statSync(indicatorPath).isDirectory()
      : indicator.checkFile && fs.existsSync(indicatorPath);

    if (!indicatorExists) continue;

    const outPath = planOutputPath(cwd, indicator.target);
    if (outPath && !fs.existsSync(outPath)) {
      report.missing.push({
        tool: indicator.label,
        target: indicator.target,
        indicator: indicator.dir || indicator.file,
      });
    }
  }

  // --- Axis 4: Memory claim-health (advisory, never drives exit) ---
  // Offline half: parse the .gen managed-rule annotations off disk.
  const { auditGenLayers, diffAgainstEligible } = require('../distill/audit-gen');
  const genAudit = auditGenLayers(cwd);
  report.memory = {
    managedRules: genAudit.totalRules,
    staleAdoption: genAudit.staleAdoption,
    staleAdoptionDays: genAudit.staleAdoptionDays,
    live: null,
  };
  // Opt-in live half: re-check rendered principles against the backend's
  // CURRENT eligible set through the same seam `crag distill` uses. Only
  // runs with --memory; fail-soft like distill (error surfaced, no crash).
  if (liveMemory && genAudit.present) {
    const { fetchCompileEligiblePrinciples } = require('../distill/fetch-principles');
    const fetched = await fetchCompileEligiblePrinciples(cwd);
    if (!fetched.configured) {
      report.memory.live = { configured: false };
    } else if (fetched.error) {
      report.memory.live = { configured: true, error: fetched.error };
    } else {
      const diffed = diffAgainstEligible(genAudit, fetched.principles);
      report.memory.live = { configured: true, ...diffed };
    }
  }

  // --- JSON output ---
  if (json) {
    const summary = {
      stale: report.stale.length,
      current: report.current.length,
      drift: report.drift.length,
      extra: report.extra.length,
      missing: report.missing.length,
      unmanagedCI: report.unmanagedCI.length,
      advisory: report.advisory.length,
      placeholderOnly: report.placeholderOnly,
      memoryManagedRules: report.memory.managedRules,
      memoryStaleAdoption: report.memory.staleAdoption.length,
      memoryRetired: report.memory.live && Array.isArray(report.memory.live.retired)
        ? report.memory.live.retired.length : 0,
      fenceErrors: report.fenceErrors.length,
      // ADVISORY gate failures and ALL memory-axis findings are deliberately
      // excluded from `total` — informational, never a non-zero exit. A
      // malformed managed fence IS counted — the source is unusable until fixed.
      total: report.stale.length + report.drift.length + report.extra.length + report.missing.length + report.fenceErrors.length,
    };
    console.log(JSON.stringify({ summary, ...report }, null, 2));
    if (summary.total > 0) process.exit(EXIT_USER);
    return;
  }

  // --- Terminal output ---
  // Routed through the shared color helper: NO_COLOR / non-TTY yields empty
  // strings, so this section is automatically colorless when piped.
  const { G, R, Y, C, B, D, X } = require('../colors');

  console.log(`\n  ${B}crag audit${X} ${D}\u2014 governance drift report${X}\n`);

  let issues = 0;

  // --- Fence integrity (AGENTS.md managed fences) ---
  if (report.fenceErrors.length > 0) {
    console.log(`  ${D}Fence integrity${X}`);
    for (const fe of report.fenceErrors) {
      console.log(`  ${R}\u2717${X} ${fe.kind} fence: ${fe.message.split('\n')[0]}`);
      issues++;
    }
    console.log('');
  }

  // --- Compiled configs ---
  const hasCompiled = report.stale.length + report.current.length > 0;
  if (hasCompiled) {
    console.log(`  ${D}Compiled configs${X}`);
    // Compute max path width for alignment
    const allPaths = [...report.stale.map(s => s.path), ...report.current.map(c => c.path)];
    const maxLen = Math.min(Math.max(...allPaths.map(p => p.length), 10), 48);

    for (const s of report.stale) {
      const padded = s.path.padEnd(maxLen);
      console.log(`  ${R}\u2717${X} ${padded}  ${R}stale${X} ${D}\u2014 governance.md is newer${X}`);
      issues++;
    }
    for (const c of report.current) {
      const padded = c.path.padEnd(maxLen);
      console.log(`  ${G}\u2713${X} ${padded}  ${D}in sync${X}`);
    }
    console.log('');
  }

  // --- Gate reality ---
  if (report.drift.length > 0) {
    console.log(`  ${D}Gate reality${X}`);
    for (const d of report.drift) {
      console.log(`  ${Y}\u2717${X} ${d.command}`);
      if (d.detail) console.log(`          ${Y}\u2192${X} ${d.detail}`);
      issues++;
    }
    console.log('');
  }

  // --- CI extras ---
  if (report.extra.length > 0) {
    console.log(`  ${D}CI extras${X}`);
    for (const e of report.extra) {
      console.log(`  ${C}+${X} ${e.command}  ${D}in CI, not in governance${X}`);
      issues++;
    }
    console.log('');
  }

  // --- Unmanaged CI (informational — not counted as issues) ---
  if (report.unmanagedCI.length > 0) {
    console.log(`  ${D}Companion workflows${X} ${D}(no crag:auto-start — not managed by crag)${X}`);
    for (const src of report.unmanagedCI) {
      console.log(`  ${D}\u2139${X} ${src.file}`);
      for (const cmd of src.commands) {
        console.log(`    ${D}· ${cmd}${X}`);
      }
    }
    console.log('');
  }

  // --- Advisory gates (informational — not counted as issues) ---
  // Doc-mined gates marked `# [ADVISORY]` that fail their reality check.
  // Reported dim and non-blocking, exactly like unmanaged CI.
  if (report.advisory.length > 0) {
    console.log(`  ${D}Advisory gates${X} ${D}(mined from docs, marked [ADVISORY] — non-blocking)${X}`);
    for (const a of report.advisory) {
      console.log(`  ${D}\u2139 ${a.command}${X}`);
      if (a.detail) console.log(`    ${D}${a.detail}${X}`);
    }
    console.log('');
  }

  // --- Placeholder-only gates (informational — not counted as issues) ---
  // Governance whose only gate is the `- true  # TODO...` placeholder enforces
  // nothing. Surface it non-blockingly so it doesn't silently pass forever.
  if (report.placeholderOnly) {
    console.log(`  ${D}Notice: governance has no real gates — placeholder only (\`true\`). Add a real test/lint/build command.${X}\n`);
  }

  // --- Memory axis (informational — not counted as issues) ---
  if (report.memory.managedRules > 0) {
    console.log(`  ${D}Memory-managed rules${X} ${D}(from \`crag distill\` — advisory)${X}`);
    console.log(`  ${D}\u2139${X} ${report.memory.managedRules} rule${report.memory.managedRules !== 1 ? 's' : ''} under management`);
    for (const s of report.memory.staleAdoption) {
      console.log(`  ${Y}\u26a0${X} principle:${s.principleId} adopted ${s.adopted} (${s.ageDays}d ago > ${report.memory.staleAdoptionDays}d)  ${D}re-run \`crag distill\`${X}`);
    }
    const live = report.memory.live;
    if (live) {
      if (live.configured === false) {
        console.log(`  ${D}\u2139 --memory: no backend configured (.crag/mcp.json / CRAG_MEMORY_MCP) — live check skipped${X}`);
      } else if (live.error) {
        console.log(`  ${Y}\u26a0 --memory: backend unreachable (${live.error}) — live check skipped${X}`);
      } else if (live.retired.length > 0) {
        for (const r of live.retired) {
          console.log(`  ${Y}\u26a0${X} principle:${r.principleId} no longer compile-eligible backend-side  ${D}re-run \`crag distill\` to retire${X}`);
        }
      } else {
        console.log(`  ${G}\u2713${X} ${D}--memory: all ${report.memory.managedRules} rendered rules still compile-eligible (${live.eligibleCount} eligible backend-side)${X}`);
      }
    }
    console.log('');
  }

  // --- Missing targets ---
  if (report.missing.length > 0) {
    console.log(`  ${D}Missing targets${X}`);
    for (const m of report.missing) {
      console.log(`  ${Y}?${X} ${m.tool} detected  ${D}crag compile --target ${m.target}${X}`);
      issues++;
    }
    console.log('');
  }

  // --- Summary bar ---
  const parts = [];
  if (report.stale.length > 0) parts.push(`${report.stale.length} stale`);
  if (report.drift.length > 0) parts.push(`${report.drift.length} drift`);
  if (report.extra.length > 0) parts.push(`${report.extra.length} extra`);
  if (report.missing.length > 0) parts.push(`${report.missing.length} missing`);

  if (issues === 0) {
    console.log(`  ${G}${B}\u2713 All clear${X} ${D}\u2014 governance and compiled configs are in sync.${X}\n`);
  } else {
    console.log(`  ${R}${B}${issues} issue${issues !== 1 ? 's' : ''}${X} ${D}\u2014 ${parts.join(' \u00b7 ')}${X}`);
    if (!fix) {
      console.log(`  ${D}Fix:${X} crag compile --target all ${D}\u2014 or \u2014${X} crag audit --fix\n`);
    }
  }

  // --fix: recompile stale targets
  if (fix && report.stale.length > 0) {
    console.log(`  ${D}Recompiling stale targets...${X}`);
    const { runGenerator } = require('./compile');
    for (const s of report.stale) {
      try {
        runGenerator(s.target, cwd, parsed);
        console.log(`  ${G}\u2713${X} ${s.path}`);
      } catch (err) {
        console.error(`  ${R}\u2717${X} ${s.target}: ${err.message}`);
      }
    }
    console.log('');
  }

  if (issues > 0 && !fix) process.exit(EXIT_USER);
}

module.exports = { audit };
