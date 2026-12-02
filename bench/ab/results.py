"""Scores only: turns the blind grades into results.json, the one file the README chart and the
crag.sh/benchmarks page read. No prompts, contexts, answers or grader reasons go in it.

    python -I results.py            # reads grades_final*.jsonl and the .cost.json files, writes results.json

Each grading run gives: n, every system's mean, how often it was the best reply, and crag (after
use) against each other system: wins, losses, sign-test p and a bootstrap 95% interval of the lead.
Each system also gets two plain-language shares: picked_up, the prompts where its reply had correct
specifics about where the work stood (score 3 or more), and misled (score 1: wrong or invented
specifics); and crag's win rate against it, of the prompts where the two differed. Also the same on the prompts the grader marked as needing memory, and split by how many folders
were active that day. Cost to read the history is from the replay's own token counts, priced at
Claude Haiku 5.5 ($0.10 / $0.50 per million input / output tokens)."""
import collections, json, os, random, sys
from math import comb

HERE = os.path.dirname(os.path.abspath(__file__))
REF = "crag-used"
NAMES = {"crag-used": "crag (after use)", "crag-auto": "crag (first session)", "mem0-turns": "Mem0",
         "langmem-turns": "LangMem", "letta-turns": "Letta", "agentmemory-hooks": "agentmemory", "claudemem-hooks": "claude-mem", "none": "no memory"}
RUNS = [("main", "grades_final.jsonl", "Grader sees the real agent's reply and the operator's next message"),
        ("next_only", "grades_final_next.jsonl", "Grader sees only the operator's next message (the real reply was written with crag running)"),
        ("with_agentmemory", "grades_final_am.jsonl", "The 169 test prompts agentmemory reached before it was stopped, all systems"),
        ("with_agentmemory_next_only", "grades_final_am_next.jsonl", "The same 169, next message only")]


def sign_p(w, l):
    n, k = w + l, min(w, l)
    return min(1.0, 2 * sum(comb(n, j) for j in range(k + 1)) / 2 ** n) if n else 1.0


def summarise(rows):
    n = len(rows)
    systems = sorted(rows[0]["score"], key=lambda s: -sum(r["score"][s] for r in rows))
    rnd = random.Random(7)
    boots = [[rows[rnd.randrange(n)] for _ in range(n)] for _ in range(2000)]
    out = {"n": n, "systems": []}
    for s in systems:
        e = {"id": s, "name": NAMES.get(s, s), "mean": round(sum(r["score"][s] for r in rows) / n, 3),
             "best": sum(r["best"] == s for r in rows)}
        ms = sorted(sum(r["score"][s] for r in b) / n for b in boots)
        e["ci95"] = [round(ms[50], 2), round(ms[1949], 2)]
        # plain-language: how often the reply picked up the work (3+: correct specifics about where it
        # stands) and how often it misled (1: wrong or invented specifics), with a bootstrap 95% range
        ps = sorted(sum(r["score"][s] >= 3 for r in b) / n for b in boots)
        e["picked_up"] = round(sum(r["score"][s] >= 3 for r in rows) / n, 3)
        e["picked_up_ci95"] = [round(ps[50], 3), round(ps[1949], 3)]
        e["misled"] = round(sum(r["score"][s] == 1 for r in rows) / n, 3)
        if s != REF:
            w = sum(r["score"][REF] > r["score"][s] for r in rows)
            l = sum(r["score"][REF] < r["score"][s] for r in rows)
            d = sorted(sum(r["score"][REF] - r["score"][s] for r in b) / n for b in boots)
            e["vs_crag"] = {"crag_wins": w, "crag_losses": l, "ties": n - w - l, "p": float(f"{sign_p(w, l):.2g}"),
                            "win_rate": round(w / (w + l), 3) if w + l else 0.5,
                            "lead": round(sum(r["score"][REF] - r["score"][s] for r in rows) / n, 3),
                            "lead_ci95": [round(d[50], 3), round(d[1949], 3)]}
        out["systems"].append(e)
    return out


FULL = ["crag-used", "crag-auto", "mem0-turns", "langmem-turns", "letta-turns", "none"]
# The earlier blind test (Dec 1, study/abtest/ab7.jsonl, 165 test prompts): every tool loaded the
# agents' saved notes instead of the raw sessions; same answerer and grader. Means from that run.
NOTE_FED = {"crag": 2.76, "Letta": 2.43, "agentmemory": 2.38, "ai-memory": 2.19, "Mem0": 2.16, "Zep": 2.11, "none": 2.00}


AB7 = os.path.join(HERE, "..", "..", "study", "abtest", "ab7.jsonl")


def note_fed_picked():
    """Share of the earlier test's prompts each tool picked up (score 3+), from its per-prompt grades."""
    rows = [json.loads(l) for l in open(AB7, encoding="utf-8")]
    keys = set.intersection(*(set(r["score"]) for r in rows))
    rows = [r for r in rows if keys <= set(r["score"])]
    return {k: sum(r["score"][k] >= 3 for r in rows) / len(rows) for k in keys}


def estimates(res):
    """Where a run did not finish, place the tool on the full 270 by how it did against the
    systems that did finish, on the prompts it reached: estimate = the finished systems' mean on
    all 270 + (tool - finished systems' mean) on its own prompts, with a bootstrap 95% range.
    Zep and ai-memory never ran on the raw sessions; they are placed from the earlier note-fed
    test by where they sat between no memory and Mem0 there. Estimates are labelled as such."""
    full = res["runs"]["main"]["all"]["systems"]
    anchor_all = sum(s["mean"] for s in full if s["id"] in FULL) / len(FULL)
    anchor_pick = sum(s["picked_up"] for s in full if s["id"] in FULL) / len(FULL)
    out = {}
    for sid, f, why in (("agentmemory-hooks", "grades_final_am.jsonl", "stopped for time at 169 of 270 test prompts"),
                        ("claudemem-hooks", "grades_final_cm.jsonl", "stopped for cost at 17 of 270 test prompts")):
        p = os.path.join(HERE, f)
        if not os.path.exists(p):
            continue
        rows = [json.loads(l) for l in open(p, encoding="utf-8")]
        rows = [r for r in rows if sid in r["score"] and all(a in r["score"] for a in FULL)]
        d = [r["score"][sid] - sum(r["score"][a] for a in FULL) / len(FULL) for r in rows]
        n = len(d)
        rnd = random.Random(7)
        boots = sorted(sum(d[rnd.randrange(n)] for _ in range(n)) / n for _ in range(2000))
        m = sum(d) / n
        dp = [(r["score"][sid] >= 3) - sum(r["score"][a] >= 3 for a in FULL) / len(FULL) for r in rows]
        bp = sorted(sum(dp[rnd.randrange(n)] for _ in range(n)) / n for _ in range(2000))
        pick = {"picked_up": round(anchor_pick + sum(dp) / n, 3), "picked_up_range95": [round(anchor_pick + bp[50], 3), round(anchor_pick + bp[1949], 3)],
                "measured_picked_up": round(sum(r["score"][sid] >= 3 for r in rows) / n, 3)}
        out[sid] = {**pick, "name": NAMES.get(sid, sid), "estimate": round(anchor_all + m, 2), "range95": [round(anchor_all + boots[50], 2), round(anchor_all + boots[1949], 2)],
                    "measured_on": n, "measured_mean": round(sum(r["score"][sid] for r in rows) / n, 2), "why": why,
                    "method": "finished systems' mean on all 270 plus this tool's gap to them on the prompts it reached"}
    by = {s["id"]: s["mean"] for s in full}
    lo, hi = by["none"], by["mem0-turns"]
    by_p = {s["id"]: s["picked_up"] for s in full}
    for name in ("Zep", "ai-memory"):
        t = (NOTE_FED[name] - NOTE_FED["none"]) / (NOTE_FED["Mem0"] - NOTE_FED["none"])
        nf = note_fed_picked()
        plo, phi = by_p["none"], by_p["mem0-turns"]
        tp = (nf[name.lower()] - nf["none"]) / (nf["mem0"] - nf["none"])
        out[name] = {"name": name, "estimate": round(lo + t * (hi - lo), 2),
                     "picked_up": round(plo + tp * (phi - plo), 3), "picked_up_range95": [round(plo - 0.05, 3), round(phi + 0.05, 3)], "range95": [round(lo - 0.15, 2), round(hi + 0.15, 2)],
                     "measured_on": 165, "measured_mean": NOTE_FED[name], "why": "not run on the raw sessions (cost); scored in the earlier test that gave every tool crag's notes",
                     "method": "placed between no memory and Mem0 as it was in the earlier test; range is that band widened by 0.15"}
    return out


def main():
    cases = json.load(open(os.path.join(HERE, "cases.json"), encoding="utf-8"))
    folders, sessions, n_events, per_day = collections.defaultdict(set), set(), 0, collections.Counter()
    for l in open(os.path.join(HERE, "events.jsonl"), encoding="utf-8"):
        e = json.loads(l)
        folders[e["ts"][:10]].add(e["cwd"]); sessions.add(e["session"]); n_events += 1; per_day[e["ts"][:10]] += 1
    tests_per_day = collections.Counter(c["ts"][:10] for c in cases)
    busy = lambda r: (lambda k: "1-5" if k <= 5 else "6-12" if k <= 12 else "13+")(len(folders[cases[r["case"]]["ts"][:10]]))
    res = {"benchmark": "blind replay of real coding-agent sessions", "harness": "bench/ab",
           "history": {"days": len(folders), "sessions": len(sessions), "events": n_events,
                       "first": min(folders), "last": max(folders), "test_prompts": len(cases),
                       # counts only: how many events and test prompts fell on each day
                       "per_day": [{"d": d, "events": per_day[d], "tests": tests_per_day[d]} for d in sorted(folders)]},
           "answerer": "claude-haiku-5-5", "grader": "claude-sonnet-5-5", "context_chars": 6000, "runs": {}}
    for key, f, what in RUNS:
        p = os.path.join(HERE, f)
        if not os.path.exists(p):
            continue
        rows = [json.loads(l) for l in open(p, encoding="utf-8")]
        arms = max((set(r["score"]) for r in rows), key=len)
        rows = [r for r in rows if set(r["score"]) == arms]
        run = {"what": what, "all": summarise(rows)}
        nm = [r for r in rows if r["needs_memory"]]
        if nm:
            run["needs_memory"] = summarise(nm)
        if key == "main":
            g = collections.defaultdict(list)
            for r in rows:
                g[busy(r)].append(r)
            run["by_folders_active_that_day"] = {k: summarise(v) for k, v in sorted(g.items())}
            # the same shares over time: the test prompts in date order, cut into four equal parts
            dated = sorted(rows, key=lambda r: cases[r["case"]]["ts"])
            run["by_period"] = []
            for q in range(4):
                part = dated[q * len(dated) // 4:(q + 1) * len(dated) // 4]
                run["by_period"].append({"from": cases[part[0]["case"]]["ts"][:10], "to": cases[part[-1]["case"]]["ts"][:10], "n": len(part),
                                         "systems": {s: {"picked_up": round(sum(r["score"][s] >= 3 for r in part) / len(part), 3),
                                                         "misled": round(sum(r["score"][s] == 1 for r in part) / len(part), 3)} for s in arms}})
        res["runs"][key] = run
    cost = {}
    for s in NAMES:
        p = os.path.join(HERE, "contexts", f"{s}.cost.json")
        if os.path.exists(p):
            c = json.load(open(p, encoding="utf-8"))
            ti, to = c.get("input_tokens", 0), c.get("output_tokens", 0)
            cost[s] = {"llm_calls": c.get("model_calls", 0), "input_tokens": ti, "output_tokens": to,
                       "usd_haiku": round(ti / 1e6 * 0.10 + to / 1e6 * 0.50, 2)}
    cm = os.path.join(HERE, "box_logs", "claudemem-usage.json")
    if os.path.exists(cm):
        c = json.load(open(cm, encoding="utf-8"))
        cost["claudemem-hooks"] = {"llm_calls": c["model_calls"], "input_tokens": c["input_tokens"], "output_tokens": c["output_tokens"],
                                   "usd_haiku": round(c["input_tokens"] / 1e6 * 0.10 + c["output_tokens"] / 1e6 * 0.50, 2),
                                   "note": "stopped at event ~4,000 of 46,462 (17 test prompts)"}
    cost["agentmemory-hooks"] = {"llm_calls": 0, "note": "its default: no LLM compression"}
    if "letta-turns" in cost:
        cost["letta-turns"]["note"] = "archival memory inserts, embedded locally: no LLM calls in this setup"
    res["cost_to_read_history"] = cost
    res["not_scored"] = {
        "Supermemory": "its self-hosted server (0.0.9, memory mode) never processed the history: its workflow engine stalled, so there is nothing to score or estimate"}
    res["estimates"] = estimates(res)
    if os.path.exists(AB7):
        res["note_fed"] = {"n": 165, "what": "the earlier blind test: every tool loaded the agents' saved notes instead of the raw sessions",
                           "picked_up": {k: round(v, 3) for k, v in note_fed_picked().items()}, "mean": NOTE_FED}
    json.dump(res, open(os.path.join(HERE, "results.json"), "w", encoding="utf-8"), indent=1)
    m = res["runs"]["main"]["all"]
    print("main n=%d: " % m["n"] + ", ".join(f"{s['name']} {s['mean']:.2f}" for s in m["systems"]))


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    main()
