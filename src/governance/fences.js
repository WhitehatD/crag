'use strict';

/**
 * fences.js — managed machine-content fences inside a human-owned AGENTS.md.
 *
 * The AGENTS.md-as-source model (docs/ARCHITECTURE.md): AGENTS.md is BOTH the
 * single human-edited source AND the canonical artifact. Human free text is
 * SACRED — compile/analyze/distill may never rewrite, reflow, or reorder it.
 * Machine-owned content lives ONLY inside additive managed fences:
 *
 *   <!-- crag:gates:begin sha256:xxxx -->  … quality gates (crag analyze) …  <!-- crag:gates:end -->
 *   <!-- crag:memory:begin sha256:xxxx --> … distilled principles (distill) … <!-- crag:memory:end -->
 *   <!-- crag:global:begin sha256:xxxx --> … inlined ~/.crag/AGENTS.md rules … <!-- crag:global:end -->
 *
 * The begin marker carries a sha256 prefix of the fence BODY as last written
 * by crag. That makes hand-edits inside a fence detectable WITHOUT any
 * sidecar state: hash(current body) ≠ recorded hash → the fence was tampered.
 * Writers (analyze/distill/compile) REFUSE to overwrite a tampered fence
 * unless forced — the hand-edit is promoted to the human zone or discarded
 * EXPLICITLY, never silently lost (crag #3615).
 *
 * Every ambiguous state (nested / unclosed / duplicated fence) FAILS LOUDLY
 * with an actionable message rather than guessing.
 *
 * Pure string logic. No fs, no network — callers own I/O.
 */

const crypto = require('crypto');

const FENCE_KINDS = ['gates', 'memory', 'global'];

const HASH_LEN = 12;

function bodyHash(body) {
  const norm = String(body).replace(/\r\n/g, '\n').replace(/\s+$/gm, '').trim();
  return crypto.createHash('sha256').update(norm, 'utf-8').digest('hex').slice(0, HASH_LEN);
}

function beginMarker(kind, hash) {
  return hash
    ? `<!-- crag:${kind}:begin sha256:${hash} -->`
    : `<!-- crag:${kind}:begin -->`;
}
function endMarker(kind) { return `<!-- crag:${kind}:end -->`; }

function beginRegex(kind) {
  // Matches the begin marker with or without an embedded hash.
  return new RegExp(`<!-- crag:${kind}:begin(?: sha256:([0-9a-f]{${HASH_LEN}}))? -->`, 'g');
}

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
 * Locate the begin/end markers for a kind and validate structure.
 * Returns { beginStart, beginEnd, endStart, endEnd, innerStart, innerEnd,
 * recordedHash } (offsets into `content`), or null when the fence is entirely
 * absent (not an error — fences are additive). Throws FenceError on ambiguity.
 *
 * Ambiguity classes (all fail LOUDLY, never guessed):
 *   - end marker with no preceding begin
 *   - begin marker with no following end (unclosed)
 *   - duplicated begin or end markers (nested / repeated fences)
 *   - end before begin (inverted)
 */
function locateFence(content, kind) {
  const end = endMarker(kind);

  const begins = [];
  const re = beginRegex(kind);
  let m;
  while ((m = re.exec(content)) !== null) {
    begins.push({ index: m.index, length: m[0].length, hash: m[1] || null });
  }
  const ends = allIndexes(content, end);

  if (begins.length === 0 && ends.length === 0) return null;

  const beginPlain = `<!-- crag:${kind}:begin -->`;
  if (begins.length === 0 && ends.length > 0) {
    throw new FenceError(
      `AGENTS.md has a \`${end}\` marker with no matching \`${beginPlain}\`.\n` +
      `  A managed ${kind} fence is malformed. Fix the markers by hand, then re-run.`,
      'fence-orphan-end'
    );
  }
  if (begins.length > 0 && ends.length === 0) {
    throw new FenceError(
      `AGENTS.md has an unclosed \`${beginPlain}\` fence (no \`${end}\`).\n` +
      `  Close the ${kind} fence by hand, then re-run.`,
      'fence-unclosed'
    );
  }
  if (begins.length > 1 || ends.length > 1) {
    throw new FenceError(
      `AGENTS.md has ${begins.length} \`${beginPlain}\` and ${ends.length} \`${end}\` markers ` +
      `— a managed ${kind} fence must appear exactly once.\n` +
      `  Duplicated/nested fences are ambiguous; consolidate them by hand, then re-run.`,
      'fence-duplicated'
    );
  }

  const b = begins[0];
  const eIdx = ends[0];
  if (eIdx < b.index) {
    throw new FenceError(
      `AGENTS.md has a \`${end}\` before its \`${beginPlain}\` — the ${kind} fence is inverted.\n` +
      `  Fix the marker order by hand, then re-run.`,
      'fence-inverted'
    );
  }

  return {
    beginStart: b.index,
    beginEnd: b.index + b.length,
    endStart: eIdx,
    endEnd: eIdx + end.length,
    innerStart: b.index + b.length,
    innerEnd: eIdx,
    recordedHash: b.hash,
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
 * Tamper check for a managed fence:
 *   { present, recordedHash, currentHash, tampered, body }
 *
 * `tampered` is true ONLY when the begin marker carries a recorded hash AND
 * the current body no longer matches it — i.e. someone hand-edited INSIDE the
 * fence after crag last wrote it. A fence with no recorded hash (hand-created,
 * or written by an older crag) cannot be verified and reports tampered:false
 * with recordedHash:null — writers treat that as ordinary refreshable content.
 * Throws FenceError on ambiguous fences.
 */
function verifyFence(content, kind) {
  const span = locateFence(content, kind);
  if (!span) return { present: false, recordedHash: null, currentHash: null, tampered: false, body: null };
  const body = content.slice(span.innerStart, span.innerEnd).replace(/^\n+/, '').replace(/\n+$/, '');
  const currentHash = bodyHash(body);
  const tampered = span.recordedHash !== null && span.recordedHash !== currentHash;
  return { present: true, recordedHash: span.recordedHash, currentHash, tampered, body };
}

/**
 * Replace (or insert) a fence body. Returns the full new document string.
 *
 * - If the fence exists, its inner body AND begin-marker hash are swapped.
 *   Bytes outside the fence are untouched.
 * - If the fence is absent, a fresh fence is APPENDED at the end of the doc
 *   (fences are additive sections), separated by a blank line.
 * - Ambiguous existing fences throw FenceError (never silently rewritten).
 * - This function does NOT check tamper — callers decide the refuse/force
 *   policy via verifyFence() BEFORE writing.
 */
function writeFence(content, kind, body) {
  const begin = beginMarker(kind, bodyHash(body));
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
 * inside the fence. Used by audit (drift = fence out of date) and by the
 * writers' "anything to do?" check.
 *
 * Returns { present, drifted, current, expected }.
 * Absent fence → present:false, drifted:false.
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

/**
 * A minimal, dependency-free line diff between the current (hand-edited) fence
 * body and the incoming machine body — the "precise diff" a refusal message
 * shows so the operator can promote the edit to the human zone or discard it
 * knowingly. Lines only in `current` are prefixed `+ your edit`, lines only in
 * `incoming` are prefixed `- would write`.
 */
function diffFenceBodies(current, incoming) {
  const cur = String(current || '').split('\n').map((l) => l.trimEnd());
  const inc = String(incoming || '').split('\n').map((l) => l.trimEnd());
  const curSet = new Set(cur.filter((l) => l.trim() !== ''));
  const incSet = new Set(inc.filter((l) => l.trim() !== ''));
  const out = [];
  for (const l of cur) {
    if (l.trim() !== '' && !incSet.has(l)) out.push(`      + ${l}   (your edit — would be LOST)`);
  }
  for (const l of inc) {
    if (l.trim() !== '' && !curSet.has(l)) out.push(`      - ${l}   (crag would write)`);
  }
  return out.join('\n');
}

module.exports = {
  FENCE_KINDS,
  FenceError,
  bodyHash,
  beginMarker,
  endMarker,
  locateFence,
  readFence,
  verifyFence,
  writeFence,
  fenceDrift,
  diffFenceBodies,
};
