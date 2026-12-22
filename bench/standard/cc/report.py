"""The tables, from out/. Every figure of the judge used here is provisional: it is not the judge the published figures have.

  python -I report.py          prints them
  python -I report.py --write  and writes results-opus.json, scores only"""
import json, math, os, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import tests as T  # noqa: E402

sys.stdout.reconfigure(encoding="utf-8")
NAMES = {"claude-sonnet-5-5": "Claude Sonnet 5.5", "claude-opus-5-5": "Claude Opus 5.5", "claude-opus-5-6": "Claude Opus 5.6"}
TITLE = {"lme": "LongMemEval_S", "beam": "BEAM 100K", "locomo": "LoCoMo"}


def exact(b, c):
    """Two-sided exact test on the questions where two runs differ (McNemar)."""
    n = b + c
    return min(1.0, 2 * sum(math.comb(n, i) for i in range(min(b, c) + 1)) / 2 ** n) if n else 1.0


def interval(p, n, z=1.96):
    """Wilson's 95% interval, in percent."""
    mid, half = (p + z * z / (2 * n)) / (1 + z * z / n), z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / (1 + z * z / n)
    return round(100 * (mid - half), 1), round(100 * (mid + half), 1)


def last(path):
    return {r["key"]: r for r in T.rows(path)}


def mean(x):
    return round(100 * sum(x) / len(x), 1) if x else None


def one(test):
    qs, off, (aside, seen) = T.questions(test), T.official(test), T.looked_at(test)
    out = {"questions": len(qs), "published": {"answered": "Claude Sonnet 5.5", "judge": T.JUDGED[test], "score": mean(list(off.values()))}, "agreement": {}, "models": {}}
    for run in ("sonnet", "haiku"):
        g = {k: r["grade"] for k, r in last(f"{T.OUT}/grades/{test}.published-{run}.jsonl").items()}
        o = T.official(test, "" if run == "sonnet" else run)
        if g:
            same = [abs(g[k] - o[k]) < 1e-9 for k in g]
            out["agreement"][run] = {"answers": len(g), "same_grade_pct": mean(same), "judge_here": mean(list(g.values())), "official": mean([o[k] for k in g]),
                                     "right_here_wrong_officially": sum(g[k] > o[k] for k in g), "wrong_here_right_officially": sum(g[k] < o[k] for k in g)}
    sonnet = {k: r["grade"] for k, r in last(f"{T.OUT}/grades/{test}.published-sonnet.jsonl").items()}
    for m in NAMES:
        g, a = {k: r["grade"] for k, r in last(f"{T.OUT}/grades/{test}.{m}.jsonl").items()}, last(f"{T.OUT}/answers/{test}.{m}.jsonl")
        if not g:
            continue
        both = [k for k in g if k in sonnet]
        up, down = sum(g[k] > sonnet[k] for k in both), sum(g[k] < sonnet[k] for k in both)
        free = [k for k in g if qs[k]["group"] not in aside]
        kinds = sorted({q["kind"] for q in qs.values()})
        n = len(g)
        row = {"graded": n, "right": sum(g.values()) if test != "beam" else None, "score": mean(list(g.values())), "interval": interval(sum(g.values()) / n, n) if test != "beam" else None,
               "not_set_aside": {"n": len(free), "score": mean([g[k] for k in free])},
               "by_kind": {k: mean([g[x] for x in g if qs[x]["kind"] == k]) for k in kinds},
               "published_answers_same_questions": {"official": mean([off[k] for k in g]), "judge_here": mean([sonnet[k] for k in both])},
               "beside_sonnet_same_judge": {"both": len(both), "better": up, "worse": down, "p": round(exact(up, down), 3)},
               "effort": sorted({r["effort"] for r in a.values()}), "answered_by": sorted({x for r in a.values() for x in r["models"]}), "route": sorted({x for r in a.values() for x in r["route"]}),
               "tokens_in": round(sum(r["in"] for r in a.values()) / len(a)), "tokens_out": round(sum(r["out"] for r in a.values()) / len(a)), "wrong": sorted(k for k in g if g[k] == 0) if test == "lme" else None}
        if test == "lme":
            row["of_the_23_wrong_before_now_right"] = sum(g.get(k, 0) for k in seen)
            row["right_before_now_wrong"] = sorted(k for k in g if not g[k] and off[k])
        out["models"][m] = row
    return out


def main():
    doc = {"written": time.strftime("%Y-%m-%d %H:%M"), "note": "PROVISIONAL: graded by Claude Sonnet 5.5 with the published judges' own prompts, through the interactive Claude Code; not the official judge. "
           "The contexts are the ones crag d9e3487 handed over in the published runs of December 21, 2026.", "tests": {t: one(t) for t in T.TESTS}}
    voids = T.rows(T.OUT + "/void.jsonl")
    doc["void_sessions"] = len(voids)
    for t, d in doc["tests"].items():
        if not d["models"] and not d["agreement"]:
            continue
        print(f"\n## {TITLE[t]}, {d['questions']} questions. Published: {d['published']['score']} ({d['published']['answered']}, {d['published']['judge']})")
        for run, x in d["agreement"].items():
            print(f"judge here against the official one, published {run} answers: same grade on {x['same_grade_pct']}% of {x['answers']}; {x['judge_here']} here, {x['official']} officially; "
                  f"{x['right_here_wrong_officially']} better here, {x['wrong_here_right_officially']} worse here")
        for m, x in d["models"].items():
            print(f"{NAMES[m]} ({x['effort']}): {x['score']} on {x['graded']}" + (f" ({x['right']} right, 95% {x['interval'][0]} to {x['interval'][1]})" if x["interval"] else "")
                  + f"; not set aside {x['not_set_aside']['score']} on {x['not_set_aside']['n']}; the published Sonnet answers to the same questions: {x['published_answers_same_questions']}; "
                  f"beside them {x['beside_sonnet_same_judge']}; tokens {x['tokens_in']} in, {x['tokens_out']} out; {x['answered_by']} {x['route']}")
            print("   ", x["by_kind"])
            if t == "lme":
                print("    of the 23 wrong before, now right:", x["of_the_23_wrong_before_now_right"], "| right before, now wrong:", x["right_before_now_wrong"])
    why = {}
    for v in voids:
        why[v["why"][:80]] = why.get(v["why"][:80], 0) + 1
    print("\nvoid sessions:", len(voids), why)
    if "--write" in sys.argv:
        json.dump(doc, open(os.path.dirname(os.path.abspath(__file__)) + "/results-opus.json", "w", encoding="utf-8", newline="\n"), indent=1)


if __name__ == "__main__":
    main()
