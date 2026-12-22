"""The numbers of a run, per arm: how often it knew where the work stood, and what that took.

  python -I cc/report.py             prints them, and writes <out>/results.json: scores and counts, no text of any kind
  python -I cc/report.py --publish   writes ./results.json, only for a run whose settings say it may be published

Only returns every arm finished are scored. Ranges come from redrawing whole days, because the returns of one day are alike.
The figure "tokens for each extra right return" is left out when the gain over no memory could be nothing."""
import json, os, random, statistics, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import HERE, lines, read_json, settings, write

middle = lambda xs: round(statistics.median(xs), 3) if xs else None


def spread(days, value, n=2000):
    """95% range of value(rows), redrawing whole days."""
    keys, rnd = sorted(days), random.Random(7)
    got = sorted(value([r for _ in keys for r in days[keys[rnd.randrange(len(keys))]]]) for _ in range(n))
    return [round(got[int(n * .025)], 3), round(got[int(n * .975) - 1], 3)]


def main():
    cfg = settings()
    out, decides = cfg["out"], cfg["judge"]["reference"]
    rows = {(r["case"], r["arm"]): r for r in lines(out + "/rows.jsonl") if not r["void"]}
    voids = [r for r in lines(out + "/rows.jsonl") if r["void"]]
    score = {(g["case"], g["arm"], g["ref"]): g["score"] for g in lines(out + "/grade.jsonl")}
    arms = [a["name"] for a in cfg["arm"] if any(x == a["name"] for _, x in rows)]
    whole = [k for k in sorted({k for k, _ in rows}) if all((k, a) in rows and (k, a, decides) in score for a in arms)]
    if not whole:
        sys.exit(f"no return is finished and graded in every arm yet ({len(rows)} sessions, {len(score)} grades)")
    needs = {r["case"]: r["needs_memory"] for r in lines(out + "/needs.jsonl")}
    days = {}
    for k in whole:
        days.setdefault(rows[k, arms[0]]["day"], []).append(k)
    right = lambda k, a, ref=decides: score[k, a, ref] >= 3
    share = lambda f: lambda ks: sum(map(f, ks)) / len(ks)
    res = {"returns": len(whole), "days": len(days), "reference": decides, "needing_memory": sum(bool(needs.get(k)) for k in whole), "arms": {}}
    for a in arms:
        rs = [rows[k, a] for k in whole]
        e = {"right": round(share(lambda k: right(k, a))(whole), 3), "right_range95": spread(days, share(lambda k: right(k, a))),
             "misled": round(share(lambda k: score[k, a, decides] == 1)(whole), 3), "mean": round(sum(score[k, a, decides] for k in whole) / len(whole), 2),
             "right_other_references": {ref: round(share(lambda k: right(k, a, ref))(whole), 3) for ref in ("reply", "next") if all((k, a, ref) in score for k in whole)},
             "tokens": {f: middle([r[f] for r in rs]) for f in ("first", "new", "reread", "out")}, "usd": round(sum(r["usd"] for r in rs) / len(rs), 4),
             "calls": round(sum(r["calls"] for r in rs) / len(rs), 1), "memory_calls": round(sum(r["memory_calls"] for r in rs) / len(rs), 1),
             "looked_something_up": round(sum(r["memory_calls"] > 0 for r in rs) / len(rs), 3), "seconds": middle([r["seconds"] for r in rs]),
             "void_first_tries": sum(v["arm"] == a for v in voids), "tools_late": sum(not r["memory_there"] for r in rs) if any(x["name"] == a and x.get("tools") for x in cfg["arm"]) else None,
             "wrong_clock": sum(r["wrong_clock"] for r in rs)}
        if a != "none" and "none" in arms:
            gain = share(lambda k: right(k, a) - right(k, "none"))
            extra = sum(rows[k, a]["new"] + rows[k, a]["out"] - rows[k, "none"]["new"] - rows[k, "none"]["out"] for k in whole) / len(whole)
            e["against_no_memory"] = {"right": round(gain(whole), 3), "range95": spread(days, gain), "added_to_first_request": middle([rows[k, a]["first"] - rows[k, "none"]["first"] for k in whole]),
                                      "new_and_written_tokens": round(extra)}
            if e["against_no_memory"]["range95"][0] > 0:
                e["against_no_memory"]["tokens_for_each_extra_right_return"] = round(extra / gain(whole))
        name = next((x.get("memory") for x in cfg["arm"] if x["name"] == a), None)
        intake = (read_json(f"{out}/stores/{name}/state.json") or {}).get("count") if name else None
        if intake:
            e["intake"] = {**intake, "note_tokens_written_by_the_agent_estimate": round(intake["note characters"] / 4),
                           "handed_tokens_per_prompt_over_all_work_estimate": round(intake["handed characters"] / 4 / max(1, intake["prompts"]))}
        res["arms"][a] = e
    seal = read_json(out + "/seal.json") or {}
    res["programs"] = {"claude_sha256": seal.get("claude"), "memories": seal.get("memories")}
    print(f"{res['returns']} returns on {res['days']} days, reference: {decides}\n{'arm':14} right  misled   first     new  reread    out  calls  memory  seconds")
    for a, e in res["arms"].items():
        t = e["tokens"]
        print(f"{a:14} {e['right']:5.0%}  {e['misled']:6.0%}  {t['first']:6.0f}  {t['new']:6.0f}  {t['reread']:6.0f}  {t['out']:5.0f}  {e['calls']:5}  {e['memory_calls']:6}  {e['seconds']:7.1f}   {json.dumps(e.get('against_no_memory', {}))}")
    if "--publish" in sys.argv and not cfg["run"].get("may_be_published"):
        sys.exit("this run may not be published: a pilot checks the harness and is never used to rank memories (DESIGN.md)")
    write(HERE + "/results.json" if "--publish" in sys.argv else out + "/results.json", json.dumps(res, indent=1) + "\n")


if __name__ == "__main__":
    main()
