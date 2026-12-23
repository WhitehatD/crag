"""Replay the operator's real prompts against the ledger as it stood just before each one.
Gold: the notes the agent went and opened (recall source_id) or cited after that prompt.
Arms, top 8 each: the notes crag's prompt hook prints, the notes crag finds for the bare prompt, plain
vector search (whole-note bge cosine, what a vector-DB memory does), BM25, and the agent's own later
queries through crag. Usage: python replay.py   (see common.py)"""
import os

from common import K, bm25, ids, json, ledger, prompts, vector
from crag import shown

arms = ["hook", "crag", "vector", "bm25", "agent"]
score, n, rows = {a: [0, 0] for a in arms}, 0, []
for o, gold in prompts():
    q, p = o["prompt"], o["project"]
    payload = {"session_id": o["session"].replace(".jsonl", ""), "cwd": o.get("cwd") or os.getcwd(), "transcript_path": "",
               "hook_event_name": "UserPromptSubmit", "prompt": q}
    got = {"hook": shown(ledger.hook("prompt", payload, o["ts"])), "crag": ids(q, p), "vector": vector(q[:2000], o["ts"]), "bm25": bm25(q, o["ts"])}
    got["agent"] = [i for aq in o["queries"][:3] for i in ids(aq, p)] if o["queries"] else None
    n += 1
    for a in arms:
        if got[a] is None: continue
        score[a][0] += bool(gold & set(got[a][:3])); score[a][1] += bool(gold & set(got[a]))
    rows.append(dict(ts=o["ts"], project=p, prompt=q[:200], gold=sorted(gold), **got))
    if n % 25 == 0: print(n, {a: score[a][1] for a in arms}, flush=True)
json.dump(rows, open("replay_rows.json", "w", encoding="utf-8"), ensure_ascii=False)
with_q = sum(1 for r in rows if r["agent"] is not None)
print(f"\nprompts {n} (agent queried after {with_q})")
for a in arms:
    d = with_q if a == "agent" else n
    print(f"{a:7s} top3 {score[a][0] / d:6.1%}  top{K} {score[a][1] / d:6.1%}")
