"""Run the test sessions: every return through every arm, one return at a time.

  python -I cc/run.py --plan            what would run, what is missing, and how much it is; starts nothing
  python -I cc/run.py --shakedown       one return through every arm that is ready, then stop
  python -I cc/run.py                   the run; resumable, finished sessions are kept
  options: --arms none,crag  --returns 10

All arms of one return run together, in an order shuffled by the seed, from stores of the same moment. A void session is run
once more; if it is void again it is recorded as such and its return is not scored for any arm. Before the first session a seal is
written (programs, versions, settings, returns, seed); a later start with anything changed is refused. The run stops at the weekly
ceiling and at a usage limit, and never works around one. The owner's own setup is fingerprinted before and after."""
import argparse, concurrent.futures as cf, glob, hashlib, json, os, random, subprocess, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import fill, lines, read_json, say, settings, write, yield_to_owner
from intake import store_at
from memories import Memory
from session import LimitReached, run_one, strays
from world import build, choose, leaks


def digest(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    return h.hexdigest()[:16]


def owner(cfg):
    """A fingerprint of the owner's own Claude Code setup. The credentials file is never opened: only its time is read."""
    home = os.path.expanduser("~")
    own = read_json(home + "/.claude.json") or {}
    return {**{f: digest(f"{home}/.claude/{f}") for f in ("settings.json", "CLAUDE.md") if os.path.exists(f"{home}/.claude/{f}")},
            "servers": sorted(own.get("mcpServers") or {}), "plugins": digest(p) if os.path.exists(p := home + "/.claude/plugins/installed_plugins.json") else None}


def traces(cfg):
    """Any test session in the owner's own Claude Code folder: there must be none."""
    ids = {os.path.basename(json.loads(open(f, encoding="utf-8").readline()).get("sessionId") or "?") for f in glob.glob(cfg["out"] + "/sessions/*.jsonl")}
    return [f for i in ids for f in glob.glob(os.path.expanduser(f"~/.claude/projects/*/{i}*"))]


def seal(cfg, returns, arms):
    exe = fill(cfg["claude"]["exe"])
    s = {"claude": digest(exe), "settings": {k: cfg[k] for k in ("run", "world", "claude", "judge")}, "returns": [c["case"] for c in returns],
         "memories": {a["memory"]: (read_json(Memory(cfg, a["memory"]).home + "/installed.json") or {}).get("versions") for a in arms if a.get("memory")}}
    s["settings"]["run"] = {k: v for k, v in s["settings"]["run"].items() if k not in ("sessions", "week_ceiling")}
    path = cfg["out"] + "/seal.json"
    old = read_json(path)
    if not old:
        return write(path, json.dumps(s, indent=1))
    changed = [k for k in s if k != "memories" and s[k] != old[k]] + [m for m, v in s["memories"].items() if m in old["memories"] and old["memories"][m] != v]
    if changed:
        sys.exit(f"changed since the seal: {changed}. A run is one set of programs and choices: start a new `out` folder.")
    write(path, json.dumps({**old, "memories": {**old["memories"], **s["memories"]}}, indent=1))


def ready(cfg, arm, returns):
    """What this arm still needs before it can run, or None."""
    if not arm.get("memory"):
        return None
    m = Memory(cfg, arm["memory"])
    if not m.installed():
        return f"python -I cc/memories.py install {arm['memory']}"
    n = sum(os.path.isdir(store_at(cfg, arm["memory"], c)) for c in returns)
    return None if n == len(returns) else f"python -I cc/intake.py {arm['memory']}   ({n} of {len(returns)} stores)"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--plan", action="store_true")
    ap.add_argument("--shakedown", action="store_true")
    ap.add_argument("--arms", default="")
    ap.add_argument("--returns", type=int, default=0)
    a = ap.parse_args()
    cfg = settings()
    run, returns = cfg["run"], choose(cfg)
    returns = returns[:1] if a.shakedown else returns[:a.returns] if a.returns else returns
    arms = [x for x in cfg["arm"] if not a.arms or x["name"] in a.arms.split(",")]
    waiting = {x["name"]: ready(cfg, x, returns) for x in arms}
    rows_path = cfg["out"] + "/rows.jsonl"
    done = {(r["case"], r["arm"]): r for r in lines(rows_path) if not r["void"] or r["attempt"] >= 2}
    if a.plan:
        print(f"{len(returns)} returns x {len(arms)} arms = {len(returns) * len(arms)} sessions, {len(done)} done, {min(run['sessions'], 3)} at once")
        for x in arms:
            print(f"  {x['name']:14} {waiting[x['name']] or 'ready'}")
        root = cfg["world"]["root"]
        print("stand-in root:", root, "exists" if os.path.isdir(root) else "is missing (Windows: subst W: <folder>)", "| above it:", leaks(root) or "nothing")
        return
    arms = [x for x in arms if not waiting[x["name"]]] if a.shakedown else arms
    missing = {k: v for k, v in waiting.items() if v and any(x["name"] == k for x in arms)}
    if missing:
        sys.exit("not ready:\n" + "\n".join(f"  {k}: {v}" for k, v in missing.items()))
    if not os.path.isdir(cfg["world"]["root"]) or leaks(cfg["world"]["root"]):
        sys.exit(f"the stand-in root {cfg['world']['root']} is missing or is not clean: {leaks(cfg['world']['root'])}")
    yield_to_owner()
    seal(cfg, choose(cfg), arms)
    before, stop = owner(cfg), None
    os.makedirs(cfg["out"] + "/sessions", exist_ok=True)

    def one(case, arm):
        for attempt in (1, 2):
            r = run_one(cfg, case, arm, attempt)
            with open(rows_path, "a", encoding="utf-8", newline="\n") as f:
                f.write(json.dumps(r) + "\n")
            say(f"{case['case']:>4} {arm['name']:14} " + (f"VOID: {r['void'][:140]}" if r["void"] else f"{r['seconds']:6.1f} s  first {r['first']:6} new {r['new']:6} out {r['out']:5} calls {r['calls']:2} memory {r['memory_calls']:2}  week {r['week']}%"))
            if not r["void"]:
                break
        return r

    for case in returns:
        todo = [x for x in arms if (case["case"], x["name"]) not in done]
        random.Random(f"{run['seed']}-{case['case']}").shuffle(todo)
        if not todo or stop:
            continue
        build(cfg, case)
        with cf.ThreadPoolExecutor(max(1, min(run["sessions"], 3))) as ex:
            for f in [ex.submit(one, case, x) for x in todo]:
                try:
                    r = f.result()
                    if (r.get("week") or 0) >= run["week_ceiling"]:
                        stop = f"the weekly usage limit is at {r['week']}%, over the ceiling of {run['week_ceiling']}%"
                except LimitReached as e:
                    stop = f"usage limit reached: {e}"
    after = owner(cfg)
    left = strays(cfg["world"]["root"].rstrip("/") + "/s/")
    say("stopped: " + stop if stop else "done")
    say("the owner's own setup:", "unchanged" if after == before else f"CHANGED {[k for k in after if after[k] != before.get(k)]}",
        "| test sessions in his folder:", traces(cfg) or "none", "| processes left:", [p.pid for p in left] or "none")
    if stop or left or after != before:
        sys.exit(1)


if __name__ == "__main__":
    main()
