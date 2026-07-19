'use strict';

const assert = require('assert');
const { isSetupCommand } = require('../src/analyze/setup-classifier');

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

console.log('\n  analyze/setup-classifier.js');

// --- SETUP: observed real CI plumbing that previously leaked into gates ---

test('setup: pip3 install with version pin (observed: ruff 0.13.3)', () => {
  assert.strictEqual(isSetupCommand("pip3 install 'ruff==0.13.3'"), true);
});

test('setup: pip install (no digit suffix)', () => {
  assert.strictEqual(isSetupCommand('pip install requests'), true);
});

test('setup: python -m pip install', () => {
  assert.strictEqual(isSetupCommand('python3 -m pip install black'), true);
});

test('setup: npm i / npm ci', () => {
  assert.strictEqual(isSetupCommand('npm i -g eslint'), true);
  assert.strictEqual(isSetupCommand('npm ci'), true);
});

test('gate: bare "npm install" is a deliberate prereq-gate carve-out', () => {
  // Matches the existing yaml-run.test.js contract: `npm install` (no args)
  // means "project deps install cleanly" and stays a gate. Only installing
  // something SPECIFIC (`npm i -g x`, `npm install <pkg>`) is setup.
  assert.strictEqual(isSetupCommand('npm install'), false);
});

test('setup: apt / apt-get install', () => {
  assert.strictEqual(isSetupCommand('apt-get install -y shellcheck'), true);
  assert.strictEqual(isSetupCommand('sudo apt install -y jq'), true);
});

test('setup: apk add', () => {
  assert.strictEqual(isSetupCommand('apk add curl'), true);
});

test('setup: brew install', () => {
  assert.strictEqual(isSetupCommand('brew install golangci-lint'), true);
});

test('setup: cargo install', () => {
  assert.strictEqual(isSetupCommand('cargo install cargo-audit'), true);
});

test('setup: go install', () => {
  assert.strictEqual(isSetupCommand('go install golang.org/x/lint/golint@latest'), true);
});

test('setup: curl | tar download+unpack (observed: actionlint tarball)', () => {
  assert.strictEqual(isSetupCommand(
    'curl -sL https://github.com/rhysd/actionlint/releases/download/v1.7.7/actionlint_1.7.7_linux_amd64.tar.gz | tar xz -C /usr/local/bin actionlint'
  ), true);
});

test('setup: line-continuation pipe fragment (observed literal leaked gate)', () => {
  assert.strictEqual(isSetupCommand('| tar xz -C /usr/local/bin actionlint'), true);
});

test('setup: wget | sh installer', () => {
  assert.strictEqual(isSetupCommand('wget -qO- https://get.docker.com | sh'), true);
});

test('setup: bare tar extract / unzip', () => {
  assert.strictEqual(isSetupCommand('tar xzf artifact.tar.gz'), true);
  assert.strictEqual(isSetupCommand('unzip artifact.zip'), true);
});

test('setup: pure version probes (observed: actionlint -version)', () => {
  assert.strictEqual(isSetupCommand('actionlint -version'), true);
  assert.strictEqual(isSetupCommand('terraform -version'), true);
  assert.strictEqual(isSetupCommand('node --version'), true);
  assert.strictEqual(isSetupCommand('go version'), true);
});

test('setup: cd-only line', () => {
  assert.strictEqual(isSetupCommand('cd frontend'), true);
});

test('setup: export-only line', () => {
  assert.strictEqual(isSetupCommand('export PATH=$PATH:/usr/local/bin'), true);
});

test('setup: echo-only line', () => {
  assert.strictEqual(isSetupCommand('echo "Installing tools..."'), true);
});

test('setup: empty / whitespace-only input', () => {
  assert.strictEqual(isSetupCommand(''), true);
  assert.strictEqual(isSetupCommand('   '), true);
});

// --- GATE: real checks must survive, even though some share a tool name
//     with a setup line above (actionlint, ruff) ---

test('gate: actionlint invocation (bare linter run, not -version)', () => {
  assert.strictEqual(isSetupCommand('actionlint .'), false);
});

test('gate: ruff check (not the pip install line)', () => {
  assert.strictEqual(isSetupCommand('ruff check .'), false);
  assert.strictEqual(isSetupCommand('ruff format --check .'), false);
});

test('gate: gitleaks detect', () => {
  assert.strictEqual(isSetupCommand('gitleaks detect --source . --no-git -v'), false);
});

test('gate: pytest', () => {
  assert.strictEqual(isSetupCommand('pytest -q tests/'), false);
});

test('gate: npm run lint / npm test', () => {
  assert.strictEqual(isSetupCommand('npm run lint'), false);
  assert.strictEqual(isSetupCommand('npm test'), false);
});

test('gate: cargo clippy / fmt (not cargo install)', () => {
  assert.strictEqual(isSetupCommand('cargo clippy -- -D warnings'), false);
  assert.strictEqual(isSetupCommand('cargo fmt --check'), false);
});

test('gate: go test / vet (not go install)', () => {
  assert.strictEqual(isSetupCommand('go test ./...'), false);
  assert.strictEqual(isSetupCommand('go vet ./...'), false);
});

test('gate: golangci-lint run', () => {
  assert.strictEqual(isSetupCommand('golangci-lint run'), false);
});

test('gate: terraform validate (not terraform -version)', () => {
  assert.strictEqual(isSetupCommand('terraform validate'), false);
});

test('gate: mypy type-check', () => {
  assert.strictEqual(isSetupCommand('mypy .'), false);
});

test('gate: curl as a health-check gate (not piped to tar/bash/sh)', () => {
  // Distinguishes "download+unpack a binary" (setup) from a plain curl
  // healthcheck gate some governance.md files use, e.g.
  // `curl -sf http://localhost:8787/health`.
  assert.strictEqual(isSetupCommand('curl -sf http://localhost:8787/health'), false);
});
