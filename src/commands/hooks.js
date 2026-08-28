'use strict';

/**
 * `crag hooks install` — wire the deterministic session lifecycle into the
 * harness (Claude Code, and optionally Codex).
 *
 * "Prompts suggest, hooks enforce." Session context-load and end-capture are
 * NOT skills the agent remembers — they are harness `command` hooks that run
 * the CLI deterministically every session (design laws 1-2):
 *
 *   SessionStart → crag session-start --hook   (injects context via stdout JSON)
 *   SessionEnd   → crag session-end --hook     (fire-and-forget capture)
 *
 *   UserPromptSubmit → crag recall-inject --hook (injects relevant memory via stdout)
 *
 * GLOBAL BY DEFAULT, not per-project. Every hook payload already carries
 * `cwd`, and the daemon already resolves `project_for_path(cwd)` — so a
 * hook registered once in `~/.claude/settings.json` scopes correctly no
 * matter which project directory Claude Code is running in. This matches
 * how the MCP server registration already works (`--scope user`, one entry
 * machine-wide) and closes the last per-project gap: memory now works in
 * ANY project the moment Claude Code opens there, zero setup. Pass
 * `{ project: true }` to install into `<cwd>/.claude/settings.json` instead,
 * for anyone who wants the old per-repo behavior.
 *
 * MERGE semantics are load-bearing: we read the existing settings.json, deep-
 * merge our hook entries into the `hooks.SessionStart` / `hooks.SessionEnd` /
 * `hooks.UserPromptSubmit` arrays WITHOUT clobbering any existing keys
 * (permissions, other hooks, other matchers), and atomic-write the result.
 * Re-running is idempotent — a crag entry is identified by its command
 * string and never duplicated. `removeHooks`/`uninstallHooks` are the exact
 * inverse, used by `crag uninstall` and by the stale-per-project-entry
 * cleanup that runs when migrating a repo from the old per-project model.
 *
 * NOT part of the deterministic compile path — like the cockpit/memory
 * commands, this is the opt-in harness-bridge layer. Nothing under
 * src/compile/ imports this file, and it imports nothing from src/compile/
 * except the shared atomic-write primitive (a pure fs helper, not compile
 * logic).
 */

const fs = require('fs');
const path = require('path');
const { atomicWrite } = require('../compile/atomic-write');
const { resolveHome } = require('../governance/layer-paths');
const { G, B, D, Y, R, X } = require('../colors');

const START_CMD = 'crag session-start --hook';
const END_CMD = 'crag session-end --hook';
const RECALL_CMD = 'crag recall-inject --hook';

/** The Claude Code hook entry shape: a matcher-group wrapping command hooks. */
function hookEntry(command) {
  return { hooks: [{ type: 'command', command }] };
}

/**
 * Deep-merge our SessionStart/SessionEnd/UserPromptSubmit command hooks into
 * an existing settings object WITHOUT clobbering anything. Returns
 * { settings, changed }.
 *
 * - Preserves every unrelated top-level key (permissions, env, model, …).
 * - Preserves every existing hook event and every existing entry within
 *   SessionStart / SessionEnd / UserPromptSubmit.
 * - Idempotent: if an entry with our exact command already exists in the
 *   event's array, we do not add a duplicate.
 */
function mergeHooks(existing) {
  // Clone so we never mutate the caller's object (defensive; also lets the
  // "changed" comparison be meaningful).
  const settings = existing && typeof existing === 'object' ? { ...existing } : {};
  const hooks = { ...(settings.hooks && typeof settings.hooks === 'object' ? settings.hooks : {}) };
  settings.hooks = hooks;

  let changed = false;

  for (const [event, command] of [['SessionStart', START_CMD], ['SessionEnd', END_CMD], ['UserPromptSubmit', RECALL_CMD]]) {
    const arr = Array.isArray(hooks[event]) ? hooks[event].slice() : [];
    const present = arr.some((grp) =>
      grp && Array.isArray(grp.hooks) &&
      grp.hooks.some((h) => h && h.type === 'command' && h.command === command));
    if (!present) {
      arr.push(hookEntry(command));
      changed = true;
    }
    hooks[event] = arr;
  }

  return { settings, changed };
}

/**
 * Codex CLI equivalents. Codex's real config shape is not documented anywhere
 * in this repo or the local infra evidence, so we DO NOT invent one — we skip
 * with a clear note per the spec. If/when Codex documents a session-hook
 * schema, wire it here.
 */
function installCodex() {
  return { skipped: true, reason: 'Codex session-hook config shape not documented in local evidence — skipped (not invented).' };
}

/** `~/.claude/settings.json` — the default target, machine-wide, once. */
function globalSettingsPath() {
  return path.join(resolveHome(), '.claude', 'settings.json');
}

/** `<cwd>/.claude/settings.json` — the legacy per-project target, opt-in only. */
function projectSettingsPath(cwd) {
  return path.join(cwd, '.claude', 'settings.json');
}

/** Resolve which settings.json a call targets. `opts.project` opts INTO the
 * legacy per-repo path; default is global. */
function resolveSettingsPath(cwd, opts = {}) {
  return opts.project ? projectSettingsPath(cwd) : globalSettingsPath();
}

/**
 * Install the hooks into the target settings.json (global by default).
 * Merge-safe + atomic. Returns { path, changed, created, scope } for the
 * caller to report.
 */
function installHooks(cwd, opts = {}) {
  const settingsPath = resolveSettingsPath(cwd, opts);
  const scope = opts.project ? 'project' : 'global';
  let existing = {};
  let created = true;

  if (fs.existsSync(settingsPath)) {
    created = false;
    let raw;
    try {
      raw = fs.readFileSync(settingsPath, 'utf-8');
    } catch (err) {
      return { path: settingsPath, changed: false, created: false, scope, error: `could not read ${settingsPath}: ${err.message}` };
    }
    try {
      existing = JSON.parse(raw);
    } catch (err) {
      // A file that EXISTS but fails to parse is NEVER silently discarded —
      // this is the machine-wide settings.json since global became the
      // default target, so "start fresh" here would destroy permissions,
      // env, model, and every other tool's hooks in one write. Refuse
      // instead: back the raw bytes up untouched and report a named error
      // the caller must see and fix by hand.
      const backupPath = `${settingsPath}.invalid-${Date.now()}.bak`;
      try { fs.copyFileSync(settingsPath, backupPath); } catch { /* best-effort */ }
      return {
        path: settingsPath, changed: false, created: false, scope,
        error: `${settingsPath} exists but is not valid JSON (${err.message}) — left untouched, raw content backed up to ${backupPath}. Fix the JSON and re-run.`,
      };
    }
  }

  const { settings, changed } = mergeHooks(existing);
  if (changed || created) {
    atomicWrite(settingsPath, JSON.stringify(settings, null, 2) + '\n');
  }
  return { path: settingsPath, changed: changed || created, created, scope };
}

/**
 * The exact inverse of mergeHooks: strips our SessionStart/SessionEnd/
 * UserPromptSubmit command entries out of an existing settings object,
 * leaving every unrelated key, event and entry untouched. An event array
 * that becomes empty after removal is deleted entirely (not left as `[]`),
 * and the `hooks` key itself is dropped if nothing remains under it —
 * uninstalling should leave the file as if crag had never touched it.
 * Returns { settings, changed }.
 */
function removeHooks(existing) {
  const settings = existing && typeof existing === 'object' ? { ...existing } : {};
  const hooksIn = settings.hooks && typeof settings.hooks === 'object' ? settings.hooks : null;
  if (!hooksIn) return { settings, changed: false };

  const hooks = { ...hooksIn };
  let changed = false;

  for (const [event, command] of [['SessionStart', START_CMD], ['SessionEnd', END_CMD], ['UserPromptSubmit', RECALL_CMD]]) {
    if (!Array.isArray(hooks[event])) continue;
    const next = [];
    for (const grp of hooks[event]) {
      if (!grp || !Array.isArray(grp.hooks)) { next.push(grp); continue; }
      const innerNext = grp.hooks.filter((h) => !(h && h.type === 'command' && h.command === command));
      if (innerNext.length !== grp.hooks.length) changed = true;
      if (innerNext.length > 0) next.push({ ...grp, hooks: innerNext });
    }
    if (next.length > 0) {
      hooks[event] = next;
    } else if (event in hooks) {
      delete hooks[event];
      changed = true;
    }
  }

  if (Object.keys(hooks).length === 0) {
    delete settings.hooks;
  } else {
    settings.hooks = hooks;
  }
  return { settings, changed };
}

/**
 * Uninstall the hooks from the target settings.json (global by default).
 * Missing file = nothing to do, not an error. Returns
 * { path, changed, missing, scope }.
 */
function uninstallHooks(cwd, opts = {}) {
  const settingsPath = resolveSettingsPath(cwd, opts);
  const scope = opts.project ? 'project' : 'global';

  if (!fs.existsSync(settingsPath)) {
    return { path: settingsPath, changed: false, missing: true, scope };
  }

  let existing;
  try {
    existing = JSON.parse(fs.readFileSync(settingsPath, 'utf-8'));
  } catch (err) {
    // Present but unparseable is NOT "missing" — reporting it that way (the
    // old behavior) told the caller "nothing to remove" while silently
    // leaving a broken file untouched with no explanation. Name the error.
    return {
      path: settingsPath, changed: false, missing: false, scope,
      error: `${settingsPath} exists but is not valid JSON (${err.message}) — left untouched.`,
    };
  }
  const { settings, changed } = removeHooks(existing);
  if (changed) atomicWrite(settingsPath, JSON.stringify(settings, null, 2) + '\n');
  return { path: settingsPath, changed, missing: false, scope };
}

/**
 * The single-line install confirmation `crag memory up` prints.
 * Kept here so the message is defined once and all callers stay consistent.
 */
function printInstalledLine() {
  console.log(`  ${G}\u2713${X} hooks installed \u2014 capture runs silently from your next session`);
}

/** Friendly display form of a settings path: `~/...` for the home-relative
 * global path, cwd-relative for the project path. */
function displayPath(cwd, targetPath, scope) {
  if (scope === 'global') {
    const home = resolveHome();
    return targetPath.startsWith(home) ? `~${targetPath.slice(home.length).replace(/\\/g, '/')}` : targetPath;
  }
  return path.relative(cwd, targetPath) || targetPath;
}

/** CLI entry: `crag hooks install|remove [--project] [--codex]`. */
function hooks(args) {
  const sub = args[0];
  const opts = { project: args.includes('--project') };

  if (sub !== 'install' && sub !== 'remove') {
    console.log(`\n  ${B}crag hooks${X} ${D}\u2014 deterministic session lifecycle${X}\n`);
    console.log(`  Usage:`);
    console.log(`    crag hooks install             Wire SessionStart/SessionEnd/UserPromptSubmit into ~/.claude/settings.json (machine-wide)`);
    console.log(`    crag hooks install --project   Wire into <cwd>/.claude/settings.json instead (legacy, this repo only)`);
    console.log(`    crag hooks install --codex     Also wire the Codex CLI equivalents (if supported)`);
    console.log(`    crag hooks remove [--project]  Undo — remove crag's entries, leave everything else untouched\n`);
    if (sub && sub !== '--help' && sub !== '-h') process.exitCode = 1;
    return;
  }

  const cwd = process.cwd();

  if (sub === 'remove') {
    const res = uninstallHooks(cwd, opts);
    console.log(`\n  ${B}crag hooks${X} ${D}\u2014 removed${X}\n`);
    if (res.error) {
      console.log(`  ${R}\u2717${X} ${res.error}`);
      console.log('');
      process.exitCode = 1;
      return;
    }
    const disp = displayPath(cwd, res.path, res.scope);
    if (res.missing) {
      console.log(`  ${D}\u25cb ${disp} not found \u2014 nothing to remove${X}`);
    } else if (res.changed) {
      console.log(`  ${G}\u2713${X} removed crag's entries from ${disp} ${D}(everything else untouched)${X}`);
    } else {
      console.log(`  ${D}\u25cb no crag entries were present in ${disp}${X}`);
    }
    console.log('');
    return;
  }

  const res = installHooks(cwd, opts);

  console.log(`\n  ${B}crag hooks${X} ${D}\u2014 installed${X}\n`);
  if (res.error) {
    console.log(`  ${R}\u2717${X} ${res.error}`);
    console.log('');
    process.exitCode = 1;
    return;
  }
  const disp = displayPath(cwd, res.path, res.scope);
  if (res.created) {
    console.log(`  ${G}\u2713${X} created ${disp}`);
  } else if (res.changed) {
    console.log(`  ${G}\u2713${X} merged into ${disp} ${D}(existing keys preserved)${X}`);
  } else {
    console.log(`  ${D}\u25cb already installed \u2014 ${disp} unchanged${X}`);
  }
  console.log(`    ${D}SessionStart${X}      ${START_CMD}`);
  console.log(`    ${D}SessionEnd${X}        ${END_CMD}`);
  console.log(`    ${D}UserPromptSubmit${X}  ${RECALL_CMD}`);

  if (args.includes('--codex')) {
    const cx = installCodex();
    if (cx.skipped) console.log(`  ${Y}!${X} Codex: ${cx.reason}`);
  }
  console.log('');
}

module.exports = {
  hooks, installHooks, uninstallHooks, mergeHooks, removeHooks, printInstalledLine,
  globalSettingsPath, projectSettingsPath, START_CMD, END_CMD, RECALL_CMD,
};
