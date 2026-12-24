"""The three tests on crag 1.1.0, as PLAN-1.1.0.md settles them.

  python -I release.py ready                    out/ask/<test>.jsonl, what through_p.py asks, from the texts named in the plan
  python -I release.py grade <test> <model>     the test's own judge, each answer once
  python -I release.py report"""
import concurrent.futures as cf, hashlib, json, os, sys, threading, tomllib

HERE = os.path.dirname(os.path.abspath(__file__)).replace("\\", "/")
sys.path.insert(0, HERE)
sys.dont_write_bytecode = True
import tests as T  # noqa: E402

sys.stdout.reconfigure(encoding="utf-8")
TEXTS = {"lme": "703c0640f5fedf402f0e60b21c7f46272ce2829ea1dbe8652fbe280a4c6b1d43", "locomo": "ce11c67aae30b26d51a0b390ec2b38f93094ce3324458e00451609c17d4fa70f", "beam": "39725e903a27fb586271f64a27af4ce489e260894a20217123e402a7bdb17900"}
SYSTEM = tomllib.load(open(HERE + "/channel.toml", "rb"))["channel"]["system"]
lock = threading.Lock()


def texts(test):
    path = f"{T.OUT}/contexts/r110-{test}.jsonl"
    sha = hashlib.sha256(open(path, "rb").read()).hexdigest()
    assert sha == TEXTS[test], f"{path} is not the file the plan names: {sha}"
    return {r["key"]: r["reply"].strip() for r in T.rows(path)}


def ready():
    os.makedirs(T.OUT + "/ask", exist_ok=True)
    m, final, question = T.meta(), *(open(f"{HERE}/prompts/{n}.txt", encoding="utf-8").read() for n in ("final", "question"))
    names = {c["sample_id"]: (c["conversation"]["speaker_a"], c["conversation"]["speaker_b"]) for c in json.load(open(T.DATA + "/locomo/locomo10.json", encoding="utf-8"))}
    for test in T.TESTS:
        qs, said = T.questions(test), texts(test)
        assert set(qs) == set(said), test
        with open(f"{T.OUT}/ask/{test}.jsonl", "w", encoding="utf-8", newline="\n") as f:
            for k, q in qs.items():
                row = {"key": k, "system": SYSTEM}
                if test == "lme":
                    row = {"key": k, "day": q["day"], "system": final.replace("{context}", said[k]).strip(), "prompt": question.replace("{question_date}", m[k]["date"]).replace("{question}", q["question"]).strip()}
                elif test == "locomo":
                    a, b = names[k.split("|")[0]]
                    row["prompt"] = T.LOCOMO_ANSWER.format(a=a, b=b, memory=said[k], q=q["question"])
                else:
                    row["prompt"] = T.OMNI["BEAM_ANSWER_PROMPT"].format(context=said[k], question=q["question"])
                f.write(json.dumps(row, ensure_ascii=False) + "\n")
        print(test, len(qs), "questions")


def grade(test, model):
    import official as O
    os.makedirs(T.OUT + "/grades", exist_ok=True)
    path, qs = f"{T.OUT}/grades/r110.{test}.{model}.jsonl", T.questions(test)
    have = {r["key"] for r in T.rows(path)}
    todo = [r for r in T.rows(f"{T.OUT}/answers/r110.{test}.{model}.jsonl") if r["key"] not in have]

    def one(r):
        x = O.grade(test, r["key"], qs[r["key"]], r["answer"])
        with lock, open(path, "a", encoding="utf-8", newline="\n") as f:
            f.write(json.dumps({"key": r["key"], "kind": qs[r["key"]]["kind"], **x}, ensure_ascii=False) + "\n")

    with cf.ThreadPoolExecutor(12) as ex:
        for f in [ex.submit(one, r) for r in todo]:
            f.result()
    print(test, model, len(todo), f"graded, ${O.spent():.3f}")


def report():
    for test in T.TESTS:
        qs = T.questions(test)
        a, b = T.looked_at(test)
        for f in sorted(os.listdir(T.OUT + "/grades")):
            if f.startswith(f"r110.{test}."):
                g = {r["key"]: r["grade"] for r in T.rows(f"{T.OUT}/grades/{f}")}
                free = [k for k, q in qs.items() if q["group"] not in a | b]
                part = lambda ks: f"{sum(g.get(k, 0) for k in ks):g} of {len(ks)} = {100 * sum(g.get(k, 0) for k in ks) / len(ks):.1f}"
                print(f"{f[5:-6]:28} all {part(list(qs))}   never looked at {part(free)}   without an answer {len(set(qs) - set(g))}")


if __name__ == "__main__":
    {"ready": ready, "grade": grade, "report": report}[sys.argv[1]](*sys.argv[2:])
