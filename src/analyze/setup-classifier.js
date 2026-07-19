'use strict';

/**
 * Setup-vs-gate classifier for CI-harvested commands.
 *
 * `crag analyze` / `crag audit --diff` harvest raw shell commands from CI
 * workflow `run:` steps (src/analyze/ci-extractors.js) and classify each as
 * a gate via src/governance/yaml-run.js's isGateCommand(). That classifier
 * is a positive tool-name matcher (`\bactionlint\b`, `\bruff\b`, ...), which
 * is fooled by SETUP commands that merely mention a gate tool's name as an
 * install target, download URL, or version argument:
 *
 *   pip3 install 'ruff==0.13.3'                                  → contains "ruff"
 *   curl -sL .../actionlint_1.7.7_linux_amd64.tar.gz | tar xz    → contains "actionlint"
 *   | tar xz -C /usr/local/bin actionlint                        → contains "actionlint"
 *   actionlint -version                                          → contains "actionlint"
 *
 * None of these are quality checks — they are environment plumbing that
 * precedes the real gate invocation later in the workflow (`actionlint .`,
 * `ruff check .`). This module is the single, pure, dependency-free
 * classifier for that distinction: no fs/network access, deterministic on
 * the input string alone.
 *
 * Integration point: src/governance/yaml-run.js's isGateCommand() is
 * INTENTIONALLY left untouched — it has a contract carve-out (see
 * test/yaml-run.test.js and test/analyze.test.js) where bare `npm install`
 * / `npm ci` are deliberately classified as gates ("project deps install
 * cleanly" is itself a prereq check). Wiring isSetupCommand() in as an
 * early-exclude there breaks that contract. Instead, src/analyze/normalize.js's
 * isNoise() — the STRICT stage-2 filter that runs after isGateCommand() and
 * unconditionally treats npm install/ci as noise regardless of stage 1's
 * permissiveness — calls isSetupCommand() as one more exclusion check. That
 * keeps the two-stage pipeline's existing contracts intact while closing
 * the gaps isNoise()'s hand-rolled patterns didn't cover (pip3, `-version`
 * single-dash probes, curl|tar pipelines, bare `|` continuation fragments).
 */

// Package-manager install invocations across ecosystems — never gates.
const PACKAGE_INSTALL_PATTERNS = [
  /^pip3?\s+install\b/,
  /^python3?\s+-m\s+pip\s+install\b/,
  /^npm\s+ci(\s|$)/,
  // `npm install`/`npm i` bare (no args) means "install project deps" and is
  // an intentional prereq-gate carve-out (see yaml-run.test.js). Only
  // installing something SPECIFIC (a package, `-g`, a flag) is setup.
  /^npm\s+(i|install)\s+\S/,
  /^yarn\s+(add|install)\b/,
  /^pnpm\s+(i|install|add)\b/,
  /^bun\s+(install|add)\b/,
  /^(sudo\s+)?apt(-get)?\s+install\b/,
  /^apk\s+add\b/,
  /^brew\s+install\b/,
  /^cargo\s+install\b/,
  /^go\s+install\b/,
  /^gem\s+install\b/,
  /^composer\s+(install|require)\b/,
  /^bundle\s+install\b/,
  /^poetry\s+(add|install)\b/,
  /^uv\s+(pip\s+install|add|sync)\b/,
  /^conda\s+install\b/,
  /^choco(latey)?\s+install\b/,
  /^winget\s+install\b/,
];

// Download / unpack plumbing: fetching a prebuilt binary then extracting it.
const DOWNLOAD_UNPACK_PATTERNS = [
  /^curl\b.*\|\s*(tar|gunzip|bash|sh|zsh)\b/,
  /^wget\b.*\|\s*(tar|gunzip|bash|sh|zsh)\b/,
  /^\|/,          // line-continuation fragment of a multi-line pipe (e.g. `| tar xz ...`)
  /^tar\s+x/,     // bare tar extract (xz/xzf/xf/...)
  /^unzip\s/,
  /^gunzip\s/,
];

// Pure version probes — `x --version`, `x -version`, `x version`. Deliberately
// excludes bare `-v` (ambiguous with verbose test flags like `pytest -v`).
const VERSION_PROBE_PATTERN = /^[\w./+-]+\s+(--version|-version|version)\s*(\|\|.*)?$/;

// cd / export / echo-only lines carry no check.
const NOOP_PATTERNS = [
  /^cd\s+\S+\s*$/,
  /^export\s+[A-Za-z_][A-Za-z0-9_]*=/,
  /^echo(\s|$)/,
];

/**
 * Returns true if `cmd` is environment setup/plumbing rather than a quality
 * gate. Pure function — no I/O, safe to call from any context.
 */
function isSetupCommand(cmd) {
  const trimmed = String(cmd || '').trim();
  if (!trimmed) return true;

  for (const re of PACKAGE_INSTALL_PATTERNS) {
    if (re.test(trimmed)) return true;
  }
  for (const re of DOWNLOAD_UNPACK_PATTERNS) {
    if (re.test(trimmed)) return true;
  }
  if (VERSION_PROBE_PATTERN.test(trimmed)) return true;
  for (const re of NOOP_PATTERNS) {
    if (re.test(trimmed)) return true;
  }

  return false;
}

module.exports = { isSetupCommand };
