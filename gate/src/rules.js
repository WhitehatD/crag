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

  // Anthropic /v1/messages: prepend as FIRST system block with its own
  // cache_control breakpoint. Handles string, array, and missing `system`.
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
      // Convert to array form; our block first (its own cache breakpoint),
      // then the original prompt as a second text block.
      body.system = [block, { type: 'text', text: system }];
    } else if (Array.isArray(system)) {
      body.system = [block, ...system];
    } else {
      // Unknown shape — leave untouched but still prepend defensively.
      body.system = [block, system];
    }
    return body;
  }

  // OpenAI /v1/chat/completions: prepend as FIRST message (role:system)
  // before any existing system messages.
  applyOpenAI(body) {
    if (!this.hasRules()) return body;
    const msg = { role: 'system', content: this.text };
    if (!Array.isArray(body.messages)) {
      body.messages = [msg];
    } else {
      body.messages = [msg, ...body.messages];
    }
    return body;
  }
}

module.exports = { RulesStore };
