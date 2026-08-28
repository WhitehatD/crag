'use strict';

/**
 * `crag status` — the cockpit dashboard.
 *
 * A thin client of the crag-anchor daemon's GET /overview aggregate endpoint.
 * Renders a compact cockpit: corpus size, check states (confirmed/different/
 * unresolved — THE-LOOP has no verdict, so there is no pass rate), red-list
 * size (checks answering `different`), and today's capture/verify/promote
 * strip. `--json` prints the raw contract JSON for scripting; nothing else.
 *
 * Deliberately no "trust score" (a single smoothed number that hides a
 * `different` check inside an average) and no persistent "needs you" counter
 * (a backlog widget that only grows). A `different` check is named — run
 * `crag inbox` to see it with its receipt.
 *
 * Read-only. NOT part of the deterministic compile path — see cockpit-client.js.
 */

const { validateFlags } = require('../cli-args');
const { EXIT_USER } = require('../cli-errors');
const { engineUrl, getJson, printDownHint } = require('./cockpit-client');
const { G, R, Y, C, B, D, GRAY, X } = require('../colors');

function projectFlag(args) {
  const i = args.findIndex((a) => a === '--project' || a.startsWith('--project='));
  if (i === -1) return null;
  const a = args[i];
  return a.includes('=') ? a.split('=').slice(1).join('=') : args[i + 1] || null;
}

/** Colored count for the `different` state — the one THE-LOOP says is worth a look. */
function fmtDifferent(n) {
  if (!n) return `${G}${B}0${X}`;
  return `${R}${B}${n}${X}`;
}

async function status(args) {
  validateFlags('status', args, { boolean: ['--json'], string: ['--project'] });
  const url = engineUrl();
  const project = projectFlag(args);
  const q = project ? `?project=${encodeURIComponent(project)}` : '';

  const data = await getJson(url, `/overview${q}`);
  if (!data || !data.ok) {
    if (args.includes('--json')) { console.log(JSON.stringify({ ok: false, error: 'engine_unreachable' })); }
    else { printDownHint(url); }
    process.exit(EXIT_USER);
  }

  if (args.includes('--json')) {
    console.log(JSON.stringify(data));
    return;
  }

  const verification = data.verification || {};
  const counts = data.counts || {};
  const redList = data.red_list || {};
  const today = data.today || {};
  const health = data.health || {};
  const num = (v) => (typeof v === 'number' ? v : 0);

  console.log('');
  console.log(`  ${B}crag cockpit${X}${project ? ` ${GRAY}·${X} ${C}${project}${X}` : ''}`);
  console.log(`  ${GRAY}${'─'.repeat(40)}${X}`);
  console.log(`  checks    ${fmtDifferent(num(verification.different))} different   ${GRAY}${num(verification.confirmed)} confirmed / ${num(verification.unresolved)} unresolved${X}`);
  console.log(`  corpus    ${num(counts.insights)} insights ${GRAY}·${X} ${num(counts.principles)} principles ${GRAY}·${X} ${num(counts.checks)} checks`);

  const redSize = num(redList.size);
  const redStr = redSize > 0 ? `${R}${B}${redSize}${X} ${GRAY}different (run \`crag inbox\`)${X}` : `${G}0${X} ${GRAY}(all clear)${X}`;
  console.log(`  red list  ${redStr}`);

  console.log(`  today     ${GRAY}captured${X} ${num(today.captured)}  ${GRAY}verified${X} ${num(today.verified)}  ${GRAY}promoted${X} ${num(today.promoted)}`);

  if (data.last_check_at) {
    console.log(`  ${GRAY}last check ${data.last_check_at}${X}`);
  }

  const daemon = health.daemon;
  const daemonStr = daemon === 'ok' || daemon === true ? `${G}ok${X}` : `${Y}${daemon || '?'}${X}`;
  console.log(`  ${GRAY}${'─'.repeat(40)}${X}`);
  console.log(`  ${GRAY}daemon ${daemonStr}${GRAY} · ${url}${X}`);
  console.log('');
}

module.exports = { status };
