"""Blind grading of the replay's contexts (contexts/<system>.json, written by replay.py).

For each test prompt that every chosen system has a context for: the same model (Claude Haiku 5.5)
writes the agent's opening reply from each system's context, every context cut to the same
AB_CONTEXT_CHARS (default 6000), plus once with no memory. A grader (Claude Sonnet 5.5) sees the
replies shuffled and unlabelled and scores each 1-5 against what really happened next.
Answers are cached per (case, system) in answers.jsonl, so adding a system later answers only it;
the grading is redone over all chosen systems together, since it compares them side by side.

Usage: python -I grade.py crag-auto crag-used mem0-turns langmem-turns [--out grades.jsonl]
       AB_REF=next hides the real agent's reply from the grader (that reply was written with crag)."""
import argparse, concurrent.futures as cf, json, os, random, re, sys, threading
from math import comb
import anthropic
sys.stdout.reconfigure(encoding="utf-8")
HERE = os.path.dirname(os.path.abspath(__file__))
CAP = int(os.environ.get("AB_CONTEXT_CHARS", "6000"))
NONE = "You have no memory of earlier sessions."
client = anthropic.Anthropic(timeout=180, max_retries=5)
lock, spent = threading.Lock(), [0.0]
PRICE = {"claude-haiku-5-5": (0.10, 0.50), "claude-sonnet-5-5": (2.0, 10.0)}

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


def llm(model, prompt, max_tokens, **kw):
    r = client.messages.create(model=model, max_tokens=max_tokens, messages=[{"role": "user", "content": prompt}], **kw)
    pi, po = PRICE[model]
    with lock:
        spent[0] += r.usage.input_tokens / 1e6 * pi + r.usage.output_tokens / 1e6 * po
    return "".join(b.text for b in r.content if b.type == "text").strip()


def sign_p(w, l):
    n, k = w + l, min(w, l)
    return min(1.0, 2 * sum(comb(n, j) for j in range(k + 1)) / 2 ** n) if n else 1.0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("systems", nargs="+")
    ap.add_argument("--out", default="grades.jsonl")
    ap.add_argument("--workers", type=int, default=6)
    a = ap.parse_args()
    cases = json.load(open(os.path.join(HERE, "cases.json"), encoding="utf-8"))
    ctx = {s: json.load(open(os.path.join(HERE, "contexts", f"{s}.json"), encoding="utf-8")) for s in a.systems}
    arms = list(a.systems) + ["none"]
    letters = "ABCDEFGHIJKLMNOP"[:len(arms)]
    todo = [k for k in range(len(cases)) if all(str(k) in ctx[s] for s in a.systems)]
    cache_path = os.path.join(HERE, "answers.jsonl")
    cache = {}
    if os.path.exists(cache_path):
        for l in open(cache_path, encoding="utf-8"):
            r = json.loads(l); cache[(r["case"], r["system"])] = r["answer"]
    out_path = os.path.join(HERE, a.out)
    done = {json.loads(l)["case"] for l in open(out_path, encoding="utf-8")} if os.path.exists(out_path) else set()

    def answer(k, s):
        if (k, s) in cache:
            return cache[(k, s)]
        c = cases[k]
        mem = NONE if s == "none" else ((ctx[s][str(k)] or "").strip()[:CAP] or NONE)
        text = llm("claude-haiku-5-5", ANSWER.format(cwd=c["cwd"], date=c["ts"][:10], memory=mem, prompt=c["prompt"]), 1200)
        with lock:
            cache[(k, s)] = text
            open(cache_path, "a", encoding="utf-8").write(json.dumps({"case": k, "system": s, "answer": text}, ensure_ascii=False) + "\n")
        return text

    def run(k):
        c = cases[k]
        ans = {s: answer(k, s) for s in arms}
        order = list(arms); random.Random(f"{os.environ.get('AB_SEED', 'ab')}-{k}").shuffle(order)
        lab = dict(zip(letters, order))
        real = "(withheld: judge from the operator's next message only)" if os.environ.get("AB_REF") == "next" else c["real_reply"][-5000:]
        raw = llm("claude-sonnet-5-5", GRADE.format(count=len(arms), prompt=c["prompt"], real=real, nxt=c["next_prompt"][:1200] or "(none)",
                  replies="\n\n".join(f"Reply {x}:\n{ans[s]}" for x, s in lab.items()),
                  fields=", ".join(f'"{x}": score' for x in letters), choices="|".join(f'"{x}"' for x in letters)),
                  3000, output_config={"effort": "low"})
        g = json.loads(re.search(r"\{.*\}", raw, re.S).group(0))
        row = {"case": k, "needs_memory": g.get("needs_memory"), "score": {lab[x]: g[x] for x in letters},
               "best": lab.get(g.get("best"), "tie"), "why": g.get("why")}
        with lock:
            open(out_path, "a", encoding="utf-8").write(json.dumps(row, ensure_ascii=False) + "\n")
        return row

    with cf.ThreadPoolExecutor(a.workers) as ex:
        for f in cf.as_completed([ex.submit(run, k) for k in todo if k not in done]):
            try:
                f.result()
            except Exception as e:
                print("ERR", type(e).__name__, str(e)[:160], flush=True)
    rows = [r for r in (json.loads(l) for l in open(out_path, encoding="utf-8")) if set(r["score"]) == set(arms)]
    for name, rs in (("all", rows), ("needs memory", [r for r in rows if r["needs_memory"]])):
        n = len(rs)
        if not n:
            continue
        rnd = random.Random(7)
        boots = [[rs[rnd.randrange(n)] for _ in range(n)] for _ in range(2000)]
        print(f"\n{name}: n={n}")
        ref = arms[0]
        for s in sorted(arms, key=lambda s: -sum(r["score"][s] for r in rs)):
            m = sum(r["score"][s] for r in rs) / n
            line = f"  {s:<18} mean {m:.2f} | best {sum(r['best'] == s for r in rs)}"
            if s != ref:
                w = sum(r["score"][ref] > r["score"][s] for r in rs); l = sum(r["score"][ref] < r["score"][s] for r in rs)
                d = sorted(sum(r["score"][ref] - r["score"][s] for r in b) / n for b in boots)
                line += f" | {ref} wins {w}, loses {l}, p={sign_p(w, l):.4f}, lead 95% CI [{d[50]:+.2f}, {d[1949]:+.2f}]"
            print(line)
    print(f"\nspent this run ${spent[0]:.2f}")


if __name__ == "__main__":
    main()
