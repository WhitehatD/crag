"""Replay the operator's real prompts against the ledger as it stood just before each one.
Gold: the notes the agent went and opened (recall source_id) or cited after that prompt.
Arms, top 8 each: crag's prompt hook, crag ranking unfiltered, plain vector search (whole-note
bge cosine, what a vector-DB memory does), BM25, and the agent's own later queries through crag.
Usage: python replay.py <daemon url>   (daemon must run on ledger.db, a copy; notes are deleted from it)"""
import json, re, sqlite3, sys, urllib.request
import numpy as np


def crag_auth(url):
    """The token the crag daemon at `url` wrote for this account."""
    import os as _os
    port = url.rstrip("/").rsplit(":", 1)[-1].split("/")[0]
    path = _os.path.join(_os.path.expanduser("~"), ".crag", f"daemon-{port}.token")
    try:
        return {"authorization": "Bearer " + open(path).read().strip()}
    except OSError:
        return {}
sys.stdout.reconfigure(encoding="utf-8")
URL = sys.argv[1]
K = 8
data = json.load(open("dataset.json", encoding="utf-8"))
db = sqlite3.connect("ledger.db")
notes = {i: dict(project=p or "", created=c or "9999", status=s, sup=sb) for i, p, c, s, sb in db.execute(
    "SELECT id, project, created_at, status, superseded_by FROM insights WHERE origin='ledger'")}
vec = {i: np.frombuffer(v, dtype=np.float32) for i, v in db.execute("SELECT source_id, vector FROM source_embeddings")}
from fastembed import TextEmbedding
emb = TextEmbedding("BAAI/bge-small-en-v1.5")
fts = sqlite3.connect(":memory:")
fts.execute("CREATE VIRTUAL TABLE s USING fts5(t, tokenize='porter unicode61')")
fts.executemany("INSERT INTO s(rowid,t) VALUES(?,?)", db.execute(
    "SELECT id, coalesce(headline,'') || ' ' || content FROM insights WHERE origin='ledger'"))

def live(n, ts):
    m = notes.get(n)
    if not m or m["created"] >= ts or m["status"] in ("archived", "deleted"): return False
    s = m["sup"]
    return not (s in notes and notes[s]["created"] < ts)

def post(body):
    r = urllib.request.Request(URL + "/recall", data=json.dumps(body).encode(), headers={"content-type": "application/json", **crag_auth(URL)})
    return json.load(urllib.request.urlopen(r, timeout=60))

def crag(q, proj):
    body = {"query": q, "limit": K, "reports_shown": True}
    if proj != "global": body["projects"] = [proj]
    return post(body)["hits"]

def hook(hits, proj):
    out, elsewhere = [], 0
    for h in hits:
        r = h["relevance"]
        if not (r["score"] >= 0.34 and (r["terms"] < 2 or r["matched"] >= 2)): continue
        p = h.get("project") or ""
        if p and p != proj:
            if elsewhere == 1: continue
            elsewhere += 1
        out.append(h)
    return [h["id"] for h in out]

def vector(q, ts):
    qv = np.array(list(emb.query_embed([q]))[0], dtype=np.float32)
    ids = [i for i in vec if live(i, ts)]
    m = np.stack([vec[i] for i in ids]) @ qv
    return [ids[j] for j in np.argsort(-m)[:K]]

def bm25(q, ts):
    w = [x for x in re.findall(r"[A-Za-z0-9]{3,}", q.lower())][:40]
    if not w: return []
    rows = fts.execute("SELECT rowid FROM s WHERE s MATCH ? ORDER BY bm25(s) LIMIT 400", (" OR ".join(w),)).fetchall()
    return [r[0] for r in rows if live(r[0], ts)][:K]

def forget_after(ts):
    gone = [i for i, m in notes.items() if m["created"] >= ts]
    if not gone: return
    marks = ",".join(map(str, gone))
    db.execute(f"UPDATE insights SET status='active', superseded_by=NULL, superseded_at=NULL WHERE superseded_by IN ({marks}) AND status='superseded'")
    for t, col in [("note_refs", "note_id"), ("note_refs", "ref_id"), ("note_sentences", "note_id"), ("note_files", "note_id")]:
        db.execute(f"DELETE FROM {t} WHERE {col} IN ({marks})")
    db.execute(f"DELETE FROM insights WHERE id IN ({marks})")
    db.commit()


def last(o, role, n=1, chars=800):
    t=[x for r,x in o["context"] if r==role]
    return " ".join(x[-chars:] for x in t[-n:])
def rrf(*lists):
    f={}
    for l in lists:
        for r,i in enumerate(l): f[i]=f.get(i,0)+1/(2+r)
    return sorted(f,key=lambda i:-f[i])

import os
def ids(q,p):
    b={"query":q[:3000],"limit":8,"reports_shown":True,"notes_only":True}
    if p!="global": b["projects"]=[p]
    return [h["id"] for h in post(b)["hits"]]
def files(o,n=5):
    s=o["session"].replace(".jsonl","")
    rows=db.execute("select path from working_set where session_id=? and touched_at<? order by id desc limit 60",(s,o["ts"])).fetchall()
    out=[]
    for (p,) in rows:
        p=p.replace("\\","/"); k=" ".join(p.split("/")[-2:]).rsplit(".",1)[0]
        if k not in out: out.append(k)
    return " ".join(out[:n])
def queries(o,n=2):
    s=o["session"].replace(".jsonl","")
    rows=db.execute("select subject from tool_calls where session_id=? and at<? and tool like '%crag__recall' order by id desc limit 10",(s,o["ts"])).fetchall()
    out=[]
    for (j,) in rows:
        try: q=json.loads(j).get("query")
        except Exception: q=None
        if q and q not in out: out.append(q)
    return " ".join(out[:n])

def calltext(tool,subj):
    try: v=json.loads(subj)
    except Exception: v=subj
    if isinstance(v,dict):
        parts=[str(x) for k,x in v.items() if k in ("file_path","path","pattern","query","command","url","description","prompt")] or [str(x) for x in v.values()]
        t=" ".join(parts)
    else: t=str(v or "")
    t=t.replace("\\","/")
    words=[]
    for w in t.split():
        if "/" in w: w=" ".join(w.strip("'\"").split("/")[-2:])
        words.append(w)
    return " ".join(words)[:400]
def turn_calls(o):
    s=o["session"].replace(".jsonl","")
    out=[]
    for tool,subj in db.execute("select tool,subject from tool_calls where session_id=? and at>? order by id limit 60",(s,o["ts"])):
        if "crag" in tool: break
        if tool in ("TaskCreate","TaskUpdate","TaskList","ScheduleWakeup","TodoWrite"): continue
        t=calltext(tool,subj or "")
        if len(t)>=8: out.append(t)
    return out
BUDGETS=[0,1,2,3,5]
arms=[f"intool budget {b}" for b in BUDGETS]+["intool+prompt ctx budget 3"]
score={a:0 for a in arms}; n=0; deliv={a:0 for a in arms}
for o in sorted(data,key=lambda o:o["ts"],reverse=True):
    gold={g for g in o["gold"] if g in notes}
    if not gold: continue
    forget_after(o["ts"])
    calls=turn_calls(o)
    if not calls: continue
    q=o["prompt"]; p=o["project"]; asst=last(o,"assistant")
    w=(q+"\n"+asst[-800:]) if asst.strip() else q
    F=files(o); Q=queries(o)
    base=ids(w,p); side=ids(F+" "+Q,p) if (F or Q) else []
    shown=rrf(base,side)[:3]
    tops=[ids(c,p)[:3] for c in calls]
    ctx=[ids(c+"\n"+q[:300],p)[:3] for c in calls]
    n+=1
    for b in BUDGETS:
        got=set(shown); extra=0
        for t in tops:
            if extra>=b: break
            new=[x for x in t if x not in got][:1]
            if new: got|=set(new); extra+=1
        score[f"intool budget {b}"]+=bool(gold&got); deliv[f"intool budget {b}"]+=extra
    got=set(shown); extra=0
    for t in ctx:
        if extra>=3: break
        new=[x for x in t if x not in got][:1]
        if new: got|=set(new); extra+=1
    score["intool+prompt ctx budget 3"]+=bool(gold&got); deliv["intool+prompt ctx budget 3"]+=extra
    if n%20==0: print(n,score,flush=True)
print("prompts with tool calls in the turn",n)
for k in arms: print(f"{k:28s} found {score[k]/n:6.1%}  extra notes/turn {deliv[k]/n:.1f}")
