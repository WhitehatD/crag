'use strict';

const assert = require('assert');
const fs = require('fs');
const path = require('path');
const os = require('os');
const { generateClaudeStub } = require('../src/compile/claude-stub');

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

function withTempDir(fn) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-claude-stub-test-'));
  const origLog = console.log;
  console.log = () => {};
  try { fn(dir); }
  finally {
    console.log = origLog;
    try { fs.rmSync(dir, { recursive: true, force: true }); } catch {}
  }
}

function sampleParsed() {
  return {
    name: 'test-project',
    description: 'A test project',
    stack: ['node'],
    runtimes: ['node'],
    commitConvention: 'conventional',
    commitTrailer: 'Co-Authored-By: Claude <noreply@anthropic.com>',
    security: '- No hardcoded secrets',
    gates: {
      code: {
        commands: [
          { cmd: 'npm test', classification: 'MANDATORY' },
          { cmd: 'npm run lint', classification: 'OPTIONAL' },
        ],
        path: null,
        condition: null,
      },
    },
  };
}

console.log('\n  claude-stub.js — import mode (AGENTS.md in the same run)');

test('agents-md in run → thin @AGENTS.md import (no full gates)', () => {
  withTempDir((dir) => {
    generateClaudeStub(dir, sampleParsed(), { agentsMdInRun: true });
    const content = fs.readFileSync(path.join(dir, 'CLAUDE.md'), 'utf-8');
    assert.ok(content.includes('@AGENTS.md'), 'stub must import AGENTS.md');
    assert.ok(!content.includes('npm test'), 'stub must NOT duplicate the gates');
    assert.ok(content.length < 400, 'stub should be small');
  });
});

test('import respects importRef override (--global absolute path)', () => {
  withTempDir((dir) => {
    generateClaudeStub(dir, sampleParsed(), {
      agentsMdInRun: true, importRef: '@~/.agents/AGENTS.md',
    });
    const content = fs.readFileSync(path.join(dir, 'CLAUDE.md'), 'utf-8');
    assert.ok(content.includes('@~/.agents/AGENTS.md'), 'should use the override import ref');
  });
});

console.log('\n  claude-stub.js — standalone mirror mode (no AGENTS.md in the run)');

test('no agents-md in run → self-contained mirror with full gates', () => {
  withTempDir((dir) => {
    generateClaudeStub(dir, sampleParsed(), { agentsMdInRun: false });
    const content = fs.readFileSync(path.join(dir, 'CLAUDE.md'), 'utf-8');
    assert.ok(content.includes('A test project'));
    assert.ok(content.includes('npm test'));
    assert.ok(content.includes('MIRROR of AGENTS.md'), 'mirror is labeled');
  });
});

test('mirror body matches the canonical AGENTS.md body (no drift)', () => {
  withTempDir((dir) => {
    const { buildAgentsMdBody } = require('../src/compile/agents-md');
    const parsed = sampleParsed();
    generateClaudeStub(dir, parsed, { agentsMdInRun: false });
    const mirror = fs.readFileSync(path.join(dir, 'CLAUDE.md'), 'utf-8');
    const body = buildAgentsMdBody(parsed);
    assert.ok(mirror.includes(body.trim().split('\n')[0]), 'mirror embeds the shared body');
    assert.ok(mirror.includes('## Quality Gates'), 'mirror has the canonical gates section');
  });
});
