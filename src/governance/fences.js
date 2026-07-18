'use strict';

/**
 * fences.js — managed machine-content fences inside a human-owned AGENTS.md.
 *
 * The AGENTS.md-as-source model (docs/ARCHITECTURE.md): AGENTS.md is BOTH the
 * single human-edited source AND the canonical artifact. Human free text is
 * SACRED — compile/analyze/distill may never rewrite, reflow, or reorder it.
 * Machine-owned content lives ONLY inside two additive managed fences:
 *
 *   <!-- crag:gates:begin -->  … quality gates (crag analyze)  … <!-- crag:gates:end -->
 *   <!-- crag:memory:begin --> … distilled principles (distill)… <!-- crag:memory:end -->
 *
 * This module is the single chokepoint that reads, replaces, and validates
 * those fences. It NEVER touches a byte outside a fence. Its guiding law is
 * crag #3615: never silently lose human content. Every ambiguous state
 * (nested / unclosed / duplicated fence) FAILS LOUDLY with an actionable
 * message rather than guessing.
 *
 * Pure string logic. No fs, no network — callers own I/O.
 */

const FENCE_KINDS = ['gates', 'memory'];

function beginMarker(kind) { return `<!-- crag:${kind}:begin -->`; }
function endMarker(kind) { return `<!-- crag:${kind}:end -->`; }

/**
 * A precise structured error the CLI can render with an actionable message.
 * `.code` lets callers branch (e.g. compile refuses, audit reports).
 */
class FenceError extends Error {
  constructor(message, code) {
    super(message);
    this.name = 'FenceError';
    this.code = code || 'fence-ambiguous';
  }
}

/**
 * Locate every begin/end marker for a kind, in order, and validate structure.
 * Returns { begin, end, inner } spans (character offsets), or throws FenceError
 * on any ambiguity. A kind that is entirely absent returns null (not an error —
 * fences are additive).
 *
 * Ambiguity classes (all fail LOUDLY, never guessed):
 *   - end marker with no preceding begin
 *   - begin marker with no following end (unclosed)
 *   - a second begin before the first end (nested / duplicated)
 *   - more than one complete fence of the same kind (duplicated)
 */
function locateFence(content, kind) {
  const begin = beginMarker(kind);
  const end = endMarker(kind);

  const begins = allIndexes(content, begin);
  const ends = allIndexes(content, end);

  if (begins.length === 0 && ends.length === 0) return null;

  if (begins.length === 0 && ends.length > 0) {
    throw new FenceError(
      `AGENTS.md has a \`${end}\` marker with no matching \`${begin}\`.\n` +
      `  A managed ${kind} fence is malformed. Fix the markers by hand, then re-run.`,
      'fence-orphan-end'
    );
  }
  if (begins.length > 0 && ends.length === 0) {
    throw new FenceError(
      `AGENTS.md has an unclosed \`${begin}\` fence (no \`${end}\`).\n` +
      `  Close the ${kind} fence by hand, then re-run.`,
      'fence-unclosed'
    );
  }
  if (begins.length > 1 || ends.length > 1) {
    throw new FenceError(
      `AGENTS.md has ${begins.length} \`${begin}\` and ${ends.length} \`${end}\` markers ` +
      `— a managed ${kind} fence must appear exactly once.\n` +
      `  Duplicated/nested fences are ambiguous; consolidate them by hand, then re-run.`,
      'fence-duplicated'
    );
  }

  const bIdx = begins[0];
  const eIdx = ends[0];
  if (eIdx < bIdx) {
    throw new FenceError(
      `AGENTS.md has a \`${end}\` before its \`${begin}\` — the ${kind} fence is inverted.\n` +
      `  Fix the marker order by hand, then re-run.`,
      'fence-inverted'
    );
  }

  return {
    beginStart: bIdx,
    beginEnd: bIdx + begin.length,
    endStart: eIdx,
    endEnd: eIdx + end.length,
    innerStart: bIdx + begin.length,
    innerEnd: eIdx,
  };
}

function allIndexes(hay, needle) {
  const out = [];
  let i = hay.indexOf(needle);
  while (i !== -1) {
    out.push(i);
    i = hay.indexOf(needle, i + needle.length);
  }
  return out;
}

/**
 * Extract the current inner body of a fence (text between the markers, trimmed
 * of the immediately-surrounding newlines). Returns null when the fence is
 * absent. Throws FenceError on ambiguity (via locateFence).
 */
function readFence(content, kind) {
  const span = locateFence(content, kind);
  if (!span) return null;
  return content.slice(span.innerStart, span.innerEnd).replace(/^\n+/, '').replace(/\n+$/, '');
}

/**
 * Replace (or insert) a fence body. Returns the full new document string.
 *
 * - If the fence exists, its inner body is swapped for `body` verbatim.
 *   Bytes outside the fence are untouched.
 * - If the fence is absent, a fresh fence is APPENDED at the end of the doc
 *   (fences are additive sections), separated by a blank line.
 * - Ambiguous existing fences throw FenceError (never silently rewritten).
 *
 * The rendered fence is always:
 *   <!-- crag:KIND:begin -->\n<body>\n<!-- crag:KIND:end -->
 */
function writeFence(content, kind, body) {
  const begin = beginMarker(kind);
  const end = endMarker(kind);
  const block = `${begin}\n${body}\n${end}`;

  const span = locateFence(content, kind);
  if (span) {
    return content.slice(0, span.beginStart) + block + content.slice(span.endEnd);
  }
  // Append as a new additive section.
  const base = content.replace(/\s+$/, '');
  return `${base}\n\n${block}\n`;
}

/**
 * Compare the machine-owned body crag WOULD render against what is currently
 * inside the fence. Used by audit (drift = fence tampered / out of date) and
 * by compile's refuse-to-overwrite safety.
 *
 * Returns { present, drifted, current, expected }.
 * `drifted` is true when the fence exists but its content differs from the
 * freshly-rendered `expected` body (a hand-edit inside the fence, OR a stale
 * fence). Absent fence → present:false, drifted:false.
 */
function fenceDrift(content, kind, expectedBody) {
  const current = readFence(content, kind);
  if (current === null) return { present: false, drifted: false, current: null, expected: expectedBody };
  const norm = (s) => String(s).replace(/\r\n/g, '\n').replace(/\s+$/gm, '').trim();
  return {
    present: true,
    drifted: norm(current) !== norm(expectedBody),
    current,
    expected: expectedBody,
  };
}

module.exports = {
  FENCE_KINDS,
  FenceError,
  beginMarker,
  endMarker,
  locateFence,
  readFence,
  writeFence,
  fenceDrift,
};
