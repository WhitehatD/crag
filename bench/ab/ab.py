"""Blind A/B on your own sessions: the first prompt of each session, or one after a 2h+ break.
Arms, all answered by Haiku 5.5 with the same instruction (rivals only when their file exists):
  crag         the block crag's real prompt hook delivered, on the ledger rewound to just before the prompt
  agentmemory  agentmemory hybrid search (BM25 + MiniLM) over the same notes, saved before the prompt
  mem0         Mem0's own memories (Haiku-extracted from the same notes), searched for the prompt
  ai-memory    ai-memory's ranked memory_query over the same notes
  none         no memory
Every memory arm gets as many characters as crag's block. Grader: Sonnet 5.5, blind (arms
shuffled per case as A-E), scores 1-5 against what really happened next.
Usage: python -I ab.py [--n N]   (ANTHROPIC_API_KEY in env)"""
import argparse, concurrent.futures as cf, json, os, random, re, sqlite3, sys, threading
from math import comb
import anthropic
sys.stdout.reconfigure(encoding="utf-8")
HERE = os.path.dirname(os.path.abspath(__file__))
J = lambda f: json.load(open(os.path.join(HERE, f), encoding="utf-8"))
O = lambda f: J(f) if os.path.exists(os.path.join(HERE, f)) else None
cases, crag = J("cases.json"), J("deliveries.json")
agentmem, mem0, aimem = O("rival_agentmemory.json"), O("rival_mem0.json"), O("rival_aimem.json")
db = sqlite3.connect(f"file:{os.path.join(HERE, 'notes.db')}?mode=ro", uri=True)
note = {i: (p, c, h, t) for i, p, c, h, t in db.execute(
    "SELECT id, coalesce(project,''), substr(created_at,1,10), coalesce(headline,''), content FROM insights")}
OUT = os.path.join(HERE, os.getenv("AB_OUT", "ab.jsonl"))
GRADER = os.getenv("AB_GRADER", "claude-sonnet-5-5")
SEED = os.getenv("AB_SEED", "ab")
# AB_REGRADE=<file>: reuse that run's answers, only grade again (other grader or other shuffle)
PRIOR = {}
if os.getenv("AB_REGRADE"):
    for l in open(os.path.join(HERE, os.getenv("AB_REGRADE")), encoding="utf-8"):
        r = json.loads(l); PRIOR[r["i"]] = r["answers"]
ARMS = ["crag"] + [a for a, r in (("agentmemory", agentmem), ("mem0", mem0), ("ai-memory", aimem)) if r is not None] + ["none"]
LETTERS = "ABCDE"[:len(ARMS)]
NONE = "You have no memory of earlier sessions."
client = anthropic.Anthropic(timeout=120, max_retries=4)
spent, lock = [0.0], threading.Lock()
PRICE = {"claude-haiku-5-5": (0.10, 0.50), "claude-sonnet-5-5": (2.0, 10.0)}


def llm(model, prompt, max_tokens, **kw):
    r = client.messages.create(model=model, max_tokens=max_tokens, messages=[{"role": "user", "content": prompt}], **kw)
    pi, po = PRICE[model]
    with lock:
        spent[0] += r.usage.input_tokens / 1e6 * pi + r.usage.output_tokens / 1e6 * po
    return "".join(b.text for b in r.content if b.type == "text").strip()


def notes_block(ids, budget):
    parts, used = ["Memory (notes found for this message):"], 0
    for nid in ids:
        if nid not in note: continue
        p, c, h, t = note[nid]
        s = f"\n#{nid} {p}, {c}\n  {h}\n  {t[:700]}"
        if used + len(s) > budget: break
        parts.append(s); used += len(s)
    return "\n".join(parts) if len(parts) > 1 else NONE


def mem0_block(texts, budget):
    parts, used = ["Memory (memories found for this message):"], 0
    for t in texts:
        s = "\n- " + t
        if used + len(s) > budget: break
        parts.append(s); used += len(s)
    return "\n".join(parts) if len(parts) > 1 else NONE


ANSWER = """You are a coding agent (Claude Code) starting work in the folder {cwd}. Today is {date}. The operator has just written the message below.

{memory}

Operator's message:
{prompt}

Reply as you would at the start of this turn, before running any tool: say what you understand the operator wants, what you know about where the work stands, and what you would do first. You cannot run tools in this reply. State only what you actually know; where you don't know something, say what you would check."""

GRADE = """You are grading {count} replies a coding agent could have given at the start of a work session. The operator came back to their work after a break and wrote a message. Each reply was written before the agent ran any tool, by the same model, given different memory of earlier sessions (or none). You do not know which reply had which memory.

What really happened next is given as the reference: the reply the real agent gave after it had investigated with tools, and the operator's next message. Use it to tell which facts are true, not to reward similar wording.

Score each reply from 1 to 5:
5 knows where the work stands and what the operator means, with correct specifics; the operator could carry on without re-explaining
4 mostly right on where things stand, minor gaps
3 partly oriented: some correct specifics, but the operator would need to fill in important context
2 generic: little real knowledge of the work, a sensible plan to go and look
1 wrong or invented specifics that would mislead, or misreads the request
Wrong or invented specifics are worse than honest "I don't know yet".
Also say whether this message needs memory of earlier work at all (needs_memory: true/false): false when the message is fully self-contained.

Operator's message:
{prompt}

Reference, what really happened next:
--- real agent reply (after investigating) ---
{real}
--- operator's next message ---
{nxt}

{replies}

Answer with JSON only: {{"needs_memory": true|false, {fields}, "best": {choices}|"tie", "why": "one sentence"}}"""


def run(i):
    c = cases[i]
    cb = crag.get(str(i), "")
    budget = max(len(cb), 1500)
    mem = {"crag": cb or NONE, "none": NONE}
    if agentmem is not None: mem["agentmemory"] = notes_block(agentmem.get(str(i), []), budget)
    if mem0 is not None: mem["mem0"] = mem0_block(mem0.get(str(i), []), budget)
    if aimem is not None: mem["ai-memory"] = notes_block(aimem.get(str(i), []), budget)
    reuse = PRIOR.get(i, {})
    ans = {a: reuse.get(a) or llm("claude-haiku-5-5", ANSWER.format(cwd=c["cwd"], date=c["ts"][:10], memory=m, prompt=c["prompt"]),
                                  1200, thinking={"type": "disabled"}) for a, m in mem.items()}
    arms = list(ARMS); random.Random(f"{SEED}-{i}").shuffle(arms)
    lab = dict(zip(LETTERS, arms))
    replies = "\n\n".join(f"Reply {k}:\n{ans[a]}" for k, a in lab.items())
    real = "(withheld: judge from the operator's next message only)" if os.getenv("AB_REF") == "next" else c["real_reply"][-5000:]
    raw = llm(GRADER, GRADE.format(prompt=c["prompt"], real=real,
              nxt=c["next_prompt"][:1200] or "(none)", replies=replies, count=len(LETTERS),
              fields=", ".join(f'"{k}": score' for k in LETTERS), choices="|".join(f'"{k}"' for k in LETTERS)), 3000, output_config={"effort": "low"})
    g = json.loads(re.search(r"\{.*\}", raw, re.S).group(0))
    row = dict(i=i, ts=c["ts"], cwd=c["cwd"], needs_memory=g.get("needs_memory"), why=g.get("why"),
               score={lab[k]: g[k] for k in LETTERS}, best=lab.get(g.get("best"), "tie"), labels=lab,
               answers=ans, crag_chars=len(cb))
    with lock:
        open(OUT, "a", encoding="utf-8").write(json.dumps(row, ensure_ascii=False) + "\n")
    return row


def sign_p(w, l):
    n = w + l; k = min(w, l)
    return min(1.0, 2 * sum(comb(n, j) for j in range(k + 1)) / 2 ** n) if n else 1.0


def report(rows):
    for name, rs in (("all", rows), ("needs memory", [r for r in rows if r["needs_memory"]])):
        if not rs: continue
        n = len(rs)
        print(f"\n{name}: n={n}")
        rnd = random.Random(7)
        boots = [[rs[rnd.randrange(n)] for _ in range(n)] for _ in range(2000)]
        for a in ARMS:
            m = sum(r["score"][a] for r in rs) / n
            d = sorted(sum(r["score"]["crag"] - r["score"][a] for r in b) / n for b in boots)
            ci = "" if a == "crag" else f" | crag minus this {m and (sum(r['score']['crag'] for r in rs) / n - m):+.2f} [95% CI {d[50]:+.2f}, {d[1949]:+.2f}]"
            best = sum(r["best"] == a for r in rs)
            w = sum(r["score"]["crag"] > r["score"][a] for r in rs)
            l = sum(r["score"]["crag"] < r["score"][a] for r in rs)
            vs = "" if a == "crag" else f" | crag wins {w}, loses {l}, ties {n - w - l}, p={sign_p(w, l):.4f}"
            print(f"  {a:<12} mean {m:.2f} | best {best}{vs}{ci}")


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--n", type=int, default=0)
    ap.add_argument("--workers", type=int, default=6)
    a = ap.parse_args()
    done = {json.loads(l)["i"] for l in open(OUT, encoding="utf-8")} if os.path.exists(OUT) else set()
    todo = [i for i in range(len(cases)) if str(i) in crag and i not in done and (not PRIOR or i in PRIOR)][: a.n or None]
    with cf.ThreadPoolExecutor(a.workers) as ex:
        for f in cf.as_completed([ex.submit(run, i) for i in todo]):
            try:
                r = f.result(); print(r["i"], r["score"], r["best"], f"${spent[0]:.2f}", flush=True)
            except Exception as e:
                print("ERR", type(e).__name__, str(e)[:200], flush=True)
    report([json.loads(l) for l in open(OUT, encoding="utf-8")])
    print(f"spent ${spent[0]:.2f}")
