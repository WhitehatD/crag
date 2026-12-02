"""Supermemory arm (self-hosted supermemory/supermemory:0.0.9, server on SM_URL, default
http://127.0.0.1:6767). Builds one namespace from every note in notes.db (headline + text, the
note's save time as date and metadata.saved_ms), in MODE superrag (chunk + embed, no LLM) or memory
(its LLM extracts memories; needs the server pointed at an Anthropic key). Then each case's prompt
is searched in hybrid mode with filter saved_ms < the prompt's time, and the result texts whose
sources were all saved before the prompt are kept. Writes rival_supermemory.json {index: [texts]}.
Usage: MODE=superrag python rival_supermemory.py   (SM_KEY or the container's /data/api-key)"""
import json, os, sqlite3, subprocess, sys, time, urllib.request
from datetime import datetime
sys.stdout.reconfigure(encoding="utf-8")
HERE = os.path.dirname(os.path.abspath(__file__))
URL = os.environ.get("SM_URL", "http://127.0.0.1:6767")
MODE = os.environ.get("MODE", "superrag")
NS = f"crag-ab-{MODE}"
KEY = os.environ.get("SM_KEY") or subprocess.run(["docker", "exec", os.environ.get("SM_CONTAINER", "crag-bench-sm-ab"), "cat", "/data/api-key"],
    capture_output=True, text=True, env={**os.environ, "MSYS_NO_PATHCONV": "1"}, check=True).stdout.strip()

def api(method, path, body=None):
    req = urllib.request.Request(URL + path, method=method, data=json.dumps(body).encode() if body is not None else None,
                                 headers={"Authorization": f"Bearer {KEY}", "Content-Type": "application/json"})
    for a in range(6):
        try: return json.load(urllib.request.urlopen(req, timeout=180))
        except urllib.error.HTTPError as e:
            if e.code < 500 or a == 5: raise RuntimeError(f"{method} {path}: {e.code} {e.read()[:300]!r}")
        except OSError:
            if a == 5: raise
        time.sleep(3 * (a + 1))

ms = lambda ts: int(datetime.fromisoformat(ts.replace("Z", "+00:00")).timestamp() * 1000)
db = sqlite3.connect(f"file:{os.path.join(HERE, 'notes.db')}?mode=ro", uri=True)
notes = db.execute("""SELECT id, created_at, coalesce(headline,''), content FROM insights WHERE origin='ledger'
                      AND status IN ('active','superseded') AND created_at IS NOT NULL ORDER BY created_at, id""").fetchall()
saved = {n[0]: n[1] for n in notes}
cases = json.load(open(os.path.join(HERE, "cases.json"), encoding="utf-8"))
last_case = max(c["ts"] for c in cases)
notes = [n for n in notes if n[1] < last_case]
sent_path = os.path.join(HERE, f"sm_sent_{MODE}.txt")
sent = set(map(int, open(sent_path).read().split())) if os.path.exists(sent_path) else set()

def statuses():
    out, page = {}, 1
    while True:
        r = api("POST", f"/ns/{NS}/list/documents?page={page}&limit=100", {})
        for d in r["documents"]:
            nid = (d.get("metadata") or {}).get("note")
            if isinstance(nid, int): out[nid] = d["system"].get("status")
        if page >= r["pagination"]["totalPages"]: return out
        page += 1

todo = [n for n in notes if n[0] not in sent]
print(f"{len(notes)} notes, {len(todo)} to send", flush=True)
WINDOW, t0 = 40, time.time()
while True:
    st = statuses() if sent else {}
    busy = sum(1 for n in sent if st.get(n) not in ("done", "failed"))
    if todo and busy < WINDOW:
        batch, todo = todo[:WINDOW - busy], todo[WINDOW - busy:]
        docs = [{"content": (h + "\n" + c) if h else c, "id": f"{MODE}-{i}", "date": cr,
                 "metadata": {"note": i, "saved": cr, "saved_ms": ms(cr)}} for i, cr, h, c in batch]
        api("POST", f"/ns/{NS}/document/batch", {"documents": docs, "taskType": MODE})
        sent |= {b[0] for b in batch}
        open(sent_path, "a").write("".join(f"{b[0]}\n" for b in batch))
    done = sum(1 for n in sent if st.get(n) == "done")
    print(f"  {done}/{len(notes)} done, {busy} in flight, {time.time() - t0:.0f} s", flush=True)
    if not todo and busy == 0 and sent: break
    time.sleep(5)

def sources(r):
    out = []
    inc = r.get("included") or {}
    rel = inc.get("related") or {}
    items = [r, inc.get("document")] + [x for p in (rel.get("parents") or []) + [s for s in rel.get("siblings") or []
             if isinstance(s, dict) and s.get("relation") == "derives"] if isinstance(p, dict) for x in (p, p.get("document"))]
    for x in items:
        if isinstance(x, dict):
            nid = (x.get("metadata") or {}).get("note")
            if isinstance(nid, int): out.append(nid)
    return set(out)

def text(r):
    for k in ("memory", "chunk", "content", "text"):
        if isinstance(r.get(k), str) and r[k].strip(): return r[k]
    return ""

out = {}
for i, c in enumerate(cases):
    r = api("POST", f"/ns/{NS}/search", {"query": c["prompt"][:2000], "searchMode": "hybrid", "limit": 60, "threshold": 0,
            "include": {"documents": True, "related": True},
            "filter": {"operator": "and", "operands": [{"field": "saved_ms", "operator": "lt", "value": ms(c["ts"])}]}})
    keep = []
    for x in r.get("results", []):
        src = sources(x)
        if src and all(saved.get(s, "9999") < c["ts"] for s in src) and text(x) and text(x) not in keep:
            keep.append(text(x))
        if len(keep) == 40: break
    out[str(i)] = keep
json.dump(out, open(os.path.join(HERE, "rival_supermemory.json"), "w", encoding="utf-8"), ensure_ascii=False)
print("supermemory:", len(out), "cases,", sum(map(len, out.values())) / len(out), "results each")
