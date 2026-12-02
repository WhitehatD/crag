"""Supermemory (self-hosted supermemory/supermemory:0.0.9) in its product default, memory mode: each
conversation turn is one document (the turn's text, dated when it happened, metadata.saved_ms), from
which its model extracts memories. Its Anthropic calls go through sm_proxy (Claude Haiku 5.5,
counted). After-use run: each agent save is a document too. Before a test prompt every queued
document is processed; context: search(prompt) in its default hybrid mode, only documents saved
before the prompt. Needs the container crag-bench-sm-mem on :6767, started fresh."""
import json, os, subprocess, time, urllib.request
from datetime import datetime
from conversation import Conversation
import sm_proxy

URL = os.environ.get("SM_URL", "http://127.0.0.1:6767")
NS = os.environ.get("SM_NS", "ab")


def ms(ts):
    return int(datetime.fromisoformat(ts.replace("Z", "+00:00")).timestamp() * 1000)


class Adapter(Conversation):
    def __init__(self, work):
        super().__init__(work)
        sm_proxy.start()
        if os.environ.get("SM_KEY_FILE"):  # a server run directly, not in a container
            self.key = open(os.environ["SM_KEY_FILE"]).read().strip()
        else:
            self.key = subprocess.run(["docker", "exec", os.environ.get("SM_CONTAINER", "crag-bench-sm-mem"), "cat", "/data/api-key"],
                                      capture_output=True, text=True, env={**os.environ, "MSYS_NO_PATHCONV": "1"}, check=True).stdout.strip()
        self.batch, self.n = [], 0

    def api(self, method, path, body=None):
        req = urllib.request.Request(URL + path, method=method, data=json.dumps(body).encode() if body is not None else None,
                                     headers={"Authorization": f"Bearer {self.key}", "Content-Type": "application/json"})
        for a in range(6):
            try:
                return json.load(urllib.request.urlopen(req, timeout=300))
            except urllib.error.HTTPError as e:
                if e.code < 500 or a == 5:
                    raise
            except OSError:
                if a == 5:
                    raise
            time.sleep(3 * (a + 1))

    def _doc(self, text, ts):
        self.n += 1
        self.batch.append({"content": text[:8000], "id": f"t{self.n}", "date": ts, "metadata": {"saved_ms": ms(ts)}})
        if len(self.batch) >= 20:
            self._flush()

    def _flush(self):
        if self.batch:
            self.api("POST", f"/ns/{NS}/document/batch", {"documents": self.batch, "taskType": "memory"})
            self.batch = []

    def add_turn(self, prompt, reply, e):
        self._doc(f"user: {prompt[:3000]}\nassistant: {reply[:4000]}", e["ts"])

    def add_note(self, text, e):
        self._doc(text, e["ts"])

    def _wait(self):
        self._flush()
        while True:
            busy, page = 0, 1
            while True:
                r = self.api("POST", f"/ns/{NS}/list/documents?page={page}&limit=100", {})
                busy += sum(1 for d in r["documents"] if d["system"].get("status") not in ("done", "failed"))
                if page >= r["pagination"]["totalPages"]:
                    break
                page += 1
            if busy == 0:
                return
            time.sleep(5)

    def search(self, q, folder, ts):
        self._wait()
        r = self.api("POST", f"/ns/{NS}/search", {"query": q, "searchMode": "hybrid", "limit": 40, "threshold": 0,
                     "filter": {"operator": "and", "operands": [{"field": "saved_ms", "operator": "lt", "value": ms(ts)}]}})
        out = []
        for x in r.get("results", []):
            for k in ("memory", "chunk", "content", "text"):
                if isinstance(x.get(k), str) and x[k].strip():
                    out.append(x[k])
                    break
        return out

    def cost(self):
        return dict(sm_proxy.spent)

    def close(self):
        self._wait()
        super().close()
