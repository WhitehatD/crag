'use strict';

// Rules loader: watches a rules file, computes a byte-stable sha256 version,
// and produces the injectable rule blocks for both provider routes.
//
// CACHE-SAFETY (critical): the injected block must be byte-stable across
// requests so provider prefix-caching hits. We NEVER embed timestamps or
// per-request data in the block. The version is sha256 of the exact file bytes.

const fs = require('fs');
const crypto = require('crypto');

class RulesStore {
  constructor(rulesFile) {
    this.rulesFile = rulesFile;
    this.text = '';
    this.version = ''; // sha256 hex (full)
    this.versionShort = ''; // first 12 chars
    this._watcher = null;
    this._debounce = null;
    this.load();
  }

  load() {
    if (!this.rulesFile) {
      this.text = '';
      this.version = '';
      this.versionShort = '';
      return;
    }
    let bytes;
    try {
      bytes = fs.readFileSync(this.rulesFile);
    } catch (err) {
      // Missing file → empty rules, empty version. Non-fatal.
      this.text = '';
      this.version = '';
      this.versionShort = '';
      return;
    }
    this.text = bytes.toString('utf8');
    this.version = crypto.createHash('sha256').update(bytes).digest('hex');
    this.versionShort = this.version.slice(0, 12);
  }

  // Watch the file; reload with debounce on change. Returns this.
  watch(onChange) {
    if (!this.rulesFile) return this;
    try {
      this._watcher = fs.watch(this.rulesFile, () => {
        clearTimeout(this._debounce);
        this._debounce = setTimeout(() => {
          const prev = this.version;
          this.load();
          if (onChange && this.version !== prev) onChange(this);
        }, 150);
      });
      // Do not keep the process alive solely for the watcher.
      if (this._watcher.unref) this._watcher.unref();
    } catch {
      // fs.watch can throw on some platforms if the file vanishes; ignore.
    }
    return this;
  }

  close() {
    if (this._watcher) this._watcher.close();
    clearTimeout(this._debounce);
  }

  hasRules() {
    return this.text.length > 0;
  }

  // Anthropic /v1/messages: APPEND as the LAST system block, own
  // cache_control breakpoint. Fixed 2026-08-03 (enforcement-architecture.md
  // hard constraint 2: "append, never prepend" — a varying block at the
  // HEAD of the prompt invalidates every downstream cache hit; Claude
  // Code's own varying attribution header caused exactly this against
  // llama.cpp). The original system content keeps its position at the
  // front — and its own cache prefix stable — our block becomes the new
  // tail breakpoint. Handles string, array, and missing `system`.
  applyAnthropic(body) {
    if (!this.hasRules()) return body;
    const block = {
      type: 'text',
      text: this.text,
      cache_control: { type: 'ephemeral' },
    };
    let system = body.system;
    if (system === undefined || system === null) {
      body.system = [block];
    } else if (typeof system === 'string') {
      // Original prompt stays first (its cache prefix untouched); our
      // block is appended last with its own breakpoint.
      body.system = [{ type: 'text', text: system }, block];
    } else if (Array.isArray(system)) {
      body.system = [...system, block];
    } else {
      // Unknown shape — leave untouched but still append defensively.
      body.system = [system, block];
    }
    return body;
  }

  // OpenAI /v1/chat/completions: insert our system message AFTER any
  // existing leading system message(s) — preserving their position (and
  // cache prefix) at the very front — and BEFORE the first conversation
  // turn. Never appended at the true end of `messages`, which would land
  // after user/assistant turns and violate the system-message convention.
  applyOpenAI(body) {
    if (!this.hasRules()) return body;
    const msg = { role: 'system', content: this.text };
    if (!Array.isArray(body.messages)) {
      body.messages = [msg];
      return body;
    }
    let i = 0;
    // Guard against a malformed (null/undefined) messages entry: don't throw
    // mid-proxy on bad client input — stop scanning and let the entry pass
    // through untouched, same as HEAD's plain spread did (the upstream
    // provider can reject it with its own descriptive error).
    while (i < body.messages.length && body.messages[i] && body.messages[i].role === 'system') i++;
    body.messages = [...body.messages.slice(0, i), msg, ...body.messages.slice(i)];
    return body;
  }
}

module.exports = { RulesStore };
