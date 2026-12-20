"""LoCoMo answered from a deeper recall, on the ledger the passages run already
built (runs/locomo2.db, copied, never re-ingested: no writer calls).

Same questions, Haiku, answer prompt and Mem0 judge as locomo.py; only the crag
arm is answered (the whole-conversation reference is in locomo_said.jsonl).
What changes is how much crag hands the answerer: --notes notes and --said
passages per question (the passages run used 20 and 10).

Run:  python -I locomo_deep.py --daemon http://127.0.0.1:8835 --notes 40 --said 30
"""
import argparse
import collections
import concurrent.futures as cf
import json
import os
import sqlite3
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))  # python -I leaves it out
import locomo as L  # noqa: E402

OUT = os.path.join(L.HERE, "runs", os.getenv("LOCOMO_OUT", "locomo_deep.jsonl"))


def saved_of(db):
    """Every note by id, with the date of the conversation it was written from:
    the session whose turns were observed last before the note was saved."""
    c = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    obs = collections.defaultdict(list)
    for project, sid, at in c.execute("SELECT project, session_id, seen_at FROM observations ORDER BY seen_at"):
        obs[project].append((at, sid[len(project) + 1:]))
    saved = collections.defaultdict(dict)
    for nid, project, at, story, subject in c.execute(
            "SELECT id, project, created_at, content, subject FROM insights"):
        date = next((d for t, d in reversed(obs[project]) if t <= at), "")
        saved[project][nid] = {"date": date, "story": story, "subject": subject}
    return saved


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--daemon", default="http://127.0.0.1:8835")
    ap.add_argument("--db", default=os.path.join(L.HERE, "runs", "locomo_deep.db"))
    ap.add_argument("--notes", type=int, default=40)
    ap.add_argument("--said", type=int, default=30)
    ap.add_argument("--workers", type=int, default=6)
    ap.add_argument("--budget", type=float, default=15.0)
    a = ap.parse_args()
    L.budget[0] = a.budget
    data = json.load(open(L.DATA, encoding="utf-8"))
    saved_by = saved_of(a.db)
    done = set()
    if os.path.exists(OUT):
        done = {(r["sample_id"], r["question"]) for r in map(json.loads, open(OUT, encoding="utf-8"))}
    todo = [(x, qa) for x in data for qa in x["qa"]
            if qa["category"] in L.CATEGORY and (x["sample_id"], qa["question"]) not in done]
    print(f"{len(todo)} to answer, {len(done)} done, notes {a.notes}, said {a.said}, budget ${a.budget}", flush=True)

    def one(x, qa):
        project = f"locomo-{x['sample_id']}"
        saved = saved_by[project]
        conv = x["conversation"]
        q, gold = qa["question"], str(qa["answer"])
        body = {"query": q[:2000], "projects": [project], "limit": a.notes * 2, "said": a.said}
        r = L.post(a.daemon, "/recall", body)
        found = [h for h in (r.get("hits") or []) if h["id"] in saved][: a.notes]
        said = [p for p in (r.get("said") or []) if p.get("project") == project]
        memory = "Memories, most relevant first:\n" + "\n".join(
            f"- (conversation of {saved[h['id']]['date']}) {saved[h['id']]['story']}" for h in found)
        if said:
            memory += "\n\nWhat was said, most relevant first:\n" + "\n\n".join(p["text"] for p in said)
        resp = L.llm(L.ANSWER.format(a=conv["speaker_a"], b=conv["speaker_b"], memory=memory, q=q), 300)
        verdict = L.llm(L.JUDGE.format(q=q, a=gold, r=resp), 120)
        return {"sample_id": x["sample_id"], "question": q, "answer": gold,
                "category": L.CATEGORY[qa["category"]], "found": len(found), "said": len(said),
                "ranking": r.get("ranking"), "memory_chars": len(memory),
                "crag": {"response": resp,
                         "correct": "CORRECT" in verdict.upper() and "WRONG" not in verdict.upper()}}

    n = k = 0
    with cf.ThreadPoolExecutor(a.workers) as ex:
        for f in cf.as_completed([ex.submit(one, x, qa) for x, qa in todo]):
            try:
                row = f.result()
            except Exception as e:
                print("ERR", type(e).__name__, str(e)[:200], flush=True)
                continue
            with open(OUT, "a", encoding="utf-8") as fh:
                fh.write(json.dumps(row) + "\n")
            n += 1; k += row["crag"]["correct"]
            if n % 25 == 0:
                print(f"{n}/{len(todo)} | crag {k / n:.1%} | ${L.spent[0]:.2f}", flush=True)

    rows = list({(r["sample_id"], r["question"]): r for r in map(json.loads, open(OUT, encoding="utf-8"))}.values())
    n = len(rows)
    k = sum(r["crag"]["correct"] for r in rows)
    print(f"\nLoCoMo deep recall ({a.notes} notes, {a.said} passages), {n} questions, {L.MODEL}, "
          f"spent ${L.spent[0]:.2f} this run\n  crag  {k}/{n} ({100 * k / max(1, n):.1f}%)")
    by = collections.defaultdict(list)
    for r in rows:
        by[r["category"]].append(r["crag"]["correct"])
    for c, v in sorted(by.items()):
        print(f"  crag {c:<12} {sum(v)}/{len(v)} ({100 * sum(v) / len(v):.1f}%)")
    print(f"  memory chars per question {sum(r['memory_chars'] for r in rows) // max(1, n)}")


if __name__ == "__main__":
    main()
