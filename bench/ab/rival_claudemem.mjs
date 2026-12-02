// claude-mem (thedotmack/claude-mem 17.1.2) arm, run with Bun from a claude-mem package:
//   CLAUDE_MEM_DATA_DIR=<empty dir> bun rival_claudemem.mjs <package dir> <bench/ab dir>
// Its database is created by its own migrations. Every note in notes.db becomes one observation
// (title = headline, narrative = text, type decision, the note's project and save time), added in
// time order, and before each case its own session-start generator (generateContextWithStats, mode
// "code", default settings) builds the block a new session starts with, for the case's folder.
// Departure: claude-mem's observer (an LLM watching every tool call) and its session summaries are
// not run; it gets the same notes every other rival gets, each tagged type "decision", concept "what-changed"
// (its generator shows only observations carrying one of the mode's concepts, which its observer always sets).
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { Database } from "bun:sqlite";
const [pkg, ab] = process.argv.slice(2);
const cgPath = join(pkg, "plugin/scripts/cg-bench.cjs");
writeFileSync(cgPath, readFileSync(join(pkg, "plugin/scripts/context-generator.cjs"), "utf-8") + "\n;module.exports.__modes = L;\n");
const cg = await import(cgPath);
const api = cg.generateContextWithStats ? cg : cg.default;
(api.__modes).getInstance().loadMode("code");
const { SessionStore } = await import(join(pkg, "plugin/sqlite/SessionStore.js"));
const store = new SessionStore();
const cmdb = store.db;
const notes = new Database(join(ab, "notes.db"), { readonly: true }).query(
  `SELECT id, coalesce(project,'global') AS project, created_at AS created, coalesce(headline,'') AS head, content
     FROM insights WHERE origin='ledger' AND status IN ('active','superseded') AND created_at IS NOT NULL ORDER BY created_at, id`).all();
const cases = JSON.parse(readFileSync(join(ab, "cases.json"), "utf-8"));
// claude-mem's project key for a folder is what its generator reads for it; a note goes under every
// key whose folders crag files under the note's project (the same nearest-project rule the cases use).
const projOf = (cwd) => {
  const c = cwd.toLowerCase().replaceAll("\\", "/");
  for (const [k, v] of [["outreach-system", "outreach"], ["claude-code-fork", "claudex"], ["infra-playbook", "infra"], ["leyoda-crm", "leyoda-crm"],
    ["leyoda-dev", "leyoda-dev"], ["- leyoda", "leyoda"], ["thesis", "thesis"], ["hosting platform", "metrichost"], ["mizele", "mizele"],
    ["playground/frontend", "frontend"], ["playground/crag", "crag"], ["phone-agent", "phone-agent"]]) if (c.includes(k)) return v;
  return "global";
};
const keys = new Map(); // crag project -> set of claude-mem keys
for (const c of cases) {
  const r = await api.generateContextWithStats({ cwd: c.cwd, session_id: "probe", source: "startup" }, false, {});
  for (const k of r.readKeys || []) { const p = projOf(c.cwd); if (!keys.has(p)) keys.set(p, new Set()); keys.get(p).add(k); }
}
const sess = new Set();
const ins = cmdb.prepare(`INSERT INTO observations (memory_session_id, project, text, type, title, subtitle, facts, narrative, concepts,
  files_read, files_modified, created_at, created_at_epoch) VALUES (?, ?, NULL, 'decision', ?, NULL, '[]', ?, '["what-changed"]', '[]', '[]', ?, ?)`);
const addSession = cmdb.prepare(`INSERT INTO sdk_sessions (content_session_id, memory_session_id, project, started_at, started_at_epoch, status)
  VALUES (?, ?, ?, ?, ?, 'completed')`);
let k = 0;
const order = cases.map((c, i) => [c.ts, i]).sort();
const out = {};
for (const [ts, i] of order) {
  while (k < notes.length && notes[k].created < ts) {
    const n = notes[k++];
    const epoch = Date.parse(n.created);
    for (const key of keys.get(n.project) || [n.project]) {
      const sid = `bench-${key}`;
      if (!sess.has(sid)) { addSession.run(sid, sid, key, n.created, epoch); sess.add(sid); }
      ins.run(sid, key, n.head || n.content.slice(0, 80), n.content, n.created, epoch);
    }
  }
  const r = await api.generateContextWithStats({ cwd: cases[i].cwd, session_id: `case-${i}`, source: "startup" }, false, {});
  out[i] = r.text || "";
}
writeFileSync(join(ab, "rival_claudemem.json"), JSON.stringify(out));
console.log(`claude-mem: ${Object.keys(out).length} cases, ${Math.round(Object.values(out).reduce((a, t) => a + t.length, 0) / cases.length)} chars each`);
