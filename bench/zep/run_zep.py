"""Graphiti (Zep's open-source engine) on the same replay as crag and Mem0: notes are added as
episodes in save order, and before each real prompt (oldest first) the graph holds exactly the
notes saved before it. Graphiti extracts entities and facts with Haiku 5.5, embeds with the
same bge-small as crag, reranks with its own BM25+vector+RRF hybrid (no cross-encoder, so no
OpenAI). A returned fact credits every note (episode) it came from.
Score: is a gold note behind any of Graphiti's top 3 facts for the same query crag uses.
Usage: python run_zep.py   (ANTHROPIC_API_KEY in env, Neo4j on bolt://127.0.0.1:7687)"""
import asyncio, json, os, sqlite3, sys
from datetime import datetime, timezone
sys.stdout.reconfigure(encoding="utf-8")
REPLAY = os.environ.get("CRAG_REPLAY_DIR", os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "replay", "out"))
HERE = os.path.dirname(os.path.abspath(__file__))
from anthropic import AsyncAnthropic
from fastembed import TextEmbedding
from graphiti_core import Graphiti
from graphiti_core.embedder.client import EmbedderClient
from graphiti_core.llm_client.anthropic_client import AnthropicClient
from graphiti_core.llm_client.config import LLMConfig
from graphiti_core.cross_encoder.client import CrossEncoderClient
from graphiti_core.nodes import EpisodeType


class Bge(EmbedderClient):
    # Embedding runs in worker threads: run inline it blocked Graphiti's event
    # loop, and every parallel episode waited on each embedding in turn.
    def __init__(self):
        self.m = TextEmbedding("BAAI/bge-small-en-v1.5", threads=1)
    def _embed(self, texts):
        return [list(map(float, v)) for v in self.m.embed(texts)]
    async def create(self, input_data):
        text = input_data if isinstance(input_data, str) else " ".join(map(str, input_data))
        return (await asyncio.to_thread(self._embed, [text]))[0]
    async def create_batch(self, input_data_list):
        return await asyncio.to_thread(self._embed, list(input_data_list))


class NoRerank(CrossEncoderClient):
    """Keeps Graphiti's own hybrid order; the default cross-encoder needs OpenAI."""
    async def rank(self, query, passages):
        return [(p, 1.0 - i / max(1, len(passages))) for i, p in enumerate(passages)]


def iso(ts):
    return datetime.fromisoformat(ts.replace("Z", "+00:00")).astimezone(timezone.utc)


async def main():
    llm = AnthropicClient(
        LLMConfig(model="claude-haiku-5-5", small_model="claude-haiku-5-5", max_tokens=4000),
        client=AsyncAnthropic(timeout=90, max_retries=3),
    )
    g = Graphiti("bolt://127.0.0.1:7687", "neo4j", "none", llm_client=llm, embedder=Bge(),
                 cross_encoder=NoRerank())
    await g.build_indices_and_constraints()
    db = sqlite3.connect(f"file:{REPLAY}/ledger0.db?mode=ro", uri=True)
    notes = db.execute("""SELECT id, coalesce(created_at,'9999'), coalesce(headline,''), content FROM insights
                          WHERE origin='ledger' AND status IN ('active','superseded') ORDER BY created_at, id""").fetchall()
    data = json.load(open(f"{REPLAY}/dataset.json", encoding="utf-8"))
    known = {n[0] for n in notes}
    done_path = os.path.join(HERE, "added.jsonl")
    done = {}
    if os.path.exists(done_path):
        for line in open(done_path, encoding="utf-8"):
            r = json.loads(line); done[r["note"]] = r["episode"]
    episode_note = {v: k for k, v in done.items()}
    sem = asyncio.Semaphore(int(os.getenv("ZEP_PARALLEL", "6")))

    async def add(n):
        nid, created, head, content = n
        if nid in done: return
        async with sem:
            for attempt in range(3):
                try:
                    r = await g.add_episode(name=f"note {nid}", episode_body=(head + "\n" + content)[:4000],
                                            source_description="agent memory note", source=EpisodeType.text,
                                            reference_time=iso(created) if created != "9999" else datetime.now(timezone.utc),
                                            group_id="crag")
                    break
                except Exception as e:
                    if attempt == 2: print("add failed", nid, repr(e)[:200], flush=True); return
                    await asyncio.sleep(5 * (attempt + 1))
        done[nid] = r.episode.uuid; episode_note[r.episode.uuid] = nid
        with open(done_path, "a", encoding="utf-8") as f:
            f.write(json.dumps({"note": nid, "episode": r.episode.uuid}) + "\n")

    # Graphiti's own path for a large corpus: episodes in chunks, each chunk
    # extracted in parallel. It skips edge invalidation, which this retrieval
    # test does not score.
    from graphiti_core.utils.bulk_utils import RawEpisode
    import uuid as _uuid
    CHUNK = int(os.getenv("ZEP_CHUNK", "40"))
    async def bulk(todo):
        for k in range(0, len(todo), CHUNK):
            part = todo[k:k + CHUNK]
            eps = [RawEpisode(name=f"note {nid}", uuid=str(_uuid.uuid4()), content=(head + chr(10) + content)[:4000],
                              source_description="agent memory note", source=EpisodeType.text,
                              reference_time=iso(created) if created != "9999" else datetime.now(timezone.utc))
                   for nid, created, head, content in part]
            for attempt in range(3):
                try:
                    await g.add_episode_bulk(eps, group_id="crag"); break
                except Exception as e:
                    if attempt == 2: print("bulk failed", part[0][0], repr(e)[:200], flush=True); eps = []
                    await asyncio.sleep(5)
            with open(done_path, "a", encoding="utf-8") as f:
                for (nid, *_), ep in zip(part, eps):
                    done[nid] = ep.uuid; episode_note[ep.uuid] = nid
                    f.write(json.dumps({"note": nid, "episode": ep.uuid}) + chr(10))
            print(f"bulk {len(done)} notes", flush=True)

    def last(o, role, chars=800):
        t = [x for r, x in o["context"] if r == role]
        return t[-1][-chars:] if t else ""

    i = hit = n = 0
    rows = []
    for o in sorted(data, key=lambda o: o["ts"]):
        gold = {g_ for g_ in o["gold"] if g_ in known}
        if not gold: continue
        batch = []
        while i < len(notes) and notes[i][1] < o["ts"]:
            batch.append(notes[i]); i += 1
        if batch:
            await asyncio.gather(*(add(x) for x in batch))
            print(f"added {i}/{len(notes)} notes", flush=True)
        asst = last(o, "assistant")
        q = ((o["prompt"] + "\n" + asst) if asst.strip() else o["prompt"])[:2000]
        try:
            facts = await g.search(q, group_ids=["crag"], num_results=3)
        except Exception as e:
            print("search failed", repr(e)[:200], flush=True); facts = []
        behind = {episode_note[e] for f in facts for e in (f.episodes or []) if e in episode_note}
        n += 1; hit += bool(gold & behind)
        rows.append(dict(ts=o["ts"], gold=sorted(gold), facts=[f.fact for f in facts], behind=sorted(behind)))
        print(f"prompt {n}: zep top3 {hit}/{n} = {hit/n:.1%}", flush=True)
    json.dump(rows, open(os.path.join(HERE, "zep_rows.json"), "w", encoding="utf-8"), ensure_ascii=False)
    print(f"\nZEP prompts {n} top3 {hit/n:.1%}")
    await g.close()

asyncio.run(main())
