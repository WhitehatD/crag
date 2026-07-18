'use strict';

const assert = require('assert');
const { renderGateDiff, normalizeCmd } = require('../src/commands/diff');
const { extractRunCommands, isGateCommand } = require('../src/governance/yaml-run');

function test(name, fn) {
  try {
    fn();
    console.log(`  \x1b[32m✓\x1b[0m ${name}`);
  } catch (err) {
    console.error(`  \x1b[31m✗\x1b[0m ${name}`);
    console.error(`    ${err.message}`);
    process.exitCode = 1;
  }
}

console.log('\n  commands/diff.js (crag audit --diff)');

// --- Module surface ---

test('exports renderGateDiff and normalizeCmd', () => {
  assert.strictEqual(typeof renderGateDiff, 'function');
  assert.strictEqual(typeof normalizeCmd, 'function');
});

test('yaml-run exports extractRunCommands and isGateCommand', () => {
  assert.strictEqual(typeof extractRunCommands, 'function');
  assert.strictEqual(typeof isGateCommand, 'function');
});

// --- normalizeCmd: alias rewriting ---

test('normalizeCmd: npm test ⇔ npm run test', () => {
  assert.strictEqual(normalizeCmd('npm test'), normalizeCmd('npm run test'));
});

test('normalizeCmd: npm start ⇔ npm run start', () => {
  assert.strictEqual(normalizeCmd('npm start'), normalizeCmd('npm run start'));
});

test('normalizeCmd: npm stop ⇔ npm run stop', () => {
  assert.strictEqual(normalizeCmd('npm stop'), normalizeCmd('npm run stop'));
});

test('normalizeCmd: npm install stays as-is', () => {
  assert.strictEqual(normalizeCmd('npm install'), 'npm install');
});

test('normalizeCmd: npm ci stays as-is', () => {
  assert.strictEqual(normalizeCmd('npm ci'), 'npm ci');
});

test('normalizeCmd: ./gradlew ⇔ gradlew', () => {
  assert.strictEqual(normalizeCmd('./gradlew test'), normalizeCmd('gradlew test'));
});

test('normalizeCmd: ./mvnw ⇔ mvnw', () => {
  assert.strictEqual(normalizeCmd('./mvnw compile'), normalizeCmd('mvnw compile'));
});

test('normalizeCmd: lowercases all input', () => {
  assert.strictEqual(normalizeCmd('NPM TEST'), normalizeCmd('npm test'));
});

test('normalizeCmd: collapses multiple spaces', () => {
  assert.strictEqual(normalizeCmd('npm  test'), normalizeCmd('npm test'));
});

test('normalizeCmd: trims leading/trailing whitespace', () => {
  assert.strictEqual(normalizeCmd('  npm test  '), normalizeCmd('npm test'));
});

test('normalizeCmd: different commands remain different', () => {
  assert.notStrictEqual(normalizeCmd('npm test'), normalizeCmd('cargo test'));
});

// --- extractRunCommands: YAML parsing ---

test('extractRunCommands: inline run step', () => {
  const yaml = `
    steps:
      - run: npm test
`;
  const cmds = extractRunCommands(yaml);
  assert.ok(cmds.includes('npm test'));
});

test('extractRunCommands: block scalar `run: |`', () => {
  const yaml = `
    steps:
      - run: |
          npm install
          npm test
          npm run build
`;
  const cmds = extractRunCommands(yaml);
  assert.ok(cmds.includes('npm install'));
  assert.ok(cmds.includes('npm test'));
  assert.ok(cmds.includes('npm run build'));
});

test('extractRunCommands: block scalar `run: >-`', () => {
  const yaml = `
    steps:
      - run: >-
          npm
          test
`;
  const cmds = extractRunCommands(yaml);
  // Folded scalar produces one logical line — we extract each physical line here
  assert.ok(cmds.length >= 1);
});

test('extractRunCommands: skips comments inside block', () => {
  const yaml = `
    steps:
      - run: |
          # setup step
          npm install
          # test step
          npm test
`;
  const cmds = extractRunCommands(yaml);
  assert.ok(cmds.includes('npm install'));
  assert.ok(cmds.includes('npm test'));
  assert.ok(!cmds.some(c => c.startsWith('#')));
});

test('extractRunCommands: strips surrounding quotes on inline', () => {
  const yaml = `
    steps:
      - run: "npm test"
`;
  const cmds = extractRunCommands(yaml);
  assert.ok(cmds.includes('npm test'));
});

test('extractRunCommands: returns empty for yaml without run steps', () => {
  const yaml = `
    name: noop
    on: push
    jobs:
      hello:
        runs-on: ubuntu-latest
`;
  const cmds = extractRunCommands(yaml);
  assert.deepStrictEqual(cmds, []);
});

test('extractRunCommands: multiple run blocks', () => {
  const yaml = `
    steps:
      - run: npm install
      - run: |
          npm test
          npm run build
      - run: npm publish
`;
  const cmds = extractRunCommands(yaml);
  assert.ok(cmds.includes('npm install'));
  assert.ok(cmds.includes('npm test'));
  assert.ok(cmds.includes('npm run build'));
  assert.ok(cmds.includes('npm publish'));
});

// --- isGateCommand: command classification ---

test('isGateCommand: recognizes common test commands', () => {
  assert.ok(isGateCommand('npm test'));
  assert.ok(isGateCommand('npm run test'));
  assert.ok(isGateCommand('cargo test'));
  assert.ok(isGateCommand('go test ./...'));
  assert.ok(isGateCommand('pytest'));
});

test('isGateCommand: recognizes lint commands', () => {
  assert.ok(isGateCommand('npx eslint .'));
  assert.ok(isGateCommand('npx biome check .'));
  assert.ok(isGateCommand('cargo clippy'));
  assert.ok(isGateCommand('ruff check'));
});

test('isGateCommand: rejects non-gate commands', () => {
  assert.ok(!isGateCommand('echo hello'));
  assert.ok(!isGateCommand('cd /tmp'));
  assert.ok(!isGateCommand('mkdir foo'));
  assert.ok(!isGateCommand('git log'));
});

// --- normalizeCmd quote stripping (regression from stress test) ----------

test('normalizeCmd: strips surrounding double quotes', () => {
  assert.strictEqual(normalizeCmd('"npm test"'), normalizeCmd('npm test'));
});

test('normalizeCmd: strips surrounding single quotes', () => {
  assert.strictEqual(normalizeCmd("'cargo test'"), normalizeCmd('cargo test'));
});

test('normalizeCmd: does not strip mismatched quotes', () => {
  // `"foo bar'` — leading " and trailing ' — must NOT strip
  const out = normalizeCmd(`"foo bar'`);
  assert.ok(out.includes('"') || out.includes("'"));
});

test('normalizeCmd: strips nested wrapping quotes iteratively', () => {
  assert.strictEqual(normalizeCmd(`"'npm test'"`), normalizeCmd('npm test'));
});

test('normalizeCmd: make -jN is stripped (parallelism only)', () => {
  assert.strictEqual(normalizeCmd('make -j3 V=1'), normalizeCmd('make V=1'));
  assert.strictEqual(normalizeCmd('make -j8 test'), normalizeCmd('make test'));
});

test('normalizeCmd: make VAR=value assignments stripped (CI infrastructure)', () => {
  assert.strictEqual(normalizeCmd("make -j3 V=1 test-ci TFLAGS='-j14'"), normalizeCmd('make test-ci'));
  assert.strictEqual(normalizeCmd('make V=1 test-ci'), normalizeCmd('make test-ci'));
  assert.strictEqual(normalizeCmd("make test-ci TFLAGS='-j14'"), normalizeCmd('make test-ci'));
  assert.strictEqual(normalizeCmd('make CFLAGS=-O2 CC=gcc all'), normalizeCmd('make all'));
  // must NOT strip from non-make commands
  assert.notStrictEqual(normalizeCmd('npm run TEST=1 test'), normalizeCmd('npm run test'));
});

test('normalizeCmd: pnpm run ⇔ npm run', () => {
  assert.strictEqual(normalizeCmd('pnpm run test'), normalizeCmd('npm run test'));
  assert.strictEqual(normalizeCmd('yarn run test'), normalizeCmd('npm run test'));
});

test('normalizeCmd: strips trailing shell comments (doc-mining annotations)', () => {
  // Doc-mined gates carry `# from <path>` annotations — must not affect identity
  assert.strictEqual(normalizeCmd('make test  # from CONTRIBUTING.md'), normalizeCmd('make test'));
  assert.strictEqual(normalizeCmd('npm run lint  # from docs/HACKING.md'), normalizeCmd('npm run lint'));
  assert.strictEqual(normalizeCmd('cargo test  # from README.md'), normalizeCmd('cargo test'));
  assert.strictEqual(normalizeCmd('pytest  # some comment'), normalizeCmd('pytest'));
  // Commands without comments are unaffected
  assert.strictEqual(normalizeCmd('make test'), 'make test');
});

// --- diff E2E on a temp repo with dedup check ----------------------------

test('audit --diff: deduplicates extras across multiple workflows', () => {
  const fs = require('fs');
  const os = require('os');
  const path = require('path');
  const { execFileSync } = require('child_process');

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-diff-dedup-'));
  fs.mkdirSync(path.join(dir, '.claude'), { recursive: true });
  fs.mkdirSync(path.join(dir, '.github', 'workflows'), { recursive: true });

  // Governance has nothing that matches the CI gates — everything will be EXTRA
  fs.writeFileSync(path.join(dir, '.claude', 'governance.md'),
    '# Governance — test\n## Identity\n- Project: test\n## Gates\n### Test\n- true\n');

  // Three workflows that all contain the same `npm test` gate
  for (const wf of ['a.yml', 'b.yml', 'c.yml']) {
    fs.writeFileSync(path.join(dir, '.github', 'workflows', wf),
      `name: ${wf}\non: push\njobs:\n  t:\n    runs-on: ubuntu-latest\n    steps:\n      - run: npm test\n      - run: npm run lint\n`);
  }

  // Run `crag audit --diff` and count EXTRA lines
  const cragBin = path.join(__dirname, '..', 'bin', 'crag.js');
  let output;
  try {
    output = execFileSync('node', [cragBin, 'audit', '--diff'], {
      cwd: dir,
      encoding: 'utf-8',
      stdio: ['pipe', 'pipe', 'pipe'],
      env: { ...process.env, CRAG_NO_UPDATE_CHECK: '1' },
    });
  } catch (err) {
    // diff may exit non-zero if there are drifts; still captures stdout
    output = (err.stdout || '').toString();
  }

  // Strip ANSI and count distinct EXTRA lines (excluding the "In CI workflow" subline)
  const clean = output.replace(/\x1b\[[0-9;]*m/g, '');
  const extraLines = clean.split('\n').filter(l => /^\s*EXTRA\s/.test(l));
  // 2 distinct gates (`npm test`, `npm run lint`) across 3 workflows.
  // With dedup, we should see AT MOST 2 EXTRA lines (pre-fix it would be 6).
  assert.ok(extraLines.length <= 2,
    `expected ≤2 deduped EXTRA lines, got ${extraLines.length}: ${extraLines.join(' | ')}`);

  // cleanup
  fs.rmSync(dir, { recursive: true, force: true });
});

test('audit --diff: picks up gates from non-GitHub CI systems', () => {
  const fs = require('fs');
  const os = require('os');
  const path = require('path');
  const { execFileSync } = require('child_process');

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-diff-multici-'));
  fs.mkdirSync(path.join(dir, '.claude'), { recursive: true });
  fs.writeFileSync(path.join(dir, '.claude', 'governance.md'),
    '# Governance — test\n## Identity\n- Project: test\n## Gates\n### Test\n- true\n');

  // GitLab CI with a real gate — diff used to miss this entirely
  fs.writeFileSync(path.join(dir, '.gitlab-ci.yml'),
    `stages:\n  - test\ntest_job:\n  script:\n    - cargo test\n    - cargo clippy\n`);

  const cragBin = path.join(__dirname, '..', 'bin', 'crag.js');
  let output;
  try {
    output = execFileSync('node', [cragBin, 'audit', '--diff'], {
      cwd: dir,
      encoding: 'utf-8',
      stdio: ['pipe', 'pipe', 'pipe'],
      env: { ...process.env, CRAG_NO_UPDATE_CHECK: '1' },
    });
  } catch (err) {
    output = (err.stdout || '').toString();
  }
  const clean = output.replace(/\x1b\[[0-9;]*m/g, '');
  // The gitlab cargo test should appear as EXTRA (it's in CI but not governance)
  assert.ok(/EXTRA\s+cargo test/.test(clean) || /cargo test/.test(clean),
    `expected cargo test to appear as drift from .gitlab-ci.yml, got: ${clean}`);

  fs.rmSync(dir, { recursive: true, force: true });
});

// --- Fix 1: --json stays parseable when convention checks fire -----------

test('audit --diff --json: parseable even when branch-strategy convention drifts', () => {
  const fs = require('fs');
  const os = require('os');
  const path = require('path');
  const { execFileSync } = require('child_process');

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-diff-json-conv-'));
  fs.mkdirSync(path.join(dir, '.claude'), { recursive: true });

  // Governance DECLARES feature-branches, but the repo has no feat/* branches,
  // so classifyGitBranchStrategy() returns trunk-based → a convention DRIFT
  // that used to console.log ANSI prose before the JSON body.
  fs.writeFileSync(path.join(dir, '.claude', 'governance.md'),
    '# Governance — test\n## Identity\n- Project: test\n' +
    '## Branch Strategy\n- Feature branches (feat/, fix/, docs/)\n- Conventional commits\n' +
    '## Gates\n### Test\n- true\n');

  // Initialize a real git repo on a trunk branch with a free-form commit so
  // BOTH the branch-strategy and commit-convention checks report drift.
  const git = (cmd) => execFileSync('git', cmd, { cwd: dir, encoding: 'utf-8', stdio: ['pipe', 'pipe', 'pipe'] });
  git(['init', '-q']);
  git(['config', 'user.email', 'test@example.com']);
  git(['config', 'user.name', 'Test']);
  git(['add', '-A']);
  git(['commit', '-q', '-m', 'initial dump of files']); // not a conventional prefix

  const cragBin = path.join(__dirname, '..', 'bin', 'crag.js');
  let output;
  try {
    output = execFileSync('node', [cragBin, 'audit', '--diff', '--json'], {
      cwd: dir,
      encoding: 'utf-8',
      stdio: ['pipe', 'pipe', 'pipe'],
      env: { ...process.env, CRAG_NO_UPDATE_CHECK: '1' },
    });
  } catch (err) {
    // diff exits non-zero when drift exists; stdout still holds the JSON.
    output = (err.stdout || '').toString();
  }

  // The WHOLE of stdout must be a single parseable JSON object — no ANSI
  // prose leaking in front of it.
  let parsed;
  assert.doesNotThrow(() => { parsed = JSON.parse(output.trim()); },
    `diff --json stdout was not parseable JSON: ${JSON.stringify(output)}`);
  // The new conventions key must be present and record the drift.
  assert.ok(Array.isArray(parsed.conventions), 'expected conventions array in JSON output');
  const branchConv = parsed.conventions.find(c => c.kind === 'branch-strategy');
  assert.ok(branchConv && branchConv.status === 'drift',
    `expected a branch-strategy drift entry, got: ${JSON.stringify(parsed.conventions)}`);
  // And there must be NO raw ANSI escape sequence anywhere in stdout.
  assert.ok(!/\x1b\[/.test(output), 'diff --json output must not contain ANSI escapes');

  fs.rmSync(dir, { recursive: true, force: true });
});

// --- Fix 3: ADVISORY gates reported separately, not counted as drift ------

test('audit --diff --json: ADVISORY gate failure lands in advisory[], not drift', () => {
  const fs = require('fs');
  const os = require('os');
  const path = require('path');
  const { execFileSync } = require('child_process');

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-diff-adv-'));
  fs.mkdirSync(path.join(dir, '.claude'), { recursive: true });
  // One enforced no-op gate (`true`, always matches) + one ADVISORY gate whose
  // tool is absent (no Cargo.toml → cargo drifts). Advisory must NOT count.
  fs.writeFileSync(path.join(dir, '.claude', 'governance.md'),
    '# Governance — test\n## Identity\n- Project: test\n' +
    '## Gates\n### Test\n- true\n' +
    '### Contributor docs (ADVISORY — confirm before enforcing)\n- cargo test  # [ADVISORY]\n');

  const cragBin = path.join(__dirname, '..', 'bin', 'crag.js');
  let output;
  try {
    output = execFileSync('node', [cragBin, 'audit', '--diff', '--json'], {
      cwd: dir, encoding: 'utf-8', stdio: ['pipe', 'pipe', 'pipe'],
      env: { ...process.env, CRAG_NO_UPDATE_CHECK: '1' },
    });
  } catch (err) {
    output = (err.stdout || '').toString();
  }
  const parsed = JSON.parse(output.trim());
  assert.ok(Array.isArray(parsed.advisory), 'expected advisory array in diff --json output');
  assert.strictEqual(parsed.advisory.length, 1,
    `expected 1 advisory entry, got: ${JSON.stringify(parsed.advisory)}`);
  assert.strictEqual(parsed.drift, 0,
    `advisory gate must not increment drift, got drift=${parsed.drift}`);

  fs.rmSync(dir, { recursive: true, force: true });
});
