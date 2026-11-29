"""Zep/Graphiti at depth: its finished graph searched for each prompt (hybrid search, no LLM),
keeping only facts from notes saved before that prompt."""
import asyncio, json, os, sqlite3, sys
sys.stdout.reconfigure(encoding="utf-8")
src = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "run_zep.py"), encoding="utf-8").read()
exec(src.split("async def main")[0])
async def main():
    llm = AnthropicClient(LLMConfig(model="claude-haiku-5-5", small_model="claude-haiku-5-5", max_tokens=4000))
    g = Graphiti("bolt://127.0.0.1:7687", "neo4j", "none", llm_client=llm, embedder=Bge(), cross_encoder=NoRerank())
    db = sqlite3.connect(f"file:{REPLAY}/ledger0.db?mode=ro", uri=True)
    saved = {i: c or "9999" for i, c in db.execute("SELECT id, created_at FROM insights WHERE origin='ledger'")}
    ep = {}
    for line in open(os.path.join(HERE, "added.jsonl"), encoding="utf-8"):
        r = json.loads(line); ep[r["episode"]] = r["note"]
    data = json.load(open(f"{REPLAY}/dataset.json", encoding="utf-8"))
    def last(o, role, chars=800):
        t = [x for r, x in o["context"] if r == role]
        return t[-1][-chars:] if t else ""
    rows = []
    for o in sorted(data, key=lambda o: o["ts"]):
        gold = {x for x in o["gold"] if x in saved}
        if not gold: continue
        asst = last(o, "assistant")
        q = ((o["prompt"] + "\n" + asst) if asst.strip() else o["prompt"])[:2000]
        try:
            facts = await g.search(q, group_ids=["crag"], num_results=60)
        except Exception as e:
            facts = []
        ranked = []
        for f in facts:
            notes = {ep[e] for e in (f.episodes or []) if e in ep and saved.get(ep[e], "9999") < o["ts"]}
            if notes: ranked.append(sorted(notes))
            if len(ranked) == 20: break
        rows.append(dict(ts=o["ts"], gold=sorted(gold), ranked=ranked))
    n = len(rows)
    for k in (3, 8, 20):
        h = sum(bool(set(x["gold"]) & {i for m in x["ranked"][:k] for i in m}) for x in rows)
        print(f"zep top {k}: {h}/{n} = {h/n:.1%}")
    json.dump(rows, open(os.path.join(HERE, "zep_deep.json"), "w"))
    await g.close()
asyncio.run(main())
