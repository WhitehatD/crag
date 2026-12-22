"""Replay the operator's real prompts against the ledger as it stood just before each one, and keep
what each way of searching gives first. Gold: the notes the agent went and opened (recall
source_id) or cited after that prompt. Arms: crag asked as its prompt hook asks (with the reply it
answers, and the files and searches of the session), whole notes by vector, BM25.
Usage: python hook_rows.py   (in a folder with dataset.json and ledger.db, see common.py)"""
from common import answered, bm25, files, ids, json, prompts, queries, vector

rows = []
for o, gold in prompts():
    w = answered(o)
    hook = ids(o["prompt"], o["project"], w, files(o) + " " + queries(o))[:3]
    rows.append(dict(ts=o["ts"], gold=sorted(gold), hook=hook, vector=vector(w[:2000], o["ts"])[:3], bm25=bm25(w, o["ts"])[:3]))
json.dump(rows, open("hook_rows.json", "w", encoding="utf-8"))
for k in ["hook", "vector", "bm25"]: print(k, f"{sum(bool(set(r['gold']) & set(r[k])) for r in rows) / len(rows):.1%}")
