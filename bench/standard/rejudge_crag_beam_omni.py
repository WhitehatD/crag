"""crag's BEAM 100K answers (runs/beam_100k.jsonl), graded again with OmniMemEval's own judge model,
GPT-4o-mini, through OpenRouter: the same rubric and ordering prompts beam.py already uses, the
judge that produced OmniMemEval's published Mem0 70.41, Zep 68.70 and MemOS 66.87. The answers are
not rewritten (crag's were written by Claude Haiku 5.5; OmniMemEval answered with GPT-4.1-mini).
Needs OPENROUTER_API_KEY; nothing is printed or saved but scores.
Run: python -I rejudge_crag_beam_omni.py   (writes runs/beam_100k_omni.jsonl, resumable)"""
import collections
import concurrent.futures as cf
import json
import os
import sys
import threading
import time
import urllib.error
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import beam as B  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
# OpenAI directly when OPENAI_API_KEY is set (the dated model), else OpenRouter.
DIRECT = bool(os.getenv("OPENAI_API_KEY"))
KEY = os.environ["OPENAI_API_KEY"] if DIRECT else os.environ["OPENROUTER_API_KEY"]
URL = "https://api.openai.com/v1/chat/completions" if DIRECT else "https://openrouter.ai/api/v1/chat/completions"
MODEL = "gpt-4o-mini-2024-07-18" if DIRECT else "openai/gpt-4o-mini"
RUN = os.getenv("BEAM_RUN", "beam_100k.jsonl")  # the answers to grade, in runs/
PRICE_IN, PRICE_OUT = 0.15, 0.60
BUDGET = float(os.getenv("BEAM_JUDGE_BUDGET", "3.0"))
lock, spent = threading.Lock(), [0.0]


def llm(prompt, max_tokens, system=None):
    if spent[0] > BUDGET:
        raise RuntimeError("budget reached")
    msgs = ([{"role": "system", "content": system}] if system else []) + [{"role": "user", "content": prompt}]
    body = json.dumps({"model": MODEL, "messages": msgs, "max_tokens": max_tokens, "temperature": 0}).encode()
    for attempt in range(6):
        req = urllib.request.Request(URL, data=body,
                                     headers={"authorization": f"Bearer {KEY}", "content-type": "application/json"})
        try:
            with urllib.request.urlopen(req, timeout=120) as r:
                j = json.loads(r.read())
            u = j.get("usage") or {}
            with lock:
                spent[0] += u.get("prompt_tokens", 0) / 1e6 * PRICE_IN + u.get("completion_tokens", 0) / 1e6 * PRICE_OUT
            return j["choices"][0]["message"]["content"] or ""
        except (urllib.error.URLError, KeyError, TimeoutError):
            time.sleep(3 * (attempt + 1))
    raise RuntimeError("judge call failed")


B.llm = llm  # beam.grade calls B.llm through the module namespace


def main():
    data = json.load(open(os.path.join(HERE, "data", "beam", "beam_100k.json"), encoding="utf-8"))
    qs = {(c["id"], q["dim"], q["i"]): q for c in data for q in c["questions"]}
    rows = list({(r["conv"], r["dim"], r["i"]): r for r in map(json.loads, open(os.path.join(HERE, "runs", RUN), encoding="utf-8"))}.values())
    out = os.path.join(HERE, "runs", RUN[:-len(".jsonl")] + "_omni.jsonl")
    done = {(r["conv"], r["dim"], r["i"]) for r in map(json.loads, open(out, encoding="utf-8"))} if os.path.exists(out) else set()

    def one(r):
        k = (r["conv"], r["dim"], r["i"])
        return {"conv": r["conv"], "dim": r["dim"], "i": r["i"], "nugget_haiku": r["nugget"] or 0.0, "nugget_omni": B.grade(qs[k], r["response"])}

    with cf.ThreadPoolExecutor(12) as ex:
        for f in cf.as_completed([ex.submit(one, r) for r in rows if (r["conv"], r["dim"], r["i"]) not in done]):
            try:
                row = f.result()
            except Exception as e:
                print("ERR", type(e).__name__, str(e)[:120], flush=True)
                continue
            with lock:
                open(out, "a", encoding="utf-8").write(json.dumps(row) + "\n")
    res = list(map(json.loads, open(out, encoding="utf-8")))
    by = collections.defaultdict(lambda: [0, 0.0, 0.0])
    for r in res:
        for k in (r["dim"], "all"):
            by[k][0] += 1; by[k][1] += r["nugget_haiku"]; by[k][2] += r["nugget_omni"]
    print(f"crag BEAM 100K, {by['all'][0]} questions, judge spend ${spent[0]:.2f}")
    print(f"  {'dimension':<26} {'Haiku judge':>12} {'GPT-4o-mini':>12}")
    for k in ["all"] + sorted(k for k in by if k != "all"):
        n, a, b = by[k]
        print(f"  {k:<26} {100 * a / n:12.1f} {100 * b / n:12.1f}")


if __name__ == "__main__":
    main()
