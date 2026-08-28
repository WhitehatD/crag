'use strict';

const { compile } = require('./commands/compile');
const { init } = require('./commands/init');
const { uninstall } = require('./commands/uninstall');
const { analyze } = require('./commands/analyze');
const { workspace } = require('./commands/workspace');
const { audit } = require('./commands/audit');
const { auto, looksLikeProject } = require('./commands/auto');
const { hook } = require('./commands/hook');
const { login } = require('./commands/login');
const { sync } = require('./commands/sync');
const { team } = require('./commands/team');
const { mcp } = require('./commands/mcp');
const { distill } = require('./commands/distill');
const { memory } = require('./commands/memory');
const { status } = require('./commands/status');
const { inbox } = require('./commands/inbox');
const { why } = require('./commands/why');
const { sessionStart, sessionEnd } = require('./commands/session');
const { recallInject } = require('./commands/recall-inject');
const { hooks } = require('./commands/hooks');
const { up, down } = require('./commands/up');
const { checkOnce } = require('./update/version-check');
const { EXIT_USER } = require('./cli-errors');

function printUsage() {
  console.log(`
  crag — continuous integration for what your AI agent knows
  Every remembered fact carries a check, gets re-proved against reality, and
  only what's currently true reaches the model.

  Usage:
    crag                Run analyze + compile in one shot (auto-detects project)
    crag init           One-shot setup: analyze+compile, start the memory daemon,
                        detect your harness, wire hooks + MCP globally, self-test
                        (idempotent; hooks/MCP install once per machine, not per repo)
    crag uninstall      Undo crag init's machine-level setup: remove the global
                        hooks + MCP registration (--stop-daemon to also stop it).
                        Project content (AGENTS.md, .crag/) is left untouched
    crag analyze        Infer gates from the repo → update the AGENTS.md gates fence
                        (scaffolds a minimal AGENTS.md when none exists)
    crag compile        Write AGENTS.md — the only compile output
    crag migrate        Fold legacy .claude/governance.md into a fence-model AGENTS.md
    crag audit          Inspect umbrella: drift, gate reality, fences, environment
    crag hook install   Install pre-commit hook (auto-recompile on governance change)
    crag mcp             Start the crag-mcp gateway (governance tools + opt-in memory federation)
    crag distill         Render verified memory principles into .crag/AGENTS.local.md (Gate's local memory file)
    crag distill --check   Preview would-change diff without writing (CI-safe)
    crag distill --migrate Legacy: opt into the retired composed model (use \`crag migrate\` instead)
    crag memory up       Start the crag-anchor memory backend + wire .crag/mcp.json
    crag memory status   Engine reachability + corpus stats (exit 1 when down)
    crag memory down     Stop the engine daemon
    crag up              Start the loop (anchor + gate) from a monorepo checkout
    crag up --status     Two-line ✓/✗ probe: anchor health + gate port
    crag down            Stop only the processes \`crag up\` started (pidfile-owned)
    crag status          Cockpit: check states, corpus counts, red list, today (--json)
    crag inbox           Review queue: items that need a human decision (--json)
    crag why <id>        Lineage receipt: rule → principle → claims → verification (--json)
    crag session-start   Load session context (invoked by the SessionStart hook; --hook for harness JSON)
    crag session-end     Capture + payoff receipt (invoked by the SessionEnd hook; --hook = silent)
    crag recall-inject   Prompt-time memory recall (invoked by the UserPromptSubmit hook; --hook for harness JSON)
    crag hooks install   Wire SessionStart/SessionEnd/UserPromptSubmit into ~/.claude/settings.json (--project for this repo only, --codex too)
    crag workspace      Inspect detected workspace (type, members, governance hierarchy)
    crag login          Authenticate with crag cloud (GitHub OAuth)
    crag sync           Sync governance.md with crag cloud
    crag team           Manage teams on crag cloud
    crag version        Show version

  Compiling (AGENTS.md is canonical — the Linux-Foundation standard, 60K+ repos):
      crag compile                     Always exactly AGENTS.md — no other target exists
      crag compile --global            Machine-global user layer → ~/.agents/AGENTS.md
    Every tool (Codex/Cursor/Copilot/Gemini/Windsurf/Aider/Zed/Junie …) reads
    AGENTS.md natively. Claude Code is a known exception (needs a CLAUDE.md
    pointer) — crag no longer generates one; hand-author \`CLAUDE.md\` with
    \`@AGENTS.md\` if you use it.

  Audit options (the single inspect surface — folds in the old check/doctor/diff):
    crag audit                        Human-readable drift report
    crag audit --json                 Machine-readable JSON output
    crag audit --diff                 Detailed gate-vs-reality view (was: crag diff)
    crag audit --env                  Environment + infrastructure + hook health (was: crag doctor/check)
    crag audit --ci                   Exit non-zero on drift (for CI pipelines)
    crag audit --strict               With --env: treat warnings as failures
    crag audit --workspace            With --env: inspect every workspace member
    crag audit --memory               Also re-check distilled rules against the live backend (opt-in)

  Hook options:
    crag hook install                 Install hook (auto-recompile on governance change)
    crag hook install --drift-gate    Also block commits if drift is detected
    crag hook uninstall               Remove crag-installed hook
    crag hook status                  Check hook installation status

  Analyze options:
    crag analyze --dry-run            Print inferred governance without writing
    crag analyze --workspace          Analyze all workspace members
    crag analyze --merge              Merge with existing governance
    crag analyze --force-fences       Overwrite a hand-edited AGENTS.md gates fence
    crag analyze --write-governance   Legacy: write .claude/governance.md (abort if exists)
    crag analyze --write-governance --force  Legacy: overwrite existing governance.md

  Migrate options:
    crag migrate                      governance.md → fence-model AGENTS.md (banner, never deletes)
    crag migrate --dry-run            Preview the migrated AGENTS.md without writing

  Compile options:
    crag compile --dry-run            Preview without writing
    crag compile --force-fences       Overwrite a hand-edited managed fence (explicit discard)

  Cloud:
    crag login                        Authenticate via GitHub OAuth
    crag login --status               Check auth state
    crag login --logout               Clear saved credentials

    crag sync                         Show sync status
    crag sync --push                  Push governance.md to cloud
    crag sync --pull                  Pull governance from cloud
    crag sync --memory                Push verified-memory snapshot (trust + rules) to cloud
    crag sync --force                 Force overwrite on conflict

    crag sync push                    Memory Sync v1: engine export -> cloud (device<->org relay)
    crag sync pull                    Memory Sync v1: cloud -> engine import (candidates, re-grounded locally)

    crag team                         Show current team
    crag team create <name>           Create a team
    crag team join <code>             Join with invite code
    crag team members                 List members
    crag team invite                  Generate invite link
    crag team leave                   Leave current team

  Governance is compiled, not hardcoded. AGENTS.md is the single human-edited
  source AND the canonical artifact: your free text is sacred; machine content
  lives only in the managed crag:gates fence (\`crag analyze\`). \`crag compile\`
  derives every satellite + CI gate from it. Memory principles never render
  into a committed file — \`crag distill\` writes them to the machine-local
  .crag/AGENTS.local.md that Gate (the local LLM gateway) reads per-request.
  Legacy repos: \`crag migrate\` folds .claude/governance.md in — nothing lost.
  `);
}

// Removed inspect commands folded into `crag audit`. Printed to stderr with a
// non-zero exit when someone runs the old name, so muscle-memory gets a nudge
// instead of a bare "Unknown command".
const REMOVED_INSPECT = {
  check:  'crag audit --env',
  doctor: 'crag audit --env',
  diff:   'crag audit --diff',
};

// Skills subsystem removed (superseded by hooks + MCP). These commands no
// longer exist; point users at the replacement path. `init` was removed
// alongside them (it scaffolded .claude/skills/) but has since been rebuilt
// from scratch on the current primitives — see `case 'init'` below, not this map.
const REMOVED_SKILLS = {
  install: 'crag compile --global',
  upgrade: 'crag compile  (configs are recompiled, not upgraded)',
  demo:    'crag audit  (or: crag analyze --dry-run)',
};

function run(args) {
  const command = args[0];

  // Non-blocking update check (cached, ~1ms on warm path).
  // Suppressed in --hook mode: session hooks fire EVERY session start/end and
  // must be silent on all streams (quiet-by-default — a banner per session is
  // exactly the noise class that gets tools uninstalled).
  if (!args.includes('--hook')) checkOnce();

  // Removed inspect commands (check/doctor/diff) now live under `crag audit`.
  if (REMOVED_INSPECT[command]) {
    console.error(`  \x1b[33mcrag ${command}\x1b[0m was merged into \x1b[1m${REMOVED_INSPECT[command]}\x1b[0m`);
    console.error(`  Run that instead. See: crag help`);
    process.exit(EXIT_USER);
  }
  // Removed skills-subsystem commands (init/install/upgrade/demo).
  if (REMOVED_SKILLS[command]) {
    console.error(`  \x1b[33mcrag ${command}\x1b[0m was removed (skills subsystem → hooks + MCP).`);
    console.error(`  Use: \x1b[1m${REMOVED_SKILLS[command]}\x1b[0m. See: crag help`);
    process.exit(EXIT_USER);
  }

  switch (command) {
    case 'compile':   compile(args); break;
    case 'init':      init(args.slice(1)).catch(e => { console.error(e.message); process.exit(1); }); break;
    case 'uninstall': uninstall(args.slice(1)).catch(e => { console.error(e.message); process.exit(1); }); break;
    case 'analyze':   analyze(args); break;
    case 'migrate':   require('./commands/migrate').migrate(args.slice(1)); break;
    case 'workspace': workspace(args); break;
    case 'audit':     audit(args).catch(e => { console.error(e.message); process.exit(1); }); break;
    case 'hook':      hook(args); break;
    case 'mcp':       mcp(args); break;
    case 'distill':   distill(args).catch(e => { console.error(e.message); process.exit(1); }); break;
    case 'memory':    memory(args.slice(1)).catch(e => { console.error(e.message); process.exit(1); }); break;
    case 'up':        up(args.slice(1)).catch(e => { console.error(e.message); process.exit(1); }); break;
    case 'down':      down(args.slice(1)).catch(e => { console.error(e.message); process.exit(1); }); break;
    case 'status':    status(args.slice(1)).catch(e => { console.error(e.message); process.exit(1); }); break;
    case 'inbox':     inbox(args.slice(1)).catch(e => { console.error(e.message); process.exit(1); }); break;
    case 'why':       why(args.slice(1)).catch(e => { console.error(e.message); process.exit(1); }); break;
    case 'session-start': sessionStart(args.slice(1)).catch(e => { console.error(e.message); process.exit(1); }); break;
    case 'session-end':   sessionEnd(args.slice(1)).catch(e => { console.error(e.message); process.exit(1); }); break;
    case 'recall-inject': recallInject(args.slice(1)).catch(e => { console.error(e.message); process.exit(1); }); break;
    case 'hooks':     hooks(args.slice(1)); break;
    case 'login':     login(args).catch(e => { console.error(e.message); process.exit(1); }); break;
    case 'sync':      sync(args).catch(e => { console.error(e.message); process.exit(1); }); break;
    case 'team':      team(args).catch(e => { console.error(e.message); process.exit(1); }); break;
    case 'version': case '--version': case '-v':
      console.log(`  crag v${require('../package.json').version}`);
      break;
    case 'help': case '--help': case '-h':
      printUsage(); break;
    case undefined:
      if (looksLikeProject(process.cwd())) {
        auto(args || []);
      } else {
        printUsage();
      }
      break;
    default:
      console.error(`  Unknown command: ${command}`);
      printUsage();
      process.exit(EXIT_USER);
  }
}

module.exports = { run };
