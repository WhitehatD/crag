'use strict';

const fs = require('fs');
const path = require('path');
const { atomicWrite } = require('./atomic-write');

/**
 * Emit AGENTS.md.
 *
 * AGENTS.md-as-source model (docs/ARCHITECTURE.md): when AGENTS.md already
 * exists as a human-owned source (it has a human zone and managed fences, NOT
 * the legacy whole-file `crag:auto-start` fence), compile does NOT re-render it
 * from governance — the file IS the source. It only refreshes the managed
 * gates/memory fences in place, leaving every human byte untouched. A tampered
 * fence is refused unless `opts.forceFences` is set (the caller surfaces the
 * refusal). A repo with no AGENTS.md, or a legacy whole-file-generated one, is
 * (re)scaffolded from parsed governance so `--target agents-md` still yields a
 * working file.
 *
 * @param opts.forceFences  overwrite a hand-edited (drifted) managed fence
 * @returns { path, action } action ∈ 'refresh'|'scaffold'|'refuse'|'unchanged'
 */
function generateAgentsMd(cwd, parsed, opts = {}) {
  const outPath = path.join(cwd, 'AGENTS.md');
  const { scaffoldAgentsMd } = require('../governance/agents-source');
  const { locateFence, FenceError } = require('../governance/fences');

  const existing = fs.existsSync(outPath) ? fs.readFileSync(outPath, 'utf-8') : null;

  // Legacy whole-file generated AGENTS.md (the old `crag:auto-start` fence
  // wrapping the entire document) is machine-only — safe to replace with a
  // fresh scaffold. A hand-owned source has NO such whole-file fence.
  const isLegacyWholeFile = existing !== null
    && existing.includes('<!-- crag:auto-start -->')
    && !existing.includes('<!-- crag:gates:begin');

  if (existing === null || isLegacyWholeFile) {
    const content = scaffoldAgentsMd(parsed);
    atomicWrite(outPath, content);
    console.log(`  \x1b[32m✓\x1b[0m ${path.relative(cwd, outPath)} \x1b[2m(scaffolded)\x1b[0m`);
    return { path: outPath, action: 'scaffold' };
  }

  // AGENTS.md already exists as the human-owned SOURCE. It IS the canonical
  // artifact — its human zone and managed fences are owned by the human,
  // `crag analyze` (gates fence), and `crag distill` (memory fence). `compile`
  // derives SATELLITES from it and must not rewrite the source. Its only
  // integrity job here is to VALIDATE the fences round-trip cleanly (loud
  // failure on ambiguous fences), then leave every byte in place.
  try {
    locateFence(existing, 'gates');   // throws FenceError on nested/unclosed/dup
    locateFence(existing, 'memory');
  } catch (err) {
    if (err instanceof FenceError) {
      console.error(`  \x1b[31m✗\x1b[0m ${path.relative(cwd, outPath)} — ${err.message.split('\n')[0]}`);
      return { path: outPath, action: 'refuse', error: err };
    }
    throw err;
  }
  console.log(`  \x1b[90m○\x1b[0m ${path.relative(cwd, outPath)} \x1b[2m(source — left in place)\x1b[0m`);
  return { path: outPath, action: 'unchanged' };
}

module.exports = { generateAgentsMd };
