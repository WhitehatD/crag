// agentmemory (rohitg00/agentmemory) hybrid search, BM25 0.4 + MiniLM vector 0.6, built from its own
// classes, over the notes in notes.db; for each case, the top 20 notes saved before the prompt.
// Run from an agentmemory checkout: npx tsx <this file> cases.json notes.db rival_agentmemory.json
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { DatabaseSync } from "node:sqlite";
const checkout = process.cwd();
const [casesPath, dbPath, outPath] = process.argv.slice(2);
const imp = (p: string) => import(pathToFileURL(join(checkout, p)).href);
const { SearchIndex } = await imp("src/state/search-index.ts");
const { VectorIndex } = await imp("src/state/vector-index.ts");
const { HybridSearch } = await imp("src/state/hybrid-search.ts");
const { LocalEmbeddingProvider } = await imp("src/providers/embedding/local.ts");
class MockKV {
  store = new Map<string, Map<string, unknown>>();
  async get<T>(s: string, k: string) { return (this.store.get(s)?.get(k) ?? null) as T | null; }
  async set(s: string, k: string, v: unknown) { if (!this.store.has(s)) this.store.set(s, new Map()); this.store.get(s)!.set(k, v); }
  async list<T>(s: string) { return Array.from(this.store.get(s)?.values() ?? []) as T[]; }
  async delete(s: string, k: string) { this.store.get(s)?.delete(k); }
}
const db = new DatabaseSync(dbPath, { readOnly: true });
const notes = db.prepare(`SELECT id, coalesce(created_at,'9999') AS created, coalesce(headline,'') AS head, content
  FROM insights WHERE origin='ledger' AND status IN ('active','superseded')`).all() as any[];
const saved = new Map(notes.map((n) => [n.id, n.created]));
const bm25 = new SearchIndex(), vector = new VectorIndex(), kv = new MockKV(), provider = new LocalEmbeddingProvider();
for (const n of notes) {
  const text = (n.head ? n.head + "\n" : "") + n.content;
  const obs = { id: `obs_${n.id}`, sessionId: `note_${n.id}`, timestamp: n.created, type: "conversation",
    title: (n.head || text).slice(0, 80), facts: [], narrative: text, concepts: [], files: [], importance: 5 };
  bm25.add(obs); vector.add(obs.id, obs.sessionId, await provider.embed(text.slice(0, 512)));
  await kv.set(`mem:obs:${obs.sessionId}`, obs.id, obs);
}
const search = new HybridSearch(bm25, vector, provider, kv as any, 0.4, 0.6, 0.0, false);
const cases = JSON.parse(readFileSync(casesPath, "utf-8"));
const out: Record<string, number[]> = {};
for (let i = 0; i < cases.length; i++) {
  const c = cases[i];
  const ids = (await search.search(c.prompt.slice(0, 2000), 100)).map((r: any) => Number(r.observation.id.replace(/^obs_/, "")));
  out[i] = ids.filter((id: number) => (saved.get(id) ?? "9999") < c.ts).slice(0, 20);
}
writeFileSync(outPath, JSON.stringify(out));
console.log(`rival: ${Object.keys(out).length} cases`);
