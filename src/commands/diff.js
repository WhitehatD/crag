'use strict';

const { execSync } = require('child_process');
const fs = require('fs');
const path = require('path');
const { parseGovernance, flattenGates, flattenGatesRich } = require('../governance/parse');
const { extractRunCommands, isGateCommand, stripYamlQuotes } = require('../governance/yaml-run');
const { extractCiCommands } = require('../analyze/ci-extractors');
const { normalizeCiGates } = require('../analyze/normalize');
const { detectBranchStrategy, classifyGitBranchStrategy, detectCommitConvention, classifyGitCommitConvention } = require('../governance/drift-utils');
const { readFileOrExit, requireGovernance } = require('../cli-errors');

// ANSI constants — routed through the shared helper so NO_COLOR / non-TTY
// (including --json consumers and piped output) get colorless text.
const { G, R, Y, C, D, X } = require('../colors');

/**
 * Detailed gate-vs-reality view — the engine behind `crag audit --diff`.
 *
 * Renders every gate as MATCH / DRIFT / MISSING, plus CI extras and
 * branch/commit-convention alignment. This used to be the standalone
 * `crag diff` command; it was folded into `crag audit --diff` so there is a
 * single inspect surface. All the gate-reality helpers below are still shared
 * with `crag audit`'s drift axes.
 *
 * @param {string[]} args  Flags forwarded from audit: --json toggles machine
 *                         output. Exit behavior is owned by the caller (audit),
 *                         so this renderer never calls process.exit itself.
 * @returns {{results: object, advisory: object[], conventions: object[]}}
 */
function renderGateDiff(args) {
  const jsonMode = args.includes('--json');
  const cwd = process.cwd();

  // AGENTS.md-as-source: gates come from the AGENTS.md gates fence when the
  // repo is on the new model; legacy .claude/governance.md otherwise.
  const { resolveSource } = require('../governance/agents-source');
  const source = resolveSource(cwd);
  if (!source.exists) requireGovernance(cwd); // exits with consistent message

  const content = source.content != null
    ? source.content
    : readFileOrExit(fs, source.path, 'governance source');
  const parsed = parseGovernance(content);
  if (parsed.warnings && parsed.warnings.length > 0 && !jsonMode) {
    for (const w of parsed.warnings) console.warn(`  ${Y}!${X} ${w}`);
  }
  const flat = flattenGates(parsed.gates);

  if (!jsonMode) console.log(`\n  Governance vs Reality — ${parsed.name || 'project'}\n`);

  const results = { match: 0, drift: 0, missing: 0, extra: 0 };
  // ADVISORY gates (mined from contributor docs, marked `# [ADVISORY]`) are
  // suggestions, not enforced contracts. A failing advisory gate must NOT
  // increment the issue count or drive a non-zero exit — it is reported
  // separately, the same way unmanagedCI/placeholderOnly are treated.
  const advisory = [];

  // Check each gate command, respecting path-scoped sections.
  // In monorepos, `### Frontend (path: frontend/)` gates should be checked
  // against the subdirectory, not the project root.
  const rich = flattenGatesRich(parsed.gates);
  for (const gate of rich) {
    const checkDir = gate.path ? path.join(cwd, gate.path) : cwd;
    const check = checkGateReality(checkDir, gate.cmd);
    const isAdvisory = gate.classification === 'ADVISORY';

    if (isAdvisory && check.status !== 'match') {
      // Collect without counting toward drift/missing/exit.
      advisory.push({ cmd: gate.cmd, status: check.status, detail: check.detail || null, path: gate.path || null });
      if (!jsonMode) {
        const prefix = gate.path ? `[${gate.path}] ` : '';
        console.log(`  ${D}ADVISORY${X} ${prefix}${gate.cmd} (${check.status}, non-blocking)`);
        if (check.detail) console.log(`          ${check.detail}`);
      }
      continue;
    }

    if (!jsonMode) {
      const icon = check.status === 'match' ? `${G}MATCH${X}`
        : check.status === 'drift' ? `${Y}DRIFT${X}`
        : `${R}MISSING${X}`;
      const prefix = gate.path ? `[${gate.path}] ` : '';
      console.log(`  ${icon}   ${prefix}${gate.cmd}`);
      if (check.detail) console.log(`          ${check.detail}`);
    }
    results[check.status]++;
  }

  // Check for CI gates not in governance. Deduplicates across workflows so
  // the same command appearing in 5 different .yml files is reported once.
  const ciGates = extractCIGateCommands(cwd);
  const govCommands = Object.values(flat).flat();
  const reportedExtras = new Set();
  for (const ciGate of ciGates) {
    const normalized = normalizeCmd(ciGate);
    if (reportedExtras.has(normalized)) continue; // already reported
    if (!govCommands.some(g => normalizeCmd(g) === normalized)) {
      if (!jsonMode) {
        console.log(`  ${C}EXTRA${X}   ${ciGate}`);
        console.log(`          In CI workflow but not in governance`);
      }
      results.extra++;
      reportedExtras.add(normalized);
    }
  }

  // Check branch strategy and commit convention. These funnel their findings
  // through `conventions` (collected, never printed in jsonMode) so that
  // `crag audit --diff --json` emits ONLY the JSON object — colored prose printed
  // before the JSON would break JSON.parse for any consumer.
  const conventions = [];
  checkBranchStrategy(cwd, content, results, jsonMode, conventions);
  checkCommitConvention(cwd, content, results, jsonMode, conventions);

  // Summary
  const issues = results.drift + results.missing + results.extra;
  const total = results.match + issues;

  if (jsonMode) {
    // Attach convention findings under a dedicated key so no data is lost
    // when the human-readable prose is suppressed. results.drift already
    // counts any convention drift (checkBranchStrategy/Convention increment it).
    // The caller (audit) owns the exit code; return the issue count so it can
    // honor --ci.
    console.log(JSON.stringify({ ...results, conventions, advisory }));
    return { results, advisory, conventions, issues };
  }

  console.log(`\n  ${results.match} match, ${results.drift} drift, ${results.missing} missing, ${results.extra} extra (${total} total)\n`);
  if (advisory.length > 0) {
    console.log(`  ${D}${advisory.length} advisory gate${advisory.length === 1 ? '' : 's'} not satisfied (non-blocking)${X}\n`);
  }

  return { results, advisory, conventions, issues };
}

// Binary→package mapping for tools where the CLI name differs from the npm
// package name (e.g. `npx biome` installs from `@biomejs/biome`).
const BINARY_PKG_ALIASES = {
  biome: '@biomejs/biome',
  tsc: 'typescript',
  tsup: 'tsup',
  svelte: 'svelte',
  astro: '@astrojs/cli',
};

function checkGateReality(cwd, cmd) {
  // Commands containing shell/CI variables (${...}, $VAR) are CI infrastructure,
  // not verifiable as local quality gates. Skip them.
  if (/\$\{?\w+\}?/.test(cmd)) return { status: 'match', detail: null };

  // Per-call scratch: the -f <path> passed to a `docker build`, captured by the
  // docker check so the hint can name the exact path that was missing instead
  // of the generic "add one to the project root" message.
  let _dockerCheckedPath = null;

  // Check if the tool referenced in the command actually exists
  const toolChecks = [
    { pattern: /^npx\s+(\w[\w-]*)/, check: (tool) => {
      // In monorepos, tools like tsc live in workspace packages, not root.
      // Check both root deps and workspace package.json files.
      if (hasNpmDep(cwd, tool) || hasNpmBin(cwd, tool)) return true;
      // Check scoped-package aliases (binary name ≠ npm package name)
      const alias = BINARY_PKG_ALIASES[tool];
      if (alias && hasNpmDep(cwd, alias)) return true;
      return false;
    }, hint: (tool) => {
      const alias = BINARY_PKG_ALIASES[tool];
      const pkg = alias || tool;
      return `${pkg} not in dependencies — run: npm install ${pkg} --save-dev`;
    }},
    { pattern: /^npm\s+run\s+(\w[\w-]*)/, check: (script) => hasNpmScript(cwd, script),
      hint: (script) => `Add "${script}" script to package.json scripts` },
    { pattern: /^node\s+--check\s+(.+)/, check: (file) => fs.existsSync(path.join(cwd, file.trim())) },
    // node <file> — skip flags (--flag) before capturing the file argument
    { pattern: /^node\s+(?:--\S+\s+)*(\S+\.(?:js|mjs|cjs|ts|mts))/, check: (file) => fs.existsSync(path.join(cwd, file.replace(/^['"]|['"]$/g, ''))) },
    { pattern: /^cargo\s+/, check: () => fs.existsSync(path.join(cwd, 'Cargo.toml')),
      hint: () => 'No Cargo.toml found — is this a Rust project?' },
    { pattern: /^go\s+/, check: () => fs.existsSync(path.join(cwd, 'go.mod')),
      hint: () => 'No go.mod found — is this a Go project?' },
    { pattern: /^(\.\/)?gradlew\s+/, check: () => fs.existsSync(path.join(cwd, 'gradlew')) || fs.existsSync(path.join(cwd, 'gradlew.bat')),
      hint: () => 'gradlew script not found — run: gradle wrapper to generate it' },
    { pattern: /^pytest/, check: () => fs.existsSync(path.join(cwd, 'pyproject.toml')) || fs.existsSync(path.join(cwd, 'setup.py')),
      hint: () => 'No pyproject.toml or setup.py found — is this a Python project?' },
    { pattern: /^ruff\s+/, check: () => fs.existsSync(path.join(cwd, 'ruff.toml')) || fs.existsSync(path.join(cwd, '.ruff.toml')) || fs.existsSync(path.join(cwd, 'pyproject.toml')),
      hint: () => 'No ruff.toml or pyproject.toml found — add ruff config or run: pip install ruff' },
    // Python runner commands (uv run, poetry run, etc.) — valid if pyproject.toml exists
    { pattern: /^(?:uv|poetry|pdm|hatch|rye|pipenv)\s+run\s+/, check: () => fs.existsSync(path.join(cwd, 'pyproject.toml')) || fs.existsSync(path.join(cwd, 'setup.py')),
      hint: () => 'No pyproject.toml or setup.py found — is this a Python project?' },
    // Make / task / just — valid if any build system config exists.
    // Autotools projects have Makefile.in or configure but no Makefile until ./configure runs.
    { pattern: /^make\s+/, check: () => fs.existsSync(path.join(cwd, 'Makefile')) || fs.existsSync(path.join(cwd, 'GNUmakefile')) || fs.existsSync(path.join(cwd, 'makefile')) || fs.existsSync(path.join(cwd, 'Makefile.in')) || fs.existsSync(path.join(cwd, 'configure')) || fs.existsSync(path.join(cwd, 'configure.ac')) || fs.existsSync(path.join(cwd, 'CMakeLists.txt')),
      hint: () => 'No Makefile found — create one or check your build system setup' },
    { pattern: /^task\s+/, check: () => fs.existsSync(path.join(cwd, 'Taskfile.yml')) || fs.existsSync(path.join(cwd, 'Taskfile.yaml')),
      hint: () => 'No Taskfile.yml found — run: task --init to create one' },
    { pattern: /^just\s+/, check: () => fs.existsSync(path.join(cwd, 'justfile')) || fs.existsSync(path.join(cwd, 'Justfile')),
      hint: () => 'No justfile found — create one with your recipe definitions' },
    // Elixir
    { pattern: /^mix\s+/, check: () => fs.existsSync(path.join(cwd, 'mix.exs')),
      hint: () => 'No mix.exs found — is this an Elixir project?' },
    // Ruby
    { pattern: /^bundle\s+exec\s+/, check: () => fs.existsSync(path.join(cwd, 'Gemfile')),
      hint: () => 'No Gemfile found — run: bundle init to create one' },
    // PHP
    { pattern: /^composer\s+/, check: () => fs.existsSync(path.join(cwd, 'composer.json')),
      hint: () => 'No composer.json found — run: composer init to create one' },
    { pattern: /^vendor\/bin\//, check: () => fs.existsSync(path.join(cwd, 'composer.json')),
      hint: () => 'No composer.json found — run: composer init to create one' },
    // .NET
    { pattern: /^dotnet\s+/, check: () => {
      if (fs.existsSync(path.join(cwd, 'Directory.Build.props'))) return true;
      try { return fs.readdirSync(cwd).some(f => f.endsWith('.csproj') || f.endsWith('.fsproj') || f.endsWith('.sln') || f.endsWith('.slnx')); } catch { return false; }
    }, hint: () => 'No .csproj/.sln found — is this a .NET project?' },
    // Swift
    { pattern: /^swift\s+/, check: () => fs.existsSync(path.join(cwd, 'Package.swift')),
      hint: () => 'No Package.swift found — run: swift package init to create one' },
    // CMake
    { pattern: /^cmake\s+/, check: () => fs.existsSync(path.join(cwd, 'CMakeLists.txt')),
      hint: () => 'No CMakeLists.txt found — is this a CMake project?' },
    { pattern: /^ctest\s+/, check: () => fs.existsSync(path.join(cwd, 'CMakeLists.txt')),
      hint: () => 'No CMakeLists.txt found — is this a CMake project?' },
    // Zig
    { pattern: /^zig\s+/, check: () => fs.existsSync(path.join(cwd, 'build.zig')),
      hint: () => 'No build.zig found — is this a Zig project?' },
    // Docker
    { pattern: /^docker\s+compose/, check: () => true }, // docker compose commands are CI orchestration, assume valid
    { pattern: /^docker\s+/, check: (m, fullCmd) => {
      // If `-f <path>` is specified, the build references a specific
      // Dockerfile. Resolve it relative to cwd first; if absent there,
      // scan the monorepo fallback dirs for the SAME relative path before
      // declaring it missing — in monorepos/CI the build context often
      // differs from the repo root, and a cwd-only check produces false
      // "missing Dockerfile" findings (the live incident class).
      const fFlag = fullCmd.match(/\s-f\s+(\S+)/);
      if (fFlag) {
        const rel = fFlag[1];
        _dockerCheckedPath = rel; // stash for a path-specific hint
        if (fs.existsSync(path.join(cwd, rel))) return true;
        // Fallback for monorepos/CI where the build context differs from the
        // repo root: look for the SAME relative -f path resolved against each
        // workspace member dir. Do NOT accept an unrelated Dockerfile — only
        // the specific path the build actually references counts, otherwise we
        // trade a false-missing for a false-present.
        const basename = path.basename(rel);
        for (const subCwd of getWorkspaceDirs(cwd)) {
          if (fs.existsSync(path.join(subCwd, rel))) return true;
          // Also accept the file at the workspace member root when the -f path
          // is just a bare filename (e.g. `-f Dockerfile.prod` run from a
          // context dir): match by basename against member roots only.
          if (rel === basename && fs.existsSync(path.join(subCwd, basename))) return true;
        }
        return false;
      }
      _dockerCheckedPath = null;
      return fs.existsSync(path.join(cwd, 'Dockerfile')) ||
             fs.existsSync(path.join(cwd, 'docker-compose.yml')) ||
             fs.existsSync(path.join(cwd, 'docker-compose.yaml'));
    }, hint: () => _dockerCheckedPath
        ? `Dockerfile not found at ${_dockerCheckedPath}`
        : 'No Dockerfile or docker-compose.yml found — add one to the project root' },
  ];

  // Verify commands
  const verifyMatch = cmd.match(/^Verify\s+(\S+)\s+contains\s+/i);
  if (verifyMatch) {
    const file = verifyMatch[1];
    if (!fs.existsSync(path.join(cwd, file))) {
      return { status: 'missing', detail: `File ${file} does not exist` };
    }
    return { status: 'match', detail: null };
  }

  for (const { pattern, check, hint } of toolChecks) {
    const m = cmd.match(pattern);
    if (m) {
      if (check(m[1], cmd)) return { status: 'match', detail: null };

      // Monorepo fallback: if the tool isn't at root, scan immediate
      // subdirectories (backend/, frontend/, services/*, packages/*, etc.).
      // This handles projects where governance gates reference tools that
      // live in workspace members without path-scoped sections.
      if (checkSubdirs(cwd, cmd)) return { status: 'match', detail: null };

      const detail = hint ? hint(m[1]) : `Tool or dependency not found for: ${cmd}`;
      return { status: 'drift', detail };
    }
  }

  // Unknown command — assume match (can't verify)
  return { status: 'match', detail: null };
}

/**
 * Monorepo fallback: check if any workspace member directory has the tool.
 * Scans 2 levels deep to handle packages/foo/package.json, apps/bar/go.mod, etc.
 * Returns true on the first match.
 */
function checkSubdirs(rootCwd, cmd) {
  const dirs = getWorkspaceDirs(rootCwd);
  for (const subCwd of dirs) {
    // npx <tool> — check subdir's deps or .bin
    const npxM = cmd.match(/^npx\s+(\w[\w-]*)/);
    if (npxM) {
      const tool = npxM[1];
      if (hasNpmDep(subCwd, tool) || hasNpmBin(subCwd, tool)) return true;
      const alias = BINARY_PKG_ALIASES[tool];
      if (alias && hasNpmDep(subCwd, alias)) return true;
    }
    // npm run <script>
    const npmRunM = cmd.match(/^npm\s+run\s+(\w[\w-]*)/);
    if (npmRunM && hasNpmScript(subCwd, npmRunM[1])) return true;
    // gradlew
    if (/^(\.\/)?gradlew\s+/.test(cmd) && (fs.existsSync(path.join(subCwd, 'gradlew')) || fs.existsSync(path.join(subCwd, 'gradlew.bat')))) return true;
    // cargo
    if (/^cargo\s+/.test(cmd) && fs.existsSync(path.join(subCwd, 'Cargo.toml'))) return true;
    // go
    if (/^go\s+/.test(cmd) && fs.existsSync(path.join(subCwd, 'go.mod'))) return true;
    // pytest / uv run pytest / poetry run pytest
    if (/(?:^|\s)pytest/.test(cmd) && (fs.existsSync(path.join(subCwd, 'pyproject.toml')) || fs.existsSync(path.join(subCwd, 'setup.py')))) return true;
    // ruff / uv run ruff
    if (/(?:^|\s)ruff\s+/.test(cmd) && (fs.existsSync(path.join(subCwd, 'ruff.toml')) || fs.existsSync(path.join(subCwd, '.ruff.toml')) || fs.existsSync(path.join(subCwd, 'pyproject.toml')))) return true;
    // dotnet
    if (/^dotnet\s+/.test(cmd) && (fs.existsSync(path.join(subCwd, 'Directory.Build.props')) || hasFileWithExt(subCwd, '.csproj') || hasFileWithExt(subCwd, '.fsproj') || hasFileWithExt(subCwd, '.sln'))) return true;
    // mix (Elixir)
    if (/^mix\s+/.test(cmd) && fs.existsSync(path.join(subCwd, 'mix.exs'))) return true;
    // bundle exec (Ruby)
    if (/^bundle\s+exec\s+/.test(cmd) && fs.existsSync(path.join(subCwd, 'Gemfile'))) return true;
    // composer / vendor/bin (PHP)
    if (/^(composer|vendor\/bin)/.test(cmd) && fs.existsSync(path.join(subCwd, 'composer.json'))) return true;
    // uv run / poetry run / pdm run (Python runners)
    if (/^(uv|poetry|pdm|hatch|rye|pipenv)\s+run\s+/.test(cmd) && fs.existsSync(path.join(subCwd, 'pyproject.toml'))) return true;
    // make — check subdirs for Makefile (monorepos with cli/Makefile, server/Makefile, etc.)
    if (/^make\b/.test(cmd) && (fs.existsSync(path.join(subCwd, 'Makefile')) || fs.existsSync(path.join(subCwd, 'makefile')))) return true;
  }
  return false;
}

/**
 * Check if a directory has any file with the given extension.
 * Used for .csproj, .fsproj, .sln detection.
 */
function hasFileWithExt(dir, ext) {
  try {
    return fs.readdirSync(dir).some(f => f.endsWith(ext));
  } catch {
    return false;
  }
}

/**
 * Get workspace member directories (2 levels deep).
 * Level 1: immediate children (backend/, frontend/, src/, lib/, etc.)
 * Level 2: children of common workspace parent dirs (packages/foo/, apps/bar/, etc.)
 * Returns absolute paths. Cached per root dir.
 */
const _subdirCache = new Map();
function getWorkspaceDirs(rootCwd) {
  if (_subdirCache.has(rootCwd)) return _subdirCache.get(rootCwd);
  const skip = new Set(['node_modules', '.git', 'dist', 'build', 'target', '.next', '__pycache__', 'vendor', 'coverage']);
  const dirs = [];

  const listDirs = (dir) => {
    try {
      return fs.readdirSync(dir, { withFileTypes: true })
        .filter(e => e.isDirectory() && !skip.has(e.name) && !e.name.startsWith('.'))
        .map(e => path.join(dir, e.name));
    } catch {
      return [];
    }
  };

  // Level 1: immediate children
  const level1 = listDirs(rootCwd);
  dirs.push(...level1);

  // Level 2: children of workspace-like parent directories.
  // Only recurse into dirs that look like workspace containers (no manifest
  // of their own, or are common container names).
  const containerNames = new Set([
    'packages', 'apps', 'libs', 'modules', 'plugins', 'services',
    'tools', 'internal', 'crates', 'sdk', 'examples', 'components',
  ]);
  for (const d of level1) {
    const name = path.basename(d);
    if (containerNames.has(name) || !fs.existsSync(path.join(d, 'package.json'))) {
      const level2 = listDirs(d);
      dirs.push(...level2);
    }
  }

  _subdirCache.set(rootCwd, dirs);
  return dirs;
}

/** Legacy alias for backward compat with tests. */
function getSubdirs(dir) {
  return getWorkspaceDirs(dir).map(d => path.relative(dir, d));
}

function checkBranchStrategy(cwd, content, results, jsonMode, conventions) {
  const govStrategy = detectBranchStrategy(content);
  if (!govStrategy) return;

  try {
    const branches = execSync('git branch -a --format="%(refname:short)"', { cwd, encoding: 'utf-8', timeout: 5000, stdio: ['pipe', 'pipe', 'pipe'] });
    const actual = classifyGitBranchStrategy(branches);

    if (actual !== govStrategy) {
      if (jsonMode) {
        // Collect, never print: colored prose ahead of the JSON body would
        // corrupt `crag audit --diff --json` for any JSON.parse consumer.
        if (conventions) conventions.push({ kind: 'branch-strategy', status: 'drift', governance: govStrategy, actual });
      } else {
        console.log(`  ${Y}DRIFT${X}   Branch strategy: governance says ${govStrategy}, git shows ${actual}`);
      }
      results.drift++;
    } else {
      if (jsonMode && conventions) conventions.push({ kind: 'branch-strategy', status: 'match', governance: govStrategy, actual });
      results.match++;
    }
  } catch { /* skip */ }
}

function checkCommitConvention(cwd, content, results, jsonMode, conventions) {
  const govConvention = detectCommitConvention(content);
  if (!govConvention) return;

  try {
    const log = execSync('git log --oneline -20', { cwd, encoding: 'utf-8', timeout: 5000, stdio: ['pipe', 'pipe', 'pipe'] });
    const actual = classifyGitCommitConvention(log);

    if (actual !== govConvention) {
      if (jsonMode) {
        if (conventions) conventions.push({ kind: 'commit-convention', status: 'drift', governance: govConvention, actual });
      } else {
        console.log(`  ${Y}DRIFT${X}   Commit convention: governance says ${govConvention}, git shows ${actual}`);
      }
      results.drift++;
    } else {
      if (jsonMode && conventions) conventions.push({ kind: 'commit-convention', status: 'match', governance: govConvention, actual });
      results.match++;
    }
  } catch { /* skip */ }
}

function extractCIGateCommands(cwd) {
  // Reuse the analyze-side extractor so diff sees the SAME gates that
  // analyze would propose. This covers all 12 CI systems (GitHub, Forgejo,
  // GitLab, CircleCI, Travis, Azure, Buildkite, Drone, Woodpecker,
  // Bitbucket, Jenkins, Cirrus) in one pass — previously diff only looked
  // at .github/workflows/ which made it invisible on Jenkins/GitLab projects.
  //
  // Use managedCommands (crag-owned files only) so companion workflows like
  // extensions-ci.yml don't produce false-positive CI extras in audit.
  try {
    const ci = extractCiCommands(cwd);
    const source = ci.managedCommands ?? ci.commands;
    // Filter to gate-like commands and normalize noise (dedup, de-matrix,
    // drop install/echo/etc.) so the user sees a signal, not a wall of noise.
    return normalizeCiGates(source.filter(c => isGateCommand(c)));
  } catch {
    return [];
  }
}

/**
 * Return commands from unmanaged GitHub Actions workflow files (those without
 * `# crag:auto-start`). Used by audit to display an informational section
 * that does NOT count toward the issue total.
 * Returns [{ file: string (relative path), commands: string[] }]
 */
function extractUnmanagedCIFiles(cwd) {
  try {
    const ci = extractCiCommands(cwd);
    return (ci.unmanagedSources ?? []).map(s => ({
      file: path.relative(cwd, s.file),
      commands: normalizeCiGates(s.commands.filter(c => isGateCommand(c))),
    })).filter(s => s.commands.length > 0);
  } catch {
    return [];
  }
}

/**
 * Normalize commands to a canonical form for equality comparison.
 * Handles common aliases:
 *   - `npm test` ⇔ `npm run test`
 *   - `npm start` ⇔ `npm run start`
 *   - `./gradlew x` ⇔ `gradlew x`
 *   - `./mvnw x` ⇔ `mvnw x`
 *   - quoted vs unquoted commands: `"npm test"` ⇔ `npm test`
 */
function normalizeCmd(cmd) {
  // Strip YAML-style surrounding quotes first so `"npm test"` compares equal
  // to `npm test`. Apply repeatedly in case of nested wrappers (rare but
  // possible when a workflow has `run: "'npm test'"`).
  let raw = String(cmd);
  let prev;
  do {
    prev = raw;
    raw = stripYamlQuotes(raw.trim());
  } while (raw !== prev);

  let c = raw.replace(/\s+/g, ' ').trim().toLowerCase();

  // Strip trailing shell comments so `make test  # from CONTRIBUTING.md` compares
  // equal to `make test`. Doc-mined gates carry a `# from <path>` annotation that
  // must not affect command identity comparisons.
  c = c.replace(/\s+#.*$/, '');

  // npm lifecycle aliases: `npm <script>` → `npm run <script>` (except reserved verbs)
  const npmMatch = c.match(/^npm\s+(\S+)(\s+.*)?$/);
  if (npmMatch && (npmMatch[1] === 'test' || npmMatch[1] === 'start' || npmMatch[1] === 'stop' || npmMatch[1] === 'restart')) {
    // npm test == npm run test
    c = `npm run ${npmMatch[1]}${npmMatch[2] || ''}`;
  }

  // gradlew aliases: ./gradlew == gradlew
  c = c.replace(/^\.\/gradlew/, 'gradlew');
  c = c.replace(/^\.\/mvnw/, 'mvnw');
  c = c.replace(/^\.\/(\S+)/, '$1'); // any other ./x

  // make parallelism flags: `make -j3 V=1` == `make V=1`
  // -jN only controls parallelism, not what's built/tested.
  c = c.replace(/\s+-j\d+\b/g, '');

  // make variable assignments: `make V=1 test-ci TFLAGS='-j14'` == `make test-ci`
  // These are CI infrastructure (verbosity, parallelism, flag passing) — strip them
  // only for make commands so `npm run test:ci` is unaffected.
  // NOTE: `c` is already lowercased here, so match lowercase key pattern [a-z][a-z0-9_]*.
  if (c.startsWith('make ')) {
    c = c.replace(/\s+[a-z][a-z0-9_]*=(?:'[^']*'|"[^"]*"|\S*)/g, '');
  }

  // pnpm run == npm run for comparison purposes
  c = c.replace(/^pnpm\s+run\s+/, 'npm run ');
  c = c.replace(/^yarn\s+run\s+/, 'npm run ');

  return c;
}

// Memoize package.json reads per cwd — diff runs many checks per call.
const _pkgCache = new Map();
function getPkg(cwd) {
  if (_pkgCache.has(cwd)) return _pkgCache.get(cwd);
  let pkg = null;
  try {
    pkg = JSON.parse(fs.readFileSync(path.join(cwd, 'package.json'), 'utf-8'));
  } catch { /* missing or malformed */ }
  _pkgCache.set(cwd, pkg);
  return pkg;
}

// Memoize bin directory entries per cwd.
const _binCache = new Map();
function getBins(cwd) {
  if (_binCache.has(cwd)) return _binCache.get(cwd);
  const binDir = path.join(cwd, 'node_modules', '.bin');
  let set;
  try {
    set = new Set(fs.readdirSync(binDir));
  } catch {
    set = new Set();
  }
  _binCache.set(cwd, set);
  return set;
}

function hasNpmDep(cwd, dep) {
  const pkg = getPkg(cwd);
  if (!pkg) return false;
  return !!(pkg.dependencies?.[dep] || pkg.devDependencies?.[dep] || pkg.peerDependencies?.[dep] || pkg.optionalDependencies?.[dep]);
}

function hasNpmBin(cwd, bin) {
  const bins = getBins(cwd);
  return bins.has(bin) || bins.has(bin + '.cmd') || bins.has(bin + '.exe');
}

function hasNpmScript(cwd, script) {
  const pkg = getPkg(cwd);
  return !!(pkg && pkg.scripts?.[script]);
}

function clearCaches() {
  _pkgCache.clear();
  _binCache.clear();
  _subdirCache.clear();
}

module.exports = { renderGateDiff, normalizeCmd, checkGateReality, extractCIGateCommands, extractUnmanagedCIFiles, clearCaches };

