"""What of the session helps: the prompt with the reply it answers, and beside it the files its agent
touched, the searches it ran, or both. Usage: python session.py   (see common.py)"""
from common import answered, files, ids, prompts, queries

arms = ["prompt+reply", "+files", "+queries", "+both"]
score, n = {a: 0 for a in arms}, 0
for o, gold in prompts():
    q, p, w, F, Q = o["prompt"], o["project"], answered(o), files(o), queries(o)
    got = {"prompt+reply": ids(q, p, w), "+files": ids(q, p, w, F), "+queries": ids(q, p, w, Q), "+both": ids(q, p, w, F + " " + Q)}
    n += 1
    for k in arms: score[k] += bool(gold & set(got[k][:3]))
    if n % 50 == 0: print(n, score, flush=True)
print("prompts", n)
for k in arms: print(f"{k:30s} top3 {score[k] / n:6.1%}")
