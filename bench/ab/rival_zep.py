"""Zep (Graphiti, Zep's open-source engine) arm: its graph built by ../zep/run_zep.py from the same
notes (Haiku-extracted entities and facts, bge-small), searched with each case's prompt by Graphiti's
hybrid search (no LLM at search). A fact is kept only if every note behind it was saved before the
prompt. Writes rival_zep.json {index: [fact text, ...]}; Zep hands an agent its facts.
Usage: ZEP_ADDED=<added.jsonl of the build> python rival_zep.py   (Neo4j on bolt://127.0.0.1:7687)"""
import asyncio, json, os, sqlite3, sys
sys.stdout.reconfigure(encoding="utf-8")
HERE = os.path.dirname(os.path.abspath(__file__))
from fastembed import TextEmbedding
from graphiti_core import Graphiti
from graphiti_core.embedder.client import EmbedderClient
from graphiti_core.cross_encoder.client import CrossEncoderClient
from graphiti_core.llm_client.anthropic_client import AnthropicClient
from graphiti_core.llm_client.config import LLMConfig


class Bge(EmbedderClient):
    def __init__(self):
        self.m = TextEmbedding("BAAI/bge-small-en-v1.5", threads=2)
    async def create(self, input_data):
        t = input_data if isinstance(input_data, str) else " ".join(map(str, input_data))
        return [float(x) for x in next(iter(self.m.embed([t])))]
    async def create_batch(self, xs):
        return [[float(x) for x in v] for v in self.m.embed(list(xs))]


class NoRerank(CrossEncoderClient):
    async def rank(self, query, passages):
        return [(p, 1.0 - i / max(1, len(passages))) for i, p in enumerate(passages)]


async def main():
    llm = AnthropicClient(LLMConfig(api_key="unused", model="claude-haiku-5-5", small_model="claude-haiku-5-5"))
    g = Graphiti("bolt://127.0.0.1:7687", "neo4j", "none", llm_client=llm, embedder=Bge(), cross_encoder=NoRerank())
    db = sqlite3.connect(f"file:{os.path.join(HERE, 'notes.db')}?mode=ro", uri=True)
    saved = {i: c or "9999" for i, c in db.execute("SELECT id, created_at FROM insights")}
    ep = {}
    for line in open(os.environ["ZEP_ADDED"], encoding="utf-8"):
        r = json.loads(line); ep[r["episode"]] = r["note"]
    cases = json.load(open(os.path.join(HERE, "cases.json"), encoding="utf-8"))
    out = {}
    for i, c in enumerate(cases):
        try:
            facts = await g.search(c["prompt"][:2000], group_ids=["crag"], num_results=80)
        except Exception as e:
            print("search failed", i, repr(e)[:120], flush=True); facts = []
        keep = []
        for f in facts:
            notes = {ep[e] for e in (f.episodes or []) if e in ep}
            if notes and max(saved.get(n, "9999") for n in notes) < c["ts"]:
                keep.append(f.fact)
            if len(keep) == 40: break
        out[str(i)] = keep
    json.dump(out, open(os.path.join(HERE, "rival_zep.json"), "w", encoding="utf-8"), ensure_ascii=False)
    print("zep:", len(out), "cases,", sum(map(len, out.values())) / len(out), "facts each")
    await g.close()

asyncio.run(main())
