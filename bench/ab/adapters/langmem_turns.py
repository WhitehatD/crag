"""LangMem through its own intake: its memory store manager (create_memory_store_manager, default
instructions) reads each conversation turn with Claude Haiku 5.5 and inserts or updates memories in a
LangGraph store indexed by bge-small. After-use run: each agent save is given to it as a message too.
Context: the store's search for the prompt. Turns are processed in a worker pool; work queued before
a test prompt finishes before the prompt is asked."""
import concurrent.futures as cf, os, threading
from conversation import Conversation
from fastembed import TextEmbedding
from langchain_anthropic import ChatAnthropic
from langgraph.store.memory import InMemoryStore
from langmem import create_memory_store_manager

NS = ("memories", "developer")


class Adapter(Conversation):
    def __init__(self, work):
        super().__init__(work)
        emb = TextEmbedding("BAAI/bge-small-en-v1.5", threads=2)
        self.store = InMemoryStore(index={"dims": 384, "embed": lambda t: [list(map(float, v)) for v in emb.embed(list(t))]})
        self.lock = threading.Lock()
        spent = self.spent
        from langchain_core.callbacks import BaseCallbackHandler

        class Count(BaseCallbackHandler):
            def on_llm_end(self, response, **kw):
                for gens in response.generations:
                    for g in gens:
                        u = getattr(getattr(g, "message", None), "usage_metadata", None) or {}
                        spent["model_calls"] += 1
                        spent["input_tokens"] += u.get("input_tokens", 0)
                        spent["output_tokens"] += u.get("output_tokens", 0)
        model = ChatAnthropic(model="claude-haiku-5-5", max_tokens=4000, max_retries=6, timeout=120,
                              thinking={"type": "disabled"}, callbacks=[Count()])
        self.manager = create_memory_store_manager(model, namespace=("memories", "{langgraph_user_id}"), store=self.store)
        self.cfg = {"configurable": {"langgraph_user_id": "developer"}}
        self.pool = cf.ThreadPoolExecutor(int(os.environ.get("AB_WORKERS", "4")))
        self.pending = []

    def _run(self, msgs):
        for attempt in range(3):
            try:
                return self.manager.invoke({"messages": msgs}, config=self.cfg)
            except Exception:
                if attempt == 2:
                    with self.lock:
                        self.spent["failed"] = self.spent.get("failed", 0) + 1

    def add_turn(self, prompt, reply, e):
        self.pending.append(self.pool.submit(self._run, [{"role": "user", "content": prompt[:4000]},
                                                         {"role": "assistant", "content": reply[:4000]}]))

    def add_note(self, text, e):
        self.pending.append(self.pool.submit(self._run, [{"role": "assistant", "content": text[:4000]}]))

    def search(self, q, folder, ts):
        cf.wait(self.pending)
        self.pending = []
        out = []
        for it in self.store.search(NS, query=q, limit=40):
            v = it.value.get("content", it.value)
            v = v.get("content", v) if isinstance(v, dict) else v
            out.append(v if isinstance(v, str) else str(v))
        return out

    def close(self):
        cf.wait(self.pending)
        super().close()
