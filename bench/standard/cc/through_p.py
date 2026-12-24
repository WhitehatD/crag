"""Answers of a Claude model through `claude -p`: one fresh session a question, on the sign-in that is there, without tools, settings,
servers or a memory. It goes on where it was.

  python -I through_p.py QUESTIONS.jsonl ANSWERS.jsonl --model claude-opus-5-6 --effort high [--places 16] [--most N]

A line of QUESTIONS: {"key", "system", "prompt", "day"}. A session is void when another model answered, when more than one request was
made, or when the answer was cut off or refused. It is asked again, three times at most, and each void one is kept beside the answers.
Nothing is written to a cache: every text is read once, and writing it costs more than reading it."""
import argparse, concurrent.futures as cf, json, os, shutil, subprocess, sys, tempfile, threading, time

lock = threading.Lock()


def rows(path):
    return [json.loads(l) for l in open(path, encoding="utf-8")] if os.path.exists(path) else []


def add(path, row):
    with lock, open(path, "a", encoding="utf-8", newline="\n") as f:
        f.write(json.dumps(row, ensure_ascii=False) + "\n")


class Limit(Exception):
    pass


def ask(q, model, effort, place):
    system = f"{place}/{threading.get_ident()}.txt"
    with open(system, "w", encoding="utf-8", newline="\n") as f:
        f.write(q.get("system") or "You are a helpful assistant.")
    env = {**os.environ, "DISABLE_PROMPT_CACHING": "1", "DISABLE_AUTOUPDATER": "1", **({"CLAUDE_CODE_OVERRIDE_DATE": q["day"]} if q.get("day") else {})}
    command = ["claude", "-p", "--model", model, "--effort", effort, "--output-format", "stream-json", "--verbose", "--strict-mcp-config", "--setting-sources", "",
               "--tools", "", "--disable-slash-commands", "--no-session-persistence", "--system-prompt-file", system]
    began = time.time()
    r = subprocess.run(command, input=q["prompt"], capture_output=True, text=True, encoding="utf-8", env=env, cwd=place, timeout=600)
    said = [json.loads(l) for l in r.stdout.splitlines() if l.startswith("{")]
    end = next((m for m in said if m.get("type") == "result"), {})
    week = next((m["rate_limit_info"] for m in said if m.get("type") == "rate_limit_event"), {})
    if week.get("status") == "rejected":
        raise Limit(json.dumps(week))
    turns = {m["message"]["id"]: m["message"] for m in said if m.get("type") == "assistant"}
    use = end.get("usage") or {}
    models = sorted({m["model"] for m in turns.values()})
    row = {"key": q["key"], "answer": (end.get("result") or "").strip(), "models": models, "requests": len(turns), "stop": end.get("stop_reason"), "in": sum(use.get(k) or 0 for k in ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens")),
           "out": use.get("output_tokens"), "thinking": (use.get("output_tokens_details") or {}).get("thinking_tokens"), "usd": end.get("total_cost_usd"), "week": ((week.get("unifiedWindows") or {}).get("seven_day") or {}).get("utilization"),
           "effort": effort, "seconds": round(time.time() - began, 1), "at": time.strftime("%Y-%m-%d %H:%M:%S")}
    why = (f"exit {r.returncode}: {r.stderr[-200:]}" if r.returncode else None) or (end.get("subtype") != "success" and f"ended as {end.get('subtype')}") or (models != [model] and f"answered by {models}") or \
        (len(turns) != 1 and f"{len(turns)} requests") or (row["stop"] != "end_turn" and f"stopped with {row['stop']}") or (not row["answer"] and "no answer")
    return row, why


def main():
    p = argparse.ArgumentParser()
    p.add_argument("questions"), p.add_argument("answers")
    p.add_argument("--model", required=True), p.add_argument("--effort", required=True)
    p.add_argument("--places", type=int, default=16), p.add_argument("--most", type=int, default=0)
    a = p.parse_args()
    have = {r["key"] for r in rows(a.answers)}
    todo = [q for q in rows(a.questions) if q["key"] not in have]
    todo = todo[: a.most] if a.most else todo
    place, began, done, bad, stop = tempfile.mkdtemp(prefix="crag-p-"), time.time(), 0, 0, threading.Event()

    def one(q):
        for attempt in (1, 2, 3):
            if stop.is_set():
                return None
            try:
                row, why = ask(q, a.model, a.effort, place)
            except Limit:
                stop.set()
                raise
            except Exception as e:
                row, why = {"key": q["key"]}, f"{type(e).__name__}: {str(e)[:200]}"
            row["attempt"] = attempt
            if not why:
                add(a.answers, row)
                return True
            add(a.answers + ".void", {**row, "why": why})
            time.sleep(3 * attempt)
        return False

    try:
        with cf.ThreadPoolExecutor(a.places) as ex:
            for f in cf.as_completed([ex.submit(one, q) for q in todo]):
                bad += f.result() is False
                done += 1
                if done % 50 == 0 or done == len(todo):
                    print(f"{done}/{len(todo)}, {bad} without an answer, {(time.time() - began) / 60:.1f} min", flush=True)
    finally:
        shutil.rmtree(place, ignore_errors=True)
    R = rows(a.answers)
    print(f"{len(R)} answers, ${sum(r.get('usd') or 0 for r in R):.2f} at list price, week {R[0].get('week')} to {R[-1].get('week')}" if R else "nothing")


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    main()
