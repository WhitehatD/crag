"""BEAM (Mohammadta/BEAM, Mohammadta/BEAM-10M) parquet to the compact JSON beam.py reads.

Units: a 100K/500K/1M session cut every 20 messages; a 10M batch cut every 40.
Each unit carries the newest time anchor seen so far. Questions keep their
dimension, index, rubric and reference answer.
Run (needs pyarrow): python beam_prepare.py <dir with parquet files> 100k 10m
"""
import ast
import json
import os
import sys

import pyarrow.parquet as pq

FILES = {"100k": ["100K-00000-of-00001.parquet"],
         "10m": ["10M-00000-of-00002.parquet", "10M-00001-of-00002.parquet"]}


def units(chat):
    out = []
    for sess in chat:
        if isinstance(sess, list):
            out += [sess[i:i + 20] for i in range(0, len(sess), 20)]
        else:
            for plan in sorted(sess, key=lambda k: int(k.split("-")[1])):
                for batch in sess[plan] or []:
                    msgs = [m for turn in batch.get("turns", []) for m in turn]
                    out += [msgs[i:i + 40] for i in range(0, len(msgs), 40)]
    keep, anchor = [], "January-01-2024"
    for u in out:
        anchor = next((m.get("time_anchor") for m in u if isinstance(m, dict) and m.get("time_anchor")), None) or anchor
        keep.append({"date": anchor, "msgs": [{"role": m["role"], "content": m.get("content") or ""}
                                               for m in u if isinstance(m, dict)]})
    return keep


def main():
    src = sys.argv[1]
    for scale in sys.argv[2:]:
        convs = []
        for f in FILES[scale]:
            for r in pq.read_table(os.path.join(src, f), columns=["conversation_id", "chat", "probing_questions"]).to_pylist():
                qs = []
                for dim, items in ast.literal_eval(r["probing_questions"]).items():
                    for i, q in enumerate(items):
                        qs.append({"dim": dim, "i": i, "question": q["question"], "rubric": q.get("rubric") or [],
                                   "answer": q.get("answer") or q.get("ideal_answer") or q.get("ideal_response")
                                   or q.get("ideal_summary") or "", "difficulty": q.get("difficulty")})
                convs.append({"id": str(r["conversation_id"]), "units": units(r["chat"]), "questions": qs})
        json.dump(convs, open(os.path.join(src, f"beam_{scale}.json"), "w", encoding="utf-8"))
        print(scale, len(convs), "convs,", sum(len(c["units"]) for c in convs), "units,",
              sum(len(c["questions"]) for c in convs), "questions", flush=True)


if __name__ == "__main__":
    main()
