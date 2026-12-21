"""BEAM (Mohammadta/BEAM, 100K and 10M) through crag, on Claude Haiku.

Each conversation runs on its own crag daemon and empty ledger. Every message
reaches crag through /observe, the way the hooks record prompts and replies,
and a writer saves notes through crag's real save path (LongMemEval's WRITE
prompt) for every unit: 20 messages of a 100K session, 40 of a 10M batch.
Then each probing question is answered from what crag recalls for it (20 notes
and 30 passages, most relevant first) with OmniMemEval's own BEAM answer
prompt, and graded the way OmniMemEval grades BEAM: every rubric item by its
item judge (1, 0.5 or 0), the question's nugget score their mean; event
ordering by its ordering judge and Kendall tau-b times coverage. Their prompts
are loaded verbatim (runs/omni_prompts_ff13e4a.py); the judge is Haiku 5.5,
not their gpt-4o-mini.

Light: idle priority, a resumable jsonl per question, a running score.
Run:  python -I beam.py --scale 100k --workers 4 --budget 5
"""
import argparse
import ast
import collections
import concurrent.futures as cf
import ctypes
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request

import anthropic

if os.name == "nt":
    ctypes.windll.kernel32.SetPriorityClass(ctypes.windll.kernel32.GetCurrentProcess(), 0x40)

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import lme_all as LME  # noqa: E402  (WRITE prompt, parse_notes)

MODEL = os.getenv("BEAM_MODEL", "claude-haiku-5-5")
# The model that answers; the writer (and the in-run grade) stay on MODEL.
ANSWER_MODEL = os.getenv("BEAM_ANSWER_MODEL", MODEL)
PRICES = {"claude-haiku-5-5": (0.10, 0.50), "claude-sonnet-5-5": (2.00, 10.00)}  # $/MTok
PRICE_IN, PRICE_OUT = PRICES[MODEL]
# BEAM_GRADE=0: no in-run grade (rejudge_crag_beam_omni.py grades with OmniMemEval's judge).
GRADE = os.getenv("BEAM_GRADE", "1") == "1"
# A folder: each conversation's ledger is copied there before its daemon's folder is removed.
KEEP = os.getenv("BEAM_KEEP", "")
EXE = os.getenv("CRAG_EXE", os.path.join(HERE, "runs", "crag-beam.exe"))
WRITERS = int(os.getenv("BEAM_WRITERS", "1"))  # units whose notes are written at once, per conversation
NOTES, SAID = 20, 30
WRITER_REPLY_CHARS = 2000


def omni_prompts():
    tree = ast.parse(open(os.path.join(HERE, "runs", "omni_prompts_ff13e4a.py"), encoding="utf-8").read())
    got = {}
    for node in tree.body:
        if isinstance(node, ast.Assign) and isinstance(node.targets[0], ast.Name):
            name = node.targets[0].id
            if name in ("BEAM_ANSWER_PROMPT", "BEAM_RUBRIC_ITEM_JUDGE_PROMPT", "BEAM_EVENT_ORDERING_JUDGE_PROMPT"):
                got[name] = ast.literal_eval(node.value)
    return got["BEAM_ANSWER_PROMPT"], got["BEAM_RUBRIC_ITEM_JUDGE_PROMPT"], got["BEAM_EVENT_ORDERING_JUDGE_PROMPT"]


ANSWER, ITEM_JUDGE, ORDER_JUDGE = omni_prompts()
_lock = threading.Lock()
spent = [0.0]
budget = [5.0]
client = anthropic.Anthropic()
_ports = [8870 + i for i in range(32)]


class Over(Exception):
    pass


def llm(prompt, max_tokens, system=None, model=None):
    """One call. MODEL runs with thinking off; a different answer model runs as
    it ships (its default thinking and effort), with room for its thinking."""
    model = model or MODEL
    if spent[0] > budget[0]:
        raise Over(f"budget ${budget[0]} reached")
    pin, pout = PRICES[model]
    for attempt in range(6):
        try:
            kw = {"system": system} if system else {}
            if model == MODEL:
                kw.update(max_tokens=max_tokens, thinking={"type": "disabled"})
            else:
                kw.update(max_tokens=16000)
            r = client.messages.create(model=model, messages=[{"role": "user", "content": prompt}], **kw)
            with _lock:
                spent[0] += r.usage.input_tokens / 1e6 * pin + r.usage.output_tokens / 1e6 * pout
            return "".join(b.text for b in r.content if b.type == "text").strip()
        except (anthropic.RateLimitError, anthropic.APIConnectionError, anthropic.InternalServerError):
            time.sleep(3 * (attempt + 1))
    raise RuntimeError("model call failed")


def post(daemon, path, body):
    req = urllib.request.Request(daemon + path, data=json.dumps(body).encode(),
                                 headers={"content-type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=600) as r:
            return json.loads(r.read())
    except urllib.error.HTTPError as e:
        return json.loads(e.read())


# ---- grading, as OmniMemEval scripts/beam/beam_eval.py ----

def item_score(text):
    m = re.search(r'\{[^{}]*"score"\s*:\s*([0-9.]+)[^{}]*\}', text) or re.search(r'"?score"?\s*[:=]\s*([0-9.]+)', text)
    if not m:
        return 0.0
    raw = float(m.group(1))
    return 1.0 if raw >= 0.75 else 0.5 if raw >= 0.25 else 0.0


def kendall_tau_b(ref, pred):
    n = len(ref)
    if n < 2:
        return 1.0
    c = d = tr = tp = 0
    for i in range(n):
        for j in range(i + 1, n):
            a, b = ref[i] - ref[j], pred[i] - pred[j]
            if a == 0 and b == 0:
                tr += 1; tp += 1
            elif a == 0:
                tr += 1
            elif b == 0:
                tp += 1
            elif (a > 0) == (b > 0):
                c += 1
            else:
                d += 1
    pairs = n * (n - 1) // 2
    den = ((pairs - tr) * (pairs - tp)) ** 0.5
    return 0.0 if den == 0 else (c - d) / den


def grade(q, response):
    rubric = q["rubric"] or [f"LLM response should contain: {q['answer']}"]
    if q["dim"] == "event_ordering":
        listing = "\n".join(f"{i + 1}. {item}" for i, item in enumerate(rubric))
        out = llm(ORDER_JUDGE.format(question=q["question"], reference_ordering=listing, response=response), 800,
                  system="You are a precise and fair evaluation judge.")
        m = re.search(r'\{[^{}]*"positions"\s*:\s*\[.*?\]\s*\}', out, re.S)
        try:
            pos = [e.get("position", -1) for e in json.loads(m.group(0)).get("positions", [])] if m else []
        except (json.JSONDecodeError, AttributeError):
            pos = []
        pos = (pos + [-1] * len(rubric))[: len(rubric)]
        found = [(i, p) for i, p in enumerate(pos) if isinstance(p, int) and p > 0]
        coverage = len(found) / len(rubric)
        if len(found) < 2:
            return 0.0 if coverage == 0 else coverage * 0.5
        tau = kendall_tau_b([i for i, _ in found], [p for _, p in found])
        return max(0.0, (tau + 1.0) / 2.0) * coverage
    scores = [item_score(llm(ITEM_JUDGE.format(question=q["question"], rubric_item=item, response=response), 200))
              for item in rubric]
    return sum(scores) / len(scores)


# ---- one conversation on its own daemon ----

def unit_text(msgs):
    return "\n".join(f"{m['role']}: {m['content'] if m['role'] == 'user' else m['content'][:WRITER_REPLY_CHARS]}"
                     for m in msgs)


def run_conversation(conv, out_path, done, qworkers):
    with _lock:
        port = _ports.pop()
    tmp = tempfile.mkdtemp(prefix="beam-", dir=os.path.join(HERE, "runs"))
    p = subprocess.Popen([EXE, "daemon", "--db", os.path.join(tmp, "q.db"), "--port", str(port)],
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                         creationflags=0x00004000 if os.name == "nt" else 0)
    url = f"http://127.0.0.1:{port}"
    project = f"beam-{conv['id']}"
    try:
        for _ in range(300):
            try:
                urllib.request.urlopen(url + "/health", timeout=2)
                break
            except Exception:
                time.sleep(0.2)
        saved = {}

        def write(u, known):
            """The notes of one unit, written seeing the notes saved before its wave."""
            said = " ".join(m["content"] for m in u["msgs"] if m["role"] == "user")[:2000]
            r = post(url, "/recall", {"query": said, "projects": [project], "limit": 24, "notes_only": True})
            shown = [h for h in (r.get("hits") or []) if h["id"] in known][:8]
            listing = "\n".join(f"#{h['id']} ({known[h['id']]['date']}) [{known[h['id']]['subject']}] "
                                f"{known[h['id']]['story']}" for h in shown) or "(none)"
            return LME.parse_notes(llm(LME.WRITE.format(date=u["date"], notes=listing, guide=LME.GUIDE,
                                                        session=unit_text(u["msgs"])), 1500))

        units = conv["units"]
        with cf.ThreadPoolExecutor(WRITERS) as wex:
            for start in range(0, len(units), WRITERS):
                wave = list(enumerate(units))[start:start + WRITERS]
                for k, u in wave:  # the wave's messages are observed in order before its notes are written
                    for m in u["msgs"]:
                        post(url, "/observe", {"folder": f"beam/{conv['id']}", "project": project,
                                               "session_id": f"{project}-{k}",
                                               "seen": "message" if m["role"] == "user" else "reply",
                                               "text": f"({u['date']}) {m['role']}: {m['content']}"})
                known = dict(saved)
                for (k, u), notes in zip(wave, wex.map(lambda ku: write(ku[1], known), wave)):
                    for note in notes:
                        refs = [e for e in (note.get("refs") or []) if isinstance(e, dict) and e.get("note") in saved
                                and e.get("rel") in ("replaces", "builds_on", "see")]
                        body = {"story": note["story"], "headline": note["headline"][:200].replace("\n", " "),
                                "subject": note["subject"], "refs": refs, "files": [], "project": project}
                        r = post(url, "/save", body)
                        if not r.get("ok"):
                            body["refs"] = []
                            r = post(url, "/save", body)
                        if r.get("ok"):
                            saved[r["source_id"]] = {"date": u["date"], "story": note["story"],
                                                     "subject": note["subject"]}
                if start and start % (WRITERS * 10) == 0:
                    print(f"conv {conv['id']}: {start}/{len(units)} units, {len(saved)} notes "
                          f"| ${spent[0]:.2f}", flush=True)
        for _ in range(7200):  # every passage embedded before a question is answered
            try:
                with urllib.request.urlopen(url + "/health", timeout=10) as h:
                    if not json.loads(h.read()).get("passages_pending"):
                        break
            except Exception:
                pass
            time.sleep(1)
        print(f"conv {conv['id']}: {len(conv['units'])} units, {len(saved)} notes | ${spent[0]:.2f}", flush=True)

        def answer(q):
            r = post(url, "/recall", {"query": q["question"][:2000], "projects": [project],
                                      "limit": NOTES * 2, "said": SAID})
            found = [h for h in (r.get("hits") or []) if h["id"] in saved][:NOTES]
            passages = [x["text"] for x in (r.get("said") or []) if x.get("project") == project]
            context = "Notes from past conversations, most relevant first:\n" + "\n".join(
                f"- ({saved[h['id']]['date']}) {saved[h['id']]['story']}" for h in found)
            if passages:
                context += "\n\nWhat was said, most relevant first:\n" + "\n\n".join(passages)
            resp = llm(ANSWER.format(context=context, question=q["question"]), 1200, model=ANSWER_MODEL)
            return {"conv": conv["id"], "dim": q["dim"], "i": q["i"], "difficulty": q["difficulty"],
                    "question": q["question"], "response": resp, "context_chars": len(context),
                    "context": context, "answer_model": ANSWER_MODEL,
                    "nugget": grade(q, resp) if GRADE else None}

        todo = [q for q in conv["questions"] if (conv["id"], q["dim"], q["i"]) not in done]
        with cf.ThreadPoolExecutor(qworkers) as ex:
            for f in cf.as_completed([ex.submit(answer, q) for q in todo]):
                try:
                    row = f.result()
                except Exception as e:
                    print("ERR", type(e).__name__, str(e)[:200], flush=True)
                    continue
                with _lock:
                    with open(out_path, "a", encoding="utf-8") as fh:
                        fh.write(json.dumps(row) + "\n")
    finally:
        p.kill()
        p.wait()
        if KEEP:
            os.makedirs(KEEP, exist_ok=True)
            for f in os.listdir(tmp):
                if f.startswith("q.db"):
                    shutil.copy(os.path.join(tmp, f), os.path.join(KEEP, f"{conv['id']}{f[1:]}"))
        shutil.rmtree(tmp, ignore_errors=True)
        with _lock:
            _ports.append(port)


def summary(out_path, scale):
    rows = list({(r["conv"], r["dim"], r["i"]): r for r in map(json.loads, open(out_path, encoding="utf-8"))}.values())
    if not rows:
        return
    rows = [r for r in rows if r.get("nugget") is not None]
    n = len(rows)
    if not n:
        return
    print(f"\nBEAM {scale}, {n} questions, {ANSWER_MODEL} answering, {MODEL} judging, spent ${spent[0]:.2f} this run")
    print(f"  nugget score {100 * sum(r['nugget'] for r in rows) / n:.2f}")
    by = collections.defaultdict(list)
    for r in rows:
        by[r["dim"]].append(r["nugget"])
    for d, v in sorted(by.items()):
        print(f"  {d:<26} n={len(v):<3} {100 * sum(v) / len(v):.1f}")
    print(f"  context per answer: {sum(r['context_chars'] for r in rows) // n} chars")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--scale", default="100k", choices=["100k", "10m"])
    ap.add_argument("--workers", type=int, default=4, help="conversations at once")
    ap.add_argument("--qworkers", type=int, default=4, help="questions at once, per conversation")
    ap.add_argument("--n", type=int, default=0, help="first n conversations only (a pilot)")
    ap.add_argument("--budget", type=float, default=5.0)
    a = ap.parse_args()
    budget[0] = a.budget
    data = json.load(open(os.path.join(HERE, "data", "beam", f"beam_{a.scale}.json"), encoding="utf-8"))
    if a.n:
        data = data[: a.n]
    out_path = os.path.join(HERE, "runs", os.getenv("BEAM_OUT", f"beam_{a.scale}.jsonl"))
    done = set()
    if os.path.exists(out_path):
        done = {(r["conv"], r["dim"], r["i"]) for r in map(json.loads, open(out_path, encoding="utf-8"))}
    todo = [c for c in data if any((c["id"], q["dim"], q["i"]) not in done for q in c["questions"])]
    print(f"BEAM {a.scale}: {len(todo)} conversations to run, {len(done)} questions done, budget ${budget[0]}", flush=True)
    with cf.ThreadPoolExecutor(a.workers) as ex:
        for f in cf.as_completed([ex.submit(run_conversation, c, out_path, done, a.qworkers) for c in todo]):
            try:
                f.result()
            except Exception as e:
                print("ERR conversation", type(e).__name__, str(e)[:200], flush=True)
    summary(out_path, a.scale)


if __name__ == "__main__":
    main()
