'use strict';

const fs = require('fs');
const path = require('path');
const { gateToShell } = require('../governance/gate-to-shell');
const { flattenGatesRich } = require('../governance/parse');
const { atomicWrite } = require('./atomic-write');
const { yamlScalar } = require('../update/integrity');

/**
 * Extract the major Node version from package.json engines.node field.
 * Handles formats: ">=18.0.0", "^18", "18.x", "18.0.0", ">=18 <21".
 * Returns a string like "18" or null if not found.
 */
function detectNodeVersion(cwd) {
  try {
    const pkgPath = path.join(cwd, 'package.json');
    if (!fs.existsSync(pkgPath)) return null;
    const pkg = JSON.parse(fs.readFileSync(pkgPath, 'utf-8'));
    const engines = pkg.engines?.node;
    if (!engines || typeof engines !== 'string') return null;
    const m = engines.match(/(\d+)/);
    return m ? m[1] : null;
  } catch { return null; }
}

/**
 * Detect Python version from pyproject.toml requires-python field.
 */
function detectPythonVersion(cwd) {
  try {
    const pyprojectPath = path.join(cwd, 'pyproject.toml');
    if (!fs.existsSync(pyprojectPath)) return null;
    const content = fs.readFileSync(pyprojectPath, 'utf-8');
    const m = content.match(/requires-python\s*=\s*["'][^0-9]*(\d+\.\d+)/);
    return m ? m[1] : null;
  } catch { return null; }
}

/**
 * Detect Java version from build.gradle.kts or pom.xml.
 */
function detectJavaVersion(cwd) {
  try {
    const gradle = path.join(cwd, 'build.gradle.kts');
    if (fs.existsSync(gradle)) {
      const content = fs.readFileSync(gradle, 'utf-8');
      const m = content.match(/JavaVersion\.VERSION_(\d+)|languageVersion\s*=\s*JavaLanguageVersion\.of\((\d+)\)|jvmToolchain\((\d+)\)/);
      if (m) return m[1] || m[2] || m[3];
    }
    const pom = path.join(cwd, 'pom.xml');
    if (fs.existsSync(pom)) {
      const content = fs.readFileSync(pom, 'utf-8');
      const m = content.match(/<maven\.compiler\.source>(\d+)|<java\.version>(\d+)/);
      if (m) return m[1] || m[2];
    }
  } catch { /* skip */ }
  return null;
}

/**
 * Detect Go version from go.mod.
 * Returns the version string (e.g. "1.22") or null if go.mod is absent.
 */
function detectGoVersion(cwd) {
  try {
    const goMod = path.join(cwd, 'go.mod');
    if (!fs.existsSync(goMod)) return null;
    const content = fs.readFileSync(goMod, 'utf-8');
    const m = content.match(/^go\s+(\d+\.\d+)/m);
    return m ? m[1] : null;
  } catch { return null; }
}

/**
 * Parse action versions declared in a governance Dependencies or CI/CD section.
 * Looks for patterns like `actions/setup-go@v6` or `hashicorp/setup-terraform@v3`.
 * Returns a map of action name → version string, e.g. { 'actions/setup-go': 'v6' }.
 */
function parseActionVersions(text) {
  const map = {};
  if (!text || typeof text !== 'string') return map;
  // Match patterns like `actions/setup-go@v6` or `hashicorp/setup-terraform@v3`
  const re = /([\w-]+\/[\w-]+)@(v\d+(?:\.\d+)*)/g;
  let m;
  while ((m = re.exec(text)) !== null) {
    map[m[1]] = m[2];
  }
  return map;
}

function generateGitHubActions(cwd, parsed) {
  const dir = path.join(cwd, '.github', 'workflows');
  if (!fs.existsSync(dir)) fs.mkdirSync(dir, { recursive: true });

  // Detect versions from project files, fall back to current LTS defaults
  const nodeVersion = detectNodeVersion(cwd) || '22';
  const pythonVersion = detectPythonVersion(cwd) || '3.12';
  const javaVersion = detectJavaVersion(cwd) || '21';

  // For Go: prefer go-version-file when go.mod is present — it tracks the
  // declared minimum automatically and avoids the hardcode-vs-reality skew
  // that breaks CI when the module bumps its go directive. Fall back to a
  // hardcoded version only for projects that genuinely have no go.mod.
  const goModExists = fs.existsSync(path.join(cwd, 'go.mod'));
  const goVersionFallback = detectGoVersion(cwd) || '1.22';

  // Parse action versions from the governance Dependencies / CI sections so
  // project-level declarations (e.g. "hashicorp/setup-terraform@v3") override
  // crag's built-in defaults. This is the mechanism that lets governance.md
  // pin specific action versions without requiring a crag release.
  const declaredVersions = parseActionVersions(
    (parsed.dependencyPolicy || '') + '\n' + (parsed.ciCdWorkflows || '')
  );

  // Resolve per-action versions: governance declaration wins, then built-in default.
  const setupGoVersion    = declaredVersions['actions/setup-go']    || 'v6';
  const setupNodeVersion  = declaredVersions['actions/setup-node']  || 'v5';
  const setupPythonVersion = declaredVersions['actions/setup-python'] || 'v5';
  const setupJavaVersion  = declaredVersions['actions/setup-java']  || 'v4';
  const setupTerraformVersion = declaredVersions['hashicorp/setup-terraform'] || 'v3';

  // Detect terraform usage from gate commands — terraform is a toolchain, not
  // a language runtime, so it doesn't appear in parsed.runtimes. Check gate
  // commands directly.
  const allCmds = Object.values(parsed.gates || {})
    .flatMap(g => (g.commands || []).map(c => c.cmd))
    .join(' ');
  const needsTerraform = /\bterraform\b/.test(allCmds);

  let setupSteps = '';
  if (parsed.runtimes.includes('node')) {
    setupSteps += '      - name: Setup Node.js\n';
    setupSteps += `        uses: actions/setup-node@${setupNodeVersion}\n`;
    setupSteps += `        with:\n          node-version: '${nodeVersion}'\n`;
    setupSteps += '      - run: npm ci\n';
  }
  if (parsed.runtimes.includes('rust')) {
    setupSteps += '      - name: Setup Rust\n';
    setupSteps += '        uses: dtolnay/rust-toolchain@stable\n';
  }
  if (parsed.runtimes.includes('python')) {
    setupSteps += '      - name: Setup Python\n';
    setupSteps += `        uses: actions/setup-python@${setupPythonVersion}\n`;
    setupSteps += `        with:\n          python-version: '${pythonVersion}'\n`;
    // Explicit `shell: bash` so redirects work on Windows runners (which default to cmd.exe).
    setupSteps += '      - name: Install Python deps (best-effort)\n';
    setupSteps += '        shell: bash\n';
    setupSteps += '        run: pip install -r requirements.txt 2>/dev/null || true\n';
  }
  if (parsed.runtimes.includes('java')) {
    setupSteps += '      - name: Setup Java\n';
    setupSteps += `        uses: actions/setup-java@${setupJavaVersion}\n`;
    setupSteps += `        with:\n          distribution: temurin\n          java-version: '${javaVersion}'\n`;
  }
  if (parsed.runtimes.includes('go')) {
    setupSteps += '      - name: Setup Go\n';
    setupSteps += `        uses: actions/setup-go@${setupGoVersion}\n`;
    if (goModExists) {
      setupSteps += '        with:\n          go-version-file: go.mod\n          cache: true\n';
    } else {
      setupSteps += `        with:\n          go-version: '${goVersionFallback}'\n`;
    }
  }
  if (needsTerraform) {
    setupSteps += '      - name: Setup Terraform\n';
    setupSteps += `        uses: hashicorp/setup-terraform@${setupTerraformVersion}\n`;
  }

  // GHA expression escape for strings inside hashFiles('...'):
  // single quotes are doubled. The value is already validated to be a
  // relative in-repo path by the parser, but we escape defensively.
  const ghaExprEscape = (s) => String(s).replace(/'/g, "''");

  let gateSteps = '';
  for (const gate of flattenGatesRich(parsed.gates)) {
    const shell = gateToShell(gate.cmd);
    const label = gate.cmd.length > 60 ? gate.cmd.substring(0, 57) + '...' : gate.cmd;
    const prefix = gate.classification !== 'MANDATORY' ? `[${gate.classification}] ` : '';
    const condExpr = gate.condition ? ` (if: ${gate.condition})` : '';
    // Route gate.path through yamlScalar — it will quote if the path contains
    // YAML-sensitive characters (colon, #, quotes, etc.).
    const workDir = gate.path ? `\n        working-directory: ${yamlScalar(gate.path)}` : '';
    const contOnErr = (gate.classification === 'OPTIONAL' || gate.classification === 'ADVISORY')
      ? '\n        continue-on-error: true' : '';
    const ifGuard = gate.condition
      ? `\n        if: hashFiles('${ghaExprEscape(gate.condition)}') != ''` : '';
    // Use yamlScalar for the name field so user input can never break the YAML
    // structure even if it contains quotes, newlines, colons, or control chars.
    const stepName = `${prefix}${gate.section}: ${label}${condExpr}`;
    gateSteps += `      - name: ${yamlScalar(stepName)}${ifGuard}${workDir}${contOnErr}\n`;
    gateSteps += `        run: |\n          ${shell.replace(/\n/g, '\n          ')}\n`;
  }

  // Project-specific customizations (paths-ignore, cache steps, env vars, etc.)
  // belong OUTSIDE the auto markers — add them after the "# crag:auto-end" line.
  // Everything between "# crag:auto-start" and "# crag:auto-end" is overwritten
  // on every `crag compile --target github` run.
  const yaml = [
    '# Generated from governance.md by crag — https://crag.sh',
    '# Regenerate: crag compile --target github',
    '# Project-specific additions (cache steps, paths-ignore, env vars) go AFTER',
    '# the crag:auto-end marker below — they survive recompilation.',
    'name: Governance Gates',
    '',
    'on:',
    '  push:',
    '    branches: [main, master]',
    '  pull_request:',
    '    branches: [main, master]',
    '',
    'concurrency:',
    '  group: gates-${{ github.ref }}',
    '  cancel-in-progress: true',
    '',
    'jobs:',
    '  gates:',
    '    name: Governance Gates',
    '    runs-on: ubuntu-latest',
    '    steps:',
    '      - uses: actions/checkout@v5',
    setupSteps + gateSteps,
  ].join('\n');

  const outPath = path.join(dir, 'gates.yml');
  const { preserveCustomSections } = require('./preserve');
  const final = preserveCustomSections(outPath, yaml, 'comment');
  atomicWrite(outPath, final);
  console.log(`  \x1b[32m✓\x1b[0m ${path.relative(cwd, outPath)}`);

  // Guard workflow — triggers when CI config files change, runs
  // crag audit --diff --ci to detect CI→governance divergence before it
  // drifts silently.
  const guardYaml = generateGuardYaml('crag compile --target github', 'actions/checkout@v5', 'actions/setup-node@v5', nodeVersion);
  const guardPath = path.join(dir, 'governance-guard.yml');
  const guardFinal = preserveCustomSections(guardPath, guardYaml, 'comment');
  atomicWrite(guardPath, guardFinal);
  console.log(`  \x1b[32m✓\x1b[0m ${path.relative(cwd, guardPath)}`);
}

/**
 * Generate a governance-guard workflow YAML string.
 * Shared between GitHub Actions and Forgejo compile targets.
 */
function generateGuardYaml(regenerateCmd, checkoutAction, setupNodeAction, nodeVersion) {
  return [
    '# Generated from governance.md by crag — https://crag.sh',
    `# Regenerate: ${regenerateCmd}`,
    'name: Governance Guard',
    '',
    'on:',
    '  pull_request:',
    '    paths:',
    "      - '.github/workflows/**'",
    "      - '.forgejo/workflows/**'",
    "      - '.gitea/workflows/**'",
    "      - '.gitlab-ci.yml'",
    "      - '.circleci/**'",
    "      - '.travis.yml'",
    "      - 'azure-pipelines.yml'",
    "      - '.buildkite/**'",
    "      - '.drone.yml'",
    "      - '.woodpecker/**'",
    "      - 'bitbucket-pipelines.yml'",
    "      - 'Jenkinsfile'",
    "      - '.cirrus.yml'",
    "      - 'Makefile'",
    "      - 'Taskfile.yml'",
    "      - 'justfile'",
    '',
    'jobs:',
    '  guard:',
    '    name: "CI \\u2194 Governance Sync"',
    '    runs-on: ubuntu-latest',
    '    steps:',
    `      - uses: ${checkoutAction}`,
    '      - name: Setup Node.js',
    `        uses: ${setupNodeAction}`,
    '        with:',
    `          node-version: '${nodeVersion}'`,
    '      - name: Resolve crag (local checkout if present, else published)',
    '        run: |',
    '          # A repo that IS crag itself (or vendors a local checkout at the',
    '          # conventional root) audits against the code actually under test —',
    '          # never a published version, which can drift arbitrarily far from',
    '          # what this PR changes. Every other repo installs the published CLI,',
    '          # unchanged from before. Install failures now fail the step instead',
    '          # of being swallowed into a silent no-op.',
    '          if [ -f bin/crag.js ]; then',
    '            echo "CRAG_CMD=node bin/crag.js" >> "$GITHUB_ENV"',
    '            echo "Using local crag checkout (dogfooding) — bin/crag.js found"',
    '          else',
    '            npm install -g @whitehatd/crag',
    '            echo "CRAG_CMD=crag" >> "$GITHUB_ENV"',
    '          fi',
    '',
    '      - name: Check CI and governance are in sync',
    '        run: |',
    '          # Repos that do not COMMIT .claude/governance.md (crag itself',
    '          # gitignores it) bootstrap one from the codebase first — diff then',
    '          # checks the workflows against derived reality. Repos that DO',
    '          # commit governance get the real committed-vs-CI drift check.',
    '          if [ ! -f .claude/governance.md ]; then',
    '            $CRAG_CMD analyze > /dev/null',
    '          fi',
    '          $CRAG_CMD audit --diff --ci',
    '',
    '      - name: Check compiled targets are in sync with governance',
    '        run: $CRAG_CMD compile --check',
    '        # Read-only drift gate: recomputes every compiled target',
    '        # (CLAUDE.md, AGENTS.md, agent-tool rule files, CI satellites,',
    "        # hooks) in-memory and fails if any has drifted from what's",
    '        # committed. Fixes with: crag compile --target all',
    '',
  ].join('\n');
}

module.exports = {
  generateGitHubActions,
  generateGuardYaml,
  detectNodeVersion,
  detectPythonVersion,
  detectJavaVersion,
  detectGoVersion,
};
