"""The numbers of a run, per arm: how often it knew where the work stood, and what that took.

  python -I cc/report.py             prints them, and writes <out>/results.json: scores and counts, no text of any kind
  python -I cc/report.py --publish   writes ./results.json, only for a run whose settings say it may be published

Only returns every arm finished are scored; the others are listed with the arm that kept them out. Ranges come from redrawing whole
days, because the returns of one day are alike. Averages are means, the medians stand beside them.
Three token counts are shown (records.py says what they are). A memory may be said to take fewer tokens than another only if it does
in all three: `token_order_agrees`. "Tokens for each extra right return" is left out when the gain over no memory could be nothing."""
import json, os, random, statistics, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import HERE, lines, read_json, settings, write
from intake import state_of
from judge import counted

# How a saved note's characters become tokens, measured on 478 real save calls that stood alone in their message (22 December 2026):
# tokens = 0.424 x characters + 89 a call. What a memory hands over reads at about 2.25 characters a token. Four, the usual guess, is wrong here.
NOTE, CALL, READ = 0.424, 89, 2.25
COUNTS = ("first", "once", "processed", "usd", "new", "reread", "out", "background_tokens")


def mean(xs, digits=1):
    xs = [x for x in xs if x is not None]
    return round(sum(xs) / len(xs), digits) if xs else None


def middle(xs):
    xs = [x for x in xs if x is not None]
    return round(statistics.median(xs), 4) if xs else None


def spread(days, value, n=2000):
    """95% range of value(rows), redrawing whole days."""
    keys, rnd = sorted(days), random.Random(7)
    got = sorted(value([r for _ in keys for r in days[keys[rnd.randrange(len(keys))]]]) for _ in range(n))
    return [round(got[int(n * .025)], 3), round(got[int(n * .975) - 1], 3)]


def intake_of(cfg, name):
    """What learning the history took, in its own row, never folded into a return."""
    s = state_of(cfg, name)
    if not s:
        return None
    c = s["count"]
    return {**c, "began": s["began"], "own_model_calls": s["models"] or ("none" if not cfg["memory"][name].get("signin") else "NOT COUNTED"),
            "note_tokens_written_by_the_agent": round(NOTE * c["save characters"] + CALL * c["save calls"]), "handed_tokens_per_prompt_over_all_work": round(c["handed characters"] / READ / max(1, c["prompts"]))}


def results(cfg):
    out, decides = cfg["out"], cfg["judge"]["reference"]
    every, rows, stopped = list(lines(out + "/rows.jsonl")), counted(cfg), read_json(out + "/stopped.json") or {}
    table = {a["name"]: a for a in cfg["arm"]}
    score = {(g["case"], g["arm"], g["ref"]): g["score"] for g in lines(out + "/grade.jsonl") if (g["case"], g["arm"]) in rows and g["attempt"] == rows[g["case"], g["arm"]]["attempt"]}
    arms = [a for a in table if any(x == a for _, x in rows)]
    tried = sorted({r["case"] for r in every})
    whole = [k for k in tried if all((k, a) in rows and (k, a, decides) in score for a in arms)]
    if not whole:
        sys.exit(f"no return is finished and graded in every arm yet ({len(rows)} sessions, {len(score)} grades)")
    needs = {r["case"]: r["needs_memory"] for r in lines(out + "/needs.jsonl")}
    days = {}
    for k in whole:
        days.setdefault(rows[k, arms[0]]["day"], []).append(k)
    right = lambda k, a, ref=decides: score[k, a, ref] >= 3
    share = lambda f: lambda ks: sum(map(f, ks)) / len(ks)
    res = {"returns": len(whole), "days": len(days), "reference": decides, "needing_memory": sum(bool(needs.get(k)) for k in whole), "arms": {}, "not_scored": stopped,
           "returns_left_out": {k: {a: next((r["void"] for r in reversed(every) if (r["case"], r["arm"]) == (k, a) and r["void"]), "not run" if (k, a) not in rows else "not graded") for a in arms
                                    if (k, a) not in rows or (k, a, decides) not in score} for k in tried if k not in whole}}
    for a in arms:
        rs = [rows[k, a] for k in whole]
        voids = [r for r in every if r["arm"] == a and r["void"]]
        used = [r for r in rs if r.get("requests")]
        e = {"right": round(share(lambda k: right(k, a))(whole), 3), "right_range95": spread(days, share(lambda k: right(k, a))),
             "misled": round(share(lambda k: score[k, a, decides] == 1)(whole), 3), "mean": round(sum(score[k, a, decides] for k in whole) / len(whole), 2),
             "right_other_references": {ref: round(share(lambda k: right(k, a, ref))(whole), 3) for ref in ("reply", "next") if all((k, a, ref) in score for k in whole)},
             "tokens_mean": {f: mean([r[f] for r in used], 4 if f == "usd" else 0) for f in COUNTS}, "tokens_median": {f: middle([r[f] for r in used]) for f in COUNTS},
             "calls": mean([r.get("calls") for r in rs]), "refused_calls": mean([r.get("refused_calls") for r in rs]), "memory_calls": mean([r.get("memory_calls") for r in rs]),
             "memory_tools_loaded": mean([r.get("memory_loads") for r in rs]), "memory_skills_used": mean([r.get("memory_skills") for r in rs]),
             "looked_something_up": round(sum((r.get("memory_calls") or 0) > 0 for r in rs) / len(rs), 3), "seconds": middle([r.get("seconds") for r in rs]), "seconds_in_the_memory's_tools": mean([r.get("memory_seconds") for r in rs]),
             "handed_characters": mean([r.get("handed_chars") for r in rs], 0), "memory_failed": [r["memory_failed"] for r in rs if r["memory_failed"]], "hooks_in_trouble": sum(bool(r.get("hook_trouble")) for r in rs),
             "tools_late": sum(not r.get("memory_there") for r in rs) if table[a].get("tools") else None,
             "later_dates_per_return": mean([r.get("later_dates") for r in rs]), "wrong_clock": sum(bool(r.get("wrong_clock")) for r in rs),
             "void_tries": len(voids), "tokens_of_void_tries": sum(r.get("processed") or 0 for r in voids),
             "own_model_calls_in_sessions": total_models(r.get("memory_models") or {} for r in rs)}
        if a != "none" and "none" in arms:
            gain, both = share(lambda k: right(k, a) - right(k, "none")), [k for k in whole if rows[k, a].get("requests") and rows[k, "none"].get("requests")]
            more = {f: mean([rows[k, a][f] - rows[k, "none"][f] for k in both], 4 if f == "usd" else 0) for f in ("first", "once", "processed", "usd")}
            e["against_no_memory"] = {"right": round(gain(whole), 3), "range95": spread(days, gain), "more_tokens": more}
            if e["against_no_memory"]["range95"][0] > 0:
                e["against_no_memory"]["tokens_for_each_extra_right_return"] = {f: round(more[f] / gain(whole), 4 if f == "usd" else 0) for f in ("once", "processed", "usd")}
        if table[a].get("memory"):
            e["intake"] = intake_of(cfg, table[a]["memory"])
        res["arms"][a] = e
    orders = {f: sorted(arms, key=lambda a: res["arms"][a]["tokens_mean"][f] or 0) for f in ("once", "processed", "usd")}
    res["fewest_tokens_first"], res["token_order_agrees"] = orders, len({tuple(o) for o in orders.values()}) == 1
    res["judge"] = total_models(u["models"] for u in lines(out + "/judge_use.jsonl"))
    seal = read_json(out + "/seal.json") or {}
    res["programs"] = {"claude_sha256": seal.get("claude"), "harness": seal.get("harness"), "commit": seal.get("commit"), "memories": {m: v["versions"] for m, v in (seal.get("memories") or {}).items()}}
    return res


def total_models(uses):
    out = {}
    for use in uses:
        for m, u in use.items():
            x = out.setdefault(m, dict.fromkeys(u, 0))
            for k, v in u.items():
                x[k] += v
    return out


def may_not_publish(cfg, res):
    """Why these numbers may not be shown, or None."""
    if not cfg["run"].get("may_be_published"):
        return "a pilot checks the harness and is never used to rank memories (DESIGN.md)"
    if any(v.get("ledger") for v in res["programs"]["memories"].values() if v):
        return "a memory started from a ledger of its own, a past no other memory was given: start every one empty"
    return None


def main():
    cfg = settings()
    res = results(cfg)
    print(f"{res['returns']} returns on {res['days']} days, reference: {res['reference']}\n{'arm':14} right  misled   first    once  processed      usd  calls  memory  seconds")
    for a, e in res["arms"].items():
        t = e["tokens_mean"]
        print(f"{a:14} {e['right']:5.0%}  {e['misled']:6.0%}  {t['first'] or 0:6.0f}  {t['once'] or 0:6.0f}  {t['processed'] or 0:9.0f}  {t['usd'] or 0:7.4f}  {e['calls']:5}  {e['memory_calls']:6}  {e['seconds'] or 0:7.1f}   {json.dumps(e.get('against_no_memory', {}))}")
    print("fewest tokens first:", res["fewest_tokens_first"], "" if res["token_order_agrees"] else "\nThe three token counts do not agree on the order: no lead in tokens may be claimed.")
    for k in ("not_scored", "returns_left_out", "judge"):
        if res[k]:
            print(k.replace("_", " ") + ":", json.dumps(res[k]))
    if "--publish" in sys.argv and may_not_publish(cfg, res):
        sys.exit("this run may not be published: " + may_not_publish(cfg, res))
    write(HERE + "/results.json" if "--publish" in sys.argv else cfg["out"] + "/results.json", json.dumps(res, indent=1) + "\n")


if __name__ == "__main__":
    main()
