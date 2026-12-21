"""Same retrieval, different presentation: does how crag hands its recall to the
answerer cost points? On the ledger the passages run built (a copy), nothing
re-ingested. Each question's recall (notes + passages) is laid out as:

  rank    as locomo_deep.py: notes then passages, most relevant first
  chrono  every turn of the recalled passages and every recalled note as one
          dated line, oldest first, numbered, under a header saying a later
          line may revise an earlier one (the layout Maasv and cachly return)

Answered by Haiku with locomo.py's ANSWER prompt and judged with its (Mem0) judge.
Run: python -I locomo_present.py --daemon http://127.0.0.1:8836 --arms chrono
"""
import argparse
import collections
import concurrent.futures as cf
import json
import os
import re
import sys
from datetime import datetime

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))  # python -I leaves it out
import locomo as L  # noqa: E402
import locomo_deep as D  # noqa: E402

LINE = re.compile(r"^\((\d{1,2}:\d{2} [ap]m on \d{1,2} \w+, \d{4})\) (.*)$", re.S)
HEADER = ("Memories run oldest to newest, numbered in the order they were said. A later line may "
          "revise an earlier one; if two conflict, the later one holds. Notes are summaries written "
          "at the time, with relative dates already worked out.")


def when(s):
    try:
        return datetime.strptime(s, "%I:%M %p on %d %B, %Y")
    except ValueError:
        return None


def chrono(found, said, saved):
    rows, seen = [], set()
    for p in said:  # passages: one row per turn, in the order said
        for k, line in enumerate(p["text"].split("\n")):
            m = LINE.match(line.strip())
            if not m or m.group(2) in seen:
                continue
            seen.add(m.group(2))
            rows.append((when(m.group(1)) or datetime.min, p["id"], k, f"said: {m.group(2)}"))
    for h in found:  # notes: dated by the conversation they were written from
        n = saved[h["id"]]
        rows.append((when(n["date"]) or datetime.min, 10 ** 12, h["id"], f"note: {n['story']}"))
    rows.sort(key=lambda r: (r[0], r[1], r[2]))
    out = [HEADER]
    for i, (t, _, _, text) in enumerate(rows, 1):
        stamp = t.strftime("%Y-%m-%d %H:%M") if t != datetime.min else "undated"
        out.append(f"[{stamp} · #{i}] {text}")
    return "\n".join(out)


def ranked(found, said, saved):
    memory = "Memories, most relevant first:\n" + "\n".join(
        f"- (conversation of {saved[h['id']]['date']}) {saved[h['id']]['story']}" for h in found)
    if said:
        memory += "\n\nWhat was said, most relevant first:\n" + "\n\n".join(p["text"] for p in said)
    return memory


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--daemon", default="http://127.0.0.1:8836")
    ap.add_argument("--db", default=os.path.join(L.HERE, "runs", "locomo_deep.db"))
    ap.add_argument("--notes", type=int, default=40)
    ap.add_argument("--said", type=int, default=30)
    ap.add_argument("--arms", default="chrono")
    ap.add_argument("--workers", type=int, default=6)
    ap.add_argument("--budget", type=float, default=10.0)
    a = ap.parse_args()
    arms = a.arms.split(",")
    L.budget[0] = a.budget
    tag = "" if L.ANSWER_MODEL == L.MODEL else "_" + L.ANSWER_MODEL.split("-")[1]
    out_path = os.path.join(L.HERE, "runs", f"locomo_present_{a.notes}_{a.said}{tag}.jsonl")
    data = json.load(open(L.DATA, encoding="utf-8"))
    saved_by = D.saved_of(a.db)
    done = collections.defaultdict(set)
    if os.path.exists(out_path):
        for r in map(json.loads, open(out_path, encoding="utf-8")):
            done[r["arm"]].add((r["sample_id"], r["question"]))
    todo = [(x, qa, arm) for x in data for qa in x["qa"] if qa["category"] in L.CATEGORY
            for arm in arms if (x["sample_id"], qa["question"]) not in done[arm]]
    print(f"{len(todo)} answers to make, arms {arms}, notes {a.notes}, said {a.said}", flush=True)

    def one(x, qa, arm):
        project = f"locomo-{x['sample_id']}"
        saved = saved_by[project]
        conv = x["conversation"]
        q, gold = qa["question"], str(qa["answer"])
        r = L.post(a.daemon, "/recall", {"query": q[:2000], "projects": [project],
                                         "limit": a.notes * 2, "said": a.said})
        found = [h for h in (r.get("hits") or []) if h["id"] in saved][: a.notes]
        said = [p for p in (r.get("said") or []) if p.get("project") == project]
        memory = (chrono if arm == "chrono" else ranked)(found, said, saved)
        resp = L.llm(L.ANSWER.format(a=conv["speaker_a"], b=conv["speaker_b"], memory=memory, q=q), 300, L.ANSWER_MODEL)
        v = L.llm(L.JUDGE.format(q=q, a=gold, r=resp), 120).upper()
        return {"arm": arm, "sample_id": x["sample_id"], "question": q, "category": L.CATEGORY[qa["category"]],
                "memory_chars": len(memory), "memory": memory, "answer_model": L.ANSWER_MODEL, "response": resp, "correct": "CORRECT" in v and "WRONG" not in v}

    n = 0
    with cf.ThreadPoolExecutor(a.workers) as ex:
        for f in cf.as_completed([ex.submit(one, *t) for t in todo]):
            try:
                row = f.result()
            except Exception as e:
                print("ERR", type(e).__name__, str(e)[:200], flush=True)
                continue
            with open(out_path, "a", encoding="utf-8") as fh:
                fh.write(json.dumps(row) + "\n")
            n += 1
            if n % 100 == 0:
                print(f"{n}/{len(todo)} | ${L.spent[0]:.2f}", flush=True)
    rows = list({(r["arm"], r["sample_id"], r["question"]): r
                 for r in map(json.loads, open(out_path, encoding="utf-8"))}.values())
    print(f"\nLoCoMo presentation ({a.notes} notes, {a.said} passages), {L.ANSWER_MODEL}, spent ${L.spent[0]:.2f}")
    for arm in sorted({r["arm"] for r in rows}):
        rs = [r for r in rows if r["arm"] == arm]
        by = collections.defaultdict(list)
        for r in rs:
            by[r["category"]].append(r["correct"])
        print(f"  {arm:<7} {100 * sum(r['correct'] for r in rs) / len(rs):5.1f} (n={len(rs)}, "
              f"{sum(r['memory_chars'] for r in rs) // len(rs)} chars) "
              + " ".join(f"{c} {100 * sum(v) / len(v):.1f}" for c, v in sorted(by.items())))


if __name__ == "__main__":
    main()
