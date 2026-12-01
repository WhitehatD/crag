"""agentmem (virling/agentmem, MIT) on the same replay as crag and the others.

agentmem's search is store.js `search(query)`: every memory's text (title, type,
scope, tags, files, body) lowercased; its score is how many of the query's
whitespace-separated lowercased terms appear in it as substrings; memories with
a score above 0 are sorted by score, ties kept in the store's order (by id).
That function is ported here line for line, since agentmem keeps memories as
Markdown files and running 4,900 of them through its CLI per prompt measures
the file system, not the ranking.

Each note becomes one memory: title = headline, body = text, files = the files
the note declares. Each real prompt is searched with the query every system
gets; results saved after the prompt are skipped, as for ai-memory and Zep.
Usage: CRAG_REPLAY_DIR=<dir with ledger.db, dataset.json> python run_agentmem.py
"""
import json
import os
import sqlite3
import sys

sys.stdout.reconfigure(encoding="utf-8")
R = os.environ["CRAG_REPLAY_DIR"]
DEPTH = int(os.environ.get("DEPTH", "20"))
db = sqlite3.connect(f"file:{R}/ledger.db?mode=ro", uri=True)
files = {}
for nid, rel in db.execute("SELECT note_id, coalesce(rel, path) FROM note_files"):
    files.setdefault(nid, []).append(rel or "")
mems = []
for nid, created, head, body in db.execute(
        "SELECT id, coalesce(created_at,'9999'), coalesce(headline,''), content FROM insights "
        "WHERE origin='ledger' AND status IN ('active','superseded')"):
    text = f"{head} fact project  {' '.join(files.get(nid, []))} {body}".lower()
    mems.append((str(nid), nid, created, text))
mems.sort(key=lambda m: m[0])  # list() sorts by id, as localeCompare on the file names
saved = {m[1]: m[2] for m in mems}
data = json.load(open(f"{R}/dataset.json", encoding="utf-8"))


def search(query):
    terms = [t for t in query.lower().split() if t]
    scored = [(sum(1 for t in terms if t in text), nid) for _, nid, _, text in mems]
    hits = [(s, nid) for s, nid in scored if s > 0]
    hits.sort(key=lambda x: -x[0])  # stable: ties keep id order
    return [nid for _, nid in hits]


def last(o, chars=800):
    t = [x for r, x in o["context"] if r == "assistant"]
    return t[-1][-chars:] if t else ""


n = top3 = top20 = 0
rows = []
for o in sorted(data, key=lambda o: o["ts"]):
    gold = {g for g in o["gold"] if g in saved}
    if not gold:
        continue
    asst = last(o)
    q = ((o["prompt"] + "\n" + asst) if asst.strip() else o["prompt"])[:2000]
    behind = [nid for nid in search(q) if saved[nid] < o["ts"]][:DEPTH]
    n += 1
    top3 += bool(gold & set(behind[:3]))
    top20 += bool(gold & set(behind[:20]))
    rows.append(dict(ts=o["ts"], gold=sorted(gold), behind=behind))
json.dump(rows, open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "agentmem_rows.json"), "w"))
print(f"AGENTMEM prompts {n} top3 {100 * top3 / n:.1f}% top20 {100 * top20 / n:.1f}%")
