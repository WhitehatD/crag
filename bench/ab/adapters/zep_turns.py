"""Zep's open-source engine, Graphiti, through its own intake: each conversation turn is one episode
(`add_episode`, source message, reference time = the turn's time), from which its model (Claude Haiku
5.5) extracts entities and facts into a Neo4j graph; embedder bge-small; its own hybrid search without
the cross-encoder (the default one needs OpenAI). After-use run: each agent save is an episode too.
Context: the facts `search(prompt)` returns. Episodes run AB_WORKERS at a time (as Graphiti's own bulk
path does); all queued work finishes before a test prompt is asked. Needs Neo4j on bolt://127.0.0.1:7687;
this run's graph is group AB_GROUP."""
import asyncio, os, threading
from datetime import datetime, timezone
from conversation import Conversation
from anthropic import AsyncAnthropic
from fastembed import TextEmbedding
from graphiti_core import Graphiti
from graphiti_core.cross_encoder.client import CrossEncoderClient
from graphiti_core.embedder.client import EmbedderClient
from graphiti_core.llm_client.anthropic_client import AnthropicClient
from graphiti_core.llm_client.config import LLMConfig
from graphiti_core.nodes import EpisodeType

GROUP = os.environ.get("AB_GROUP", "ab")


class Bge(EmbedderClient):
    def __init__(self):
        self.m = TextEmbedding("BAAI/bge-small-en-v1.5", threads=2)
    def _e(self, t):
        return [list(map(float, v)) for v in self.m.embed(t)]
    async def create(self, x):
        return (await asyncio.to_thread(self._e, [x if isinstance(x, str) else " ".join(map(str, x))]))[0]
    async def create_batch(self, xs):
        return await asyncio.to_thread(self._e, list(xs))


class NoRerank(CrossEncoderClient):
    async def rank(self, query, passages):
        return [(p, 1.0 - i / max(1, len(passages))) for i, p in enumerate(passages)]


class Adapter(Conversation):
    def __init__(self, work):
        super().__init__(work)
        self.loop = asyncio.new_event_loop()
        threading.Thread(target=self.loop.run_forever, daemon=True).start()
        client = AsyncAnthropic(timeout=90, max_retries=4)
        real, spent = client.messages.create, self.spent
        async def counted(*a, **k):
            r = await real(*a, **k)
            spent["model_calls"] += 1
            spent["input_tokens"] += r.usage.input_tokens
            spent["output_tokens"] += r.usage.output_tokens
            return r
        client.messages.create = counted
        llm = AnthropicClient(LLMConfig(model="claude-haiku-5-5", small_model="claude-haiku-5-5", max_tokens=4000), client=client)
        self.g = Graphiti("bolt://127.0.0.1:7687", "neo4j", "none", llm_client=llm, embedder=Bge(), cross_encoder=NoRerank())
        self._call(self.g.build_indices_and_constraints())
        self.sem = asyncio.Semaphore(int(os.environ.get("AB_WORKERS", "8")))
        self.pending = []
        self.n = 0

    def _call(self, coro):
        return asyncio.run_coroutine_threadsafe(coro, self.loop).result()

    async def _episode(self, body, ts):
        async with self.sem:
            for attempt in range(3):
                try:
                    await self.g.add_episode(name=f"turn {self.n}", episode_body=body[:6000], source=EpisodeType.message,
                                             source_description="coding agent session",
                                             reference_time=datetime.fromisoformat(ts.replace("Z", "+00:00")).astimezone(timezone.utc),
                                             group_id=GROUP)
                    return
                except Exception:
                    if attempt == 2:
                        spent = self.spent
                        spent["failed"] = spent.get("failed", 0) + 1
                    await asyncio.sleep(5 * (attempt + 1))

    def _queue(self, body, ts):
        self.n += 1
        self.pending.append(asyncio.run_coroutine_threadsafe(self._episode(body, ts), self.loop))

    def add_turn(self, prompt, reply, e):
        self._queue(f"user: {prompt[:3000]}\nassistant: {reply[:3000]}", e["ts"])

    def add_note(self, text, e):
        self._queue(f"assistant: {text[:5000]}", e["ts"])

    def _drain(self):
        for f in self.pending:
            f.result()
        self.pending = []

    def search(self, q, folder, ts):
        self._drain()
        try:
            facts = self._call(self.g.search(q, group_ids=[GROUP], num_results=40))
        except Exception:
            return []
        return [f.fact for f in facts]

    def close(self):
        self._drain()
        self._call(self.g.close())
        super().close()
