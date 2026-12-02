"""agentmem (virling/agentmem) arm: its store.js search ported line for line (as ../agentmem/run_agentmem.py):
count of the query's whitespace terms found as substrings in each memory's lowercased text, ties in
id order. Writes rival_agentmem.json {index: [note ids]} for notes saved before the prompt."""
import json, os, sqlite3
HERE = os.path.dirname(os.path.abspath(__file__))
db = sqlite3.connect(f"file:{os.path.join(HERE, 'notes.db')}?mode=ro", uri=True)
files = {}
for nid, rel in db.execute("SELECT note_id, coalesce(rel, path) FROM note_files"):
    files.setdefault(nid, []).append(rel or "")
mems = sorted(((str(i), i, c, f"{h} fact project  {' '.join(files.get(i, []))} {b}".lower()) for i, c, h, b in db.execute(
    "SELECT id, coalesce(created_at,'9999'), coalesce(headline,''), content FROM insights "
    "WHERE origin='ledger' AND status IN ('active','superseded')")), key=lambda m: m[0])
cases = json.load(open(os.path.join(HERE, "cases.json"), encoding="utf-8"))
out = {}
for i, c in enumerate(cases):
    terms = [t for t in c["prompt"][:2000].lower().split() if t]
    hits = sorted(((sum(1 for t in terms if t in text), nid) for _, nid, cr, text in mems if cr < c["ts"]), key=lambda x: -x[0])
    out[str(i)] = [nid for s, nid in hits if s > 0][:20]
json.dump(out, open(os.path.join(HERE, "rival_agentmem.json"), "w"))
print("agentmem:", len(out), "cases")
