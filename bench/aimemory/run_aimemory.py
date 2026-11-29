"""ai-memory (akitaonrails, v3.6.5, zero-LLM default) on the same replay as crag, Mem0 and
Graphiti. Every note is written as a wiki page at once and indexed by ai-memory's own `reindex`
(its write path re-indexes after each page, hours for a 4,500-note ledger). Each real prompt is
then searched with ai-memory's ranked `memory_query` (FTS5 + entity + graph RRF), and the top 3
pages saved before the prompt are scored; a note saved later is skipped, as the other harnesses
never load it. Same query and top-3 rule as crag.
Usage: python run_aimemory.py <ai-memory.exe> <data dir>
       (CRAG_REPLAY_DIR holds ledger0.db and dataset.json)"""
import json, os, shutil, sqlite3, subprocess, sys, time, urllib.request
sys.stdout.reconfigure(encoding="utf-8")
EXE, DATA = sys.argv[1], os.path.abspath(sys.argv[2])
REPLAY = os.environ.get("CRAG_REPLAY_DIR", os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "replay", "out"))
HERE = os.path.dirname(os.path.abspath(__file__))
env = {**os.environ, "AI_MEMORY_DATA_DIR": DATA}
DEPTH = int(os.environ.get("DEPTH", "20"))

db = sqlite3.connect(f"file:{REPLAY}/ledger0.db?mode=ro", uri=True)
notes = db.execute("""SELECT id, coalesce(created_at,'9999'), coalesce(headline,''), content FROM insights
                      WHERE origin='ledger' AND status IN ('active','superseded')""").fetchall()
saved = {n[0]: n[1] for n in notes}
data = json.load(open(f"{REPLAY}/dataset.json", encoding="utf-8"))

# A clean store holding one scope, every note a page in it.
shutil.rmtree(DATA, ignore_errors=True)
subprocess.run([EXE, "init", "--data-dir", DATA], env=env, check=True, capture_output=True)
# Scope folders are named by id, each with a manifest naming it.
import uuid
root = os.path.join(DATA, "wiki", str(uuid.uuid4()))
proj = os.path.join(root, str(uuid.uuid4()))
os.makedirs(os.path.join(proj, "notes"), exist_ok=True)
open(os.path.join(root, "_meta.md"), "w").write("---\nworkspace: bench\ntype: Scope Manifest\n---\n")
open(os.path.join(proj, "_meta.md"), "w").write("---\nproject: ledger\ntype: Scope Manifest\n---\n")
for nid, created, head, content in notes:
    body = f"---\ntier: semantic\ntype: Note\n---\n# {head or 'note ' + str(nid)}\n{content}"[:20000]
    open(os.path.join(proj, "notes", f"{nid}.md"), "w", encoding="utf-8").write(body)
# The wiki is a git repository that init only half creates; reindex validates it.
subprocess.run(["git", "init", "-q", os.path.join(DATA, "wiki")], check=True)
# reindex rebuilds the store from wiki/ only into an empty database; init made one.
for f in os.listdir(os.path.join(DATA, "db")):
    os.remove(os.path.join(DATA, "db", f))
t = time.time()
r = subprocess.run([EXE, "reindex", "--data-dir", DATA], env=env, capture_output=True, text=True)
print(f"reindex of {len(notes)} pages: {time.time() - t:.0f} s, exit {r.returncode}", flush=True)
if r.returncode:
    print(r.stderr[-2000:]); sys.exit(1)

server = subprocess.Popen([EXE, "serve", "--transport", "http", "--data-dir", DATA], env=env,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
TOKEN = open(os.path.join(DATA, "auth-tokens", "default"), encoding="utf-8").read().strip()
bind = next(l.split('"')[1] for l in open(os.path.join(DATA, "config.toml"), encoding="utf-8") if l.startswith("bind ="))
URL = f"http://{bind}/mcp"
for _ in range(100):
    try:
        urllib.request.urlopen(f"http://{bind}/healthz", timeout=1); break
    except Exception:
        time.sleep(0.2)


def query(q):
    body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "memory_query", "arguments": {
        "workspace": "bench", "project": "ledger", "query": q, "limit": 100}}}
    req = urllib.request.Request(URL, data=json.dumps(body).encode(), headers={
        "Content-Type": "application/json", "Accept": "application/json, text/event-stream",
        "Authorization": f"Bearer {TOKEN}"})
    raw = urllib.request.urlopen(req, timeout=60).read().decode("utf-8")
    if raw.startswith("data:") or "\ndata:" in raw or raw.startswith("event:"):
        raw = next(l[5:] for l in raw.splitlines() if l.startswith("data:"))
    r = json.loads(raw)
    if "error" in r or r.get("result", {}).get("isError"):
        raise RuntimeError(str(r)[:300])
    return json.loads(r["result"]["content"][0]["text"]).get("hits", [])


def last(o, role, chars=800):
    t = [x for r, x in o["context"] if r == role]
    return t[-1][-chars:] if t else ""


hit = n = 0
rows = []
try:
    for o in sorted(data, key=lambda o: o["ts"]):
        gold = {g for g in o["gold"] if g in saved}
        if not gold:
            continue
        asst = last(o, "assistant")
        q = ((o["prompt"] + "\n" + asst) if asst.strip() else o["prompt"])[:2000]
        try:
            hits = query(q)
        except Exception as e:
            print("query failed", e, flush=True); hits = []
        top = []
        for h in hits:
            p = h.get("path", "")
            if p.startswith("notes/") and p.endswith(".md"):
                nid = int(p[6:-3])
                if saved.get(nid, "9999") < o["ts"]:
                    top.append(nid)
            if len(top) == DEPTH:
                break
        n += 1
        hit += bool(gold & set(top[:3]))
        rows.append(dict(ts=o["ts"], gold=sorted(gold), behind=top))
finally:
    server.kill()
json.dump(rows, open(os.path.join(HERE, "aimemory_rows.json"), "w", encoding="utf-8"))
print(f"AI-MEMORY prompts {n} top3 {hit}/{n} = {hit/n:.1%}")
