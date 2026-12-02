"""Letta (letta/letta:0.16.8, the last server release with MemGPT-style archival memory) on the
same replay as crag, Mem0, Zep, ai-memory and agentmem.

One Letta agent holds the ledger in its archival memory: every note is one passage (headline +
text), inserted through the agent's archival-memory endpoint (POST /v1/agents/{id}/archival-memory)
with created_at = the time the note was saved and a tag naming the note. Letta stores the whole
text as one passage (no chunking) and embeds it. Each real prompt is then searched with the query
every system gets through GET /v1/agents/{id}/archival-memory/search, which runs the same code as
the agent's own archival_memory_search tool: a self-hosted (non-Turbopuffer) archive is ranked by
pgvector cosine distance. end_datetime = the prompt's time, so Letta itself returns only passages
saved before the prompt; the harness also drops any note saved at or after it. Archival passages
are never rewritten after insert, so the finished store, filtered by time, is the store as it
stood at each prompt. Score: a gold note in the top 3, and in the top DEPTH (default 20).

No generative LLM runs anywhere in this path: neither insert nor search calls one, and the agent
never steps. Its llm_config is the letta/letta-free handle the server ships with, only because an
agent must name one; it is never called (insert's token-limit check then uses Letta's local
approximate counter, not Anthropic's count_tokens API).

Embedder: BAAI/bge-small-en-v1.5 (384d), the same model crag embeds with, run by fastembed inside
this script and served to the container as an OpenAI-compatible /v1/embeddings endpoint
(host.docker.internal:6798). Letta's openai embedding client points there with a dummy key;
nothing goes to OpenAI.

Departures from the product default, all deliberate:
- Embedder: local bge-small instead of Letta's default (its hosted letta-free endpoint, or
  OpenAI text-embedding-3-small with an OpenAI key).
- Writes: the notes are inserted directly. In a running Letta agent the LLM decides what to put
  in archival memory (archival_memory_insert) in its own words.
- Reads: the query is given to the search endpoint directly. A running agent writes its own
  query for archival_memory_search when it decides to search, and pages 5 results at a time;
  here top_k = DEPTH and the query is the one every system gets.

Container:
  docker run -d --name crag-bench-letta -p 127.0.0.1:8283:8283 \
    -v crag-bench-letta-pg:/var/lib/postgresql/data -e LETTA_TELEMETRY_ENABLED=false letta/letta:0.16.8
Usage: CRAG_REPLAY_DIR=<dir with ledger.db, dataset.json> python run_letta.py
  (a Python with fastembed, e.g. the mem0 bench venv)
  env: DEPTH=20, LIMIT=<prompts>, LETTA_URL=http://127.0.0.1:8283, WORKERS=4 (parallel inserts)
Resumable: the agent is found by name and notes already in its archive are not inserted again."""
import base64, concurrent.futures as cf, json, os, sqlite3, sys, threading, time, urllib.parse, urllib.request
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import numpy as np

sys.stdout.reconfigure(encoding="utf-8")
R = os.environ["CRAG_REPLAY_DIR"]
HERE = os.path.dirname(os.path.abspath(__file__))
DEPTH = int(os.environ.get("DEPTH", "20"))
LIMIT = int(os.environ.get("LIMIT", "0")) or None
URL = os.environ.get("LETTA_URL", "http://127.0.0.1:8283")
WORKERS = int(os.environ.get("WORKERS", "4"))
AGENT = "crag-replay"
EMBED_PORT = 6798
MODEL = "BAAI/bge-small-en-v1.5"

# ---- the embedder: bge-small, served as OpenAI /v1/embeddings to the container ----
from fastembed import TextEmbedding

emb = TextEmbedding(model_name=MODEL, threads=4)
emb_lock = threading.Lock()


class Embed(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)))
        texts = req["input"] if isinstance(req["input"], list) else [req["input"]]
        with emb_lock:
            vecs = [np.asarray(v, dtype=np.float32) for v in emb.embed(texts)]
        b64 = req.get("encoding_format") == "base64"
        out = json.dumps({"object": "list", "model": req.get("model", MODEL), "usage": {"prompt_tokens": 0, "total_tokens": 0},
                          "data": [{"object": "embedding", "index": i,
                                    "embedding": base64.b64encode(v.tobytes()).decode() if b64 else v.tolist()}
                                   for i, v in enumerate(vecs)]}).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(out)))
        self.end_headers()
        self.wfile.write(out)


srv = ThreadingHTTPServer(("127.0.0.1", EMBED_PORT), Embed)
srv.daemon_threads = True
threading.Thread(target=srv.serve_forever, daemon=True).start()


# ---- Letta ----
def api(method, path, body=None, timeout=300):
    req = urllib.request.Request(URL + path, method=method, data=json.dumps(body).encode() if body is not None else None,
                                 headers={"Content-Type": "application/json"})
    for attempt in range(5):
        try:
            return json.load(urllib.request.urlopen(req, timeout=timeout))
        except urllib.error.HTTPError as e:
            msg = e.read()[:400]
            if e.code < 500 or attempt == 4:
                raise RuntimeError(f"{method} {path}: {e.code} {msg!r}")
        except OSError:
            if attempt == 4:
                raise
        time.sleep(2 * (attempt + 1))


EMBEDDING = {"embedding_endpoint_type": "openai", "embedding_endpoint": f"http://host.docker.internal:{EMBED_PORT}/v1",
             "embedding_model": MODEL, "embedding_dim": 384, "embedding_chunk_size": 300, "batch_size": 32}
agent = next((a for a in api("GET", "/v1/agents/?" + urllib.parse.urlencode({"name": AGENT})) if a["name"] == AGENT), None)
if agent is None:
    agent = api("POST", "/v1/agents/", {"name": AGENT, "model": "letta/letta-free", "embedding_config": EMBEDDING,
                                        "memory_blocks": [], "include_base_tools": True})
AID = agent["id"]
print(f"agent {AID}, embedding {agent['embedding_config']['embedding_model']} @ {agent['embedding_config']['embedding_endpoint']}", flush=True)

db = sqlite3.connect(f"file:{R}/ledger.db?mode=ro", uri=True)
notes = db.execute("""SELECT id, coalesce(created_at,'9999'), coalesce(headline,''), content FROM insights
                      WHERE origin='ledger' AND status IN ('active','superseded') ORDER BY created_at, id""").fetchall()
saved = {n[0]: n[1] for n in notes}
data = json.load(open(f"{R}/dataset.json", encoding="utf-8"))


def note_of(tags):
    for t in tags or []:
        if t.startswith("note:"):
            return int(t[5:])
    return None


have = set()
after = None
while True:
    q = {"limit": 1000, **({"after": after} if after else {})}
    page = api("GET", f"/v1/agents/{AID}/archival-memory?" + urllib.parse.urlencode(q))
    if not page:
        break
    have |= {note_of(p.get("tags")) for p in page}
    after = page[-1]["id"]
    if len(page) < 1000:
        break
have.discard(None)


def insert(n):
    nid, created, head, content = n
    text = (head + "\n" + content) if head else content
    api("POST", f"/v1/agents/{AID}/archival-memory", {"text": text, "tags": [f"note:{nid}"], "created_at": created})


todo = [n for n in notes if n[0] not in have]
t0 = time.time()
if todo:
    print(f"inserting {len(todo)} notes ({len(have)} already in the archive)", flush=True)
    with cf.ThreadPoolExecutor(WORKERS) as pool:
        for k, _ in enumerate(pool.map(insert, todo), 1):
            if k % 250 == 0 or k == len(todo):
                print(f"  {k}/{len(todo)} inserted, {time.time() - t0:.0f} s", flush=True)
t_ingest = time.time() - t0


def last(o, role, chars=800):
    t = [x for r, x in o["context"] if r == role]
    return t[-1][-chars:] if t else ""


def search(q, ts):
    end = datetime.fromisoformat(ts.replace("Z", "+00:00")).astimezone(timezone.utc).isoformat()
    r = api("GET", f"/v1/agents/{AID}/archival-memory/search?" + urllib.parse.urlencode(
        {"query": q, "top_k": DEPTH + 10, "end_datetime": end}))
    return r.get("results", [])


t1 = time.time()
n = top3 = deep = 0
rows = []
for o in sorted(data, key=lambda o: o["ts"]):
    gold = {g for g in o["gold"] if g in saved}
    if not gold:
        continue
    if LIMIT and n >= LIMIT:
        break
    asst = last(o, "assistant")
    q = ((o["prompt"] + "\n" + asst) if asst.strip() else o["prompt"])[:2000]
    try:
        res = search(q, o["ts"])
    except Exception as e:
        print("search failed", e, flush=True); res = []
    behind = []
    for r in res:
        nid = note_of(r.get("tags"))
        if nid is not None and nid not in behind and saved.get(nid, "9999") < o["ts"]:
            behind.append(nid)
    behind = behind[:DEPTH]
    n += 1
    top3 += bool(gold & set(behind[:3]))
    deep += bool(gold & set(behind))
    rows.append(dict(ts=o["ts"], gold=sorted(gold), behind=behind))
    if n % 10 == 0:
        print(f"prompt {n}: top3 {top3}/{n} = {top3 / n:.1%}, top{DEPTH} {deep}/{n} = {deep / n:.1%}", flush=True)
srv.shutdown()
json.dump(rows, open(os.path.join(HERE, "letta_rows.json"), "w", encoding="utf-8"))
print(f"\nLETTA prompts {n} top3 {top3}/{n} = {top3 / n:.1%} top{DEPTH} {deep}/{n} = {deep / n:.1%}")
print(f"ingest {t_ingest:.0f} s, search {time.time() - t1:.0f} s")
