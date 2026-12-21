"""LongMemEval_S, all 500 questions, through crag, on Claude Haiku.

Each question has ~48 past sessions. For each session in date order, crag's
recall is asked with what the user said, and a writer saves notes through
crag's real save path (story, headline, subject, refs) on a throwaway daemon:
what an agent using crag does. Then the question is answered from what crag
recalls for it, and judged with LongMemEval's judge prompts.

Arms, answered and judged by the same model:
  crag  the notes crag recalls for the question, each with its conversation
        date and how long before the question it was, and the earlier
        values crag keeps on its subject
  flat  every note saved, oldest first (the memory-is-everything reference)

Light on the machine: idle priority, a resumable jsonl, a running score.
Needs ANTHROPIC_API_KEY and a crag daemon on a throwaway ledger at --daemon.
Run:  python -I lme_all.py --n 10       (pilot)
      python -I lme_all.py              (all 500)
"""
import argparse
import concurrent.futures as cf
import ctypes
import json
import os
import re
import sys
import threading
import time
import urllib.error
import urllib.request
from datetime import datetime

import anthropic

if os.name == "nt":
    ctypes.windll.kernel32.SetPriorityClass(ctypes.windll.kernel32.GetCurrentProcess(), 0x40)

HERE = os.path.dirname(os.path.abspath(__file__))
DATA = os.getenv("LME_DATA") or os.path.join(HERE, "data", "longmemeval_s_cleaned.json")
OUT = os.path.join(HERE, "runs", os.getenv("LME_OUT", "lme_all.jsonl"))
SAID = int(os.getenv("LME_SAID", "0"))  # passages of what was said per answer; 0 = notes only (the first run)
REPLY_CHARS = int(os.getenv("LME_REPLY_CHARS", "400"))  # how much of each assistant turn the note writer sees
if SAID:  # OmniMemEval's own answer prompt and judge, verbatim from their source
    sys.path.insert(0, HERE)
    import omni_prompts
    OMNI_ANSWER, OMNI_JUDGE = omni_prompts.load(os.path.join(HERE, "runs", "omni_prompts_ff13e4a.py"))
MODEL = os.getenv("LME_MODEL", "claude-haiku-5-5")
# The model that answers the questions; the writer (and the running judge) stay on MODEL.
ANSWER_MODEL = os.getenv("LME_ANSWER_MODEL", MODEL)
# Which of crag's arms are answered: crag (its recall), flat (every note pasted in).
ARMS = [a for a in os.getenv("LME_ARMS", "crag,flat").split(",") if a]
PRICES = {"claude-haiku-5-5": (0.10, 0.50), "claude-sonnet-5-5": (2.00, 10.00)}  # $/MTok
PRICE_IN, PRICE_OUT = PRICES[MODEL]

# LongMemEval's own judge prompts (src/evaluation/evaluate_qa.py), by question type.
JUDGE = {
    "default": "I will give you a question, a correct answer, and a response from a model. Please answer yes if the response contains the correct answer. Otherwise, answer no. If the response is equivalent to the correct answer or contains all the intermediate steps to get the correct answer, you should also answer yes. If the response only contains a subset of the information required by the answer, answer no. \n\nQuestion: {q}\n\nCorrect Answer: {a}\n\nModel Response: {r}\n\nIs the model response correct? Answer yes or no only.",
    "temporal-reasoning": "I will give you a question, a correct answer, and a response from a model. Please answer yes if the response contains the correct answer. Otherwise, answer no. If the response is equivalent to the correct answer or contains all the intermediate steps to get the correct answer, you should also answer yes. If the response only contains a subset of the information required by the answer, answer no. In addition, do not penalize off-by-one errors for the number of days. If the question asks for the number of days/weeks/months, etc., and the model makes off-by-one errors (e.g., predicting 19 days when the answer is 18), the model's response is still correct. \n\nQuestion: {q}\n\nCorrect Answer: {a}\n\nModel Response: {r}\n\nIs the model response correct? Answer yes or no only.",
    "knowledge-update": "I will give you a question, a correct answer, and a response from a model. Please answer yes if the response contains the correct answer. Otherwise, answer no. If the response contains some previous information along with an updated answer, the response should be considered as correct as long as the updated answer is the required answer.\n\nQuestion: {q}\n\nCorrect Answer: {a}\n\nModel Response: {r}\n\nIs the model response correct? Answer yes or no only.",
    "single-session-preference": "I will give you a question, a rubric for desired personalized response, and a response from a model. Please answer yes if the response satisfies the desired response. Otherwise, answer no. The model does not need to reflect all the points in the rubric. The response is correct as long as it recalls and utilizes the user's personal information correctly.\n\nQuestion: {q}\n\nRubric: {a}\n\nModel Response: {r}\n\nIs the model response correct? Answer yes or no only.",
    "abstention": "I will give you an unanswerable question, an explanation, and a response from a model. Please answer yes if the model correctly identifies the question as unanswerable. The model could say that the information is incomplete, or some other information is given but the asked information is not.\n\nQuestion: {q}\n\nExplanation: {a}\n\nModel Response: {r}\n\nDoes the model correctly identify the question as unanswerable? Answer yes or no only.",
}

WRITE = """You keep the long-term memory of an assistant for one user. Below is a conversation the assistant had with the user on {date}, and the saved notes the memory showed you for it.

Save what is worth remembering about the user from this conversation: facts, plans, numbers, possessions, purchases, events and when they happened, preferences, and what the assistant recommended. One note per distinct fact. Most conversations are generic requests with nothing personal: then save nothing.
Each note is a JSON object:
  "subject": a short stable key for what the fact is about, like "user.car", "user.5k_best_time", "user.trip.japan". Reuse the exact subject of a note shown below when the fact is the same thing with a new value.
  "headline": one line stating the fact as of {date}.
  "story": the fact in plain prose, with the date of the conversation and any date or duration the user mentioned.
  "refs": [{{"note": N, "rel": R}}] relating it to notes shown below, R one of replaces (a new value of the same fact), builds_on, see; [] when none.

{guide}Notes shown:
{notes}

Conversation ({date}):
{session}

Answer with a JSON array of such objects ([] for none), and nothing else."""

ANSWER = """You are a helpful assistant with a memory of past conversations with this user. Today is {today}.

{memory}

Question: {q}
Answer concisely. If the question needs counting or adding up, list every matching item from memory first, then give the total. If it needs dates, work from the dates shown."""

# crag's own saving guidance, as its instruction block gives it to every
# agent (crates/crag/src/instructions.rs); LME_GUIDE=1 adds it to the writer.
GUIDE = ("How this memory wants things saved: save one note per distinct event or item: each purchase, trip, "
         "visit, donation, attempt or result, with its date and any amount, count or duration, so it can be "
         "counted and totalled later. Save what the user says they like, dislike, prefer or use as notes of "
         "their own.\n\n") if os.getenv("LME_GUIDE") else ""

_lock = threading.Lock()
import collections
RANKING = collections.Counter()  # how each recall was ranked: words+meaning, or words alone
spent = [0.0]
budget = [10.0]
client = anthropic.Anthropic()


class Over(Exception):
    pass


def llm(prompt, max_tokens, model=None):
    """One call. The writer runs MODEL with thinking off; a different answer
    model runs as it ships (its default thinking and effort), with room for
    its thinking."""
    model = model or MODEL
    if spent[0] > budget[0]:
        raise Over(f"budget ${budget[0]} reached")
    if model == MODEL:
        kw = {"max_tokens": max_tokens, "thinking": {"type": "disabled"}}
    else:
        kw = {"max_tokens": 16000}
    pin, pout = PRICES[model]
    for attempt in range(6):
        try:
            r = client.messages.create(model=model, messages=[{"role": "user", "content": prompt}], **kw)
            with _lock:
                spent[0] += r.usage.input_tokens / 1e6 * pin + r.usage.output_tokens / 1e6 * pout
            return "".join(b.text for b in r.content if b.type == "text").strip()
        except (anthropic.RateLimitError, anthropic.APIConnectionError, anthropic.InternalServerError):
            time.sleep(3 * (attempt + 1))
    raise RuntimeError("model call failed")


def post(daemon, path, body):
    url, ledger = daemon if isinstance(daemon, tuple) else (daemon, None)
    headers = {"content-type": "application/json"}
    if ledger:
        headers["x-crag-ledger"] = ledger
    req = urllib.request.Request(url + path, data=json.dumps(body).encode(), headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=600) as r:
            return json.loads(r.read())
    except urllib.error.HTTPError as e:
        return json.loads(e.read())


def session_text(turns):
    return "\n".join(f"{t['role']}: {t['content'] if t['role'] == 'user' else t['content'][:REPLY_CHARS]}" for t in turns)


def parse_notes(text):
    m = re.search(r"\[.*\]", text, re.S)
    try:
        v = json.loads(m.group(0)) if m else []
    except Exception:
        return []
    return [s for s in v if isinstance(s, dict) and str(s.get("story", "")).strip()
            and str(s.get("headline", "")).strip() and str(s.get("subject", "")).strip()]


def when(d):
    m = re.match(r"(\d{4}/\d{2}/\d{2})(?:\s*\(\w+\))?\s*(\d{1,2}:\d{2})?", d.strip())
    return datetime.strptime(m.group(1) + " " + (m.group(2) or "00:00"), "%Y/%m/%d %H:%M")


def ago(d, today):
    days = (when(today) - when(d)).days
    return "the same day" if days == 0 else f"{days} days before today"


class Degraded(Exception):
    """crag could not rank by meaning: the machine is overloaded. The run stops; no score from it counts."""


STOP = threading.Event()


def recalled(daemon, project, query, saved, limit, said=None):
    # Other questions' notes share the ledger; only this question's are kept.
    body = {"query": query[:2000], "projects": [project], "limit": limit * 3}
    if limit == 20:
        body["said"] = SAID
    if STOP.is_set():
        raise Degraded("run stopped")
    r = post(daemon, "/recall", body)
    # Every recall, the writer's and the answer's, must rank by meaning. A
    # recall that fell back to words alone means the machine is too loaded to
    # measure crag: retry briefly, then stop the WHOLE run. A benchmark of an
    # overloaded crag is not a benchmark (2026-11-30: 124 daemons on the box
    # sent 76% of recalls to words alone and the score fell from 69% to 50%).
    # An empty ledger has nothing to rank by meaning and always answers
    # "words": only a ledger holding notes must rank by meaning.
    if not saved:
        return []
    # crag waits for meaning itself and says "degraded" when it could not get
    # it. No retries here: one degraded recall invalidates the run.
    with _lock:
        RANKING[r.get("ranking", "?")] += 1
    if r.get("degraded") or r.get("ranking") != "words+meaning":
        STOP.set()
        raise Degraded(f"recall degraded ({r.get('degraded') or r.get('ranking')}): run stopped")
    if said is not None:
        said.extend(p["text"] for p in (r.get("said") or []) if p.get("project") == project)
    return [h for h in (r.get("hits") or []) if h["id"] in saved][:limit]


def run_one(x, daemon):
    qid = x["question_id"]
    project = f"lme-{qid}"
    sid_of = {id(t): i for t, i in zip(x["haystack_sessions"], x["haystack_session_ids"])}
    sessions = sorted(zip(x["haystack_dates"], x["haystack_sessions"]), key=lambda p: when(p[0]))
    saved = {}
    stats = {"notes": 0, "replaces": 0, "refused": 0}
    for si, (date, turns) in enumerate(sessions):
        if SAID:  # every turn reaches crag as what was said, replies whole, as the hooks record them
            for t_ in turns:
                post(daemon, "/observe", {"folder": f"lme/{qid}", "project": project,
                                          "session_id": f"{project}-{si}",
                                          "seen": "message" if t_["role"] == "user" else "reply",
                                          "text": f"({date}) {t_['role']}: {t_['content']}"})
        said = " ".join(t["content"] for t in turns if t["role"] == "user")
        shown = recalled(daemon, project, said, saved, 8)
        listing = "\n".join(f"#{h['id']} ({saved[h['id']]['date']}) [{saved[h['id']]['subject']}] {saved[h['id']]['story']}"
                            for h in shown) or "(none)"
        for note in parse_notes(llm(WRITE.format(date=date, notes=listing, session=session_text(turns), guide=GUIDE), 1500)):
            refs = [e for e in (note.get("refs") or []) if isinstance(e, dict) and e.get("note") in saved
                    and e.get("rel") in ("replaces", "builds_on", "see")]
            body = {"story": note["story"], "headline": note["headline"][:200].replace("\n", " "),
                    "subject": note["subject"], "refs": refs, "files": [], "project": project}
            r = post(daemon, "/save", body)
            if not r.get("ok"):
                body["refs"] = []
                r = post(daemon, "/save", body)
                if not r.get("ok"):
                    stats["refused"] += 1
                    continue
            saved[r["source_id"]] = {"date": date, "story": note["story"], "subject": note["subject"],
                                     "session": sid_of.get(id(turns)),
                                     "si": si}
            stats["notes"] += 1
            stats["replaces"] += sum(1 for e in refs if e["rel"] == "replaces")

    q, today, qtype = x["question"], x["question_date"], x["question_type"]
    if SAID:  # passages are embedded in the background: wait until every one is
        url, ledger = daemon
        req = urllib.request.Request(url + "/health", headers={"x-crag-ledger": ledger})
        for _ in range(900):
            # This question's ledger: /health answers for the ledger the header names.
            with urllib.request.urlopen(req, timeout=10) as h_:
                if not json.loads(h_.read()).get("passages_pending"):
                    break
            time.sleep(1)
        else:
            raise RuntimeError(f"{ledger}: passages still pending after 15 minutes")
    passages = []
    found = recalled(daemon, project, q, saved, 20, passages)
    lines = []
    for h in found:
        s = saved[h["id"]]
        line = f"- ({s['date']}, {ago(s['date'], today)}) {s['story']}"
        for e in h.get("earlier_on_subject") or []:
            if e.get("id") in saved:
                d = saved[e["id"]]["date"]
                line += f"\n  earlier on this subject ({d}, {ago(d, today)}): {saved[e['id']]['story']}"
        lines.append(line)
    crag = "Notes from past conversations, most relevant first:\n" + "\n".join(lines)
    if passages:
        crag += "\n\nWhat was said, most relevant first:\n" + "\n\n".join(passages)
    flat = "Notes from past conversations, oldest first:\n" + "\n".join(
        f"- ({s['date']}, {ago(s['date'], today)}) {s['story']}" for s in saved.values())
    judge = JUDGE["abstention"] if qid.endswith("_abs") else JUDGE.get(qtype, JUDGE["default"])
    out = {"question_id": qid, "type": qtype, "question": q, "answer": x["answer"], **stats, "found": len(found)}
    if KEEP:  # which session each note came from, and the sessions that hold the answer: free evidence tests later
        out["note_sessions"] = {str(k): v["session"] for k, v in saved.items()}
        out["answer_sessions"] = x["answer_session_ids"]
        out["found_ids"] = [h["id"] for h in found]
    for arm, memory in [(a, m) for a, m in [("crag", crag), ("flat", flat)] if a in ARMS]:
        resp = llm(ANSWER.format(today=today, memory=memory, q=q), 600, ANSWER_MODEL)
        out[arm] = {"response": resp,
                    "correct": llm(judge.format(q=q, a=x["answer"], r=resp), 5).lower().startswith("yes")}
    if SAID:  # the same crag context through OmniMemEval's own answer prompt and judge prompt
        resp = llm(OMNI_ANSWER.format(context=crag, question_date=today, question=q), 600, ANSWER_MODEL)
        v = llm(OMNI_JUDGE.format(question=q, golden_answer=x["answer"], response=resp), 150).upper()
        out["omni"] = {"response": resp, "correct": "CORRECT" in v and "WRONG" not in v}
    out["context_chars"] = len(crag)
    out["context"] = crag  # what crag handed the answerer, so it can be answered again without a rebuild
    out["answer_model"] = ANSWER_MODEL
    with _lock:
        with open(OUT, "a", encoding="utf-8") as f:
            f.write(json.dumps(out) + "\n")
    return out


EXE = os.getenv("CRAG_EXE") or os.path.join(HERE, "runs", "crag-lme.exe")
KEEP = os.getenv("LME_KEEP", "")  # a folder: each question's ledger and its notes' sessions are kept there
_ports = [int(os.getenv("LME_PORT_BASE", "8850")) + i for i in range(int(os.getenv("LME_PORTS", "64")))]


DAEMON = [None]  # the one shared daemon: (process, url, ledgers dir)


def start_daemon():
    """One crag daemon for the whole run, serving every question's ledger
    (--ledgers), the way a hosted crag serves many users: one model, one
    priority engine. It loads the model before it opens its port, so it never
    answers without one."""
    import subprocess, tempfile
    tmp = tempfile.mkdtemp(prefix="lme-", dir=os.path.join(HERE, "runs"))
    port = int(os.getenv("LME_PORT_BASE", "8850"))
    p = subprocess.Popen([EXE, "daemon", "--db", os.path.join(tmp, "own.db"), "--port", str(port),
                          "--ledgers", os.path.join(tmp, "ledgers")],
                         stdout=subprocess.DEVNULL, stderr=open(os.path.join(tmp, "daemon.err"), "w"))
    url = f"http://127.0.0.1:{port}"
    for _ in range(600):
        try:
            h = json.loads(urllib.request.urlopen(url + "/health", timeout=2).read())
            break
        except Exception:
            if p.poll() is not None:
                raise RuntimeError(f"crag daemon exited: see {tmp}/daemon.err")
            time.sleep(0.2)
    if not h.get("embedding"):
        raise RuntimeError("crag daemon has no embedding model: refusing to benchmark words-only")
    print(f"crag daemon {url}, {h['embedding']['workers']} embedding workers, ledgers in {tmp}/ledgers", flush=True)
    DAEMON[0] = (p, url, os.path.join(tmp, "ledgers"))


def isolated(x):
    """One question on its own ledger, as a real user's memory holds one user,
    served by the run's shared daemon."""
    _, url, ledgers = DAEMON[0]
    ledger = "q-" + x["question_id"]
    try:
        return run_one(x, (url, ledger))
    finally:
        post((url, ledger), "/close", {})
        if KEEP:
            import shutil
            os.makedirs(KEEP, exist_ok=True)
            for f in os.listdir(ledgers):
                if f.startswith(ledger + ".db"):
                    shutil.copy(os.path.join(ledgers, f), os.path.join(KEEP, x["question_id"] + f[len(ledger):]))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--n", type=int, default=0)
    ap.add_argument("--workers", type=int, default=12)
    ap.add_argument("--budget", type=float, default=10.0)
    ap.add_argument("--daemon", default="http://127.0.0.1:8831")
    a = ap.parse_args()
    budget[0] = a.budget
    start_daemon()
    data = json.load(open(DATA, encoding="utf-8"))
    if os.getenv("LME_IDS"):
        keep_ids = set(open(os.getenv("LME_IDS")).read().split())
        data = [x for x in data if x["question_id"] in keep_ids]
    if os.getenv("LME_TYPES"):
        data = [x for x in data if x["question_type"] in os.getenv("LME_TYPES").split(",")]
    if a.n:  # a pilot takes every type, spread
        data = data[:: max(1, len(data) // a.n)][: a.n]
    done = {json.loads(l)["question_id"] for l in open(OUT, encoding="utf-8")} if os.path.exists(OUT) else set()
    todo = [x for x in data if x["question_id"] not in done]
    print(f"{len(todo)} to run, {len(done)} done, budget ${budget[0]}", flush=True)
    rows = []
    with cf.ThreadPoolExecutor(a.workers) as ex:
        for f in cf.as_completed([ex.submit(isolated, x) for x in todo]):
            try:
                r = f.result()
                rows.append(r)
                k = sum(x["crag"]["correct"] for x in rows)
                fl = sum(x["flat"]["correct"] for x in rows if "flat" in x)
                print(f"{len(rows)}/{len(todo)} | crag {k/len(rows):.1%} | flat {fl/len(rows):.1%} | "
                      f"{r['type']} {'ok' if r['crag']['correct'] else 'miss'} | notes {r['notes']} | "
                      + (f"omni {sum(x['omni']['correct'] for x in rows if 'omni' in x) / len(rows):.1%} | " if SAID else "") +
                      f"answer recalls by meaning {RANKING['words+meaning'] / max(1, sum(RANKING.values())):.0%} | ${spent[0]:.2f}", flush=True)
            except Degraded as e:
                print("DEGRADED", str(e)[:200], flush=True)
            except Exception as e:
                print("ERR", type(e).__name__, str(e)[:200], flush=True)
    if STOP.is_set():
        print("RUN INVALID: a recall came back without meaning. No score from this run counts.", flush=True)
        DAEMON[0][0].kill()
        sys.exit(3)
    DAEMON[0][0].kill()
    rows = [json.loads(l) for l in open(OUT, encoding="utf-8")] if os.path.exists(OUT) else []
    ids = {x["question_id"] for x in data}
    rows = [r for r in rows if r["question_id"] in ids]
    n = len(rows)
    print(f"\nLongMemEval_S, {n} questions, {MODEL}, spent ${spent[0]:.2f} this run")
    for arm in [a for a in ("crag", "flat", "omni") if all(a in r for r in rows)]:
        print(f"  {arm:<5} {sum(r[arm]['correct'] for r in rows)}/{n} ({100 * sum(r[arm]['correct'] for r in rows) / max(1, n):.1f}%)")
    by = {}
    for r in rows:
        by.setdefault(r["type"], []).append(r)
    for t, v in sorted(by.items()):
        line = f"  {t:<26} n={len(v):<3}"
        for arm in [a for a in ("crag", "flat", "omni") if all(a in x for x in v)]:
            line += f"  {arm} {100 * sum(x[arm]['correct'] for x in v) / len(v):5.1f}"
        print(line)
    if SAID:
        print(f"  crag context per answer: {sum(r.get('context_chars', 0) for r in rows) // max(1, n)} chars")


if __name__ == "__main__":
    main()
