"""Answer the published contexts through the interactive Claude Code. Resumable: one line a question, and it goes on where it was.

  python -I run.py --proof --tests lme           40 questions with Sonnet 5.5, which must come out like the published run
  python -I run.py                               both Opus models side by side: LongMemEval_S, then BEAM, then LoCoMo
  python -I run.py --tests lme --models claude-opus-5-6
  python -I run.py --tests top --models claude-opus-5-6      the full run of PLAN.md: LongMemEval_S in the one setting named there
  python -I run.py --blind                       60 LongMemEval questions with the memory left out: does a model know the answers already?

Every model answers at the effort the API gives it when nothing is said, as in the published runs: EFFORT. LongMemEval names a date in
every question: the program is told the same one, or it would tell the model today's. A void session is run again, three times at most;
each one is kept in out/void.jsonl. official.py grades. Stop: make the file out/stop."""
import argparse, atexit, concurrent.futures as cf, json, os, sys, threading, time

HERE = os.path.dirname(os.path.abspath(__file__)).replace("\\", "/")
sys.path.insert(0, HERE)
import chan as C  # noqa: E402
import tests as T  # noqa: E402
from common import say, yield_to_owner  # noqa: E402

EFFORT = {"claude-sonnet-5-5": "high", "claude-opus-5-5": "medium", "claude-opus-5-6": "medium"}
OPUS = ["claude-opus-5-5", "claude-opus-5-6"]
SEED = 20261222
STOP, BUSY = T.OUT + "/stop", T.OUT + "/busy.json"
stopped = lambda: os.path.exists(STOP)
answers = lambda test, model: f"{T.OUT}/answers/{test}.{model}.jsonl"
lock = threading.Lock()


def beat():
    while True:
        with open(BUSY, "w") as f:
            json.dump({"who": "bench/lme-top", "at": time.time()}, f)
        time.sleep(20)


def add(path, row):
    with lock:
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "a", encoding="utf-8", newline="\n") as f:
            f.write(json.dumps(row, ensure_ascii=False) + "\n")


def answer(test, model, key, q):
    """One counted session, or False after three void ones."""
    for attempt in (1, 2, 3):
        if stopped():
            raise InterruptedError
        try:
            r = C.ask(model, q.get("effort") or EFFORT[model], q["prompt"], way=q.get("way", "user"), day=q.get("day", ""), stop=stopped, system=q.get("system", ""))
            why = r["void"]
        except C.Ended as e:
            r, why = {}, str(e)[:300]
        now = time.strftime("%Y-%m-%d %H:%M:%S")
        if not why:
            add(answers(test, model), {"key": key, "kind": q["kind"], "answer": r.pop("text"), **r, "attempt": attempt, "at": now})
            return True
        add(T.OUT + "/void.jsonl", {"test": test, "key": key, "model": model, "attempt": attempt, "why": why, "at": now, **{k: v for k, v in r.items() if k != "void"}})
        say("void:", test, model, key[:50], why[:140])
    return False


def pool(name, jobs):
    began, done, bad = time.time(), 0, 0
    with cf.ThreadPoolExecutor(C.MOST) as ex:
        waiting = [ex.submit(answer, *j) for j in jobs]
        for w in cf.as_completed(waiting):
            try:
                bad += not w.result()
            except InterruptedError:
                ex.shutdown(cancel_futures=True)
                sys.exit(f"{name}: stopped after {done}")
            except C.LimitReached as e:
                ex.shutdown(cancel_futures=True)
                open(STOP, "w").close()
                sys.exit(f"{name}: the usage limit of the sign-in: {e}. Delete out/stop and run the same command to go on")
            except Exception as e:
                bad += 1
                say("ERR", type(e).__name__, str(e)[:200])
            done += 1
            if done % 50 == 0 or done == len(jobs):
                each = (time.time() - began) / done
                say(f"{name} {done}/{len(jobs)}, {bad} without a result, {3600 / each:.0f} an hour, {each * (len(jobs) - done) / 60:.0f} min left, {C.allowed()} places")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--proof", action="store_true")
    p.add_argument("--blind", action="store_true")
    p.add_argument("--tests", nargs="+", choices=[*T.TESTS, "top"], default=list(T.TESTS))
    p.add_argument("--models", nargs="+", choices=list(EFFORT), default=OPUS)
    a = p.parse_args()
    yield_to_owner()
    if a.tests == ["top"]:  # the others give way while it runs
        threading.Thread(target=beat, daemon=True).start()
        atexit.register(lambda: os.path.exists(BUSY) and os.remove(BUSY))
    if a.blind:
        qs = T.questions("lme", blind=True)
        for m in a.models:
            have = {r["key"] for r in T.rows(answers("blind", m))}
            jobs = [("blind", m, k, qs[k]) for k in T.sample([k for k in qs if "_abs" not in k], 60, SEED) if k not in have]
            if jobs:
                pool("blind", jobs)
        return
    for test in a.tests:
        qs, models = T.questions(test), ["claude-sonnet-5-5"] if a.proof else a.models
        for again in range(2):  # what is still missing after the first pass is tried once more
            have = {m: {r["key"] for r in T.rows(answers(test, m))} for m in models}
            jobs = [(test, m, k, qs[k]) for k in (T.sample(qs, 40, SEED) if a.proof else qs) for m in models if k not in have[m]]
            if jobs:
                pool(test, jobs)
        say(test, "answered:", {m: len(T.rows(answers(test, m))) for m in models})


if __name__ == "__main__":
    main()
