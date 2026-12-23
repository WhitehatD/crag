"""Trials of how the answer is asked for: LongMemEval_S, only on the questions one may look at (../looked-at.json).

  python -I trial.py --settings a-medium a-high --repeats 1 2      answer (goes on where it was); a repeat is a fresh session
  python -I official.py trial                                      grade every trial answer that has no grade yet
  python -I trial.py --table [--settings ...] [--misses]           what came out

A setting is prompt-effort or prompt-effort-contexts. The prompt is prompts/<name>.txt with prompts/question.txt as the user's message;
"omni" is the published prompt, sent as it was. The contexts are the published ones, or out/contexts/<name>.jsonl, one {"key", "context"}
a line. "hole" questions are ours: the same question after everything from the chats that hold its answer has been taken out of the
context, so that the right reply is that it was never said. They show whether a bolder prompt makes things up."""
import argparse, collections, concurrent.futures as cf, json, os, random, re, sys, threading, time

HERE = os.path.dirname(os.path.abspath(__file__)).replace("\\", "/")
sys.path.insert(0, HERE)
sys.dont_write_bytecode = True
import tests as T  # noqa: E402

sys.stdout.reconfigure(encoding="utf-8")
MODEL, OUT, STOP, BUSY = "claude-opus-5-6", T.OUT + "/trial", T.OUT + "/stop", T.OUT + "/busy.json"
GONE = "Nothing about this was said in the conversations the memory holds."
squeeze = lambda t: re.sub(r"\s+", " ", t).strip().lower()
prompt = lambda name: open(f"{HERE}/prompts/{name}.txt", encoding="utf-8", newline="").read().replace("\r\n", "\n")
lock = threading.Lock()


def released():
    a, b = T.looked_at("lme")
    return sorted(a | b)


def contexts(name=""):
    """{question: what the memory gave}, for the released questions only."""
    may, path = set(released()), f"{T.OUT}/contexts/{name}.jsonl" if name else T.RUNS + "/lme500_sonnet.jsonl"
    return {k: r["context"] for r in T.rows(path) if (k := r.get("key") or r.get("question_id")) in may}


_chats = {}


def chats():
    """{question: the chats that hold its answer: (date, text)}, kept small in out/."""
    path = T.OUT + "/released_chats.json"
    if not _chats:
        if not os.path.exists(path):
            may, out = set(released()), {}
            for x in json.load(open(T.DATA + "/longmemeval_s_cleaned.json", encoding="utf-8")):
                if x["question_id"] in may:
                    out[x["question_id"]] = [(d, squeeze(" ".join(t["content"] for t in s))) for d, i, s in zip(x["haystack_dates"], x["haystack_session_ids"], x["haystack_sessions"]) if i in set(x["answer_session_ids"])]
            json.dump(out, open(path, "w", encoding="utf-8"))
        _chats.update(json.load(open(path, encoding="utf-8")))
    return _chats


def hole(k, context):
    """`context` without any note, passage or piece of a passage from a chat that holds the answer; None if nothing went."""
    gold = chats()[k]
    dates, kept, cut = [d for d, _ in gold], [], 0
    for part in re.split(r"(\n\n|\n(?=- \()|(?<=relevant first:)\n)", context):
        s = squeeze(re.sub(r"^(\[?reply\]?: )?\(\d{4}/.*?\d\d:\d\d\) (user|assistant): ", "", part.strip()))
        if any(f"({d}" in part or f" {d}" in part[:60] for d in dates) or (len(s) > 12 and any(s[:200] in t for _, t in gold)):
            cut += 1
        else:
            kept.append(part)
    return re.sub(r"\n{3,}", "\n\n", "".join(kept)) if cut else None


def asked(setting, k, q, context):
    """What goes to the program: {text, way, system}."""
    name = {"h": "final"}.get(setting.split("-")[0], setting.split("-")[0])   # "h" in the trials became the final one
    if name == "omni":
        text = T.OMNI["LME_ANSWER_PROMPT"].format(context=context, question_date=q["date"], question=q["question"])
        return {"text": text, "way": "user" if len(text) < 31000 else "system"}  # a longer one does not fit a command line
    return {"text": prompt("question").replace("{question_date}", q["date"]).replace("{question}", q["question"]).strip(), "way": "split", "system": prompt(name).replace("{context}", context.strip()).strip()}


def add(path, row):
    with lock:
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "a", encoding="utf-8", newline="\n") as f:
            f.write(json.dumps(row, ensure_ascii=False) + "\n")


def run(settings, repeats, kinds, keys, seed=20261223):
    import chan as C
    from common import say, yield_to_owner
    yield_to_owner()
    m, jobs = T.meta(), []
    for s in settings:
        parts = s.split("-", 2)
        ctx = contexts(parts[2] if len(parts) > 2 else "")
        for n in repeats:
            have = {(r["key"], r["test"]) for r in T.rows(f"{OUT}/{s}.r{n}.jsonl")}
            for k in keys or released():
                for kind in kinds:
                    c = ctx.get(k)
                    if kind == "hole":
                        c = None if c is None or "_abs" in k or m[k]["type"] == "single-session-preference" else hole(k, c)  # advice can be given without them
                    if c is not None and (k, kind) not in have:
                        jobs.append((s, n, k, kind, asked(s, k, m[k], c), parts[1], m[k]["date"][:10].replace("/", "-")))
    order = random.Random(seed).sample(released(), len(released()))
    jobs.sort(key=lambda j: (j[1], order.index(j[2]), j[3]))  # question by question: settings stopped early have still met the same questions
    done, stopped = [0, 0], lambda: os.path.exists(STOP)

    def beat():
        while not over.wait(20):
            json.dump({"who": "bench/lme-top", "at": time.time(), "left": len(jobs) - done[0]}, open(BUSY, "w"))

    def one(s, n, k, kind, text, effort, day):
        for attempt in (1, 2, 3):
            if stopped():
                return
            try:
                r = C.ask(MODEL, effort, day=day, stop=stopped, **text)
                why = r.pop("void")
            except C.Ended as e:
                r, why = {}, str(e)[:300]
            if not why:
                return add(f"{OUT}/{s}.r{n}.jsonl", {"key": k, "test": kind, "setting": s, "answer": r.pop("text"), **r, "attempt": attempt, "at": time.strftime("%Y-%m-%d %H:%M:%S")})
            add(T.OUT + "/void.jsonl", {"setting": s, "key": k, "why": why, "at": time.strftime("%Y-%m-%d %H:%M:%S")})
            say("void:", s, k, why[:160])
        done[1] += 1

    over, began = threading.Event(), time.time()
    threading.Thread(target=beat, daemon=True).start()
    say(len(jobs), "to answer")
    try:
        with cf.ThreadPoolExecutor(C.MOST) as ex:
            for f in cf.as_completed([ex.submit(one, *j) for j in jobs]):
                try:
                    f.result()
                except (C.LimitReached, InterruptedError) as e:
                    open(STOP, "w").close()
                    sys.exit(f"stopped: {e}")
                except Exception as e:
                    done[1] += 1
                    say("ERR", type(e).__name__, str(e)[:200])
                done[0] += 1
                if done[0] % 50 == 0 or done[0] == len(jobs):
                    say(f"{done[0]}/{len(jobs)}, {done[1]} without a result, {3600 * done[0] / (time.time() - began):.0f} an hour, {C.allowed()} places")
    finally:
        over.set()
        if os.path.exists(BUSY):
            os.remove(BUSY)


def table(settings, misses):
    grades = {(r["setting"], r["n"], r["test"], r["key"]): r["grade"] for r in T.rows(OUT + "/grades.jsonl")}
    names = settings or sorted({k[0] for k in grades})
    lost = collections.defaultdict(lambda: collections.Counter())
    print("setting | asked again: right of all, each time | said it was never said (hole) | characters | thinking tokens, share that thought | tokens in, out | seconds")
    for s in names:
        cells, ans = {"real": [], "hole": []}, []
        for n in range(1, 30):
            rows = T.rows(f"{OUT}/{s}.r{n}.jsonl")
            ans += [r for r in rows if r["test"] == "real"]
            for kind in cells:
                g = {k: grades[s, n, kind, k] for k in {r["key"] for r in rows if r["test"] == kind} if (s, n, kind, k) in grades}
                if g:
                    cells[kind].append(f"{sum(g.values())}/{len(g)}")
                for k, v in g.items():
                    lost[kind, k][s] += 1 - v
        if ans:
            mean = lambda f: sum(map(f, ans)) / len(ans)
            print(f"{s} | {' '.join(cells['real'])} | {' '.join(cells['hole'])} | {mean(lambda r: len(r['answer'])):.0f} | {mean(lambda r: r['thinking']):.0f}, {100 * mean(lambda r: r['thinking'] > 0):.0f}% | {mean(lambda r: r['in']):.0f}, {mean(lambda r: r['out']):.0f} | {mean(lambda r: r['seconds']):.1f}")
    if misses:
        for (kind, k), c in sorted(lost.items()):
            if sum(c[s] for s in names):
                print(kind, k, {s: c[s] for s in names if c[s]})


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--settings", nargs="+", default=[])
    p.add_argument("--repeats", nargs="+", type=int, default=[1])
    p.add_argument("--kinds", nargs="+", choices=("real", "hole"), default=["real", "hole"])
    p.add_argument("--keys", nargs="+")
    p.add_argument("--table", action="store_true")
    p.add_argument("--misses", action="store_true")
    a = p.parse_args()
    assert not a.keys or set(a.keys) <= set(released()), "only questions one may look at"
    table(a.settings, a.misses) if a.table or a.misses else run(a.settings, a.repeats, a.kinds, a.keys)
