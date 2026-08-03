'use strict';

// AGENTS.md-as-source — the fence model (docs/ARCHITECTURE.md).
//
// Acceptance classes covered here (operator's criteria):
//   1. fence safety: hand-edit inside a managed fence → writer REFUSES
//      (requires --force-fences); audit flags fence-tampered.
//   2. ambiguous fences (nested/unclosed/duplicated) → LOUD failure, never
//      guessed.
//   3. migration: legacy repo (governance.md + generated AGENTS.md +
//      .crag/governance.gen.md) → new fence-model AGENTS.md, NO TEXT LOST,
//      deprecation banner prepended, nothing deleted.
//   4. scaffold-fresh: analyze on a bare repo scaffolds title + human zone +
//      gates fence.
//   5. satellites-from-AGENTS.md: mirrors carry the AGENTS.md content
//      VERBATIM (byte-deterministic; human zone preserved).
//   6. --global from ~/.crag/AGENTS.md with a temp HOME.

const assert = require('assert');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { execSync } = require('child_process');

const CRAG_BIN = path.join(__dirname, '..', 'bin', 'crag.js');

function test(name, fn) {
  try {
    fn();
    console.log(`  \x1b[32m✓\x1b[0m ${name}`);
  } catch (err) {
    console.error(`  \x1b[31m✗\x1b[0m ${name}`);
    console.error(`    ${err.stack || err.message}`);
    process.exitCode = 1;
  }
}

function mkTmp(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}
function rimraf(dir) {
  try { fs.rmSync(dir, { recursive: true, force: true }); } catch { /* ignore */ }
}
function write(dir, rel, content) {
  const abs = path.join(dir, ...rel.split('/'));
  fs.mkdirSync(path.dirname(abs), { recursive: true });
  fs.writeFileSync(abs, content);
}
function crag(args, cwd, env = {}) {
  return execSync(`node "${CRAG_BIN}" ${args} 2>&1`, {
    cwd, encoding: 'utf-8', shell: true,
    env: { ...process.env, CRAG_NO_UPDATE_CHECK: '1', ...env },
  });
}
function cragFail(args, cwd, env = {}) {
  try {
    const out = crag(args, cwd, env);
    return { failed: false, out };
  } catch (err) {
    return { failed: true, out: (err.stdout || '') + (err.stderr || '') };
  }
}

console.log('\n  agents-source — AGENTS.md-as-source fence model');

// ── fences.js unit surface ──────────────────────────────────────────────

const { writeFence, readFence, verifyFence, locateFence, FenceError, bodyHash } = require('../src/governance/fences');

test('fences: writeFence embeds a body hash and readFence round-trips', () => {
  const doc = writeFence('# AGENTS.md\n\nhuman text\n', 'gates', '## Quality Gates\n\n### Test\n- npm test');
  assert.match(doc, /<!-- crag:gates:begin sha256:[0-9a-f]{12} -->/);
  assert.strictEqual(readFence(doc, 'gates'), '## Quality Gates\n\n### Test\n- npm test');
  assert.ok(doc.startsWith('# AGENTS.md\n\nhuman text'), 'human zone untouched');
});

test('fences: verifyFence detects a hand-edit (tampered) and a clean fence', () => {
  const doc = writeFence('# A\n', 'memory', '- rule one');
  assert.strictEqual(verifyFence(doc, 'memory').tampered, false);
  const tampered = doc.replace('- rule one', '- rule one EDITED');
  const v = verifyFence(tampered, 'memory');
  assert.strictEqual(v.tampered, true);
  assert.strictEqual(v.recordedHash, bodyHash('- rule one'));
});

test('fences: unclosed fence fails LOUDLY', () => {
  assert.throws(
    () => locateFence('# A\n<!-- crag:gates:begin -->\nx\n', 'gates'),
    (e) => e instanceof FenceError && e.code === 'fence-unclosed'
  );
});

test('fences: duplicated fence fails LOUDLY', () => {
  const doc = writeFence(writeFence('# A\n', 'gates', 'x'), 'memory', 'y') +
    '\n<!-- crag:gates:begin -->\nz\n<!-- crag:gates:end -->\n';
  assert.throws(
    () => locateFence(doc, 'gates'),
    (e) => e instanceof FenceError && e.code === 'fence-duplicated'
  );
});

test('fences: orphan end + inverted markers fail LOUDLY', () => {
  assert.throws(
    () => locateFence('x\n<!-- crag:gates:end -->\n', 'gates'),
    (e) => e instanceof FenceError && e.code === 'fence-orphan-end'
  );
  assert.throws(
    () => locateFence('<!-- crag:gates:end -->\n<!-- crag:gates:begin -->\n', 'gates'),
    (e) => e instanceof FenceError && e.code === 'fence-inverted'
  );
});

// ── scaffold-fresh ──────────────────────────────────────────────────────

test('scaffold-fresh: analyze on a bare repo writes AGENTS.md (human zone + gates fence)', () => {
  const dir = mkTmp('crag-agsrc-fresh-');
  try {
    write(dir, 'package.json', JSON.stringify({ name: 'freshy', scripts: { test: 'node t.js' } }));
    crag('analyze', dir);
    const agents = fs.readFileSync(path.join(dir, 'AGENTS.md'), 'utf-8');
    assert.match(agents, /^# AGENTS\.md/m);
    assert.match(agents, /## Project: freshy/);
    assert.match(agents, /<!-- crag:gates:begin sha256:[0-9a-f]{12} -->/);
    assert.match(agents, /<!-- crag:gates:end -->/);
    assert.match(agents, /- node t\.js/);
    // gates fence round-trips through the parser
    const { parseGovernance } = require('../src/governance/parse');
    const parsed = parseGovernance(agents);
    assert.strictEqual(parsed.name, 'freshy');
    assert.ok(Object.keys(parsed.gates).length > 0, 'gates parse from the fence');
  } finally { rimraf(dir); }
});

// ── fence safety: tamper → refuse; --force-fences → overwrite ───────────

test('fence safety: hand-edit inside gates fence → analyze refuses; --force-fences recovers; audit flags', () => {
  const dir = mkTmp('crag-agsrc-tamper-');
  try {
    write(dir, 'package.json', JSON.stringify({ name: 'tamperer', scripts: { test: 'node t.js' } }));
    crag('analyze', dir);
    const agentsPath = path.join(dir, 'AGENTS.md');
    const orig = fs.readFileSync(agentsPath, 'utf-8');
    fs.writeFileSync(agentsPath, orig.replace('- node t.js', '- node EVIL.js'));

    // analyze must refuse and print a precise diff
    const out = crag('analyze', dir);
    assert.match(out, /hand-edited/i, 'refusal names the hand-edit');
    assert.match(out, /node EVIL\.js/, 'diff shows the edit that would be lost');
    assert.match(out, /--force-fences/, 'refusal points at the explicit override');
    assert.match(fs.readFileSync(agentsPath, 'utf-8'), /node EVIL\.js/, 'the hand-edit survived (not overwritten)');

    // audit flags fence-tampered
    const auditOut = cragFail('audit --json', dir).out;
    const parsed = JSON.parse(auditOut.trim());
    assert.ok(parsed.fenceErrors.some((f) => f.code === 'fence-tampered' && f.kind === 'gates'));

    // --force-fences discards the edit explicitly
    crag('analyze --force-fences', dir);
    const fixed = fs.readFileSync(agentsPath, 'utf-8');
    assert.match(fixed, /- node t\.js/);
    assert.ok(!fixed.includes('node EVIL.js'));
  } finally { rimraf(dir); }
});

// ── ambiguous fence → loud failure in audit ─────────────────────────────

test('ambiguous fence: duplicated gates fence → audit reports a counted fence error', () => {
  const dir = mkTmp('crag-agsrc-ambig-');
  try {
    write(dir, 'package.json', JSON.stringify({ name: 'ambig', scripts: { test: 'node t.js' } }));
    crag('analyze', dir);
    fs.appendFileSync(path.join(dir, 'AGENTS.md'),
      '\n<!-- crag:gates:begin -->\ndup\n<!-- crag:gates:end -->\n');
    const res = cragFail('audit --json', dir);
    const parsed = JSON.parse(res.out.trim());
    assert.ok(parsed.fenceErrors.some((f) => f.code === 'fence-duplicated'));
    assert.ok(parsed.summary.total >= 1, 'malformed fence counts as an issue');
  } finally { rimraf(dir); }
});

// ── migration ───────────────────────────────────────────────────────────

test('migrate: legacy repo → fence-model AGENTS.md, no text lost, banner prepended, nothing deleted', () => {
  const dir = mkTmp('crag-agsrc-migrate-');
  try {
    write(dir, '.claude/governance.md', [
      '# Governance — legacy-proj',
      '',
      '## Identity',
      '- Project: legacy-proj',
      '- Description: A legacy demo',
      '',
      '## Gates (run in order, stop on failure)',
      '### Test',
      '- npm test',
      '',
      '## Security',
      '- PRIVATE REPO: contains real IPs',
      '',
      '## Anti-Patterns',
      '- Do not hardcode paths',
      '',
      'A loose operator note outside any recognizable placement.',
      '',
    ].join('\n'));
    write(dir, 'AGENTS.md', '<!-- crag:auto-start -->\n# AGENTS.md\n\n> Generated from governance.md by [crag](https://crag.sh).\n<!-- crag:auto-end -->\n');
    write(dir, '.crag/governance.gen.md',
      '<!-- GENERATED by `crag distill` on 2026-07-01T00:00:00Z -->\n\n## Distilled Principles\n\n- Never kill the proxy. <!-- principle:29 confidence:0.90 scope:project adopted:2026-07-17 -->\n');

    const out = crag('migrate', dir);
    assert.match(out, /wrote AGENTS\.md/);
    assert.match(out, /deprecation banner prepended/);

    const agents = fs.readFileSync(path.join(dir, 'AGENTS.md'), 'utf-8');
    // human-relevant content is the human zone
    assert.match(agents, /## Project: legacy-proj/);
    assert.match(agents, /A legacy demo/);
    assert.match(agents, /PRIVATE REPO: contains real IPs/);
    assert.match(agents, /Do not hardcode paths/);
    // no text lost — the loose note survives verbatim
    assert.match(agents, /A loose operator note outside any recognizable placement\./);
    // gates → gates fence
    assert.match(agents, /<!-- crag:gates:begin sha256:[0-9a-f]{12} -->[\s\S]*- npm test[\s\S]*<!-- crag:gates:end -->/);
    // principles → memory fence, annotations intact
    assert.match(agents, /<!-- crag:memory:begin sha256:[0-9a-f]{12} -->[\s\S]*principle:29 confidence:0\.90[\s\S]*<!-- crag:memory:end -->/);
    // the old generated wrapper is gone
    assert.ok(!agents.includes('crag:auto-start'));

    // governance.md kept, banner prepended
    const gov = fs.readFileSync(path.join(dir, '.claude', 'governance.md'), 'utf-8');
    assert.ok(gov.startsWith('<!-- DEPRECATED by `crag migrate`'));
    assert.match(gov, /# Governance — legacy-proj/, 'original content intact under the banner');
    // .gen left in place
    assert.ok(fs.existsSync(path.join(dir, '.crag', 'governance.gen.md')));
  } finally { rimraf(dir); }
});

test('migrate: refuses a hand-authored AGENTS.md; refuses re-migration', () => {
  const dir = mkTmp('crag-agsrc-migrate2-');
  try {
    write(dir, '.claude/governance.md', '# Governance — x\n## Identity\n- Project: x\n## Gates\n### Test\n- npm test\n');
    write(dir, 'AGENTS.md', '# My hand-written AGENTS.md\n\nPrecious human text.\n');
    const r1 = cragFail('migrate', dir);
    assert.strictEqual(r1.failed, true, 'must exit non-zero');
    assert.match(r1.out, /hand-authored/);
    assert.match(fs.readFileSync(path.join(dir, 'AGENTS.md'), 'utf-8'), /Precious human text/);

    // fence-model AGENTS.md → already migrated
    fs.writeFileSync(path.join(dir, 'AGENTS.md'),
      writeFence('# AGENTS.md\n\n## Project: x\n', 'gates', '## Quality Gates\n\n### Test\n- npm test'));
    const r2 = cragFail('migrate', dir);
    assert.strictEqual(r2.failed, true);
    assert.match(r2.out, /already on the fence model/);
  } finally { rimraf(dir); }
});

// ── satellites derive from AGENTS.md ────────────────────────────────────

test('satellites: mirror carries AGENTS.md content verbatim and is byte-deterministic', () => {
  // 2026-08-03: satellite.js (and the .goose-detection + --refresh it needed)
  // is gone — 'claude' is the one satellite left, and its standalone
  // (agents-md NOT in the same run) mode is now the only mirror-mode path.
  const dir = mkTmp('crag-agsrc-sat-');
  try {
    write(dir, 'package.json', JSON.stringify({ name: 'satproj', scripts: { test: 'node t.js' } }));
    crag('analyze', dir);
    // add human-zone text that ONLY exists in AGENTS.md (no parsed field carries it)
    const agentsPath = path.join(dir, 'AGENTS.md');
    fs.writeFileSync(agentsPath,
      fs.readFileSync(agentsPath, 'utf-8').replace('## Coding Standards',
        '## Sacred Human Ritual\n\n- Only deploy on a waxing moon\n\n## Coding Standards'));

    // --target claude alone (no agents-md in this run) → mirror mode.
    crag('compile --target claude', dir);
    const claudeMirror = fs.readFileSync(path.join(dir, 'CLAUDE.md'), 'utf-8');
    assert.match(claudeMirror, /GENERATED MIRROR of AGENTS\.md/);
    assert.match(claudeMirror, /Only deploy on a waxing moon/, 'human zone reached the mirror verbatim');

    // byte-determinism: recompile the same standalone target → identical bytes
    crag('compile --target claude', dir);
    const claudeMirror2 = fs.readFileSync(path.join(dir, 'CLAUDE.md'), 'utf-8');
    assert.strictEqual(claudeMirror2, claudeMirror, 'mirror must be byte-deterministic from AGENTS.md');

    // bare `crag compile` (agents-md IS in the run) → CLAUDE.md flips back to
    // a thin @AGENTS.md import stub instead.
    crag('compile', dir);
    const claudeStub = fs.readFileSync(path.join(dir, 'CLAUDE.md'), 'utf-8');
    assert.match(claudeStub, /@AGENTS\.md/);
    assert.doesNotMatch(claudeStub, /Only deploy on a waxing moon/, 'import stub must not duplicate the gates');

    const agentsAfter = fs.readFileSync(agentsPath, 'utf-8');
    assert.match(agentsAfter, /Sacred Human Ritual/, 'compile never touches the human zone');
  } finally { rimraf(dir); }
});

test('satellites: CI workflow gates come from the AGENTS.md gates fence', () => {
  const dir = mkTmp('crag-agsrc-ci-');
  try {
    write(dir, 'package.json', JSON.stringify({ name: 'ciproj', scripts: { test: 'node t.js' } }));
    crag('analyze', dir);
    crag('compile --target github', dir);
    const wf = fs.readFileSync(path.join(dir, '.github', 'workflows', 'gates.yml'), 'utf-8');
    assert.match(wf, /node t\.js/, 'gate command from the fence reached the workflow');
  } finally { rimraf(dir); }
});

// ── --global from ~/.crag/AGENTS.md (temp HOME) ─────────────────────────

test('compile --global: renders ~/.agents/AGENTS.md from ~/.crag/AGENTS.md (temp HOME)', () => {
  const home = mkTmp('crag-agsrc-home-');
  try {
    write(home, '.crag/AGENTS.md', [
      '# AGENTS.md',
      '',
      '## Project: machine-global-test',
      '',
      '## Security',
      '- Never force-push main',
      '',
      '<!-- crag:gates:begin -->',
      '## Quality Gates',
      '',
      '### Universal',
      '- git diff --check',
      '<!-- crag:gates:end -->',
      '',
    ].join('\n'));

    const out = crag('compile --global', home, { HOME: home, USERPROFILE: home });
    assert.match(out, /~\/\.crag\/AGENTS\.md/);

    const rendered = fs.readFileSync(path.join(home, '.agents', 'AGENTS.md'), 'utf-8');
    assert.match(rendered, /Generated by \[crag\].*from ~\/\.crag\/AGENTS\.md/);
    assert.match(rendered, /Never force-push main/);
    assert.match(rendered, /specificity wins locally/i, 'precedence comment present');

    // ~/.claude/CLAUDE.md import stub points at the machine-global canonical
    const claude = fs.readFileSync(path.join(home, '.claude', 'CLAUDE.md'), 'utf-8');
    assert.match(claude, /@.*[\\/]\.agents[\\/]AGENTS\.md/);

    // never-overwrite-unmarked: a hand-authored ~/.agents/AGENTS.md is skipped
    fs.writeFileSync(path.join(home, '.agents', 'AGENTS.md'), '# hand-authored global\n');
    const out2 = crag('compile --global', home, { HOME: home, USERPROFILE: home });
    assert.match(out2, /hand-authored, not crag-managed — skipped/);
    assert.strictEqual(fs.readFileSync(path.join(home, '.agents', 'AGENTS.md'), 'utf-8'), '# hand-authored global\n');
  } finally { rimraf(home); }
});

// ── inlineGlobal opt-in ─────────────────────────────────────────────────

test('inlineGlobal: .crag/config.json flag inlines ~/.crag/AGENTS.md human zone into a crag:global fence', () => {
  // 2026-08-03: .crag/config.json is no longer seeded by `crag compile`
  // (harness-detection persistence, src/compile/detect.js, is gone) — this
  // flag is now purely a hand-authored, explicit opt-in. Write it directly.
  const home = mkTmp('crag-agsrc-ghome-');
  const dir = mkTmp('crag-agsrc-gproj-');
  try {
    write(home, '.crag/AGENTS.md', '# AGENTS.md\n\n## Universal Rules\n- Never rm -rf /\n\n<!-- crag:gates:begin -->\n## Quality Gates\n\n### U\n- true\n<!-- crag:gates:end -->\n');
    write(dir, 'package.json', JSON.stringify({ name: 'gproj', scripts: { test: 'node t.js' } }));
    crag('analyze', dir, { HOME: home, USERPROFILE: home });
    const cfgPath = path.join(dir, '.crag', 'config.json');
    fs.mkdirSync(path.dirname(cfgPath), { recursive: true });
    fs.writeFileSync(cfgPath, JSON.stringify({ inlineGlobal: true }, null, 2));

    crag('compile', dir, { HOME: home, USERPROFILE: home });
    const agents = fs.readFileSync(path.join(dir, 'AGENTS.md'), 'utf-8');
    assert.match(agents, /<!-- crag:global:begin sha256:[0-9a-f]{12} -->/);
    assert.match(agents, /Never rm -rf \//, 'global human rule inlined');
    assert.ok(!readFence(agents, 'global').includes('## Quality Gates'),
      'global source gates fence is NOT inlined (gates stay single-sourced)');
    assert.match(agents, /specificity wins locally/i);
  } finally { rimraf(home); rimraf(dir); }
});
