"""Letta arm: the archival memory built by ../letta/run_letta.py (one passage per note, bge-small),
searched through Letta's own archival-memory search with end_datetime = the prompt's time.
Writes rival_letta.json {index: [note ids]}.
Usage: python rival_letta.py   (Letta on LETTA_URL, default http://127.0.0.1:8283; a Python with fastembed)"""
import json, os, sys, threading, urllib.parse, urllib.request
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
sys.stdout.reconfigure(encoding="utf-8")
HERE = os.path.dirname(os.path.abspath(__file__))
URL = os.environ.get("LETTA_URL", "http://127.0.0.1:8283")
from fastembed import TextEmbedding
emb = TextEmbedding("BAAI/bge-small-en-v1.5")

class Embed(BaseHTTPRequestHandler):  # Letta embeds the query through this endpoint
    def log_message(self, *a): pass
    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)))
        inp = req.get("input"); inp = [inp] if isinstance(inp, str) else inp
        data = [{"object": "embedding", "index": i, "embedding": [float(x) for x in v]} for i, v in enumerate(emb.embed(inp))]
        body = json.dumps({"object": "list", "data": data, "model": req.get("model"), "usage": {"prompt_tokens": 0, "total_tokens": 0}}).encode()
        self.send_response(200); self.send_header("Content-Type", "application/json"); self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)
srv = ThreadingHTTPServer(("0.0.0.0", 6798), Embed); srv.daemon_threads = True
threading.Thread(target=srv.serve_forever, daemon=True).start()

def api(path):
    return json.load(urllib.request.urlopen(URL + path, timeout=300))
aid = next(a["id"] for a in api("/v1/agents/?" + urllib.parse.urlencode({"name": "crag-replay"})) if a["name"] == "crag-replay")
cases = json.load(open(os.path.join(HERE, "cases.json"), encoding="utf-8"))
out = {}
for i, c in enumerate(cases):
    end = datetime.fromisoformat(c["ts"].replace("Z", "+00:00")).astimezone(timezone.utc).isoformat()
    try:
        r = api(f"/v1/agents/{aid}/archival-memory/search?" + urllib.parse.urlencode({"query": c["prompt"][:2000], "top_k": 30, "end_datetime": end}))
    except Exception as e:
        print("search failed", i, e, flush=True); r = {}
    ids = []
    for p in r.get("results", []):
        nid = next((int(t[5:]) for t in p.get("tags") or [] if t.startswith("note:")), None)
        if nid is not None and nid not in ids: ids.append(nid)
    out[str(i)] = ids[:20]
json.dump(out, open(os.path.join(HERE, "rival_letta.json"), "w"))
print("letta:", len(out), "cases,", sum(map(len, out.values())) / len(out), "notes each")
