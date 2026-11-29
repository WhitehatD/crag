"""Mem0 on the same replay as crag: notes are added to Mem0 in the order they were saved, and
before each real prompt (oldest first) Mem0 holds exactly the notes saved before it. Mem0
extracts and updates its own memories with Haiku 5.5 and embeds with the same bge-small as
crag. A Mem0 memory credits every note that added or updated it (generous to Mem0).
Score: is a gold note behind any of Mem0's top 3, and its top DEPTH (default 20), for the same
query crag searches with, read at each prompt from the store as it stood then: Mem0 rewrites and
deletes memories as notes arrive, so its final store cannot be re-searched for this.
Usage: python run_mem0.py   (ANTHROPIC_API_KEY in env; MEM0_DIR for a fresh store)"""
import concurrent.futures as cf, inspect, json, os, sqlite3, sys, threading, time
os.environ["MEM0_TELEMETRY"] = "False"
sys.stdout.reconfigure(encoding="utf-8")
R = os.environ.get("CRAG_REPLAY_DIR", os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "replay", "out"))
HERE = os.environ.get("MEM0_DIR", os.path.dirname(os.path.abspath(__file__)))
os.makedirs(HERE, exist_ok=True)
DEPTH = int(os.environ.get("DEPTH", "20"))
from mem0 import Memory

m = Memory.from_config({
    "llm": {"provider": "anthropic", "config": {"model": "claude-haiku-5-5", "max_tokens": 2000, "enable_sampling_parameters": False}},
    "embedder": {"provider": "fastembed", "config": {"model": "BAAI/bge-small-en-v1.5", "embedding_dims": 384}},
    "vector_store": {"provider": "qdrant", "config": {"collection_name": "crag_replay", "path": os.path.join(HERE, "qdrant"),
                                                      "embedding_model_dims": 384, "on_disk": True}},
    "history_db_path": os.path.join(HERE, "history.db"),
})
import anthropic
# Mem0 builds its client with the SDK's 10-minute timeout: one hung call held the
# whole batch for 15 minutes. A minute, retried, instead.
m.llm.client = anthropic.Anthropic(timeout=60, max_retries=3)
# One ONNX thread per embedding: 24 calls each taking every core thrashed the
# machine (24 cores busy, no progress).
from fastembed import TextEmbedding
m.embedding_model.dense_model = TextEmbedding(model_name="BAAI/bge-small-en-v1.5", threads=1)
# Mem0's local Qdrant and its SQLite history are not thread-safe: parallel adds
# corrupted the collection (arrays of 4700 and 4699). The model calls stay
# parallel; every store call goes through one lock.
_store = threading.Lock()
def _locked(obj):
    for name in dir(obj):
        if name.startswith("_"): continue
        f = getattr(obj, name)
        if inspect.ismethod(f):
            def wrap(f=f):
                def g(*a, **k):
                    with _store: return f(*a, **k)
                return g
            setattr(obj, name, wrap())
_locked(m.vector_store); _locked(m.db)
AGENT = "crag-agents"
db = sqlite3.connect(f"file:{R}/ledger0.db?mode=ro", uri=True)
notes = db.execute("""SELECT id, coalesce(created_at,'9999'), coalesce(headline,''), content FROM insights
                      WHERE origin='ledger' AND status IN ('active','superseded') ORDER BY created_at, id""").fetchall()
data = json.load(open(f"{R}/dataset.json", encoding="utf-8"))
known = {n[0] for n in notes}
credit, lock = {}, threading.Lock()
done_path = os.path.join(HERE, "added.jsonl")
done = set()
if os.path.exists(done_path):
    for line in open(done_path, encoding="utf-8"):
        r = json.loads(line); done.add(r["note"])
        for mid in r["ids"]: credit.setdefault(mid, set()).add(r["note"])

def add(n):
    nid, _, head, content = n
    if nid in done: return
    text = (head + "\n" + content)[:4000]
    for attempt in range(4):
        try:
            out = m.add([{"role": "assistant", "content": text}], agent_id=AGENT, metadata={"note": nid})
            break
        except Exception as e:
            if attempt == 3: print("add failed", nid, e, flush=True); return
            time.sleep(5 * (attempt + 1))
    ids = [r["id"] for r in out.get("results", []) if r.get("event") in ("ADD", "UPDATE")]
    with lock:
        for mid in ids: credit.setdefault(mid, set()).add(nid)
        with open(done_path, "a", encoding="utf-8") as f: f.write(json.dumps({"note": nid, "ids": ids}) + "\n")

def last(o, role, chars=800):
    t = [x for r, x in o["context"] if r == role]
    return t[-1][-chars:] if t else ""

def search(q):
    r = m.search(q[:2000], filters={"agent_id": AGENT}, limit=DEPTH)
    return r.get("results", r) if isinstance(r, dict) else r

i = 0
hit = deep = n = 0
rows = []
pool = cf.ThreadPoolExecutor(16)
for o in sorted(data, key=lambda o: o["ts"]):
    gold = {g for g in o["gold"] if g in known}
    if not gold: continue
    batch = []
    while i < len(notes) and notes[i][1] < o["ts"]:
        batch.append(notes[i]); i += 1
    if batch:
        list(pool.map(add, batch))
        print(f"added {i}/{len(notes)} notes", flush=True)
    asst = last(o, "assistant")
    q = (o["prompt"] + "\n" + asst) if asst.strip() else o["prompt"]
    got = search(q)
    def behind(rs):
        b = set()
        for r in rs:
            b |= credit.get(r["id"], set())
            if isinstance(r.get("metadata"), dict) and "note" in r["metadata"]: b.add(r["metadata"]["note"])
        return b
    n += 1; hit += bool(gold & behind(got[:3])); deep += bool(gold & behind(got))
    rows.append(dict(ts=o["ts"], gold=sorted(gold), mem0=[r.get("memory") for r in got],
                     behind=[sorted(behind([r])) for r in got]))
    print(f"prompt {n}: mem0 top3 {hit}/{n} = {hit/n:.1%}, top{DEPTH} {deep}/{n} = {deep/n:.1%}", flush=True)
json.dump(rows, open(os.path.join(HERE, "mem0_rows.json"), "w", encoding="utf-8"), ensure_ascii=False)
print(f"\nMEM0 prompts {n} top3 {hit/n:.1%} top{DEPTH} {deep/n:.1%}")
