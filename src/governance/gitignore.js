'use strict';

/**
 * gitignore.js — idempotent managed-block writer for a project's
 * .gitignore, keyed on `# crag:managed:begin` / `# crag:managed:end`
 * markers (same "managed block" idea as the AGENTS.md fences, but plain —
 * no hash needed since these are just gitignore patterns, not prose).
 *
 * Used by `crag distill` to ensure .crag/AGENTS.local.md (the Gate's
 * fs-watched, machine-local memory file) is never accidentally committed —
 * without ever duplicating the entry or clobbering the rest of the file.
 */

const fs = require('fs');
const path = require('path');
const { atomicWrite } = require('../compile/atomic-write');

const BEGIN = '# crag:managed:begin';
const END = '# crag:managed:end';

/**
 * Idempotently ensure `entries` (gitignore patterns) are present inside the
 * managed block of <cwd>/.gitignore. Creates the block (and the file) if
 * missing. Never duplicates an entry already in the block. Preserves every
 * other byte of the file untouched — including a pre-existing managed block
 * that already carries entries from other crag commands.
 *
 * Returns { changed, path }.
 */
function ensureGitignoreEntries(cwd, entries) {
  const gitignorePath = path.join(cwd, '.gitignore');
  const existing = fs.existsSync(gitignorePath) ? fs.readFileSync(gitignorePath, 'utf-8') : '';

  const beginIdx = existing.indexOf(BEGIN);
  const endIdx = existing.indexOf(END);
  const hasBlock = beginIdx !== -1 && endIdx !== -1 && endIdx > beginIdx;

  let before = existing;
  let after = '';
  let blockEntries = [];

  if (hasBlock) {
    before = existing.slice(0, beginIdx);
    // The block we (re)emit always ends with its own trailing "\n" after
    // END — strip exactly one leading newline from `after` so we don't
    // double it up on every re-run (the other bytes of `after` are kept
    // verbatim, including any further blank lines the user added).
    after = existing.slice(endIdx + END.length).replace(/^\n/, '');
    const blockBody = existing.slice(beginIdx + BEGIN.length, endIdx);
    blockEntries = blockBody.split('\n').map((l) => l.trim()).filter(Boolean);
  }

  const merged = [...new Set([...blockEntries, ...entries])];
  const block = `${BEGIN}\n${merged.map((e) => `${e}\n`).join('')}${END}\n`;

  let next;
  if (hasBlock) {
    next = `${before}${block}${after}`;
  } else {
    const needsSep = before.length > 0 && !before.endsWith('\n');
    const sep = needsSep ? '\n' : '';
    next = `${before}${sep}${block}`;
  }

  if (next === existing) {
    return { changed: false, path: gitignorePath };
  }
  atomicWrite(gitignorePath, next);
  return { changed: true, path: gitignorePath };
}

module.exports = { ensureGitignoreEntries, GITIGNORE_MANAGED_BEGIN: BEGIN, GITIGNORE_MANAGED_END: END };
