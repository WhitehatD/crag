"""LangMem (langchain-ai/langmem) arm. Its memory store manager (create_memory_store_manager, default
instructions, inserts and updates on) reads the notes in save order, BATCH notes per call as one
conversation, with Claude Haiku 5.5, into a LangGraph store indexed by bge-small (the embedder every
rival gets). A memory credits the notes of every call that wrote or updated it. Each case's prompt is
then searched in the store; a memory is kept only if every note behind it was saved before the prompt.
Writes rival_langmem.json {index: [memory texts]}. Resumable: progress in langmem_state.json.
Usage: python rival_langmem.py   (ANTHROPIC_API_KEY in env; a Python with langmem, langchain-anthropic, fastembed)"""
import json, os, sqlite3, sys, time
sys.stdout.reconfigure(encoding="utf-8")
HERE = os.path.dirname(os.path.abspath(__file__))
BATCH = int(os.environ.get("BATCH", "8"))
from fastembed import TextEmbedding
from langchain_anthropic import ChatAnthropic
from langgraph.store.memory import InMemoryStore
from langmem import create_memory_store_manager
emb = TextEmbedding("BAAI/bge-small-en-v1.5")
embed = lambda texts: [list(map(float, v)) for v in emb.embed(list(texts))]
store = InMemoryStore(index={"dims": 384, "embed": embed})
NS = ("memories", "operator")
model = ChatAnthropic(model="claude-haiku-5-5", max_tokens=4000, thinking={"type": "disabled"}, max_retries=6, timeout=120)
manager = create_memory_store_manager(model, namespace=("memories", "{langgraph_user_id}"), store=store)
CFG = {"configurable": {"langgraph_user_id": "operator"}}
db = sqlite3.connect(f"file:{os.path.join(HERE, 'notes.db')}?mode=ro", uri=True)
cases = json.load(open(os.path.join(HERE, "cases.json"), encoding="utf-8"))
last_case = max(c["ts"] for c in cases)
notes = db.execute("""SELECT id, created_at, coalesce(project,''), coalesce(headline,''), content FROM insights WHERE origin='ledger'
                      AND status IN ('active','superseded') AND created_at IS NOT NULL AND created_at < ? ORDER BY created_at, id""",
                   (last_case,)).fetchall()
saved = {n[0]: n[1] for n in notes}
STATE = os.path.join(HERE, "langmem_state.json")
st = json.load(open(STATE, encoding="utf-8")) if os.path.exists(STATE) else {"done": 0, "items": {}, "credit": {}}
for key, value in st["items"].items():
    store.put(NS, key, value)
credit = {k: set(v) for k, v in st["credit"].items()}
t0 = time.time()
for b in range(st["done"], len(notes), BATCH):
    part = notes[b:b + BATCH]
    msgs = [{"role": "user", "content": f"[{c[:10]}, project {p or 'none'}] {h}\n{t[:3000]}"} for _, c, p, h, t in part]
    before = {it.key: it.value for it in store.search(NS, limit=100000)}
    for attempt in range(4):
        try:
            manager.invoke({"messages": msgs}, config=CFG); break
        except Exception as e:
            if attempt == 3: print("batch failed", b, repr(e)[:200], flush=True)
            time.sleep(5 * (attempt + 1))
    after = {it.key: it.value for it in store.search(NS, limit=100000)}
    for k, v in after.items():
        if before.get(k) != v:
            credit.setdefault(k, set()).update(n[0] for n in part)
    st = {"done": b + len(part), "items": after, "credit": {k: sorted(v) for k, v in credit.items()}}
    json.dump(st, open(STATE, "w", encoding="utf-8"), ensure_ascii=False)
    if (b // BATCH) % 20 == 0:
        print(f"{b + len(part)}/{len(notes)} notes, {len(after)} memories, {time.time() - t0:.0f} s", flush=True)
out = {}
for i, c in enumerate(cases):
    keep = []
    for it in store.search(NS, query=c["prompt"][:2000], limit=100):
        src = credit.get(it.key, set())
        if src and max(saved.get(n, "9999") for n in src) < c["ts"]:
            v = it.value.get("content", it.value)
            keep.append(v if isinstance(v, str) else json.dumps(v, ensure_ascii=False))
        if len(keep) == 40: break
    out[str(i)] = keep
json.dump(out, open(os.path.join(HERE, "rival_langmem.json"), "w", encoding="utf-8"), ensure_ascii=False)
print("langmem:", len(out), "cases,", sum(map(len, out.values())) / len(out), "memories each")
