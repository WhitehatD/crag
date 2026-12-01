"""Mem0 arm for the A/B: its finished store (all notes to 2026-11-28, Haiku-extracted, bge-small)
searched with each case's prompt; only memories behind notes saved before the prompt are kept.
Writes rival_mem0.json {index: [memory text, ...]} (Mem0 hands its own memory texts to an agent)."""
import json, os, sqlite3, sys
os.environ["MEM0_TELEMETRY"] = "False"
sys.stdout.reconfigure(encoding="utf-8")
HERE = os.path.dirname(os.path.abspath(__file__))
STORE = os.environ["MEM0_STORE"]  # a Mem0 store built by bench/mem0/run_mem0.py
from mem0 import Memory
m = Memory.from_config({
    "llm": {"provider": "anthropic", "config": {"model": "claude-haiku-5-5", "max_tokens": 2000, "enable_sampling_parameters": False}},
    "embedder": {"provider": "fastembed", "config": {"model": "BAAI/bge-small-en-v1.5", "embedding_dims": 384}},
    "vector_store": {"provider": "qdrant", "config": {"collection_name": "crag_replay", "path": os.path.join(STORE, "qdrant"),
                                                      "embedding_model_dims": 384, "on_disk": True}},
    "history_db_path": os.path.join(STORE, "history.db"),
})
db = sqlite3.connect(f"file:{HERE}/notes.db?mode=ro", uri=True)
saved = {i: c or "9999" for i, c in db.execute("SELECT id, created_at FROM insights")}
credit = {}
for line in open(os.path.join(STORE, "added.jsonl"), encoding="utf-8"):
    r = json.loads(line)
    for mid in r["ids"]: credit.setdefault(mid, set()).add(r["note"])
cases = json.load(open(os.path.join(HERE, "cases.json"), encoding="utf-8"))
out = {}
for i, c in enumerate(cases):
    res = m.search(c["prompt"][:2000], filters={"agent_id": "crag-agents"}, limit=100)
    res = res.get("results", res) if isinstance(res, dict) else res
    keep = []
    for r in res:
        notes = set(credit.get(r["id"], set()))
        md = r.get("metadata") or {}
        if isinstance(md, dict) and md.get("note"): notes.add(md["note"])
        if notes and min(saved.get(n, "9999") for n in notes) < c["ts"]:
            keep.append(r.get("memory", ""))
        if len(keep) == 40: break
    out[str(i)] = keep
json.dump(out, open(os.path.join(HERE, "rival_mem0.json"), "w", encoding="utf-8"), ensure_ascii=False)
print("mem0:", len(out), "cases,", sum(len(v) for v in out.values()) / len(out), "memories each")
