"""Mem0 at depth: its finished store searched again for each prompt, keeping only memories
behind notes saved before that prompt, so no later note leaks in. Search only, no LLM."""
import json, os, sqlite3, sys
os.environ["MEM0_TELEMETRY"] = "False"
sys.stdout.reconfigure(encoding="utf-8")
R = os.environ.get("CRAG_REPLAY_DIR", os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "replay", "out"))
HERE = os.path.dirname(os.path.abspath(__file__))
from mem0 import Memory
m = Memory.from_config({
    "llm": {"provider": "anthropic", "config": {"model": "claude-haiku-5-5", "max_tokens": 2000, "enable_sampling_parameters": False}},
    "embedder": {"provider": "fastembed", "config": {"model": "BAAI/bge-small-en-v1.5", "embedding_dims": 384}},
    "vector_store": {"provider": "qdrant", "config": {"collection_name": "crag_replay", "path": os.path.join(HERE, "qdrant"),
                                                      "embedding_model_dims": 384, "on_disk": True}},
    "history_db_path": os.path.join(HERE, "history.db"),
})
db = sqlite3.connect(f"file:{R}/ledger0.db?mode=ro", uri=True)
saved = {i: c or "9999" for i, c in db.execute("SELECT id, created_at FROM insights WHERE origin='ledger'")}
credit = {}
for line in open(os.path.join(HERE, "added.jsonl"), encoding="utf-8"):
    r = json.loads(line)
    for mid in r["ids"]: credit.setdefault(mid, set()).add(r["note"])
data = json.load(open(f"{R}/dataset.json", encoding="utf-8"))
def last(o, role, chars=800):
    t = [x for r, x in o["context"] if r == role]
    return t[-1][-chars:] if t else ""
rows = []
for o in sorted(data, key=lambda o: o["ts"]):
    gold = {g for g in o["gold"] if g in saved}
    if not gold: continue
    asst = last(o, "assistant")
    q = ((o["prompt"] + "\n" + asst) if asst.strip() else o["prompt"])[:2000]
    res = m.search(q, filters={"agent_id": "crag-agents"}, limit=100)
    res = res.get("results", res) if isinstance(res, dict) else res
    ranked = []
    for r in res:
        notes = {n for n in credit.get(r["id"], set()) if saved.get(n, "9999") < o["ts"]}
        if isinstance(r.get("metadata"), dict) and r["metadata"].get("note") in saved and saved[r["metadata"]["note"]] < o["ts"]:
            notes.add(r["metadata"]["note"])
        if notes: ranked.append(sorted(notes))
        if len(ranked) == 20: break
    rows.append(dict(ts=o["ts"], gold=sorted(gold), ranked=ranked))
n = len(rows)
for k in (3, 8, 20):
    h = sum(bool(set(x["gold"]) & {i for mem in x["ranked"][:k] for i in mem}) for x in rows)
    print(f"mem0 top {k}: {h}/{n} = {h/n:.1%}")
json.dump(rows, open(os.path.join(HERE, "mem0_deep.json"), "w"))
