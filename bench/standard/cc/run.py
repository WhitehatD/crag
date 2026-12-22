"""Answer and grade the published contexts through the interactive Claude Code. Resumable: one line a question, and it goes on where it was.

  python -I run.py answer lme claude-opus-5-5            every question once (out/answers/lme.claude-opus-5-5.jsonl)
  python -I run.py answer lme claude-sonnet-5-5 --proof  the 40 questions that prove the channel, drawn by a fixed seed
  python -I run.py grade lme claude-opus-5-5             each answer by the judge's own prompt, with [channel] JUDGE as the judge
  python -I run.py agree lme                             the same judge on published answers that already have the official grade
  python -I run.py both lme claude-opus-5-5              answer, and grade each answer as it comes

Every model answers at the effort the API gives it when nothing is said, as in the published runs: EFFORT. The judge is none of the
models that answer here but Sonnet 5.5. LongMemEval names a date in every question: the program is told the same
one, or it would tell the model today's. A void session is run again, three times at most; each one is kept in out/void.jsonl.
Stop: make the file out/stop. At most three test sessions at once, over every run on this laptop (chan.py)."""
import argparse, concurrent.futures as cf, json, os, sys, threading, time

HERE = os.path.dirname(os.path.abspath(__file__)).replace("\\", "/")
sys.path.insert(0, HERE)
import chan as C  # noqa: E402
import tests as T  # noqa: E402
from common import say, yield_to_owner  # noqa: E402

EFFORT = {"claude-sonnet-5-5": "high", "claude-opus-5-5": "medium", "claude-opus-5-6": "medium"}
JUDGE, JUDGE_EFFORT = "claude-sonnet-5-5", "low"
SEED = 20261222
AGREE = {("lme", "sonnet"): 500, ("beam", "sonnet"): 400}  # every published answer of the two smaller tests; elsewhere 120, half of them graded wrong
STOP = T.OUT + "/stop"
stopped = lambda: os.path.exists(STOP)
lock = threading.Lock()


def add(path, row):
    with lock:
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "a", encoding="utf-8", newline="\n") as f:
            f.write(json.dumps(row, ensure_ascii=False) + "\n")


def asked(what, key, model, effort, text, day=""):
    """One counted session, or None after three void ones."""
    for attempt in (1, 2, 3):
        if stopped():
            raise InterruptedError
        try:
            r = C.ask(model, effort, text, day=day, stop=stopped)
            why = r["void"]
        except C.Ended as e:
            r, why = {}, str(e)[:300]
        if not why:
            return {**r, "attempt": attempt}
        add(T.OUT + "/void.jsonl", {"what": what, "key": key, "model": model, "attempt": attempt, "why": why, "at": time.strftime("%Y-%m-%d %H:%M:%S"), **{k: v for k, v in r.items() if k not in ("text", "void")}})
        say("void:", what, key[:60], why[:140])
    return None


def answer(test, model, key, q):
    r = asked(f"answer {test}", key, model, EFFORT[model], q["prompt"], q.get("day", ""))
    if r:
        add(answers(test, model), {"key": key, "kind": q["kind"], "answer": r.pop("text"), **r, "at": time.strftime("%Y-%m-%d %H:%M:%S")})
    return bool(r)


answers = lambda test, model: f"{T.OUT}/answers/{test}.{model}.jsonl"
grades = lambda test, who: f"{T.OUT}/grades/{test}.{who}.jsonl"


def judge(test, who, key, q, text):
    replies, took = [], []
    for system, prompt in T.judge_prompts(test, key, q, text):
        r = asked(f"grade {test} {who}", key, JUDGE, JUDGE_EFFORT, (system + "\n\n" if system else "") + prompt)
        if not r:
            return False
        replies.append(r["text"])
        took.append(r)
    try:
        g = T.grade(test, q, replies)
    except (ValueError, IndexError) as e:
        say("no grade in the judge's words:", key[:60], e, replies[0][:120])
        return False
    add(grades(test, who), {"key": key, "kind": q["kind"], "grade": g, "said": replies, "judge": JUDGE, "in": sum(r["in"] for r in took), "out": sum(r["out"] for r in took), "sessions": len(took)})
    return True


def pool(name, jobs):
    """Jobs in order, three hands. Each job is (function, arguments)."""
    began, done, bad = time.time(), 0, 0
    if not jobs:
        return say(name, "nothing left to do")
    with cf.ThreadPoolExecutor(C.MOST) as ex:
        waiting = [ex.submit(f, *a) for f, a in jobs]
        for w in cf.as_completed(waiting):
            try:
                bad += not w.result()
            except InterruptedError:
                ex.shutdown(cancel_futures=True)
                return say(name, f"stopped after {done}")
            except C.LimitReached as e:
                ex.shutdown(cancel_futures=True)
                open(STOP, "w").close()
                sys.exit(f"{name}: the usage limit of the sign-in: {e}. Delete out/stop and run the same command to go on")
            except Exception as e:
                bad += 1
                say("ERR", type(e).__name__, str(e)[:200])
            done += 1
            if done % 20 == 0 or done == len(jobs):
                each = (time.time() - began) / done
                say(f"{name} {done}/{len(jobs)}, {bad} without a result, {3600 / each:.0f} an hour, {each * (len(jobs) - done) / 60:.0f} min left")


def wrong_and_right(test, run, n):
    """For the judge's agreement: published answers with an official grade, half of them graded wrong (or in part), by the fixed seed."""
    off = T.official(test, run)
    low, high = [k for k, g in off.items() if g < 1], [k for k, g in off.items() if g == 1]
    if n >= len(off):
        return list(off)
    a = T.sample(low, min(n // 2, len(low)), SEED)
    return a + T.sample(high, n - len(a), SEED)


def main():
    p = argparse.ArgumentParser()
    p.add_argument("do", choices=["answer", "grade", "agree", "both"])
    p.add_argument("test", choices=T.TESTS)
    p.add_argument("model", nargs="?", choices=list(EFFORT))
    p.add_argument("--proof", action="store_true")
    p.add_argument("--n", type=int, default=0)
    a = p.parse_args()
    yield_to_owner()
    if a.do == "agree":
        for run in ("sonnet", "haiku"):
            arg = "" if run == "sonnet" else run
            qs, have = T.questions(a.test, arg), {r["key"] for r in T.rows(grades(a.test, f"published-{run}"))}
            keys = wrong_and_right(a.test, arg, a.n or AGREE.get((a.test, run), 120))
            pool(f"agree {a.test} {run}", [(judge, (a.test, f"published-{run}", k, qs[k], qs[k]["published"])) for k in keys if k not in have])
        return
    qs = T.questions(a.test)
    keys = T.sample(qs, 40, SEED) if a.proof else list(qs)
    have = {r["key"] for r in T.rows(answers(a.test, a.model))}
    graded = {r["key"] for r in T.rows(grades(a.test, a.model))}

    def finish(k):
        if k not in have and not answer(a.test, a.model, k, qs[k]):
            return False
        if a.do == "both":
            text = next(r["answer"] for r in reversed(T.rows(answers(a.test, a.model))) if r["key"] == k)
            return judge(a.test, a.model, k, qs[k], text)
        return True

    if a.do == "grade":
        said = {r["key"]: r["answer"] for r in T.rows(answers(a.test, a.model))}
        return pool(f"grade {a.test} {a.model}", [(judge, (a.test, a.model, k, qs[k], said[k])) for k in keys if k in said and k not in graded])
    pool(f"{a.do} {a.test} {a.model}", [(finish, (k,)) for k in keys if k not in (graded if a.do == "both" else have)])


if __name__ == "__main__":
    main()
