"""crag's saved answers graded again by the judges the published numbers use.

LongMemEval: the paper's own judge (xiaowu0162/LongMemEval,
src/evaluation/evaluate_qa.py): gpt-4o-2024-08-06, its per-type yes/no
prompts, temperature 0, max_tokens 10, correct when "yes" is in the reply,
abstention when the question id contains "_abs". Both of crag's saved answers
per question are graded: the one to crag's own answer prompt (runs/lme500.jsonl
"crag") and the one to OmniMemEval's answer prompt ("omni").

LoCoMo: the Mem0 paper's J-score judge (mem0ai/mem0,
evaluation/metrics/llm_judge.py, last version before it left the repository),
gpt-4o-mini-2024-07-18, its prompt verbatim, JSON mode, temperature 0, correct
when the label is "CORRECT". Graded: the 1,540 answers behind the published
84.9% (runs/locomo_present_40_30.jsonl).

Only the judge changes: the answers are the saved ones, answered by Claude
Haiku 5.5 from what crag recalled. Needs OPENAI_API_KEY.
Run:  python -I rejudge_official.py [--only lme|locomo] [--n N]
      (writes runs/lme500_official.jsonl, runs/locomo_official.jsonl; resumable)
"""
import argparse
import collections
import concurrent.futures as cf
import json
import os
import re
import sys
import threading
import time
import urllib.error
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
RUNS = os.getenv("CRAG_RUNS") or os.path.join(HERE, "runs")
DATA = os.getenv("CRAG_DATA") or os.path.join(HERE, "data")

LME_JUDGE = "gpt-4o-2024-08-06"
LOCOMO_JUDGE = "gpt-4o-mini-2024-07-18"
PRICE = {LME_JUDGE: (2.50, 10.00), LOCOMO_JUDGE: (0.15, 0.60)}  # $/MTok in, out

# evaluate_qa.py get_anscheck_prompt, verbatim.
_CORE = ("I will give you a question, a correct answer, and a response from a model. Please answer yes if the "
         "response contains the correct answer. Otherwise, answer no. If the response is equivalent to the correct "
         "answer or contains all the intermediate steps to get the correct answer, you should also answer yes. If "
         "the response only contains a subset of the information required by the answer, answer no.")
LME_PROMPTS = {
    "default": _CORE + " \n\nQuestion: {}\n\nCorrect Answer: {}\n\nModel Response: {}\n\nIs the model response correct? Answer yes or no only.",
    "temporal-reasoning": _CORE + " In addition, do not penalize off-by-one errors for the number of days. If the question asks for the number of days/weeks/months, etc., and the model makes off-by-one errors (e.g., predicting 19 days when the answer is 18), the model's response is still correct. \n\nQuestion: {}\n\nCorrect Answer: {}\n\nModel Response: {}\n\nIs the model response correct? Answer yes or no only.",
    "knowledge-update": "I will give you a question, a correct answer, and a response from a model. Please answer yes if the response contains the correct answer. Otherwise, answer no. If the response contains some previous information along with an updated answer, the response should be considered as correct as long as the updated answer is the required answer.\n\nQuestion: {}\n\nCorrect Answer: {}\n\nModel Response: {}\n\nIs the model response correct? Answer yes or no only.",
    "single-session-preference": "I will give you a question, a rubric for desired personalized response, and a response from a model. Please answer yes if the response satisfies the desired response. Otherwise, answer no. The model does not need to reflect all the points in the rubric. The response is correct as long as it recalls and utilizes the user's personal information correctly.\n\nQuestion: {}\n\nRubric: {}\n\nModel Response: {}\n\nIs the model response correct? Answer yes or no only.",
    "abstention": "I will give you an unanswerable question, an explanation, and a response from a model. Please answer yes if the model correctly identifies the question as unanswerable. The model could say that the information is incomplete, or some other information is given but the asked information is not.\n\nQuestion: {}\n\nExplanation: {}\n\nModel Response: {}\n\nDoes the model correctly identify the question as unanswerable? Answer yes or no only.",
}

# mem0 evaluation/metrics/llm_judge.py ACCURACY_PROMPT, verbatim.
MEM0_PROMPT = """
Your task is to label an answer to a question as ’CORRECT’ or ’WRONG’. You will be given the following data:
    (1) a question (posed by one user to another user), 
    (2) a ’gold’ (ground truth) answer, 
    (3) a generated answer
which you will score as CORRECT/WRONG.

The point of the question is to ask about something one user should know about the other user based on their prior conversations.
The gold answer will usually be a concise and short answer that includes the referenced topic, for example:
Question: Do you remember what I got the last time I went to Hawaii?
Gold answer: A shell necklace
The generated answer might be much longer, but you should be generous with your grading - as long as it touches on the same topic as the gold answer, it should be counted as CORRECT. 

For time related questions, the gold answer will be a specific date, month, year, etc. The generated answer might be much longer or use relative time references (like "last Tuesday" or "next month"), but you should be generous with your grading - as long as it refers to the same date or time period as the gold answer, it should be counted as CORRECT. Even if the format differs (e.g., "May 7th" vs "7 May"), consider it CORRECT if it's the same date.

Now it's time for the real question:
Question: {question}
Gold answer: {gold_answer}
Generated answer: {generated_answer}

First, provide a short (one sentence) explanation of your reasoning, then finish with CORRECT or WRONG. 
Do NOT include both CORRECT and WRONG in your response, or it will break the evaluation script.

Just return the label CORRECT or WRONG in a json format with the key as "label".
"""

_lock = threading.Lock()
spent = collections.Counter()


def chat(model, prompt, **extra):
    body = json.dumps({"model": model, "messages": [{"role": "user", "content": prompt}],
                       "temperature": 0, **extra}).encode()
    for attempt in range(8):
        req = urllib.request.Request("https://api.openai.com/v1/chat/completions", data=body, headers={
            "content-type": "application/json", "authorization": f"Bearer {os.environ['OPENAI_API_KEY']}"})
        try:
            with urllib.request.urlopen(req, timeout=120) as r:
                out = json.loads(r.read())
            if out.get("model") != model:
                raise RuntimeError(f"asked {model}, answered by {out.get('model')}")
            u = out.get("usage") or {}
            pin, pout = PRICE[model]
            with _lock:
                spent[model] += u.get("prompt_tokens", 0) / 1e6 * pin + u.get("completion_tokens", 0) / 1e6 * pout
                spent["calls"] += 1
            return out["choices"][0]["message"]["content"] or "", out.get("model")
        except urllib.error.HTTPError as e:
            if e.code not in (429, 500, 502, 503, 504):
                raise RuntimeError(f"OpenAI HTTP {e.code}: {e.read()[:300]!r}") from e
        except (urllib.error.URLError, ConnectionError, TimeoutError):
            pass
        time.sleep(2 * (attempt + 1))
    raise RuntimeError("OpenAI did not answer")


def lme_one(r, gold, arms=("crag", "omni")):
    qid = r["question_id"]
    abstention = "_abs" in qid
    task = "abstention" if abstention else r["type"]
    template = LME_PROMPTS.get(task, LME_PROMPTS["default"])
    out = {"question_id": qid, "type": r["type"], "abstention": abstention}
    for arm in arms:
        if arm not in r:
            continue
        reply, served = chat(LME_JUDGE, template.format(r["question"], gold, r[arm]["response"]), max_tokens=10)
        out[arm] = {"judge_reply": reply.strip(), "correct": "yes" in reply.strip().lower(), "judge_model": served}
    return out


def locomo_one(r, gold, arm=None):
    response = r[arm]["response"] if arm else r["response"]
    reply, served = chat(LOCOMO_JUDGE, MEM0_PROMPT.format(question=r["question"], gold_answer=gold,
                                                          generated_answer=response),
                         response_format={"type": "json_object"})
    m = re.search(r"\{.*\}", reply, re.S)  # mem0's extract_json: the JSON object in the reply
    label = json.loads(m.group(0)).get("label") if m else None
    return {"sample_id": r["sample_id"], "question": r["question"], "nth": r["nth"], "category": r["category"],
            "label": label, "correct": label == "CORRECT", "judge_model": served}


def run(name, rows, golds, one, key, out_path, workers, n):
    done = {}
    if os.path.exists(out_path):
        for line in open(out_path, encoding="utf-8"):
            x = json.loads(line)
            done[key(x)] = x
    todo = [(r, g) for r, g in zip(rows, golds) if key(r) not in done]
    if n:
        todo = todo[:n]
    print(f"{name}: {len(todo)} to grade, {len(done)} graded", flush=True)
    with cf.ThreadPoolExecutor(workers) as ex, open(out_path, "a", encoding="utf-8") as f:
        futs = [ex.submit(one, r, g) for r, g in todo]
        for i, fut in enumerate(cf.as_completed(futs), 1):
            try:
                x = fut.result()
            except Exception as e:
                print("ERR", str(e)[:200], flush=True)
                continue
            with _lock:
                f.write(json.dumps(x) + "\n")
                f.flush()
                done[key(x)] = x
            if i % 100 == 0:
                print(f"  {i}/{len(todo)} | ${sum(v for k, v in spent.items() if k != 'calls'):.2f}", flush=True)
    return list(done.values())


def rows_model(name):
    """The model that answered a run's questions, as the run recorded it."""
    first = json.loads(open(os.path.join(RUNS, name), encoding="utf-8").readline())
    return first.get("answer_model", "claude-haiku-5-5")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--only", choices=["lme", "locomo"])
    ap.add_argument("--n", type=int, default=0, help="grade at most N more (a pilot)")
    ap.add_argument("--workers", type=int, default=16)
    ap.add_argument("--locomo-run", default="locomo_present_40_30.jsonl", help="the LoCoMo answers to grade, in runs/")
    ap.add_argument("--lme-run", default="lme500.jsonl", help="the LongMemEval answers to grade, in runs/")
    a = ap.parse_args()
    if not os.getenv("OPENAI_API_KEY"):
        sys.exit("OPENAI_API_KEY is not set")

    if a.only in (None, "lme"):
        data = {x["question_id"]: x for x in json.load(open(os.path.join(DATA, "longmemeval_s_cleaned.json"), encoding="utf-8"))}
        rows = [json.loads(l) for l in open(os.path.join(RUNS, a.lme_run), encoding="utf-8")]
        stem, model = a.lme_run[:-len(".jsonl")], rows_model(a.lme_run)
        golds = [str(data[r["question_id"]]["answer"]) for r in rows]
        graded = run("LongMemEval", rows, golds, lme_one, lambda x: x["question_id"],
                     os.path.join(RUNS, f"{stem}_official.jsonl"), a.workers, a.n)
        n = len(graded)
        print(f"\nLongMemEval_S, {n} of 500 graded by {LME_JUDGE} (LongMemEval's judge), answers by {model}")
        for arm in ("crag", "omni"):
            ok = sum(x[arm]["correct"] for x in graded if arm in x)
            print(f"  {arm} answer prompt: {ok}/{n} = {100 * ok / max(1, n):.1f}%")
        # The reference: every note crag saved pasted in, oldest first ("flat").
        flat = [] if not all("flat" in r for r in rows) else run("LongMemEval, every note pasted in", rows, golds,
                   lambda r, g: lme_one(r, g, arms=("flat",)), lambda x: x["question_id"],
                   os.path.join(RUNS, f"{stem}_official_flat.jsonl"), a.workers, a.n)
        ok = sum(x["flat"]["correct"] for x in flat)
        if flat:
            print(f"  every note pasted in: {ok}/{len(flat)} = {100 * ok / max(1, len(flat)):.1f}%")
        by = collections.defaultdict(list)
        for x in graded:
            by[x["type"]].append(x)
        for t, v in sorted(by.items()):
            print(f"    {t:<26} n={len(v):<3} crag {100 * sum(x['crag']['correct'] for x in v) / len(v):5.1f}"
                  f"  omni {100 * sum(x['omni']['correct'] for x in v if 'omni' in x) / len(v):5.1f}")

    if a.only in (None, "locomo"):
        conv = json.load(open(os.path.join(DATA, "locomo", "locomo10.json"), encoding="utf-8"))
        gold_of = collections.defaultdict(list)
        for c in conv:
            for qa in c["qa"]:
                if qa.get("category") in (1, 2, 3, 4):
                    gold_of[(c["sample_id"], qa["question"])].append(str(qa["answer"]))

        def golds_of(rows):  # a question asked twice in one conversation: its answers in order
            seen = collections.Counter()
            golds = []
            for r in rows:
                k = (r["sample_id"], r["question"])
                golds.append(gold_of[k][min(seen[k], len(gold_of[k]) - 1)])
                r["nth"] = seen[k]
                seen[k] += 1
            return golds

        rows = [json.loads(l) for l in open(os.path.join(RUNS, a.locomo_run), encoding="utf-8")]
        lstem = "locomo" if a.locomo_run == "locomo_present_40_30.jsonl" else a.locomo_run[:-len(".jsonl")]
        lmodel = rows[0].get("answer_model", "claude-haiku-5-5")
        golds = golds_of(rows)
        graded = run("LoCoMo", rows, golds, locomo_one,
                     lambda x: (x["sample_id"], x["question"], x.get("nth", 0)),
                     os.path.join(RUNS, f"{lstem}_official.jsonl"), a.workers, a.n)
        n = len(graded)
        ok = sum(x["correct"] for x in graded)
        print(f"\nLoCoMo, {n} of 1540 graded by {LOCOMO_JUDGE} (Mem0 paper's J-score judge), answers by {lmodel}")
        print(f"  {ok}/{n} = {100 * ok / max(1, n):.1f}%")
        by = collections.defaultdict(list)
        for x in graded:
            by[x["category"]].append(x)
        for t, v in sorted(by.items()):
            print(f"    {t:<12} n={len(v):<4} {100 * sum(x['correct'] for x in v) / len(v):5.1f}")
        # The reference: the whole conversation pasted in (locomo.py's "full" arm),
        # graded with the published Haiku run.
        if lstem == "locomo":
            rows = [json.loads(l) for l in open(os.path.join(RUNS, "locomo.jsonl"), encoding="utf-8")]
            whole = run("LoCoMo, whole chat pasted in", rows, golds_of(rows),
                        lambda r, g: locomo_one(r, g, arm="full"),
                        lambda x: (x["sample_id"], x["question"], x.get("nth", 0)),
                        os.path.join(RUNS, "locomo_whole_official.jsonl"), a.workers, a.n)
            ok = sum(x["correct"] for x in whole)
            print(f"  whole chat pasted in: {ok}/{len(whole)} = {100 * ok / max(1, len(whole)):.1f}%")

    print(f"\nspent ${sum(v for k, v in spent.items() if k != 'calls'):.2f} on {spent['calls']} judge calls this run")


if __name__ == "__main__":
    main()
