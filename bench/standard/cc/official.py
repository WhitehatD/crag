"""The official grades: the published scripts' own functions, prompts, models and limits, on the answers in out/answers.

  python -I official.py check                      20 answers of the published Sonnet run again: do the grades come out as they did?
  python -I official.py again lme                  every published Sonnet answer a second time: how steady is the judge itself?
  python -I official.py lme claude-opus-5-5        grade what is there and not graded yet; the same for beam and locomo
  python -I official.py blind claude-opus-5-6      the answers given without the memory (run.py --blind)
  python -I official.py top claude-opus-5-6 --follow     the full run of PLAN.md; its first grading counts
  python -I official.py trial                      every answer of trial.py without a grade, to out/trial/grades.jsonl; --follow: again every 20 seconds, until out/busy.json is gone
  ... --follow                                     and go on until every question of the test has its grade

LongMemEval_S and LoCoMo: ../rejudge_official.py (gpt-4o-2024-08-06; gpt-4o-mini-2024-07-18). BEAM: ../rejudge_crag_beam_omni.py on
OpenAI itself (gpt-4o-mini-2024-07-18). Only this program reads the key, from the file named in CRAG_JUDGE_ENV, into its own memory: it
starts no other program, and no session that answers ever sees it. Grades go to out/grades, what they cost to out/spent.jsonl."""
import argparse, ast, concurrent.futures as cf, importlib.util, json, os, sys, threading, time, types

HERE = os.path.dirname(os.path.abspath(__file__)).replace("\\", "/")
sys.path.insert(0, HERE)
sys.dont_write_bytecode = True
import tests as T  # noqa: E402

sys.stdout.reconfigure(encoding="utf-8")
lock = threading.Lock()


def key():
    path = os.getenv("CRAG_JUDGE_ENV") or sys.exit("CRAG_JUDGE_ENV names no file with OPENAI_API_KEY in it")
    for l in open(path, encoding="utf-8"):
        name, _, value = l.partition("=")
        if name.strip().removeprefix("export ").strip() == "OPENAI_API_KEY":
            return value.strip().strip("\"'")
    sys.exit("the judge's key is not where it was")


def load(file, name):
    spec = importlib.util.spec_from_file_location(name, file)
    m = importlib.util.module_from_spec(spec)
    sys.modules[name] = m
    spec.loader.exec_module(m)
    return m


os.environ["OPENAI_API_KEY"] = key()
os.environ.pop("ANTHROPIC_API_KEY", None)
R = load(T.STANDARD + "/rejudge_official.py", "rejudge_official")
_beam = []
# What grades BEAM, by file: these functions, or all of it. The rest of beam.py runs the conversations, and no grade depends on that.
JUDGES = {"rejudge_crag_beam_omni": None, "beam": ("omni_prompts", "item_score", "kendall_tau_b", "grade")}


def parts(path, names):
    text = open(path, encoding="utf-8").read()
    if names is None:
        return text
    found = {d.name: ast.get_source_segment(text, d) for d in ast.parse(text).body if isinstance(d, ast.FunctionDef)}
    return [found[n] for n in names]


def beam():
    """The BEAM judge. beam.py makes an Anthropic client when it is loaded; it gets an empty one, so nothing here can call that API."""
    with lock:
        if not _beam:
            sys.modules["anthropic"] = types.SimpleNamespace(Anthropic=lambda *a, **k: None)
            for n, names in JUDGES.items():
                assert parts(f"{T.STUDY}/{n}.py", names) == parts(f"{T.STANDARD}/{n}.py", names), f"{n}.py grades differently from the published one"
            sys.path.insert(0, T.STUDY)  # the same judge, beside the prompts it loads
            m = load(T.STUDY + "/rejudge_crag_beam_omni.py", "rejudge_crag_beam_omni")
            assert m.DIRECT and m.MODEL == T.JUDGED["beam"]
            m.BUDGET = 1e9
            _beam.append(m)
    return _beam[0]


def spent():
    return sum(v for k, v in R.spent.items() if k != "calls") + (_beam[0].spent[0] if _beam else 0)


def grade(test, k, q, text):
    if test in ("lme", "blind", "top"):
        x = R.lme_one({"question_id": k, "type": q["kind"], "question": q["question"], "omni": {"response": text}}, q["gold"], arms=("omni",))["omni"]
        return {"grade": int(x["correct"]), "said": x["judge_reply"], "judge": x["judge_model"]}
    if test == "locomo":
        s, nth = k.split("|")[0], k.rsplit("|", 1)[1]
        x = R.locomo_one({"sample_id": s, "question": q["question"], "nth": int(nth), "category": q["kind"], "response": text}, q["gold"])
        return {"grade": int(x["correct"]), "said": x["label"], "judge": x["judge_model"]}
    m = beam()
    return {"grade": m.B.grade({"question": q["question"], "rubric": q["rubric"], "answer": q["gold"], "dim": q["kind"]}, text), "judge": m.MODEL}


def batch(test, who, todo):
    before, bad = spent(), 0
    with cf.ThreadPoolExecutor(12) as ex:
        jobs = {ex.submit(grade, test, k, q, text): (k, q) for k, q, text in todo}
        for f in cf.as_completed(jobs):
            k, q = jobs[f]
            try:
                x = f.result()
            except Exception as e:
                bad += 1
                print("ERR", k[:60], type(e).__name__, str(e)[:160], flush=True)
                continue
            with lock, open(f"{T.OUT}/grades/{test}.{who}.official.jsonl", "a", encoding="utf-8", newline="\n") as o:
                o.write(json.dumps({"key": k, "kind": q["kind"], **x}, ensure_ascii=False) + "\n")
    with open(T.OUT + "/spent.jsonl", "a", encoding="utf-8", newline="\n") as o:
        o.write(json.dumps({"test": test, "who": who, "answers": len(todo), "failed": bad, "usd": round(spent() - before, 5), "at": time.strftime("%Y-%m-%d %H:%M:%S")}) + "\n")
    print(time.strftime("%H:%M:%S"), test, who, len(todo), "graded" + (f", {bad} failed" if bad else ""), f"${spent() - before:.4f}", flush=True)


def trial(follow):
    """The answers of trial.py. A "hole" question has no answer left in its context, so it gets the judge's own question for those."""
    import glob, trial as TR
    m, path = T.meta(), TR.OUT + "/grades.jsonl"
    while True:
        busy = os.path.exists(TR.BUSY)
        have = {(r["setting"], r["n"], r["test"], r["key"]) for r in T.rows(path)}
        todo = [(r["setting"], n, r) for f in glob.glob(TR.OUT + "/*.r*.jsonl") for n in [int(f.rsplit(".r", 1)[1][:-6])] for r in T.rows(f) if (r["setting"], n, r["test"], r["key"]) not in have]

        def one(s, n, r):
            k, q, gone = r["key"], m[r["key"]], r["test"] == "hole"
            x = R.lme_one({"question_id": k + "_abs" * gone, "type": q["type"], "question": q["question"], "omni": {"response": r["answer"]}}, TR.GONE if gone else q["answer"], arms=("omni",))["omni"]
            TR.add(path, {"setting": s, "n": n, "test": r["test"], "key": k, "grade": int(x["correct"]), "judge": x["judge_model"]})
        before = spent()
        with cf.ThreadPoolExecutor(12) as ex:
            list(ex.map(lambda t: one(*t), todo))
        if todo:
            TR.add(T.OUT + "/spent.jsonl", {"test": "trial", "answers": len(todo), "usd": round(spent() - before, 5), "at": time.strftime("%Y-%m-%d %H:%M:%S")})
            print(time.strftime("%H:%M:%S"), "trial", len(todo), f"graded, ${spent() - before:.4f}", flush=True)
        if not (follow and busy):
            return
        time.sleep(20)


def main():
    p = argparse.ArgumentParser()
    p.add_argument("test", choices=[*T.TESTS, "top", "check", "again", "blind", "trial"])
    p.add_argument("model", nargs="?")
    p.add_argument("--follow", action="store_true")
    a = p.parse_args()
    os.makedirs(T.OUT + "/grades", exist_ok=True)
    if a.test == "trial":
        return trial(a.follow)
    if a.test == "check":
        for test in T.TESTS:
            qs, off = T.questions(test), T.official(test)
            low = [k for k in off if off[k] < 1]
            keys = T.sample(low, 10, 1) + T.sample([k for k in off if off[k] == 1], 10, 1)   # half of them graded wrong
            batch(test, "check", [(k, qs[k], qs[k]["published"]) for k in keys])
            got = {r["key"]: r["grade"] for r in T.rows(f"{T.OUT}/grades/{test}.check.official.jsonl")}
            print(test, "same grade on", sum(abs(got[k] - off[k]) < 1e-9 for k in keys if k in got), "of", len(keys), [(k[:40], off[k], got.get(k)) for k in keys if k not in got or abs(got[k] - off[k]) > 1e-9], flush=True)
        return
    if a.test == "again":
        qs, have = T.questions(a.model), {r["key"] for r in T.rows(f"{T.OUT}/grades/{a.model}.again.official.jsonl")}
        return batch(a.model, "again", [(k, q, q["published"]) for k, q in qs.items() if k not in have])
    qs, tries = T.questions("lme" if a.test == "blind" else a.test), 0
    while True:
        said = {r["key"]: r["answer"] for r in T.rows(f"{T.OUT}/answers/{a.test}.{a.model}.jsonl")}
        have = {r["key"] for r in T.rows(f"{T.OUT}/grades/{a.test}.{a.model}.official.jsonl")}
        todo = [(k, qs[k], t) for k, t in said.items() if k not in have]
        if todo and (len(todo) >= 40 or len(said) == len(qs) or not a.follow):
            batch(a.test, a.model, todo)
            tries += len(said) == len(qs)
        if not a.follow or len(have) == len(qs) or tries > 3:
            return
        time.sleep(10)


if __name__ == "__main__":
    main()
