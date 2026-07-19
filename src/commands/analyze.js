'use strict';

const { execSync } = require('child_process');
const fs = require('fs');
const path = require('path');
const { detectWorkspace } = require('../workspace/detect');
const { enumerateMembers } = require('../workspace/enumerate');
const { isGateCommand } = require('../governance/yaml-run');
const { cliWarn, cliError, EXIT_USER, EXIT_INTERNAL, safeMtime } = require('../cli-errors');
const { validateFlags } = require('../cli-args');
// Shared color helper — NO_COLOR / non-TTY (piped output) yields empty strings.
const { G, C, D, Y, B, X } = require('../colors');
const { detectStack } = require('../analyze/stacks');
const { inferGates } = require('../analyze/gates');
const { normalizeCiGates } = require('../analyze/normalize');
const { extractCiCommands } = require('../analyze/ci-extractors');
const { mineTaskTargets } = require('../analyze/task-runners');
const {
  mineKeyDirectories, mineArchitecture, mineTestingProfile, mineCodeStyle,
  mineImportConventions, mineDependencyPolicy, mineAntiPatterns, mineFrameworkConventions,
} = require('../analyze/project-mining');
const { mineDocGates } = require('../analyze/doc-mining');
const { normalizeCmd } = require('./diff');
const { drainMalformedJsonFiles } = require('../analyze/stacks');

// Directories commonly used for test fixtures and examples in workspaces.
// When analyze auto-wires to workspace detection, these are excluded from
// member enumeration so we don't emit 79 per-fixture sections for vite.
const FIXTURE_DIR_PATTERNS = [
  /^playground$/,
  /^fixtures$/,
  /^examples?$/,
  /^demos?$/,
  /^test-fixtures$/,
  /^__fixtures__$/,
];

/**
 * crag analyze — generate governance.md from existing project without interview.
 */
function analyze(args) {
  validateFlags('analyze', args, {
    boolean: ['--dry-run', '--workspace', '--merge', '--write-governance', '--force', '--force-fences'],
  });
  const dryRun = args.includes('--dry-run');
  const workspaceFlag = args.includes('--workspace');
  const merge = args.includes('--merge');
  const writeGovernance = args.includes('--write-governance');
  const force = args.includes('--force');
  const cwd = process.cwd();

  // Fail fast: if --write-governance was requested but governance.md already
  // exists (and --force wasn't passed), tell the user immediately — before
  // running the full analysis which takes 5-10s.
  if (writeGovernance && !force && !merge) {
    const earlyGovPath = path.join(cwd, '.claude', 'governance.md');
    if (fs.existsSync(earlyGovPath)) {
      console.log(`  ℹ governance.md already exists. Pass --force to overwrite, or run:`);
      console.log(`    crag compile --target all   (recompile existing governance)`);
      process.exit(EXIT_USER);
    }
  }

  // Guard: refuse to analyze inside a known-AI-infra subdirectory.
  // When a user cds into `.claude/`, `.buildkite/`, `.github/`, etc. and
  // runs `crag analyze`, the previous behavior was to treat the subdir as
  // its own project (Stack: unknown, Project: <subdir-basename>). That's
  // almost always wrong — the user meant to analyze the enclosing repo.
  const INFRA_SUBDIRS = new Set([
    '.claude', '.buildkite', '.github', '.gitlab', '.forgejo', '.gitea',
    '.cursor', '.vscode', '.idea', '.husky',
  ]);
  const base = path.basename(cwd);
  if (INFRA_SUBDIRS.has(base)) {
    const parent = path.dirname(cwd);
    cliWarn(`you are inside '${base}/' — this looks like a tooling subdirectory, not a project root.`);
    cliWarn(`  if you meant to analyze the parent repo, run: (cd "${parent}" && crag analyze)`);
    cliWarn(`  continuing anyway; pass --dry-run to preview without writing.`);
  }

  console.log(`\n  Analyzing ${path.basename(cwd)}...\n`);

  const analysis = analyzeProject(cwd, { progress: true });

  // Surface any manifest files that failed JSON.parse. These are silent
  // failures in safeJson(); users should know if their root package.json
  // is broken because downstream gate inference will miss it.
  const malformed = drainMalformedJsonFiles();
  for (const [file, reason] of malformed) {
    cliWarn(`malformed JSON in ${path.relative(cwd, file)} — crag could not read it`);
    cliWarn(`  reason: ${reason}`);
    cliWarn(`  gate inference for this manifest was skipped.`);
  }

  // Workspace detection always runs. If a workspace is detected, we either:
  //   (a) emit per-member sections when --workspace is passed, OR
  //   (b) print a hint so the user knows to opt in.
  const ws = detectWorkspace(cwd);
  if (ws.type !== 'none') {
    analysis.workspaceType = ws.type;
    if (workspaceFlag) {
      const members = filterFixtureMembers(enumerateMembers(ws));
      console.log(`  Workspace detected: ${ws.type} (${members.length} real members after fixture filter)\n`);
      analysis.workspace = { type: ws.type, members: [] };
      for (const member of members) {
        const memberAnalysis = analyzeProject(member.path);
        analysis.workspace.members.push({
          name: member.name,
          relativePath: member.relativePath,
          ...memberAnalysis,
        });
      }
    } else {
      console.log(`  Workspace detected: ${ws.type}. Pass --workspace for per-member gates.\n`);
    }
  } else if (analysis.subservices && analysis.subservices.length > 0) {
    // No canonical workspace marker, but recursive stack detection found
    // subservice manifests under src/ / services/ / packages/ / apps/ / etc.
    // Treat as an independent-subservices workspace.
    const count = analysis.subservices.length;
    analysis.workspaceType = 'subservices';
    if (workspaceFlag) {
      console.log(`  Subservices detected: ${count} service${count === 1 ? '' : 's'} across src/ services/ packages/ apps/ directories\n`);
      analysis.workspace = { type: 'subservices', members: [] };
      for (const sub of analysis.subservices) {
        const subPath = path.join(cwd, sub.path);
        const subAnalysis = analyzeProject(subPath);
        analysis.workspace.members.push({
          name: sub.name,
          relativePath: sub.path,
          ...subAnalysis,
        });
      }
    } else {
      console.log(`  Subservices detected: ${count} service${count === 1 ? '' : 's'}. Pass --workspace for per-service gates.\n`);
    }
  }

  const governance = generateGovernance(analysis, cwd);

  if (dryRun) {
    console.log('  --- DRY RUN (would generate) ---\n');
    console.log(governance);
    console.log('  --- END DRY RUN ---\n');
    return;
  }

  // Surface an empty-gates warning so users know the file they're about to
  // write will fail downstream. Detected when analyze found zero lint/test/
  // build/CI gates and there's no placeholder in the generated content.
  const totalGates =
    analysis.linters.length + analysis.testers.length + analysis.builders.length + analysis.ciGates.length;
  if (totalGates === 0) {
    cliWarn(`no gates detected — crag could not infer any quality checks from this project.`);
    cliWarn(`  the ONLY gate in the generated governance.md is a '- true' placeholder under '### Test' — it enforces NOTHING and will pass audit forever.`);
    cliWarn(`  replace it with a real test/lint/build command in .claude/governance.md, then re-run 'crag compile'.`);
  }

  const govPath = path.join(cwd, '.claude', 'governance.md');
  const govDir = path.dirname(govPath);

  // Validate that the generated content parses cleanly before writing.
  if (writeGovernance) {
    try {
      const { parseGovernance } = require('../governance/parse');
      parseGovernance(governance);
    } catch (err) {
      cliError(`generated governance.md failed validation: ${err.message}`, EXIT_INTERNAL);
    }
  }

  try {
    if (!fs.existsSync(govDir)) fs.mkdirSync(govDir, { recursive: true });

    if (fs.existsSync(govPath) && !merge) {
      rotateBackups(govPath);
    }

    if (merge && fs.existsSync(govPath)) {
      console.log('  Merge mode: preserving existing governance, appending new gates');
      const existing = fs.readFileSync(govPath, 'utf-8');
      const mergedContent = mergeWithExisting(existing, governance);
      fs.writeFileSync(govPath, mergedContent);
    } else {
      fs.writeFileSync(govPath, governance);
    }
  } catch (err) {
    cliError(`failed to write ${path.relative(cwd, govPath)}: ${err.message}`, EXIT_INTERNAL);
  }

  if (writeGovernance) {
    console.log(`  ${G}✓${X} Wrote ${path.relative(cwd, govPath)} — review and run: crag compile --target all`);
  } else {
    console.log(`  ${G}✓${X} Generated ${path.relative(cwd, govPath)}`);
    console.log(`\n  Review the file — sections marked "# Inferred" should be verified.`);
    console.log(`  Run 'crag audit --env' to verify infrastructure.\n`);
  }

  // AGENTS.md-as-source (docs/ARCHITECTURE.md): analyze proposes/updates the
  // managed GATES fence inside AGENTS.md — the canonical human-owned source.
  // A fresh repo with no AGENTS.md gets a minimal scaffold (title + human zone
  // + gates fence). Human free text is never touched; only the fence body is
  // (re)written. Runs alongside the legacy governance.md write for back-compat.
  try {
    updateAgentsGatesFence(cwd, parseGovernanceSafe(governance), {
      forceFences: args.includes('--force-fences'),
    });
  } catch (err) {
    cliWarn(`could not update AGENTS.md gates fence: ${err.message}`);
  }
}

/** Parse generated governance text into the structured object (best-effort). */
function parseGovernanceSafe(text) {
  const { parseGovernance } = require('../governance/parse');
  return parseGovernance(text);
}

/**
 * Write (or scaffold) the managed gates fence in AGENTS.md. The fence body is
 * rendered from parsed gates and round-trips through the parser. Bytes outside
 * the fence — the human zone — are never modified. Ambiguous existing fences
 * fail loudly (FenceError) rather than being guessed at.
 */
function updateAgentsGatesFence(cwd, parsed, opts = {}) {
  const fsMod = require('fs');
  const { agentsMdPath, scaffoldAgentsMd, renderGatesFenceBody, isLegacyGeneratedAgentsMd } = require('../governance/agents-source');
  const { writeFence, verifyFence, diffFenceBodies } = require('../governance/fences');
  const { atomicWrite } = require('../compile/atomic-write');

  const outPath = agentsMdPath(cwd);
  const gatesBody = renderGatesFenceBody(parsed);

  let next;
  if (fsMod.existsSync(outPath)) {
    const existing = fsMod.readFileSync(outPath, 'utf-8');

    // A legacy fully-generated AGENTS.md (whole-file crag:auto-start fence) is
    // machine-only — replace it with a fresh fence-model scaffold.
    if (isLegacyGeneratedAgentsMd(existing)) {
      next = scaffoldAgentsMd(parsed);
      atomicWrite(outPath, next);
      console.log(`  ${G}✓${X} AGENTS.md rescaffolded on the fence model (old file was fully machine-generated)`);
      return;
    }

    // Tamper gate (#3615): a hand-edit INSIDE the managed fence is refused —
    // the operator promotes it to the human zone or discards it explicitly.
    const integ = verifyFence(existing, 'gates');   // throws on ambiguity
    if (integ.tampered && !opts.forceFences) {
      console.error(`  \x1b[31m✗\x1b[0m AGENTS.md gates fence was hand-edited since crag last wrote it (sha256 ${integ.recordedHash} → ${integ.currentHash}).`);
      console.error('      Refusing to overwrite. The diff between your edit and what crag would write:');
      const diff = diffFenceBodies(integ.body, gatesBody);
      if (diff) console.error(diff);
      console.error('      Either move your edit into the human zone above the fence, or re-run with --force-fences to discard it.');
      return;
    }

    next = writeFence(existing, 'gates', gatesBody);   // throws on ambiguity
    if (next === existing) {
      console.log(`  ${G}✓${X} AGENTS.md gates fence up to date`);
      return;
    }
  } else {
    next = scaffoldAgentsMd(parsed);
  }
  atomicWrite(outPath, next);
  console.log(`  ${G}✓${X} Updated AGENTS.md gates fence (${path.relative(cwd, outPath)})`);
}

/**
 * Cap backup files at a small number so re-running `crag analyze` doesn't
 * pile up hundreds of `governance.md.bak.<epochMs>` files. Keeps the 3 most
 * recent backups; deletes the rest.
 */
function rotateBackups(govPath) {
  try {
    const dir = path.dirname(govPath);
    const base = path.basename(govPath);
    const newBackup = govPath + '.bak.' + Date.now();
    fs.copyFileSync(govPath, newBackup);
    console.log(`  Backed up existing governance to ${path.basename(newBackup)}`);

    // Find all backups and keep the 3 newest (including the one just created).
    const backups = fs.readdirSync(dir)
      .filter(f => f.startsWith(base + '.bak.'))
      .map(f => ({ name: f, path: path.join(dir, f), mtime: safeMtime(path.join(dir, f)) }))
      .sort((a, b) => b.mtime - a.mtime); // newest first

    const KEEP = 3;
    for (let i = KEEP; i < backups.length; i++) {
      try { fs.unlinkSync(backups[i].path); } catch { /* best effort */ }
    }
  } catch (err) {
    cliWarn(`could not create backup (continuing anyway): ${err.message}`);
  }
}

/**
 * Filter out test fixture directories from workspace member lists.
 * These directories (playground/, fixtures/, etc.) contain dozens of one-off
 * test setups that should not each get their own governance section.
 */
function filterFixtureMembers(members) {
  return members.filter(m => {
    const parts = m.relativePath.split(/[\\/]/);
    return !parts.some(p => FIXTURE_DIR_PATTERNS.some(rx => rx.test(p)));
  });
}

/**
 * Sanitize a directory basename for use as a project name.
 *
 * Drops leading non-alphanumerics (`- Leyoda` → `Leyoda`), trims surrounding
 * whitespace, and collapses internal whitespace runs. Leaves interior dashes
 * and underscores intact (`my-cool-project` stays as-is). If the result is
 * empty (pathological input like `---` or `   `), falls back to the literal
 * basename so `crag analyze` never produces an empty `- Project:` line.
 */
function sanitizeProjectName(basename) {
  if (typeof basename !== 'string') return String(basename || 'unnamed');
  const trimmed = basename.trim().replace(/^[^A-Za-z0-9]+/, '').replace(/\s+/g, ' ').trim();
  return trimmed.length > 0 ? trimmed : basename;
}

function analyzeProject(dir, opts = {}) {
  const log = opts.progress ? (msg) => console.log(msg) : () => {};

  const result = {
    name: sanitizeProjectName(path.basename(dir)),
    description: '',
    stack: [],
    linters: [],
    formatters: [],
    testers: [],
    builders: [],
    branchStrategy: 'unknown',
    commitConvention: 'unknown',
    deployment: [],
    ci: null,
    ciGates: [],
    advisories: [],
    docGates: [],
    taskTargets: { make: [], task: [], just: [] },
  };

  // Stack detection (languages, frameworks, package managers)
  detectStack(dir, result);

  // Per-file discovery output: show WHAT crag read and WHAT it understood
  // G, C, D, Y, B, X are imported from ../colors at module scope.
  const manifests = result._manifests || {};

  // Report each discovered file → what it told us
  if (manifests.packageJson) {
    const frameworks = result.stack.filter(s => ['react', 'next.js', 'vue', 'svelte', 'angular', 'express', 'fastify', 'hono', 'solid'].includes(s));
    const fwStr = frameworks.length > 0 ? ` ${D}\u2192${X} ${C}${frameworks.join(`${X} ${D}\u00b7${X} ${C}`)}${X}` : '';
    log(`  ${D}\u2192${X} package.json       ${C}node${X}${result.stack.includes('typescript') ? ` ${D}\u00b7${X} ${C}typescript${X}` : ''}${fwStr}`);
  }
  if (fs.existsSync(path.join(dir, 'go.mod'))) {
    log(`  ${D}\u2192${X} go.mod             ${C}go${X}`);
  }
  if (fs.existsSync(path.join(dir, 'Cargo.toml'))) {
    log(`  ${D}\u2192${X} Cargo.toml         ${C}rust${X}${manifests.cargoWorkspace ? ` ${D}(workspace)${X}` : ''}`);
  }
  if (fs.existsSync(path.join(dir, 'pyproject.toml')) || fs.existsSync(path.join(dir, 'setup.py'))) {
    const runner = manifests.pythonRunner ? ` ${D}\u00b7${X} ${C}${manifests.pythonRunner}${X}` : '';
    log(`  ${D}\u2192${X} ${fs.existsSync(path.join(dir, 'pyproject.toml')) ? 'pyproject.toml' : 'setup.py'}     ${C}python${X}${runner}`);
  }
  if (fs.existsSync(path.join(dir, 'build.gradle')) || fs.existsSync(path.join(dir, 'build.gradle.kts'))) {
    log(`  ${D}\u2192${X} build.gradle       ${C}java/gradle${X}`);
  }
  if (fs.existsSync(path.join(dir, 'pom.xml'))) {
    log(`  ${D}\u2192${X} pom.xml            ${C}java/maven${X}`);
  }
  if (fs.existsSync(path.join(dir, 'Package.swift'))) {
    log(`  ${D}\u2192${X} Package.swift      ${C}swift${X}`);
  }
  if (fs.existsSync(path.join(dir, 'mix.exs'))) {
    log(`  ${D}\u2192${X} mix.exs            ${C}elixir${X}`);
  }
  if (result.stack.includes('dotnet')) {
    log(`  ${D}\u2192${X} *.csproj           ${C}dotnet${X}`);
  }
  if (result.stack.includes('docker')) {
    log(`  ${D}\u2192${X} Dockerfile         ${C}docker${X}`);
  }

  // CI system detection + raw command extraction (all supported CI systems)
  const ci = extractCiCommands(dir);
  result.ci = ci.system;
  result.ciGates = normalizeCiGates(ci.commands.filter(c => isGateCommand(c)));
  if (ci.system) {
    const ciLabel = ci.system === 'github-actions' ? '.github/workflows/'
      : ci.system === 'forgejo-actions' ? '.forgejo/workflows/'
      : ci.system;
    log(`  ${D}\u2192${X} ${ciLabel}  ${D}${ci.commands.length} commands parsed${X}`);
  }

  // Task runner target mining
  result.taskTargets = mineTaskTargets(dir);

  // Gate inference per language/runtime (consumes _manifests)
  inferGates(dir, result);

  // Emit explicit gates for mined task targets
  emitTaskRunnerGates(result);

  const gateCount = result.linters.length + result.testers.length + result.builders.length + result.ciGates.length;
  if (gateCount > 0) {
    log(`  ${G}\u2713${X} ${B}${Y}${gateCount}${X} quality gates extracted`);
  }

  // Documentation-based gate mining (advisory)
  result.docGates = mineDocGates(dir);

  // Legacy deployment detection
  detectDeployment(dir, result);

  // Git-derived branch strategy + commit convention
  inferGitPatterns(dir, result);

  // Carry advisories collected during gate inference (hadolint, actionlint)
  if (result._advisories) {
    result.advisories.push(...result._advisories);
    delete result._advisories;
  }
  // Promote subservices (from recursive stack detection) to a public field
  // so analyze command can print a hint and --workspace can enumerate them.
  if (result._manifests && result._manifests.subservices) {
    result.subservices = result._manifests.subservices;
    log(`  ${G}\u2713${X} Services   ${B}${Y}${result.subservices.length}${X} ${D}detected${X}`);
  }

  // Mine project metadata BEFORE dropping _manifests (miners need the data)
  result.keyDirs = mineKeyDirectories(dir);
  result.architecture = mineArchitecture(dir, result);
  result.testingProfile = mineTestingProfile(dir, result);
  result.codeStyle = mineCodeStyle(dir);
  result.importConventions = mineImportConventions(dir, result);
  result.dependencyPolicy = mineDependencyPolicy(dir, result);
  result.antiPatterns = mineAntiPatterns(result);
  result.frameworkConventions = mineFrameworkConventions(dir, result);

  // Progress: mining results
  if (result.testingProfile && result.testingProfile.framework) {
    log(`  ${G}\u2713${X} Testing    ${D}${result.testingProfile.framework}${result.testingProfile.layout ? ' \u00b7 ' + result.testingProfile.layout : ''}${X}`);
  }
  if (result.codeStyle && (result.codeStyle.formatter || result.codeStyle.linter)) {
    const parts = [];
    if (result.codeStyle.indent) parts.push(result.codeStyle.indent);
    if (result.codeStyle.formatter) parts.push(result.codeStyle.formatter);
    if (result.codeStyle.linter) parts.push(result.codeStyle.linter);
    if (parts.length > 0) log(`  ${G}\u2713${X} Style      ${D}${parts.join(' \u00b7 ')}${X}`);
  }
  if (result.antiPatterns && result.antiPatterns.length > 0) {
    log(`  ${G}\u2713${X} Rules      ${D}${result.antiPatterns.length} anti-patterns${X}`);
  }

  // Drop the internal manifests attachment before returning
  delete result._manifests;

  return result;
}

function emitTaskRunnerGates(result) {
  const { make, task, just } = result.taskTargets;
  for (const target of make) {
    // Canonical gate name: use `make X` literally
    const cmd = `make ${target}`;
    if (isTestTarget(target)) addUnique(result.testers, cmd);
    else if (isLintTarget(target)) addUnique(result.linters, cmd);
    else if (isBuildTarget(target)) addUnique(result.builders, cmd);
  }
  for (const target of task) {
    const cmd = `task ${target}`;
    if (isTestTarget(target)) addUnique(result.testers, cmd);
    else if (isLintTarget(target)) addUnique(result.linters, cmd);
    else if (isBuildTarget(target)) addUnique(result.builders, cmd);
  }
  for (const target of just) {
    const cmd = `just ${target}`;
    if (isTestTarget(target)) addUnique(result.testers, cmd);
    else if (isLintTarget(target)) addUnique(result.linters, cmd);
    else if (isBuildTarget(target)) addUnique(result.builders, cmd);
  }
}

function addUnique(arr, item) {
  if (!arr.includes(item)) arr.push(item);
}

const TEST_TARGETS = new Set(['test', 'tests', 'spec', 'check', 'ci', 'verify', 'validate']);
const LINT_TARGETS = new Set(['lint', 'format', 'fmt', 'style', 'typecheck', 'type-check', 'types']);
const BUILDTARGETS = new Set(['build', 'compile']);
const isTestTarget = (t) => TEST_TARGETS.has(t);
const isLintTarget = (t) => LINT_TARGETS.has(t);
const isBuildTarget = (t) => BUILDTARGETS.has(t);

function detectDeployment(dir, result) {
  if (fs.existsSync(path.join(dir, 'Dockerfile'))) result.deployment.push('docker');
  if (fs.existsSync(path.join(dir, 'docker-compose.yml')) ||
      fs.existsSync(path.join(dir, 'docker-compose.yaml')) ||
      fs.existsSync(path.join(dir, 'compose.yml')) ||
      fs.existsSync(path.join(dir, 'compose.yaml'))) result.deployment.push('docker-compose');
  if (fs.existsSync(path.join(dir, 'vercel.json')) || fs.existsSync(path.join(dir, '.vercel'))) result.deployment.push('vercel');
  if (fs.existsSync(path.join(dir, 'fly.toml'))) result.deployment.push('fly.io');
  if (fs.existsSync(path.join(dir, 'netlify.toml'))) result.deployment.push('netlify');
  if (fs.existsSync(path.join(dir, 'render.yaml'))) result.deployment.push('render');
  if (fs.existsSync(path.join(dir, 'railway.json')) || fs.existsSync(path.join(dir, 'railway.toml'))) result.deployment.push('railway');
  if (fs.existsSync(path.join(dir, 'wrangler.toml'))) result.deployment.push('cloudflare-workers');
  if (fs.existsSync(path.join(dir, 'app.yaml'))) result.deployment.push('gcp-app-engine');
  if (fs.existsSync(path.join(dir, 'serverless.yml')) || fs.existsSync(path.join(dir, 'serverless.yaml'))) result.deployment.push('serverless-framework');
  if (fs.existsSync(path.join(dir, 'template.yaml')) || fs.existsSync(path.join(dir, 'template.yml'))) result.deployment.push('aws-sam');

  try {
    const entries = fs.readdirSync(dir, { withFileTypes: true });
    for (const entry of entries) {
      if (entry.isDirectory() && (entry.name === 'k8s' || entry.name === 'kubernetes' || entry.name === 'deploy' || entry.name === 'manifests')) {
        result.deployment.push('kubernetes');
        break;
      }
    }
  } catch { /* skip */ }

  try {
    const entries = fs.readdirSync(dir);
    if (entries.some(f => f.endsWith('.tf'))) result.deployment.push('terraform');
  } catch { /* skip */ }

  if (fs.existsSync(path.join(dir, 'Chart.yaml'))) result.deployment.push('helm');
  if (fs.existsSync(path.join(dir, 'Pulumi.yaml')) || fs.existsSync(path.join(dir, 'Pulumi.yml'))) result.deployment.push('pulumi');
  if (fs.existsSync(path.join(dir, 'ansible.cfg'))) result.deployment.push('ansible');
}

function inferGitPatterns(dir, result) {
  const { classifyGitBranchStrategy, classifyGitCommitConvention } = require('../governance/drift-utils');
  try {
    const log = execSync('git log --oneline --all -50', { cwd: dir, encoding: 'utf-8', timeout: 5000, stdio: ['pipe', 'pipe', 'pipe'] });
    result.commitConvention = classifyGitCommitConvention(log);

    const branches = execSync('git branch -a --format="%(refname:short)"', { cwd: dir, encoding: 'utf-8', timeout: 5000, stdio: ['pipe', 'pipe', 'pipe'] });
    result.branchStrategy = classifyGitBranchStrategy(branches);
  } catch (err) {
    if (err && err.code !== 'ENOENT') {
      cliWarn(`could not detect git patterns in ${path.basename(dir)}: ${err.message}`);
    }
    result.branchStrategy = 'unknown';
    result.commitConvention = 'unknown';
  }
}

function generateGovernance(analysis, cwd) {
  const sections = [];

  sections.push(`# Governance — ${analysis.name}`);
  sections.push(`# Inferred by crag analyze — review and adjust as needed\n`);
  sections.push('## Identity');
  sections.push(`- Project: ${analysis.name}`);
  if (analysis.description) sections.push(`- Description: ${analysis.description}`);
  sections.push(`- Stack: ${analysis.stack.join(', ') || 'unknown'}`);
  if (analysis.workspaceType) sections.push(`- Workspace: ${analysis.workspaceType}`);
  sections.push('');

  sections.push('## Gates (run in order, stop on failure)');

  // `allGates` holds the raw command strings already emitted so we don't
  // write the same command twice in one section. `canonicalSet` holds
  // normalized forms (via normalizeCmd: lowercased, quote-stripped, npm-run
  // aliased) so we also catch `npm test` vs `npm run test` duplicates
  // across sections — previously both slipped through and chalk's
  // governance.md had both under ### Test and ### CI.
  const allGates = new Set();
  const canonicalSet = new Set();
  const addGate = (cmd) => {
    const canon = normalizeCmd(cmd);
    if (canonicalSet.has(canon) || allGates.has(cmd)) return false;
    canonicalSet.add(canon);
    allGates.add(cmd);
    return true;
  };

  // Detect the no-gates case early so we can emit a placeholder instead of
  // a totally empty Gates section (which trips downstream parsers and fails
  // `crag audit`, `crag compile`, etc.). `true` is a shell no-op that
  // succeeds — it keeps governance.md parseable and downstream tools happy
  // without pretending a real gate exists.
  const totalGates =
    analysis.linters.length + analysis.testers.length + analysis.builders.length + (analysis.ciGates || []).length;
  if (totalGates === 0) {
    sections.push('### Test');
    sections.push('- true  # TODO: crag could not detect a gate — replace with your real test command (e.g. `pytest`, `go test ./...`, `cargo test`, `make test`)');
    sections.push('');
    addGate('true');
  }

  // Lint
  const lintLines = [];
  for (const cmd of analysis.linters) {
    if (addGate(cmd)) lintLines.push(`- ${cmd}`);
  }
  if (lintLines.length > 0) {
    sections.push('### Lint', ...lintLines, '');
  }

  // Test
  const testLines = [];
  for (const cmd of analysis.testers) {
    if (addGate(cmd)) testLines.push(`- ${cmd}`);
  }
  if (testLines.length > 0) {
    sections.push('### Test', ...testLines, '');
  }

  // Build
  const buildLines = [];
  for (const cmd of analysis.builders) {
    if (addGate(cmd)) buildLines.push(`- ${cmd}`);
  }
  if (buildLines.length > 0) {
    sections.push('### Build', ...buildLines, '');
  }

  // CI — only include gates not already captured by language inference.
  // Dedup via normalizeCmd so `npm test` from CI doesn't collide with
  // `npm run test` that inferNodeGates already added.
  const ciLines = [];
  for (const gate of analysis.ciGates) {
    if (addGate(gate)) ciLines.push(`- ${gate}`);
  }
  if (ciLines.length > 0) {
    sections.push('### CI (inferred from workflow)', ...ciLines, '');
  }

  // Documentation-derived gates (advisory — need user confirmation)
  const docLines = [];
  for (const { command, source } of (analysis.docGates || [])) {
    if (addGate(command)) docLines.push(`- ${command}  # from ${source}`);
  }
  if (docLines.length > 0) {
    sections.push('### Contributor docs (ADVISORY — confirm before enforcing)', ...docLines, '');
  }

  // Workspace members — per-member gates
  if (analysis.workspace && analysis.workspace.members.length > 0) {
    for (const member of analysis.workspace.members) {
      if (member.linters.length === 0 && member.testers.length === 0 && member.builders.length === 0) continue;
      const pathAnnotation = member.relativePath ? ` (path: ${member.relativePath.replace(/\\/g, '/')})` : '';
      sections.push(`### ${member.name}${pathAnnotation}`);
      for (const cmd of [...member.linters, ...member.testers, ...member.builders]) {
        sections.push(`- ${cmd}`);
      }
      sections.push('');
    }
  }

  // Advisories
  if (analysis.advisories && analysis.advisories.length > 0) {
    sections.push('## Advisories (informational, not enforced)');
    for (const a of analysis.advisories) {
      sections.push(`- ${a}  # [ADVISORY]`);
    }
    sections.push('');
  }

  // Branch Strategy
  sections.push('## Branch Strategy');
  sections.push(`- ${analysis.branchStrategy === 'feature-branches' ? 'Feature branches (feat/, fix/, docs/)' : 'Trunk-based development'}`);
  sections.push(`- ${analysis.commitConvention === 'conventional' ? 'Conventional commits' : 'Free-form commits'}`);
  sections.push('- Commit trailer: Co-Authored-By: Claude <noreply@anthropic.com>');
  sections.push('');

  // Security
  sections.push('## Security');
  sections.push('- No hardcoded secrets — grep for sk_live, AKIA, password= before commit');
  sections.push('');

  // Autonomy
  sections.push('## Autonomy');
  sections.push('- Auto-commit after gates pass');
  sections.push('');

  // Deployment
  if (analysis.deployment.length > 0) {
    sections.push('## Deployment');
    sections.push(`- Target: ${[...new Set(analysis.deployment)].join(', ')}`);
    if (analysis.ci) sections.push(`- CI: ${analysis.ci}`);
    sections.push('');
  }

  // Architecture
  if (analysis.architecture && analysis.architecture.type) {
    sections.push('## Architecture');
    const a = analysis.architecture;
    let typeLine = `- Type: ${a.type}`;
    if (a.workspaceLayout) typeLine += ` (${a.workspaceLayout})`;
    sections.push(typeLine);
    if (a.entryPoints.length > 0) sections.push(`- Entry: ${a.entryPoints.join(', ')}`);
    if (a.services.length > 0) sections.push(`- Services: ${a.services.join(', ')}`);
    sections.push('');
  }

  // Key Directories
  if (analysis.keyDirs && analysis.keyDirs.length > 0) {
    sections.push('## Key Directories');
    for (const d of analysis.keyDirs) {
      sections.push(`- \`${d.dir}\` — ${d.role}`);
    }
    sections.push('');
  }

  // Testing
  if (analysis.testingProfile && analysis.testingProfile.framework) {
    sections.push('## Testing');
    const t = analysis.testingProfile;
    sections.push(`- Framework: ${t.framework}`);
    sections.push(`- Layout: ${t.layout}`);
    if (t.namingPattern) sections.push(`- Naming: ${t.namingPattern}`);
    if (t.hasSnapshots) sections.push('- Snapshot testing: yes');
    if (t.hasCoverage) sections.push('- Coverage: configured');
    sections.push('');
  }

  // Code Style
  const cs = analysis.codeStyle;
  if (cs && (cs.indent || cs.formatter || cs.linter)) {
    sections.push('## Code Style');
    if (cs.indent) sections.push(`- Indent: ${cs.indent}`);
    if (cs.lineLength) sections.push(`- Line length: ${cs.lineLength}`);
    if (cs.formatter) sections.push(`- Formatter: ${cs.formatter}`);
    if (cs.linter) sections.push(`- Linter: ${cs.linter}`);
    sections.push('');
  }

  // Dependencies
  const dp = analysis.dependencyPolicy;
  if (dp && dp.packageManager) {
    sections.push('## Dependencies');
    sections.push(`- Package manager: ${dp.packageManager}${dp.lockfile ? ` (${dp.lockfile})` : ''}`);
    for (const [eng, ver] of Object.entries(dp.engines || {})) {
      sections.push(`- ${eng.charAt(0).toUpperCase() + eng.slice(1)}: ${ver}`);
    }
    sections.push('');
  }

  // Import Conventions
  const ic = analysis.importConventions;
  if (ic && ic.moduleSystem) {
    sections.push('## Import Conventions');
    sections.push(`- Module system: ${ic.moduleSystem}`);
    if (ic.tsModule) sections.push(`- TypeScript module: ${ic.tsModule}`);
    if (ic.pathAliases.length > 0) sections.push(`- Path aliases: ${ic.pathAliases.join(', ')}`);
    sections.push('');
  }

  // Anti-Patterns
  if (analysis.antiPatterns && analysis.antiPatterns.length > 0) {
    sections.push('## Anti-Patterns');
    sections.push('');
    sections.push('Do not:');
    for (const p of analysis.antiPatterns) {
      sections.push(`- ${p}`);
    }
    sections.push('');
  }

  // Framework Conventions
  const fc = analysis.frameworkConventions;
  if (fc && fc.framework) {
    sections.push('## Framework Conventions');
    sections.push(`- ${fc.framework}${fc.version ? ` ${fc.version}` : ''}${fc.routing ? ` (${fc.routing})` : ''}`);
    for (const c of fc.conventions) {
      sections.push(`- ${c}`);
    }
    sections.push('');
  }

  return sections.join('\n') + '\n';
}

function mergeWithExisting(existing, generated) {
  const existingSections = new Set();
  for (const match of existing.matchAll(/^## (.+)$/gm)) {
    existingSections.add(match[1].trim().toLowerCase());
  }

  const newBlocks = [];
  const genLines = generated.split('\n');
  let currentBlock = null;
  let blockIsNew = false;

  for (const line of genLines) {
    const sectionMatch = line.match(/^## (.+)$/);
    if (sectionMatch) {
      if (currentBlock && blockIsNew) {
        newBlocks.push(currentBlock.trimEnd());
      }
      const section = sectionMatch[1].trim().toLowerCase();
      blockIsNew = !existingSections.has(section);
      currentBlock = blockIsNew ? line + '\n' : null;
    } else if (blockIsNew && currentBlock !== null) {
      currentBlock += line + '\n';
    }
  }
  if (currentBlock && blockIsNew) {
    newBlocks.push(currentBlock.trimEnd());
  }

  if (newBlocks.length > 0) {
    return existing.trimEnd() +
      '\n\n# --- Inferred additions (review) ---\n\n' +
      newBlocks.join('\n\n') +
      '\n';
  }
  return existing;
}

module.exports = { analyze, analyzeProject, sanitizeProjectName, isGateCommand, mergeWithExisting };
