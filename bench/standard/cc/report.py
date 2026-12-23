"""The tables, from out/: the official grades of what each model answered from the contexts crag handed over in the published runs.

  python -I report.py                  prints them
  python -I report.py --write          and writes results-opus.json: scores only
  python -I report.py --top            the full run of PLAN.md, for all questions and for those nobody had looked at
  python -I report.py --md lme <file>  the table of one test as a page to read

Right answers are counted, never the better of two models for one question. "Not set aside" leaves out the questions of
../looked-at.json that may be looked at while crag is changed. The 23 answers known to be wrong stay in it: leaving them out would
choose the questions by their result."""
import json, math, os, re, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import tests as T  # noqa: E402

sys.stdout.reconfigure(encoding="utf-8")
HERE = os.path.dirname(os.path.abspath(__file__)).replace("\\", "/")
PUBLISHED = T.STANDARD + "/published.json"
NAMES = {"claude-opus-5-5": "Claude Opus 5.5", "claude-opus-5-6": "Claude Opus 5.6"}
TITLE = {"lme": "LongMemEval_S", "beam": "BEAM 100K", "locomo": "LoCoMo"}
JUDGE = {"lme": "LongMemEval's own judge, gpt-4o-2024-08-06", "beam": "OmniMemEval's BEAM judge, gpt-4o-mini-2024-07-18", "locomo": "the Mem0 paper's judge, gpt-4o-mini-2024-07-18"}


def exact(b, c):
    """Two-sided exact test on the questions where two runs differ (McNemar; for parts of a point, the sign test)."""
    n = b + c
    return min(1.0, 2 * sum(math.comb(n, i) for i in range(min(b, c) + 1)) / 2 ** n) if n else 1.0


def interval(g, z=1.96):
    """95%: Wilson's for right and wrong, the mean's own spread for parts of a point."""
    n, p = len(g), sum(g) / len(g)
    if all(x in (0, 1) for x in g):
        mid, half = (p + z * z / (2 * n)) / (1 + z * z / n), z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / (1 + z * z / n)
    else:
        mid, half = p, z * math.sqrt(sum((x - p) ** 2 for x in g) / (n - 1) / n)
    return [round(100 * (mid - half), 1), round(100 * (mid + half), 1)]


def chance(p):
    return "p below 0.001" if p < 0.001 else f"p = {p}"


def last(path):
    return {r["key"]: r for r in T.rows(path)}


def score(g):
    return {"n": len(g), "right": sum(g) if all(x in (0, 1) for x in g) else None, "score": round(100 * sum(g) / len(g), 1), "interval": interval(g)} if g else None


def beside(g, h):
    both = [k for k in g if k in h]
    up, down = sum(g[k] > h[k] + 1e-9 for k in both), sum(g[k] < h[k] - 1e-9 for k in both)
    return {"questions": len(both), "better": up, "worse": down, "p": round(exact(up, down), 3)}


def one(test):
    qs, off, (aside, seen) = T.questions(test), T.official(test), T.looked_at(test)
    free = [k for k in qs if qs[k]["group"] not in aside]
    kinds = sorted({q["kind"] for q in qs.values()})
    by = lambda g: {k: round(100 * sum(v) / len(v), 1) for k in kinds if (v := [g[x] for x in g if qs[x]["kind"] == k])}
    out = {"questions": len(qs), "judge": JUDGE[test], "published": {"answered": "Claude Sonnet 5.5", **score(list(off.values())), "not_set_aside": score([off[k] for k in free]), "by_kind": by(off)}, "models": {}}
    again = {k: r["grade"] for k, r in last(f"{T.OUT}/grades/{test}.again.official.jsonl").items()}
    if again:
        out["same_answers_graded_twice"] = {**score(list(again.values())), **beside(again, off)}
    grades = {m: {k: r["grade"] for k, r in last(f"{T.OUT}/grades/{test}.{m}.official.jsonl").items()} for m in NAMES}
    for m, g in grades.items():
        a = last(f"{T.OUT}/answers/{test}.{m}.jsonl")
        if len(g) < len(qs):  # a part of a test is not a score: it is counted here and stands in no table
            if g:
                out["unfinished"] = {**out.get("unfinished", {}), m: len(g)}
            continue
        judges = {r["judge"] for r in last(f"{T.OUT}/grades/{test}.{m}.official.jsonl").values()}
        assert judges == {T.JUDGED[test]} and all(r["models"] == [m] and r["route"] == ["anthropic/login"] for r in a.values()), (judges, m)
        row = {**score(list(g.values())), "not_set_aside": score([g[k] for k in free if k in g]), "by_kind": by(g), "beside_sonnet": beside(g, off), "effort": sorted({r["effort"] for r in a.values()}),
               "tokens_in": round(sum(r["in"] for r in a.values()) / len(a)), "tokens_out": round(sum(r["out"] for r in a.values()) / len(a)), "seconds": round(sum(r["seconds"] for r in a.values()) / len(a), 1)}
        if test == "lme":
            row["of_the_23_wrong_with_sonnet_now_right"] = sum(g.get(k, 0) for k in seen)
            row["right_with_sonnet_now_wrong"] = sorted(k for k in g if not g[k] and off[k])
            row["wrong"] = sorted(k for k in g if not g[k])
        out["models"][m] = row
    if len(out["models"]) == len(NAMES):
        x, y = grades.values()
        out["opus_5_6_beside_5_5"] = beside(y, x)
        if test == "lme":
            out["wrong_with_all_three"] = sorted(k for k in off if not off[k] and x.get(k) == 0 and y.get(k) == 0)
    return out


def whole():
    spent, voids = {}, T.rows(T.OUT + "/void.jsonl")
    for r in T.rows(T.OUT + "/spent.jsonl"):
        spent[r["test"]] = round(spent.get(r["test"], 0) + r["usd"], 4)
    return {"written": time.strftime("%Y-%m-%d %H:%M"), "contexts": "handed over by crag d9e3487 in the published runs of December 21, 2026, given again word for word in the same answer prompts",
            "answers": "one fresh session of the interactive Claude Code a question, on the owner's own sign-in: no tools, no memory, the model's default effort. The program adds about 1,000 tokens of its own to each question",
            "judging_cost_usd": spent, "void_sessions": len(voids), "tests": {t: one(t) for t in T.TESTS}}


def above(test, least):
    """The published scores at or above `least`, from ../published.json: (those that state all four things, those that leave one out)."""
    t = next(t for t in json.load(open(PUBLISHED, encoding="utf-8"))["tests"] if t["id"] == {"lme": "longmemeval"}.get(test, test))
    row = lambda r: (r["score"], f"[{r['name']}]({r['source']})", f"{r['questions']:,}" if r["questions"] else "not stated", r["answered"], r["graded"], "; ".join(f"{x[0]} {x[1]}" for x in r.get("also") or []), ", ".join(r.get("missing") or []))
    rows = [row(r) for r in t["rows"] if r["score"] >= least]
    return [r for r in rows if not r[6]], [r for r in rows if r[6]]


def page(test, d, doc):
    unit = "Points" if test == "beam" else "Correct"
    show = lambda x: (f"{x['right']} of {x['n']} ({x['score']}%)" if x["right"] is not None else f"{x['score']}")
    span = lambda x: f"{x['interval'][0]} to {x['interval'][1]}"
    p, L = d["published"], []
    L += [f"# {TITLE[test]}: the same crag, a larger model answering", "", f"Written {doc['written']}.", "",
          f"crag's memory did not change. The text crag handed over in the published run went to each model word for word, in the same answer prompt. {d['judge'][0].upper() + d['judge'][1:]}, graded every answer.", "",
          f"| Answering model | {unit} | 95% range | On the {p['not_set_aside']['n']} questions not set aside |", "|---|---:|---:|---:|",
          f"| Claude Sonnet 5.5, published on December 21 | {show(p)} | {span(p)} | {show(p['not_set_aside'])} |"]
    L += [f"| {NAMES[m]} | {show(x)} | {span(x)} | {show(x['not_set_aside'])} |" for m, x in d["models"].items()]
    L += ["", "## Is the difference more than chance?", ""]
    L += [f"- {NAMES[m]} against Sonnet 5.5, question by question. Better on {x['beside_sonnet']['better']}, worse on {x['beside_sonnet']['worse']} ({chance(x['beside_sonnet']['p'])})." for m, x in d["models"].items()]
    if "opus_5_6_beside_5_5" in d:
        x = d["opus_5_6_beside_5_5"]
        L += [f"- Opus 5.6 against Opus 5.5: better on {x['better']}, worse on {x['worse']} ({chance(x['p'])})."]
    if "same_answers_graded_twice" in d:
        x = d["same_answers_graded_twice"]
        L += [f"- The judge is not fully steady. The same published Sonnet answers graded a second time gave {show(x)}: {x['better']} went up and {x['worse']} went down. The published figure stays the first grading."]
    L += ["", "## By kind of question", "", "| Kind | Sonnet 5.5 | " + " | ".join(NAMES[m].replace("Claude ", "") for m in d["models"]) + " |", "|---|" + "---:|" * (1 + len(d["models"]))]
    L += [f"| {k} | {v} | " + " | ".join(str(x["by_kind"].get(k, "")) for x in d["models"].values()) + " |" for k, v in p["by_kind"].items()]
    ranked, rest = above(test, min([p["score"], *(x["score"] for x in d["models"].values())]))
    judge = d["judge"].removesuffix("-2024-08-06").removesuffix("-2024-07-18")
    ours = [(p["score"], "**crag**", f"{d['questions']:,}", "Claude Sonnet 5.5", judge, "", "")] + [(x["score"], "**crag**", f"{d['questions']:,}", NAMES[m], judge, "", "") for m, x in d["models"].items()]
    L += ["", "## Published scores at or above crag's lowest figure here", "", "The other makers report their own scores. We did not grade their answers.", "", "### They state the variant, the number of questions, the answering model and the judge", "",
          "Only rows with the same judge can be compared closely.", "", f"| Memory | {unit} | Questions | Answered by | Graded by | The same memory in other settings |", "|---|---:|---:|---|---|---|"]
    L += [f"| {w} | {s} | {n} | {a} | {g} | {also} |" for s, w, n, a, g, also, _ in sorted(ranked + ours, key=lambda r: -r[0])]
    if rest:
        L += ["", "### Something is not stated", "", "No place in the ranking.", "", f"| Memory | {unit} | Not stated | Answered by | Graded by | The same memory in other settings |", "|---|---:|---|---|---|---|"]
        L += [f"| {w} | {s} | {no} | {a} | {g} | {also} |" for s, w, n, a, g, also, no in rest]
    return L


def channel(test):
    """The 40 questions Sonnet 5.5 answered through Claude Code, beside the published answers to the same ones."""
    g, off = {k: r["grade"] for k, r in last(f"{T.OUT}/grades/{test}.claude-sonnet-5-5.official.jsonl").items()}, T.official(test)
    if len(g) < 40:
        return "**The way of asking is not yet checked on this test.** On LongMemEval_S it added nothing we could measure. The same check runs here next."
    x, a, b = beside(g, off), score(list(g.values())), score([off[k] for k in g])
    show = lambda v: str(v["right"]) + " right" if test != "beam" else str(v["score"]) + " points"
    return (f"**The way of asking.** We gave 40 of these questions to Sonnet 5.5 through Claude Code as well. It had {show(a)}, and the published run had {show(b)} on the same 40: better on {x['better']}, worse on {x['worse']} ({chance(x['p'])}). "
            "Claude Code tells the model today's date, which the published runs did not.")


def top(model):
    """The full run of PLAN.md. A question without an answer or a grade counts as wrong. Of the wrong answers among the questions nobody
    had looked at, only the number and the kind are shown, never which ones: they stay untouched."""
    qs, full = T.questions("lme"), last(f"{T.OUT}/grades/top.{model}.official.jsonl")
    a, before = last(f"{T.OUT}/answers/top.{model}.jsonl"), {k: r["grade"] for k, r in last(f"{T.OUT}/grades/lme.{model}.official.jsonl").items()}
    assert all(r["models"] == [model] and r["route"] == ["anthropic/login"] and r["effort"] == T.TOP["effort"] for r in a.values())
    assert {r["judge"] for r in full.values()} == {T.JUDGED["lme"]} and len(before) == len(qs)
    g = {k: full[k]["grade"] if k in full else 0 for k in qs}
    aside, seen = T.looked_at("lme")
    free = [k for k in qs if k not in aside | seen]
    print(f"== {NAMES[model]}: {len(a)} answers, {len(full)} grades; before: the run of December 22 on the published contexts")
    for name, ks in (("all", list(qs)), ("never looked at (every earlier wrong answer of Sonnet 5.5 and Opus 5.6 had been taken out, so this flatters)", free),
                     ("outside the 100 set aside by chance (earlier wrong answers among them had been read)", [k for k in qs if k not in aside]), ("looked at", [k for k in qs if k in aside | seen])):
        x, y = score([g[k] for k in ks]), beside({k: g[k] for k in ks}, before)
        print(f"{name}: {x['right']} of {x['n']} ({x['score']}%), 95% range {x['interval'][0]} to {x['interval'][1]} | before {sum(before[k] for k in ks)} | won {y['better']}, lost {y['worse']}, {chance(y['p'])}")
    count = lambda ks: dict(sorted((n, sum(("never said" if "_abs" in k else qs[k]["kind"]) == n for k in ks)) for n in {"never said" if "_abs" in k else qs[k]["kind"] for k in ks}))
    may, wrong = aside | seen, [k for k in qs if not g[k]]
    print("wrong, looked at:", sorted(k for k in wrong if k in may), "| untouched:", count([k for k in wrong if k not in may]))
    print("won, looked at:", sorted(k for k in qs if g[k] > before[k] and k in may), "| untouched:", count([k for k in free if g[k] > before[k]]))
    print("lost, looked at:", sorted(k for k in qs if g[k] < before[k] and k in may), "| untouched:", count([k for k in free if g[k] < before[k]]))
    print("by kind:", {k: f"{sum(g[x] for x in qs if qs[x]['kind'] == k)}/{sum(q['kind'] == k for q in qs.values())}" for k in sorted({q["kind"] for q in qs.values()})})
    mean = lambda f: round(sum(map(f, a.values())) / len(a))
    print("a question: tokens in", mean(lambda r: r["in"]), "out", mean(lambda r: r["out"]), "of them thinking", mean(lambda r: r["thinking"]), "| thought first", f"{mean(lambda r: 100 * (r['thinking'] > 0))}%", "| seconds", mean(lambda r: r["seconds"]),
          "| second or third try", sum(r["attempt"] > 1 for r in a.values()), "| without an answer", len(set(qs) - set(a)), "| without a grade", len(set(a) - set(full)))
    other = {k: r["grade"] for m in NAMES if m != model for k, r in last(f"{T.OUT}/grades/top.{m}.official.jsonl").items()}
    if len(other) == len(qs):
        print("beside the other model in the same setting:", beside(g, other), "| wrong with both", sum(not g[k] and not other[k] for k in qs))


def main():
    if "--top" in sys.argv:
        return [top(m) for m in NAMES if os.path.exists(f"{T.OUT}/grades/top.{m}.official.jsonl")]
    doc = whole()
    if "--md" in sys.argv:
        test, path = sys.argv[sys.argv.index("--md") + 1:][:2]
        os.makedirs(os.path.dirname(path), exist_ok=True)
        extra, cost = f"{T.OUT}/notes.{test}.md", sum(r["usd"] for r in T.rows(T.OUT + "/spent.jsonl") if r["test"] == test and r["who"] in NAMES)   # what a person adds below the tables
        text = "\n".join(page(test, doc["tests"][test], doc)) + "\n" + ("\n" + open(extra, encoding="utf-8").read().replace("COST", f"${cost:.2f}").replace("**CHANNEL**", channel(test)) if os.path.exists(extra) else "")
        open(path, "w", encoding="utf-8", newline="\n").write(text)
        return print(text)
    if "--write" in sys.argv:
        json.dump(doc, open(HERE + "/results-opus.json", "w", encoding="utf-8", newline="\n"), indent=1, ensure_ascii=False)
    print(re.sub(r"\n\s{6,}", " ", json.dumps(doc, indent=1, ensure_ascii=False)))


if __name__ == "__main__":
    main()
