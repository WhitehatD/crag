// agentmemory (rohitg00/agentmemory, MIT) on the same replay as crag, Mem0, Zep and ai-memory.
//
// Built exactly as agentmemory's own LongMemEval benchmark builds it
// (benchmark/longmemeval-bench.ts, "hybrid" mode): its SearchIndex (BM25),
// VectorIndex and HybridSearch, weights 0.4 / 0.6, with its LocalEmbeddingProvider
// (Xenova/all-MiniLM-L6-v2, on-device, no key). Every note becomes one observation
// (title = headline, narrative = the note's text), indexed once. Each real prompt is
// searched with the query every system gets (the prompt and the end of the reply
// before it); results saved after the prompt are skipped, as for ai-memory and Zep.
//
// Run from an agentmemory checkout (npm install done):
//   CRAG_REPLAY_DIR=<dir with ledger.db, dataset.json> npx tsx run_agentmemory.mts <checkout> [bm25|hybrid]
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { DatabaseSync } from "node:sqlite";

const checkout = process.argv[2];
const mode = (process.argv[3] || "hybrid") as "bm25" | "hybrid";
const replay = process.env.CRAG_REPLAY_DIR!;
const depth = Number(process.env.DEPTH || 20);
const imp = (p: string) => import(pathToFileURL(join(checkout, p)).href);

const { SearchIndex } = await imp("src/state/search-index.ts");
const { VectorIndex } = await imp("src/state/vector-index.ts");
const { HybridSearch } = await imp("src/state/hybrid-search.ts");

class MockKV {
  store = new Map<string, Map<string, unknown>>();
  async get<T>(scope: string, key: string) { return (this.store.get(scope)?.get(key) ?? null) as T | null; }
  async set(scope: string, key: string, value: unknown) {
    if (!this.store.has(scope)) this.store.set(scope, new Map());
    this.store.get(scope)!.set(key, value);
  }
  async list<T>(scope: string) { return Array.from(this.store.get(scope)?.values() ?? []) as T[]; }
  async delete(scope: string, key: string) { this.store.get(scope)?.delete(key); }
}

const db = new DatabaseSync(join(replay, "ledger.db"), { readOnly: true });
const notes = db.prepare(
  `SELECT id, coalesce(created_at,'9999') AS created, coalesce(headline,'') AS head, content
     FROM insights WHERE origin='ledger' AND status IN ('active','superseded')`).all() as
  { id: number; created: string; head: string; content: string }[];
const saved = new Map(notes.map((n) => [n.id, n.created]));
const data = JSON.parse(readFileSync(join(replay, "dataset.json"), "utf-8")) as
  { ts: string; prompt: string; gold: number[]; context: [string, string][] }[];

const bm25 = new SearchIndex();
const vector = mode === "hybrid" ? new VectorIndex() : null;
const kv = new MockKV();
let provider: any = null;
if (mode === "hybrid") {
  const { LocalEmbeddingProvider } = await imp("src/providers/embedding/local.ts");
  provider = new LocalEmbeddingProvider();
}
const t0 = Date.now();
for (const n of notes) {
  const text = (n.head ? n.head + "\n" : "") + n.content;
  const obs = {
    id: `obs_${n.id}`, sessionId: `note_${n.id}`, timestamp: n.created, type: "conversation",
    title: (n.head || text).slice(0, 80), facts: [], narrative: text, concepts: [], files: [], importance: 5,
  };
  bm25.add(obs);
  if (vector && provider) vector.add(obs.id, obs.sessionId, await provider.embed(text.slice(0, 512)));
  await kv.set(`mem:obs:${obs.sessionId}`, obs.id, obs);
}
console.log(`indexed ${notes.length} notes (${mode}) in ${((Date.now() - t0) / 1000).toFixed(0)} s`);

const search = mode === "hybrid"
  ? new HybridSearch(bm25, vector, provider, kv as any, 0.4, 0.6, 0.0, false)
  : null;
const last = (o: { context: [string, string][] }) => {
  const t = o.context.filter(([r]) => r === "assistant").map(([, x]) => x);
  return t.length ? t[t.length - 1].slice(-800) : "";
};
const rows: { ts: string; gold: number[]; behind: number[] }[] = [];
let n = 0, top3 = 0, top20 = 0;
for (const o of [...data].sort((a, b) => a.ts.localeCompare(b.ts))) {
  const gold = new Set(o.gold.filter((g) => saved.has(g)));
  if (!gold.size) continue;
  const asst = last(o);
  const q = (asst.trim() ? o.prompt + "\n" + asst : o.prompt).slice(0, 2000);
  const ids: string[] = search
    ? (await search.search(q, 100)).map((r: any) => r.observation.id)
    : bm25.search(q, 100).map((r: any) => r.obsId);
  const behind: number[] = [];
  for (const id of ids) {
    const nid = Number(id.replace(/^obs_/, ""));
    if ((saved.get(nid) ?? "9999") < o.ts) behind.push(nid);
    if (behind.length === depth) break;
  }
  n++;
  top3 += behind.slice(0, 3).some((x) => gold.has(x)) ? 1 : 0;
  top20 += behind.slice(0, 20).some((x) => gold.has(x)) ? 1 : 0;
  rows.push({ ts: o.ts, gold: [...gold].sort((a, b) => a - b), behind });
  if (n % 25 === 0) console.log(`${n} prompts | top 3 ${(100 * top3 / n).toFixed(1)}% | top 20 ${(100 * top20 / n).toFixed(1)}%`);
}
writeFileSync(join(process.cwd(), `agentmemory_${mode}_rows.json`), JSON.stringify(rows));
console.log(`AGENTMEMORY ${mode} prompts ${n} top3 ${(100 * top3 / n).toFixed(1)}% top20 ${(100 * top20 / n).toFixed(1)}%`);
