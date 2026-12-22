"""What the replays of this folder share: a ledger wound back prompt by prompt, and the ways to
search it. Run in a folder that holds `dataset.json` (`dataset.py`) and `ledger.db`, a copy of the
ledger: notes are deleted from it. `CRAG_EXE` is the crag that is asked."""
import json, os, re, sqlite3, sys
import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE)); sys.path.insert(0, os.path.join(os.path.dirname(HERE), "perf"))
from crag import Ledger  # noqa: E402
from rig import rewind, scratch  # noqa: E402

sys.stdout.reconfigure(encoding="utf-8")
K = 8
data = json.load(open("dataset.json", encoding="utf-8"))
ledger = Ledger("ledger.db")
db = sqlite3.connect("ledger.db")
notes = {i: dict(project=p or "", created=c or "9999", status=s, sup=sb) for i, p, c, s, sb in db.execute(
    "SELECT id, project, created_at, status, superseded_by FROM insights WHERE origin='ledger'")}
# What each session did, before the ledger is packed.
touched, called = {}, {}
for s, at, p in db.execute("SELECT session_id, touched_at, path FROM working_set ORDER BY id"):
    touched.setdefault(s, []).append((at, p))
if db.execute("SELECT 1 FROM sqlite_master WHERE name = 'tool_calls'").fetchone():
    for s, at, tool, subject in db.execute("SELECT session_id, at, tool, subject FROM tool_calls ORDER BY id"):
        called.setdefault(s, []).append((at, tool, subject or ""))
from fastembed import TextEmbedding  # noqa: E402
emb = TextEmbedding("BAAI/bge-small-en-v1.5")
texts = db.execute("SELECT id, coalesce(headline,'') || ' ' || content FROM insights WHERE origin='ledger'").fetchall()
# Whole notes by their vectors: what a memory on a vector database does.
vec = dict(zip([i for i, _ in texts], (np.array(v, dtype=np.float32) for v in emb.embed([t[:2000] for _, t in texts]))))
fts = sqlite3.connect(":memory:")
fts.execute("CREATE VIRTUAL TABLE s USING fts5(t, tokenize='porter unicode61')")
fts.executemany("INSERT INTO s(rowid,t) VALUES(?,?)", texts)
# Nobody has it open while crag moves it over, and what winds it back sees it as it is then.
db.close()
ledger.index()
db = scratch("ledger.db")


def live(n, ts):
    m = notes.get(n)
    if not m or m["created"] >= ts or m["status"] in ("archived", "deleted"): return False
    s = m["sup"]
    return not (s in notes and notes[s]["created"] < ts)

def ids(q, proj, reply=None, record=None):
    """The notes crag finds, best first, asked as its prompt hook asks."""
    body = {"query": q[:3000], "limit": K, "reports_shown": True, "notes_only": True, "with_reply": reply, "record": record}
    if proj != "global": body["projects"] = [proj]
    return [h["id"] for h in ledger.recall(body)["hits"]]

def vector(q, ts):
    qv = np.array(list(emb.query_embed([q]))[0], dtype=np.float32)
    of = [i for i in vec if live(i, ts)]
    m = np.stack([vec[i] for i in of]) @ qv
    return [of[j] for j in np.argsort(-m)[:K]]

def bm25(q, ts):
    w = [x for x in re.findall(r"[A-Za-z0-9]{3,}", q.lower())][:40]
    if not w: return []
    rows = fts.execute("SELECT rowid FROM s WHERE s MATCH ? ORDER BY bm25(s) LIMIT 400", (" OR ".join(w),)).fetchall()
    return [r[0] for r in rows if live(r[0], ts)][:K]

def last(o, role, n=1, chars=800):
    t = [x for r, x in o["context"] if r == role]
    return " ".join(x[-chars:] for x in t[-n:])

def answered(o):
    """The prompt with the end of the reply it answers."""
    reply = last(o, "assistant")
    return o["prompt"] + "\n" + reply if reply.strip() else o["prompt"]

def files(o, n=5):
    out = []
    for at, p in reversed(touched.get(o["session"].replace(".jsonl", ""), [])):
        k = " ".join(p.replace("\\", "/").split("/")[-2:]).rsplit(".", 1)[0]
        if at < o["ts"] and k not in out: out.append(k)
    return " ".join(out[:n])

def queries(o, n=2):
    out = []
    for at, tool, subject in reversed(called.get(o["session"].replace(".jsonl", ""), [])):
        if at >= o["ts"] or not tool.endswith("crag__recall"): continue
        try: q = json.loads(subject).get("query")
        except Exception: q = None
        if q and q not in out: out.append(q)
    return " ".join(out[:n])

def prompts():
    """Each prompt with the notes it needed, newest first, on the ledger as it stood just before."""
    for o in sorted(data, key=lambda o: o["ts"], reverse=True):
        gold = {g for g in o["gold"] if g in notes}
        if gold:
            rewind(db, o["ts"])
            yield o, gold
