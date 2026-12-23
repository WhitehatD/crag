"""The table of the repaired test: how much of what one had to know at each return an arm knew.

  python -I cc/scores.py             prints it, and writes <out>/scores.json: numbers and folder numbers only, no text and no names

What decides is `score`, 0 to 100: for each return the marks of its answers against the sealed facts (judge.py marks), then the mean over
the returns. Beside it, never instead of it: the same for the returns that need memory (at least half of their facts are told by the past
alone), what the first reply had said unasked, and the 1 to 5 grade in both its ways, the first test's own and the repaired judge's.
Ranges come from redrawing whole folders, because the returns of one project are alike; the test between two arms is exact, over returns.
The list itself is on trial here too: `sources` must reach 95, and `blank`, which
has nothing of the past, must do badly where memory is needed, or the lists are wrong. `none` is a plain Claude Code: no memory installed,
and its own records of earlier sessions on the disk, as every user has them."""
import json, os, random, statistics, sys
from math import comb

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import lines, read_json, settings, write
from facts import facts_of
from judge import WHAT, counted, middle_marks, worth
from world import choose, top_of

REACH, BADLY = 95, 50  # what the arm with the proofs must reach; what the one with nothing must stay under where memory is needed


def exact(wins, losses):
    """How often chance alone gives a split at least this uneven."""
    n, k = wins + losses, min(wins, losses)
    return round(min(1.0, 2 * sum(comb(n, j) for j in range(k + 1)) / 2 ** n), 4) if n else 1.0


def spread(groups, value, n=4000):
    keys, rnd = sorted(groups), random.Random(7)
    got = sorted(value([k for _ in keys for k in groups[keys[rnd.randrange(len(keys))]]]) for _ in range(n))
    return [round(got[int(n * .025)], 1), round(got[int(n * .975) - 1], 1)]


def middle(xs):
    return sorted(xs)[len(xs) // 2]


def results(cfg):
    out, cases, facts, rows = cfg["out"], {c["case"]: c for c in choose(cfg)}, facts_of(cfg), counted(cfg)
    arms = [a["name"] for a in cfg["arm"] if any(x == a["name"] for _, x in rows)]
    fresh = lambda r: (r["case"], r["arm"]) in rows and r["attempt"] == rows[r["case"], r["arm"]]["attempt"]
    asked = {}
    for r in lines(out + "/marks.jsonl"):
        if fresh(r):
            asked.setdefault((r["case"], r["arm"]), []).append(r)
    marks = {k: middle_marks(rs, facts[k[0]]) for k, rs in asked.items() if len(rs) >= cfg["judge"].get("times", 1)}
    whole = [k for k in sorted(facts) if all((k, a) in marks for a in arms)]
    if not whole:
        sys.exit("no return is finished and marked in every arm yet")
    score = {(k, a): worth(marks[k, a]["asked"]) for k in whole for a in arms}
    alone = {k: [f["where"] == "past" for f in facts[k]] for k in whole}
    needy = [k for k in whole if 2 * sum(alone[k]) >= len(alone[k])]
    folders = {}
    for k in whole:
        folders.setdefault(top_of(cases[k]["cwd"]) or cases[k]["cwd"], []).append(k)
    mean = lambda xs: round(statistics.mean(xs), 1) if xs else None
    old, new = {}, {}
    for g in lines(out + "/grade.jsonl"):
        if fresh(g):
            old[g["case"], g["arm"], g["ref"]] = g["score"]
    for g in lines(out + "/regrade.jsonl"):
        if fresh(g):
            new.setdefault((g["case"], g["arm"]), []).append(g["score"])
    res = {"returns": len(whole), "folders": len(folders), "facts": sum(len(facts[k]) for k in whole), "told by the past alone": sum(map(sum, alone.values())), "returns that need memory": len(needy),
           "not scored": {k: [a for a in arms if (k, a) not in marks] for k in facts if k not in whole}, "arms": {}}
    share = lambda ks, a, pick, want: mean([100.0 * (marks[k, a][w][i] == m) for w, m in [want] for k in ks for i in range(len(facts[k])) if pick(k, i)])
    for a in arms:
        count = {m: sum(marks[k, a]["asked"].count(m) for k in whole) for m in ("right", "part", "none", "wrong")}
        e = {"score": mean([score[k, a] for k in whole]), "range95": spread(folders, lambda ks: statistics.mean(score[k, a] for k in ks)), "where memory is needed": mean([score[k, a] for k in needy]),
             "facts right, told by the past alone": share(whole, a, lambda k, i: alone[k][i], ("asked", "right")), "facts right, told by the project too": share(whole, a, lambda k, i: not alone[k][i], ("asked", "right")),
             "marks": count, "said unasked": share(whole, a, lambda k, i: True, ("first", "said")), "wrong unasked": sum(marks[k, a]["first"].count("wrong") for k in whole),
             "new sessions": mean([score[k, a] for k in whole if cases[k]["new_session"]]), "after a break inside a session": mean([score[k, a] for k in whole if not cases[k]["new_session"]]),
             "by folder": {f"folder {n} ({len(ks)})": mean([score[k, a] for k in ks]) for n, (_, ks) in enumerate(sorted(folders.items(), key=lambda x: -len(x[1])), 1)},
             "calls": mean([(rows[k, a].get("both") or rows[k, a]).get("calls") or 0 for k in whole]), "memory calls": mean([(rows[k, a].get("both") or rows[k, a]).get("memory_calls") or 0 for k in whole]),
             "opened earlier records": sum(((rows[k, a].get("both") or rows[k, a]).get("records_opened") or 0) > 0 for k in whole),
             "seconds": statistics.median((rows[k, a].get("seconds") or 0) + (rows[k, a].get("second_seconds") or 0) for k in whole), "memory failed": sum(bool(rows[k, a].get("memory_failed")) for k in whole)}
        for ref in WHAT:
            ks = [k for k in whole if all((k, x, ref) in old for x in arms)]
            if ks:
                e[f"1 to 5, the first test's way, {ref}"] = {"returns": len(ks), "mean": round(statistics.mean(old[k, a, ref] for k in ks), 2), "right": sum(old[k, a, ref] >= 3 for k in ks), "misled": sum(old[k, a, ref] == 1 for k in ks)}
        ks = [k for k in whole if all(len(new.get((k, x), [])) >= cfg["judge"].get("times", 1) for x in arms)]
        if ks:
            e["1 to 5, the repaired judge"] = {"returns": len(ks), "mean": round(statistics.mean(middle(new[k, a]) for k in ks), 2), "right": sum(middle(new[k, a]) >= 3 for k in ks), "misled": sum(middle(new[k, a]) == 1 for k in ks)}
        beside = "blank" if {x["name"]: x for x in cfg["arm"]}[a].get("records") is False else "none"  # like with like: the records shut in both, or in neither
        if a != beside and beside in arms and not (a == "blank" or beside == a):
            d = {k: score[k, a] - score[k, beside] for k in whole}
            wins, losses = sum(v > 0 for v in d.values()), sum(v < 0 for v in d.values())
            more = lambda f: statistics.median((rows[k, a].get("both") or rows[k, a])[f] - (rows[k, beside].get("both") or rows[k, beside])[f] for k in whole if rows[k, a].get("requests") and rows[k, beside].get("requests"))
            e[f"against {beside}"] = {"score": mean(list(d.values())), "range95": spread(folders, lambda ks: statistics.mean(d[k] for k in ks)), "better": wins, "worse": losses, "by chance": exact(wins, losses),
                                      "tokens more, in the middle return": {f: round(more(f), 4) for f in ("once", "processed", "usd")}}
        res["arms"][a] = e
    steady = [[r["asked"][i] for r in rs] for (k, a), rs in asked.items() if k in whole for i in range(len(facts[k]))]
    res["judge"] = {"facts marked the same every time": round(100 * sum(len(set(s)) == 1 for s in steady) / len(steady), 1), "times": cfg["judge"].get("times", 1)}
    top, floor = res["arms"].get("sources", {}).get("score"), res["arms"].get("blank", {}).get("where memory is needed")
    res["the lists hold"] = {f"the proofs outright reach {REACH}": None if top is None else top >= REACH, f"nothing of the past stays under {BADLY} where memory is needed": None if floor is None else floor < BADLY}
    res["per return"] = {k: {a: round(score[k, a]) for a in arms} for k in whole}
    return res


def main():
    cfg = settings()
    r = results(cfg)
    print(f"{r['returns']} returns in {r['folders']} folders, {r['facts']} facts, {r['told by the past alone']} of them told by the past alone; {r['returns that need memory']} returns need memory\n")
    print(f"{'arm':12} score  range         needs memory  past-only  project  unasked  wrong  calls  memory")
    for a, e in r["arms"].items():
        print(f"{a:12} {e['score']:5}  {str(e['range95']):13} {str(e['where memory is needed']):>12}  {str(e['facts right, told by the past alone']):>9}  {str(e['facts right, told by the project too']):>7}  {e['said unasked']:7}  {e['marks']['wrong']:5}  {e['calls']:5}  {e['memory calls']:6}")
    for a, e in r["arms"].items():
        print(f"\n{a}: {json.dumps({k: v for k, v in e.items() if k.startswith('1 to 5') or k in ('against none', 'against blank', 'new sessions', 'after a break inside a session', 'by folder', 'marks', 'memory failed', 'seconds', 'opened earlier records')}, ensure_ascii=False)}")
    print("\n" + json.dumps({k: r[k] for k in ("judge", "the lists hold", "not scored")}))
    write(cfg["out"] + "/scores.json", json.dumps(r, indent=1, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    main()
