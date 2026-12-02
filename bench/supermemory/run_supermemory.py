"""Supermemory (self-hosted server, supermemory/supermemory:0.0.9 "local") on the same replay as
crag, Mem0, Zep, ai-memory, agentmem and Letta.

Every note saved before the last replayed prompt becomes one Supermemory document (headline +
text, id <mode>-<note id>, date = when the note was saved, metadata {note, saved, saved_ms}) in
one namespace, sent oldest first through the batch endpoint, as Supermemory's guide to backfilling
historical data says. The store is built once. Each real prompt is then searched with the query
every system gets, in Supermemory's default search mode, hybrid (memories and document chunks in
one list), limit 100, with the filter saved_ms < the prompt's time, so the server ranks only what
was saved before the prompt (memories carry their document's metadata, so the filter holds for
them too). A result credits every note it came from: a chunk its document; a memory its document,
the documents of the earlier versions it updates and of the memories it was derived from (Mem0
likewise credits every note that added or updated a memory). A result with any source saved at
or after the prompt is skipped. Score: a gold note among the first 3 distinct notes behind the
results, and among the first DEPTH (default 20).

MODE=memory (default) is Supermemory's product default: taskType "memory", dreaming "dynamic".
The server's LLM extracts memories from groups of related notes ("dreaming") and links them into
its graph. Self-hosted, its Anthropic provider is hard-wired to claude-haiku-4-5. Here the server
talks to a proxy in this script (ANTHROPIC_BASE_URL). The proxy sets the model to
claude-haiku-5-5, drops the sampling parameters Haiku 5.5 refuses (temperature, top_p, top_k),
adds the real key, logs the tokens of every call (SM_DIR/sm_llm_usage.jsonl) and refuses every
call once BUDGET dollars (default 30) are spent. The container holds only a placeholder key, so
nothing is spent while this script is not running. A probe of the first 20 notes
(MODE=memory NOTES_MAX=20) made 61 calls, about 40k input and 1.7k output tokens per note:
$0.0049 per note, about $22 for the 4,526 notes the replay needs.
MODE=superrag is taskType "superrag": chunk, embed and index only, no LLM and no memories.

The one departure from the replay the other systems get (memory mode): the store is built once
from every note and searched as it finally stands. It is not rebuilt before each prompt, as
Mem0's was. Supermemory's dynamic dreaming groups related notes over minutes (18 minutes for the
first 20 notes here), so rebuilding it live over the replay's 174 store states would take days.
What that changes: a memory formed from an earlier note and later updated by a later one is
searched in its updated form, which carries the later note and is skipped, so Supermemory can lose
a fact it held at the time of the prompt. A memory formed only from earlier notes may also have
been grouped with notes saved later. For superrag nothing changes: chunks are never rewritten.

Other departures, deliberate:
- Model: claude-haiku-5-5 instead of the hard-wired claude-haiku-4-5 (memory mode).
- Prompt caching (memory mode, CACHE=1): the proxy marks a system prompt over 8,000 characters
  cache_control ephemeral, which the server does not do. It changes the price of a call, not
  its output.
- Embedder: Xenova/bge-small-en-v1.5 (384d), the same model crag embeds with, instead of the
  default Xenova/bge-base-en-v1.5 (768d). Both are Supermemory's own local ONNX embedders.
- threshold 0 instead of 0.3, so that DEPTH results come back. It removes a cut-off and does not
  reorder. Each row keeps the similarities, so the 0.3 cut can be re-applied afterwards.
- SUPERMEMORY_INGEST_CONCURRENCY=4 (default 2), a throughput setting. Documents are sent WINDOW
  (default 40) at a time: with all 3,600 queued at once, the 0.0.9 server processed 10 a minute.
- SUPERMEMORY_EMBEDDING_RAM_LIMIT=5gb (default 1gb): the store's own growth past ~3,100 notes held
  the default limit, and the queue paused for good ("waiting for it to drop").

Container (fresh volume; no real key in it):
  docker run -d --name crag-bench-supermemory --init -p 127.0.0.1:6767:6767 \\
    -v crag-bench-supermemory:/data \\
    -e ANTHROPIC_API_KEY=sk-ant-placeholder-the-bench-proxy-injects-the-key \\
    -e ANTHROPIC_BASE_URL=http://host.docker.internal:6799/v1 \\
    -e SUPERMEMORY_DISABLE_TELEMETRY=1 -e SUPERMEMORY_NO_UPDATE_CHECK=1 -e SUPERMEMORY_INGEST_CONCURRENCY=4 \\
    -e SUPERMEMORY_EMBEDDING_RAM_LIMIT=5gb \\
    -e SUPERMEMORY_EMBEDDING_PROVIDER=local -e SUPERMEMORY_EMBEDDING_MODEL=Xenova/bge-small-en-v1.5 \\
    -e SUPERMEMORY_EMBEDDING_DIMENSIONS=384 supermemory/supermemory:0.0.9
Usage: CRAG_REPLAY_DIR=<dir with ledger.db, dataset.json> MODE=memory|superrag python run_supermemory.py
  (ANTHROPIC_API_KEY in env for MODE=memory)
  env: DEPTH=20, LIMIT=<prompts>, BUDGET=30, WINDOW=40, SM_DIR (progress + usage log),
       NOTES_MAX=<n> (cost probe: ingest the first n notes, print the measured cost, stop)
Resumable: notes already sent are listed in SM_DIR/sent_<mode>.jsonl and not sent again. The spend
so far is read back from the usage log, so BUDGET covers every run against the same SM_DIR.
Writes supermemory_rows.json (memory) or supermemory_superrag_rows.json next to this file."""
import concurrent.futures as cf, http.client, json, os, sqlite3, ssl, subprocess, sys, threading, time
import urllib.request
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.stdout.reconfigure(encoding="utf-8")
R = os.environ["CRAG_REPLAY_DIR"]
HERE = os.path.dirname(os.path.abspath(__file__))
STATE = os.environ.get("SM_DIR", HERE)
os.makedirs(STATE, exist_ok=True)
MODE = os.environ.get("MODE", "memory")
DEPTH = int(os.environ.get("DEPTH", "20"))
LIMIT = int(os.environ.get("LIMIT", "0")) or None
NOTES_MAX = int(os.environ.get("NOTES_MAX", "0")) or None
BUDGET = float(os.environ.get("BUDGET", "30"))
WINDOW = int(os.environ.get("WINDOW", "40"))
CACHE = os.environ.get("CACHE", "1") == "1"
URL = os.environ.get("SM_URL", "http://127.0.0.1:6767")
CONTAINER = os.environ.get("SM_CONTAINER", "crag-bench-supermemory")
NS = f"crag-replay-{MODE}"
MODEL = "claude-haiku-5-5"
PRICE_IN, PRICE_OUT = 0.10, 0.50  # USD per million tokens, Haiku 5.5

# ---- the LLM proxy: Supermemory's Anthropic calls, on Haiku 5.5, counted and capped ----
usage_path = os.path.join(STATE, "sm_llm_usage.jsonl")
usage_lock = threading.Lock()
spent = {"calls": 0, "in": 0, "out": 0, "cache_read": 0, "cache_write": 0, "errors": 0, "refused": 0}


def cost():
    return (spent["in"] + spent["cache_write"] * 1.25 + spent["cache_read"] * 0.1) * PRICE_IN / 1e6 \
        + spent["out"] * PRICE_OUT / 1e6


def load_spent():
    if os.path.exists(usage_path):
        for line in open(usage_path, encoding="utf-8"):
            e = json.loads(line)
            spent["calls"] += 1
            spent["errors"] += e["status"] >= 400
            for k in ("in", "out", "cache_read", "cache_write"):
                spent[k] += e.get(k, 0)


def record(entry):
    with usage_lock:
        spent["calls"] += 1
        for k in ("in", "out", "cache_read", "cache_write"):
            spent[k] += entry.get(k, 0)
        spent["errors"] += entry["status"] >= 400
        with open(usage_path, "a", encoding="utf-8") as f:
            f.write(json.dumps(entry) + "\n")


def take_usage(u, e):
    if not isinstance(u, dict):
        return
    for src, dst in (("input_tokens", "in"), ("output_tokens", "out"),
                     ("cache_read_input_tokens", "cache_read"), ("cache_creation_input_tokens", "cache_write")):
        if isinstance(u.get(src), int):
            e[dst] = max(e.get(dst, 0), u[src])


class Proxy(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("content-length") or 0))
        if cost() >= BUDGET:
            out = json.dumps({"type": "error", "error": {"type": "invalid_request_error",
                                                         "message": "bench budget spent"}}).encode()
            self.send_response(400)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(out)))
            self.end_headers()
            self.wfile.write(out)
            spent["refused"] += 1
            return
        entry = {"t": time.time(), "path": self.path, "status": 0}
        try:
            j = json.loads(body)
            entry["asked"] = j.get("model")
            j["model"] = MODEL
            for k in ("temperature", "top_p", "top_k"):
                j.pop(k, None)
            system = j.get("system")
            if isinstance(system, str):
                system = [{"type": "text", "text": system}]
            if isinstance(system, list) and system and all(isinstance(b, dict) for b in system):
                entry["sys_chars"] = sum(len(b.get("text", "")) for b in system)
                if CACHE and entry["sys_chars"] > 8000 and not any("cache_control" in b for b in system):
                    system[-1] = {**system[-1], "cache_control": {"type": "ephemeral"}}
                    j["system"] = system
            entry["msg_chars"] = len(json.dumps(j.get("messages", "")))
            body = json.dumps(j).encode()
        except ValueError:
            pass
        headers = {k: v for k, v in self.headers.items()
                   if k.lower() not in ("host", "content-length", "x-api-key", "authorization",
                                        "connection", "accept-encoding")}
        headers["x-api-key"] = os.environ["ANTHROPIC_API_KEY"]
        headers["content-length"] = str(len(body))
        conn = http.client.HTTPSConnection("api.anthropic.com", timeout=300, context=ssl.create_default_context())
        try:
            conn.request("POST", self.path, body, headers)
            resp = conn.getresponse()
            entry["status"] = resp.status
            self.send_response(resp.status)
            for k, v in resp.getheaders():
                if k.lower() not in ("transfer-encoding", "connection", "content-length", "content-encoding"):
                    self.send_header(k, v)
            if "text/event-stream" not in (resp.getheader("content-type") or ""):
                data = resp.read()
                self.send_header("content-length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)
                try:
                    d = json.loads(data)
                    take_usage(d.get("usage"), entry)
                    if resp.status >= 400:
                        entry["error"] = str(d.get("error"))[:300]
                except ValueError:
                    pass
            else:
                self.send_header("transfer-encoding", "chunked")
                self.end_headers()
                buf = b""
                while True:
                    chunk = resp.read1(65536)
                    if not chunk:
                        break
                    self.wfile.write(b"%x\r\n%s\r\n" % (len(chunk), chunk))
                    buf += chunk
                    *lines, buf = buf.split(b"\n")
                    for line in lines:
                        if line.startswith(b"data:") and b"usage" in line:
                            try:
                                d = json.loads(line[5:])
                                take_usage(d.get("usage") or d.get("message", {}).get("usage"), entry)
                            except ValueError:
                                pass
                self.wfile.write(b"0\r\n\r\n")
        except Exception as e:
            entry["status"] = entry["status"] or 599
            entry["error"] = repr(e)[:300]
            if not entry.get("in"):
                try:
                    self.send_error(502, "proxy error")
                except Exception:
                    pass
        finally:
            conn.close()
            record(entry)


def start_proxy():
    srv = ThreadingHTTPServer(("127.0.0.1", 6799), Proxy)
    srv.daemon_threads = True
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv


# ---- Supermemory ----
KEY = os.environ.get("SM_KEY") or subprocess.run(
    ["docker", "exec", CONTAINER, "cat", "/data/api-key"], capture_output=True, text=True,
    env={**os.environ, "MSYS_NO_PATHCONV": "1"}, check=True).stdout.strip()


def api(method, path, body=None, timeout=120):
    req = urllib.request.Request(URL + path, method=method, data=json.dumps(body).encode() if body is not None else None,
                                 headers={"Authorization": f"Bearer {KEY}", "Content-Type": "application/json"})
    for attempt in range(5):
        try:
            return json.load(urllib.request.urlopen(req, timeout=timeout))
        except urllib.error.HTTPError as e:
            if e.code < 500 or attempt == 4:
                raise RuntimeError(f"{method} {path}: {e.code} {e.read()[:300]!r}")
        except OSError:
            if attempt == 4:
                raise
        time.sleep(2 * (attempt + 1))


def ms(ts):
    return int(datetime.fromisoformat(ts.replace("Z", "+00:00")).timestamp() * 1000)


db = sqlite3.connect(f"file:{R}/ledger.db?mode=ro", uri=True)
notes = db.execute("""SELECT id, coalesce(created_at,'9999'), coalesce(headline,''), content FROM insights
                      WHERE origin='ledger' AND status IN ('active','superseded') ORDER BY created_at, id""").fetchall()
saved = {n[0]: n[1] for n in notes}
data = json.load(open(f"{R}/dataset.json", encoding="utf-8"))
prompts = sorted((o for o in data if any(g in saved for g in o["gold"])), key=lambda o: o["ts"])
needed = [n for n in notes if n[1] < prompts[-1]["ts"]]  # a note saved after the last prompt is never seen
if NOTES_MAX:
    needed = needed[:NOTES_MAX]
sent_path = os.path.join(STATE, f"sent_{MODE}.jsonl")
sent = set()
if os.path.exists(sent_path):
    sent = {json.loads(l)["note"] for l in open(sent_path, encoding="utf-8")}


def doc_id(nid):
    return f"{MODE}-{nid}"


def note_of_doc(did):
    if isinstance(did, str) and did.startswith(MODE + "-") and did[len(MODE) + 1:].isdigit():
        return int(did[len(MODE) + 1:])
    return None


def send(batch):
    docs = [{"content": (head + "\n" + content) if head else content, "id": doc_id(nid),
             "date": datetime.fromisoformat(created.replace("Z", "+00:00")).astimezone(timezone.utc).isoformat(),
             "metadata": {"note": nid, "saved": created, "saved_ms": ms(created)}}
            for nid, created, head, content in batch]
    r = api("POST", f"/ns/{NS}/document/batch", {"documents": docs, "taskType": MODE})
    if r.get("failed"):
        print("  batch add failures:", [x for x in r["results"] if x.get("status") in ("failed", "error")][:5], flush=True)
    with open(sent_path, "a", encoding="utf-8") as f:
        for n in batch:
            f.write(json.dumps({"note": n[0]}) + "\n")
            sent.add(n[0])


def statuses():
    """Every document in the namespace: note -> processing status."""
    out, page = {}, 1
    while True:
        r = api("POST", f"/ns/{NS}/list/documents?page={page}&limit=100", {})
        for d in r["documents"]:
            nid = (d.get("metadata") or {}).get("note")
            out[nid if isinstance(nid, int) else note_of_doc(d["id"])] = d["system"].get("status")
        if page >= r["pagination"]["totalPages"]:
            return out
        page += 1


def dreaming(nid):
    return api("GET", f"/v3/documents/{doc_id(nid)}").get("dreamingStatus")


def over_budget():
    if MODE == "memory" and cost() >= BUDGET:
        print(f"\nBUDGET ${BUDGET:.2f} reached (${cost():.2f} spent, {spent['refused']} calls refused); stopping.",
              flush=True)
        return True
    return False


def ingest():
    t = time.time()
    todo = [n for n in needed if n[0] not in sent]
    print(f"{len(needed)} notes needed, {len(needed) - len(todo)} already sent, mode {MODE}", flush=True)
    last = 0
    while True:
        st = statuses()
        busy = sum(1 for nid in sent if st.get(nid) not in ("done", "failed"))
        if todo and busy < WINDOW:
            k = WINDOW - busy
            send(todo[:k])
            todo = todo[k:]
            continue
        done = sum(1 for nid in sent if st.get(nid) == "done")
        failed = [nid for nid in sent if st.get(nid) == "failed"]
        if time.time() - last > 60 or (not todo and not busy):
            print(f"  {done}/{len(needed)} done, {len(failed)} failed, {busy} in flight, {time.time() - t:.0f} s; "
                  f"LLM {spent['calls']} calls, {spent['errors']} errors, ${cost():.2f}"
                  + (f" (${cost() / max(done, 1):.4f}/note)" if MODE == "memory" else ""), flush=True)
            last = time.time()
        if over_budget():
            return False
        if not todo and not busy:
            if failed:
                print(f"  failed notes: {sorted(failed)[:30]}", flush=True)
            break
        time.sleep(5)
    if MODE != "memory":
        return True
    # memory mode: wait until dreaming (memory extraction) has finished on every document
    pending = [n[0] for n in needed]
    pool = cf.ThreadPoolExecutor(4)
    while pending:
        look = pending[:200]
        states = dict(zip(look, pool.map(dreaming, look)))
        pending = [nid for nid in pending if states.get(nid, "?") not in ("done", "failed")]
        if time.time() - last > 60 or not pending:
            print(f"  dreaming: {len(needed) - len(pending)}/{len(needed)} done, {time.time() - t:.0f} s, "
                  f"LLM {spent['calls']} calls, {spent['errors']} errors, ${cost():.2f}", flush=True)
            last = time.time()
        if over_budget():
            return False
        if pending:
            time.sleep(20)
    return True


def sources(r):
    """Every note a result came from: its document, the documents of the earlier versions it updates
    (parents), and of the memories it was derived from (siblings by "derives")."""
    out = []
    inc = r.get("included") or {}
    rel = inc.get("related") or {}
    items = [r, inc.get("document")]
    for p in (rel.get("parents") or []) + [s for s in rel.get("siblings") or []
                                           if isinstance(s, dict) and s.get("relation") == "derives"]:
        if isinstance(p, dict):
            items += [p, p.get("document")]
    for x in items:
        if not isinstance(x, dict):
            continue
        nid = (x.get("metadata") or {}).get("note")
        if not isinstance(nid, int):
            nid = note_of_doc(x.get("id")) if x is not r else None
        if isinstance(nid, int):
            out.append(nid)
    return list(dict.fromkeys(out))


def search(q, ts):
    r = api("POST", f"/ns/{NS}/search", {
        "query": q, "searchMode": "hybrid", "limit": 100, "threshold": 0,
        "include": {"documents": True, "related": True},
        "filter": {"operator": "and", "operands": [{"field": "saved_ms", "operator": "lt", "value": ms(ts)}]}})
    return r.get("results", [])


def last_reply(o, chars=800):
    t = [x for r, x in o["context"] if r == "assistant"]
    return t[-1][-chars:] if t else ""


load_spent()
proxy = start_proxy()
t0 = time.time()
ok = ingest()
t_ingest = time.time() - t0
if NOTES_MAX:
    k = len(needed)
    print(f"\ncost probe, MODE={MODE}: {k} notes, {spent['calls']} LLM calls, {spent['errors']} errors, "
          f"in {spent['in']} cache_read {spent['cache_read']} cache_write {spent['cache_write']} out {spent['out']}")
    print(f"per note ${cost() / k:.5f}; {len(notes)} notes about ${cost() / k * len(notes):.2f}")
    sys.exit(0)
if not ok:
    sys.exit(1)

t1 = time.time()
n = top3 = deep = skipped = 0
rows = []
for o in prompts:
    if LIMIT and n >= LIMIT:
        break
    gold = {g for g in o["gold"] if g in saved}
    asst = last_reply(o)
    q = ((o["prompt"] + "\n" + asst) if asst.strip() else o["prompt"])[:2000]
    try:
        res = search(q, o["ts"])
    except Exception as e:
        print("search failed", e, flush=True)
        res = []
    behind, sims, kinds = [], [], []
    for r in res:
        src = sources(r)
        if not src or any(saved.get(s, "9999") >= o["ts"] for s in src):
            skipped += 1
            continue
        for nid in src:
            if nid not in behind:
                behind.append(nid)
                sims.append(r.get("similarity"))
                kinds.append("memory" if r.get("memory") else "chunk")
        if len(behind) >= DEPTH:
            break
    behind, sims, kinds = behind[:DEPTH], sims[:DEPTH], kinds[:DEPTH]
    n += 1
    top3 += bool(gold & set(behind[:3]))
    deep += bool(gold & set(behind))
    rows.append(dict(ts=o["ts"], gold=sorted(gold), behind=behind, sim=sims, kind=kinds))
    if n % 10 == 0:
        print(f"prompt {n}: top3 {top3}/{n} = {top3 / n:.1%}, top{DEPTH} {deep}/{n} = {deep / n:.1%}", flush=True)
proxy.shutdown()
out = "supermemory_rows.json" if MODE == "memory" else f"supermemory_{MODE}_rows.json"
json.dump(rows, open(os.path.join(HERE, out), "w", encoding="utf-8"))
mem = sum(k == "memory" for r in rows for k in r["kind"])
slots = sum(len(r["kind"]) for r in rows)
print(f"\nSUPERMEMORY ({MODE}) prompts {n} top3 {top3}/{n} = {top3 / n:.1%} top{DEPTH} {deep}/{n} = {deep / n:.1%}")
print(f"ingest {t_ingest:.0f} s, search {time.time() - t1:.0f} s; {mem}/{slots} credited notes came from memories, "
      f"{skipped} results skipped as later; LLM {spent['calls']} calls, {spent['errors']} errors, "
      f"in {spent['in']} out {spent['out']}, ${cost():.2f}")
