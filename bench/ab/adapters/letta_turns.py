"""Letta (letta/letta:0.16.8) through its archival memory: each conversation turn is written as one
archival passage (the agent's archival_memory_insert, as its REST endpoint), dated when it happened;
embedder bge-small served to the container. After-use run: each agent save is a passage too.
Context: its archival-memory search for the prompt (the code behind archival_memory_search), only
passages dated before the prompt. Needs the container crag-bench-letta on :8283."""
import json, os, threading, urllib.parse, urllib.request
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from conversation import Conversation
from fastembed import TextEmbedding

URL = os.environ.get("LETTA_URL", "http://127.0.0.1:8283")
EMB = TextEmbedding("BAAI/bge-small-en-v1.5")


class Embed(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)))
        inp = req.get("input"); inp = [inp] if isinstance(inp, str) else inp
        data = [{"object": "embedding", "index": i, "embedding": [float(x) for x in v]} for i, v in enumerate(EMB.embed(inp))]
        body = json.dumps({"object": "list", "data": data, "model": req.get("model"), "usage": {"prompt_tokens": 0, "total_tokens": 0}}).encode()
        self.send_response(200); self.send_header("Content-Type", "application/json"); self.send_header("Content-Length", str(len(body)))
        self.end_headers(); self.wfile.write(body)


def api(method, path, body=None):
    req = urllib.request.Request(URL + path, method=method, data=json.dumps(body).encode() if body is not None else None,
                                 headers={"Content-Type": "application/json"})
    return json.load(urllib.request.urlopen(req, timeout=300))


class Adapter(Conversation):
    def __init__(self, work):
        super().__init__(work)
        srv = ThreadingHTTPServer(("0.0.0.0", 6798), Embed); srv.daemon_threads = True
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        name = "ab-" + os.path.basename(work)
        agent = next((a for a in api("GET", "/v1/agents/?" + urllib.parse.urlencode({"name": name})) if a["name"] == name), None)
        if agent is None:
            agent = api("POST", "/v1/agents/", {"name": name, "model": "letta/letta-free", "memory_blocks": [], "include_base_tools": True,
                        "embedding_config": {"embedding_endpoint_type": "openai", "embedding_endpoint": os.environ.get("LETTA_EMBED_URL", "http://host.docker.internal:6798/v1"),
                                             "embedding_model": "BAAI/bge-small-en-v1.5", "embedding_dim": 384,
                                             "embedding_chunk_size": 300, "batch_size": 32}})
        self.aid = agent["id"]

    def _insert(self, text, ts):
        try:
            api("POST", f"/v1/agents/{self.aid}/archival-memory", {"text": text[:8000], "created_at": ts})
        except Exception:
            self.spent["failed"] = self.spent.get("failed", 0) + 1

    def add_turn(self, prompt, reply, e):
        self._insert(f"user: {prompt[:3000]}\nassistant: {reply[:4000]}", e["ts"])

    def add_note(self, text, e):
        self._insert(text, e["ts"])

    def search(self, q, folder, ts):
        end = datetime.fromisoformat(ts.replace("Z", "+00:00")).astimezone(timezone.utc).isoformat()
        try:
            r = api("GET", f"/v1/agents/{self.aid}/archival-memory/search?" + urllib.parse.urlencode({"query": q, "top_k": 20, "end_datetime": end}))
        except Exception:
            return []
        return [p.get("content", "") for p in r.get("results", [])]
