"""LoCoMo (snap-research/locomo, 10 conversations, 1,540 questions without the
adversarial category) through crag, on Claude Haiku.

Each conversation is read once, session by session in date order: crag's recall
is asked with the session, and a writer saves notes through crag's real save
path (story, headline, subject, refs) on a throwaway daemon. Then every question
of that conversation is answered from what crag recalls for it, and judged with
the J-score prompt the Mem0 paper used (a generous CORRECT/WRONG).

Arms, answered and judged by the same model:
  crag  the notes crag recalls for the question, with their session dates
  full  the whole conversation pasted in (the long-context reference, ~73%
        in published runs)

Light: idle priority, a resumable jsonl per question, a running score.
Run:  python -I locomo.py --n 1     (one conversation, ~150 questions)
      python -I locomo.py           (all 10)
"""
import argparse
import collections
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

import anthropic

if os.name == "nt":
    ctypes.windll.kernel32.SetPriorityClass(ctypes.windll.kernel32.GetCurrentProcess(), 0x40)

HERE = os.path.dirname(os.path.abspath(__file__))
DATA = os.path.join(HERE, "data", "locomo", "locomo10.json")
OUT = os.path.join(HERE, "runs", os.getenv("LOCOMO_OUT", "locomo.jsonl"))
SAID = os.getenv("LOCOMO_SAID", "1") == "1"  # every turn also goes to crag as what was said
MODEL = os.getenv("LOCOMO_MODEL", "claude-haiku-5-5")
# The model that answers; the writer and the running judge stay on MODEL.
ANSWER_MODEL = os.getenv("LOCOMO_ANSWER_MODEL", MODEL)
PRICES = {"claude-haiku-5-5": (0.10, 0.50), "claude-sonnet-5-5": (2.00, 10.00)}  # $/MTok
PRICE_IN, PRICE_OUT = PRICES[MODEL]
CATEGORY = {1: "multi-hop", 2: "temporal", 3: "open-domain", 4: "single-hop"}

# The Mem0 paper's judge (evaluation/metrics/llm_judge.py).
JUDGE = """Your task is to label an answer to a question as 'CORRECT' or 'WRONG'. You will be given the following data: (1) a question (posed by one user to another user), (2) a 'gold' (ground truth) answer, (3) a generated answer which you will score as CORRECT/WRONG.

The point of the question is to ask about something one user should know about the other user based on their prior conversations. The gold answer will usually be a concise and short answer that includes the referenced topic, for example:
Question: Do you remember what I got the last time I went to Hawaii?
Gold answer: A shell necklace
The generated answer might be much longer, but you should be generous with your grading - as long as it touches on the same topic as the gold answer, it should be counted as CORRECT.

For time related questions, the gold answer will be a specific date, month, year, etc. The generated answer might be much longer or use relative time references (like "last Tuesday" or "next month"), but you should be generous with your grading - as long as it refers to the same date or time period as the gold answer, it should be counted as CORRECT. Even if the format differs (e.g., "May 7th" vs "7 May"), consider it CORRECT if it's the same date.

Now it's time for the real question:
Question: {q}
Gold answer: {a}
Generated answer: {r}

First, provide a short (one sentence) explanation of your reasoning, then finish with CORRECT or WRONG. Do NOT include both CORRECT and WRONG in your response, or it will break the evaluation script.

Just return the label CORRECT or WRONG in a JSON format with the key as "label"."""

WRITE = """You keep the long-term memory of two people, {a} and {b}, who chat with each other. Below is one of their conversations, held on {date}, and the saved notes the memory showed you for it.

Save what is worth remembering about either person from this conversation: events in their lives and when they happened, plans, people, places, possessions, hobbies, opinions, feelings, and what they shared photos of. One note per distinct fact, naming the person. Turn every relative time into a date using the conversation date: "yesterday" on 8 May 2023 is 7 May 2023, "last week" is "the week before 8 May 2023", "next month" is "June 2023".
Each note is a JSON object:
  "subject": a short stable key, like "caroline.job", "melanie.kids", "caroline.trip.sweden". Reuse the exact subject of a note shown below when the fact is the same thing with a new value.
  "headline": one line stating the fact.
  "story": the fact in plain prose, with the conversation date and any date the fact is about.
  "refs": [{{"note": N, "rel": R}}] relating it to notes shown below, R one of replaces, builds_on, see; [] when none.

Notes shown:
{notes}

Conversation ({date}):
{session}

Answer with a JSON array of such objects ([] for none), and nothing else."""

ANSWER = """You answer questions about two people, {a} and {b}, from memories of their past conversations.

{memory}

Question: {q}
Answer in a short phrase, as precisely as the memories allow. For a "when" question give the date or period. If it needs a list or a count, list every matching item first."""

_lock = threading.Lock()
spent = [0.0]
budget = [6.0]
client = anthropic.Anthropic()


class Over(Exception):
    pass


def llm(prompt, max_tokens, model=None):
    """One call. MODEL runs with thinking off; a different answer model runs as
    it ships (its default thinking and effort), with room for its thinking."""
    model = model or MODEL
    if spent[0] > budget[0]:
        raise Over(f"budget ${budget[0]} reached")
    kw = {"max_tokens": max_tokens, "thinking": {"type": "disabled"}} if model == MODEL else {"max_tokens": 16000}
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
    req = urllib.request.Request(daemon + path, data=json.dumps(body).encode(),
                                 headers={"content-type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=600) as r:
            return json.loads(r.read())
    except urllib.error.HTTPError as e:
        return json.loads(e.read())


def turn_text(t):
    s = f"{t['speaker']}: {t['text']}"
    if t.get("blip_caption"):
        s += f" [shares a photo: {t['blip_caption']}]"
    return s


def sessions_of(conv):
    n = sorted(int(k.split("_")[1]) for k in conv if re.fullmatch(r"session_\d+", k))
    return [(conv[f"session_{i}_date_time"], conv[f"session_{i}"]) for i in n]


def parse_notes(text):
    m = re.search(r"\[.*\]", text, re.S)
    try:
        v = json.loads(m.group(0)) if m else []
    except Exception:
        return []
    return [s for s in v if isinstance(s, dict) and all(str(s.get(k, "")).strip() for k in ("story", "headline", "subject"))]


def recalled(daemon, project, query, saved, limit, need_meaning=False):
    body = {"query": query[:2000], "projects": [project], "limit": limit * 2}
    r = post(daemon, "/recall", body)
    for _ in range(6):
        if not need_meaning or r.get("ranking") == "words+meaning":
            break
        time.sleep(2)
        r = post(daemon, "/recall", body)
    said = [p for p in (r.get("said") or []) if p.get("project") == project]
    return [h for h in (r.get("hits") or []) if h["id"] in saved][:limit], r.get("ranking"), said


def ingest(x, daemon):
    conv, project = x["conversation"], f"locomo-{x['sample_id']}"
    a, b = conv["speaker_a"], conv["speaker_b"]
    saved = {}
    for date, turns in sessions_of(conv):
        text = "\n".join(turn_text(t) for t in turns)
        if SAID:  # every turn also reaches crag as what was said, the way a hook records a prompt
            for t in turns:
                post(daemon, "/observe", {"folder": f"locomo/{x['sample_id']}", "project": project,
                                          "session_id": f"{project}-{date}", "seen": "message",
                                          "text": f"({date}) {turn_text(t)}"})
        shown, _, _ = recalled(daemon, project, text, saved, 10)
        listing = "\n".join(f"#{h['id']} [{saved[h['id']]['subject']}] {saved[h['id']]['story']}" for h in shown) or "(none)"
        for note in parse_notes(llm(WRITE.format(a=a, b=b, date=date, notes=listing, session=text), 3000)):
            refs = [e for e in (note.get("refs") or []) if isinstance(e, dict) and e.get("note") in saved
                    and e.get("rel") in ("replaces", "builds_on", "see")]
            body = {"story": note["story"], "headline": note["headline"][:200].replace("\n", " "),
                    "subject": note["subject"], "refs": refs, "files": [], "project": project}
            r = post(daemon, "/save", body)
            if not r.get("ok"):
                body["refs"] = []
                r = post(daemon, "/save", body)
            if r.get("ok"):
                saved[r["source_id"]] = {"date": date, "story": note["story"], "subject": note["subject"]}
    full = "Past conversations:\n\n" + "\n\n".join(
        f"[{d}]\n" + "\n".join(turn_text(t) for t in turns) for d, turns in sessions_of(conv))
    return saved, full


def answer(x, qa, saved, full, daemon):
    conv, project = x["conversation"], f"locomo-{x['sample_id']}"
    a, b = conv["speaker_a"], conv["speaker_b"]
    q, gold = qa["question"], str(qa["answer"])
    found, ranking, said = recalled(daemon, project, q, saved, 20, need_meaning=True)
    memory = "Memories, most relevant first:\n" + "\n".join(
        f"- (conversation of {saved[h['id']]['date']}) {saved[h['id']]['story']}" for h in found)
    if said:
        memory += "\n\nWhat was said, most relevant first:\n" + "\n\n".join(p["text"] for p in said)
    out = {"sample_id": x["sample_id"], "question": q, "answer": gold, "category": CATEGORY[qa["category"]],
           "found": len(found), "said": len(said), "ranking": ranking, "notes": len(saved)}
    for arm, mem in [("crag", memory), ("full", full)]:
        resp = llm(ANSWER.format(a=a, b=b, memory=mem, q=q), 300)
        verdict = llm(JUDGE.format(q=q, a=gold, r=resp), 120)
        out[arm] = {"response": resp, "correct": "CORRECT" in verdict.upper() and "WRONG" not in verdict.upper()}
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--n", type=int, default=0)
    ap.add_argument("--workers", type=int, default=12)
    ap.add_argument("--budget", type=float, default=6.0)
    ap.add_argument("--daemon", default="http://127.0.0.1:8832")
    a = ap.parse_args()
    budget[0] = a.budget
    data = json.load(open(DATA, encoding="utf-8"))
    if a.n:
        data = data[: a.n]
    done = set()
    if os.path.exists(OUT):
        done = {(r["sample_id"], r["question"]) for r in map(json.loads, open(OUT, encoding="utf-8"))}
    rows = []
    tally = collections.Counter()

    def one_conversation(x):
        todo = [qa for qa in x["qa"] if qa["category"] in CATEGORY and (x["sample_id"], qa["question"]) not in done]
        if not todo:
            return
        saved, full = ingest(x, a.daemon)
        for _ in range(900):  # every passage embedded before any question is answered
            try:
                with urllib.request.urlopen(a.daemon + "/health", timeout=10) as h:
                    if not json.loads(h.read()).get("passages_pending"):
                        break
            except Exception:
                pass
            time.sleep(1)
        print(f"{x['sample_id']}: {len(saved)} notes saved, answering {len(todo)} | ${spent[0]:.2f}", flush=True)
        with cf.ThreadPoolExecutor(a.workers) as ex:
            for f in cf.as_completed([ex.submit(answer, x, qa, saved, full, a.daemon) for qa in todo]):
                try:
                    r = f.result()
                except Exception as e:
                    print("ERR", type(e).__name__, str(e)[:200], flush=True)
                    continue
                with _lock:
                    with open(OUT, "a", encoding="utf-8") as fh:
                        fh.write(json.dumps(r) + "\n")
                    rows.append(r)
                    tally["n"] += 1; tally["crag"] += r["crag"]["correct"]; tally["full"] += r["full"]["correct"]
                    if tally["n"] % 25 == 0:
                        print(f"{tally['n']} answered | crag {tally['crag']/tally['n']:.1%} | full {tally['full']/tally['n']:.1%} | ${spent[0]:.2f}", flush=True)

    with cf.ThreadPoolExecutor(min(len(data), 5)) as ex:
        list(ex.map(one_conversation, data))

    rows = [json.loads(l) for l in open(OUT, encoding="utf-8")] if os.path.exists(OUT) else []
    ids = {x["sample_id"] for x in data}
    rows = [r for r in rows if r["sample_id"] in ids]
    n = len(rows)
    print(f"\nLoCoMo, {n} questions (no adversarial), {MODEL}, spent ${spent[0]:.2f} this run")
    for arm in ("crag", "full"):
        k = sum(r[arm]["correct"] for r in rows)
        print(f"  {arm:<5} {k}/{n} ({100 * k / max(1, n):.1f}%)")
    by = collections.defaultdict(list)
    for r in rows:
        by[r["category"]].append(r["crag"]["correct"])
    for c, v in sorted(by.items()):
        print(f"  crag {c:<12} {sum(v)}/{len(v)} ({100 * sum(v) / len(v):.1f}%)")


if __name__ == "__main__":
    main()
