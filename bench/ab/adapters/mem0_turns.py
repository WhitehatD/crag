"""Mem0 (mem0ai) through its own intake: each conversation turn goes to `Memory.add(messages)`, where
its model (Claude Haiku 5.5) extracts and updates memories; embedder bge-small. In the after-use run
each agent save is added too. Context: `search(prompt)` over everything added so far.
Turns are added in arrival order; adds waiting at a test prompt are finished before it is asked."""
import concurrent.futures as cf, inspect, os, threading
os.environ["MEM0_TELEMETRY"] = "False"
from conversation import Conversation
from mem0 import Memory
import anthropic

USER = "developer"


class Adapter(Conversation):
    def __init__(self, work):
        super().__init__(work)
        self.m = Memory.from_config({
            "llm": {"provider": "anthropic", "config": {"model": "claude-haiku-5-5", "max_tokens": 8000,
                                                         "enable_sampling_parameters": False}},
            "embedder": {"provider": "fastembed", "config": {"model": "BAAI/bge-small-en-v1.5", "embedding_dims": 384}},
            "vector_store": {"provider": "qdrant", "config": {"collection_name": "ab", "path": os.path.join(work, "qdrant"),
                                                              "embedding_model_dims": 384, "on_disk": True}},
            "history_db_path": os.path.join(work, "history.db"),
        })
        client = anthropic.Anthropic(timeout=60, max_retries=4)
        real = client.messages.create
        def counted(*a, **k):  # Mem0's own calls, counted for the cost column
            # Thinking off (as for every system's extraction model here), with room for the JSON:
            # Haiku 5.5 thinks by default and Mem0's 2000-token cap then cut its JSON short.
            k.setdefault("thinking", {"type": "disabled"})
            k["max_tokens"] = max(k.get("max_tokens") or 0, 8000)
            r = real(*a, **k)
            with self.lock:
                self.spent["model_calls"] += 1
                self.spent["input_tokens"] += r.usage.input_tokens
                self.spent["output_tokens"] += r.usage.output_tokens
            return r
        client.messages.create = counted
        self.m.llm.client = client
        from fastembed import TextEmbedding
        self.m.embedding_model.dense_model = TextEmbedding(model_name="BAAI/bge-small-en-v1.5", threads=1)
        self.lock, store = threading.Lock(), threading.Lock()
        for obj in (self.m.vector_store, self.m.db):  # its local store is not thread-safe
            for name in dir(obj):
                f = getattr(obj, name)
                if not name.startswith("_") and inspect.ismethod(f):
                    def wrap(f=f):
                        def g(*a, **k):
                            with store:
                                return f(*a, **k)
                        return g
                    setattr(obj, name, wrap())
        self.pool = cf.ThreadPoolExecutor(int(os.environ.get("AB_WORKERS", "8")))
        self.pending = []

    def _add(self, messages, ts):
        for attempt in range(4):
            try:
                return self.m.add(messages, user_id=USER, metadata={"at": ts})
            except Exception:
                if attempt == 3:
                    with self.lock:
                        self.spent["failed_adds"] = self.spent.get("failed_adds", 0) + 1

    def add_turn(self, prompt, reply, e):
        self.pending.append(self.pool.submit(self._add, [{"role": "user", "content": prompt[:4000]},
                                                         {"role": "assistant", "content": reply[:4000]}], e["ts"]))

    def add_note(self, text, e):
        self.pending.append(self.pool.submit(self._add, [{"role": "assistant", "content": text[:4000]}], e["ts"]))

    def search(self, q, folder, ts):
        cf.wait(self.pending)
        self.pending = []
        r = self.m.search(q, filters={"user_id": USER}, limit=40)
        r = r.get("results", r) if isinstance(r, dict) else r
        return [x.get("memory", "") for x in r if x.get("memory")]

    def close(self):
        cf.wait(self.pending)
        super().close()
