"""Run the test sessions: every return through every arm, one return at a time.

  python -I cc/run.py --plan            what would run, what is missing, and how much it is; starts nothing
  python -I cc/run.py --shakedown       one return through every arm: proves the whole chain, kept apart, never scored
  python -I cc/run.py                   the run; resumable
  options: --arms none,crag  --returns 10   (the arms are part of the seal: a run has one set of them)
           --mixed          take the returns in an order drawn by the seed: what is there when a run is paused is then not the first weeks only
           --amend "why"    go on after the harness's own code was changed, or an arm was added, and nothing else: the reason goes into the
                            seal, for the report. An added arm runs on the returns that are finished too, with the same programs, hours later

All arms of one return run together, in an order shuffled by the seed, from stores of the same moment. If a return was cut short, all
its arms run again when the run goes on, because arms run days apart are not a comparison. A void session is run once more; void
twice, and its return is not scored for any arm, and report.py names it and the arm.

Before the first session a seal is written: the Claude Code program, every memory's program and settings, this harness's own code,
the history, the returns, the arms, the seed. A later start with anything changed is refused. No scored session runs before the
shakedown of the same seal has gone through every arm.

A memory that stamps the days of the replay instead of the days of the work is stopped and never scored. The run stops at the weekly
ceiling and at a usage limit: arms not yet started are not started. The owner's own setup is fingerprinted before and after."""
import argparse, concurrent.futures as cf, glob, hashlib, json, os, random, subprocess, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import HERE, claude, digest, homes, lines, only_one, read_json, say, settings, strays, user_path, write, yield_to_owner
from intake import state_of, store_at
from memories import Memory, proven, table_of
from records import days
from session import run_one
from world import build, choose, leaks


def with_facts(cfg, returns):
    """The returns of the repaired test: those with a sealed list of facts (facts.py), each with what its sessions are told, asked, and, in one
    arm, handed outright."""
    if not cfg["world"].get("kept"):
        return returns
    from facts import asked, facts_of, sources_text
    from rebuilt import notice
    facts = facts_of(cfg)
    if not facts:
        sys.exit("no sealed facts yet: python -I cc/facts.py past, make, check, weigh, seal")
    return [{**c, "notice": notice(cfg, c), "questions": asked(facts[c["case"]]), "sources": sources_text(facts[c["case"]])} for c in returns if c["case"] in facts]


def lay_out(cfg, case):
    """The world of this return in the stand-in root."""
    if cfg.get("world", {}).get("kept"):
        from rebuilt import put_in
        return put_in(cfg, case)
    return build(cfg, case)


def owner(cfg):
    """A fingerprint of the owner's own Claude Code setup and PATH. The sign-in file is never opened: only its time is read."""
    home = os.path.expanduser("~")
    own = read_json(home + "/.claude.json") or {}
    at = lambda f: digest(f)[:16] if os.path.exists(f) else None
    return {"settings.json": at(home + "/.claude/settings.json"), "CLAUDE.md": at(home + "/.claude/CLAUDE.md"), "servers": sorted(own.get("mcpServers") or {}),
            "plugins": at(home + "/.claude/plugins/installed_plugins.json"), "user PATH": user_path()}


def signed_in_at():
    """When the sign-in file was last written. The program refreshes it in place, for a test session as for the owner's own."""
    p = os.path.expanduser("~/.claude/.credentials.json")
    return os.path.getmtime(p) if os.path.exists(p) else None


def traces(place):
    """Any test session in the owner's own Claude Code folder: there must be none."""
    ids = {json.loads(open(f, encoding="utf-8").readline()).get("sessionId") or "?" for f in glob.glob(place + "/sessions/*.jsonl")}
    return [f for i in ids for f in glob.glob(os.path.expanduser(f"~/.claude/projects/*/{i}*"))]


AFTER = ("report.py", "dry.py")  # they read what the sessions left, or test the harness: neither can change a session or a mark


def seal_of(cfg, returns, arms):
    """Everything that must stay the same from the first session to the last. A copy: main() adds what it learns to the settings later (the
    version, the skills), and a seal that changed with them would never be recognised again."""
    exe = claude(cfg)
    kept = {k: v for k, v in cfg["run"].items() if k not in ("sessions", "cores", "week_ceiling")}
    code = hashlib.sha256("".join(digest(p) for p in sorted(glob.glob(HERE + "/*.py")) + [HERE + "/../adapters/fake_now.mjs"] if os.path.basename(p) not in AFTER).encode()).hexdigest()[:16]
    mine = sorted({a["memory"] for a in arms if a.get("memory")})
    seal = {"claude": digest(exe), "harness": code, "commit": subprocess.run(["git", "-C", HERE, "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip(),
            "history": digest(cfg["data"] + "/events.jsonl"), "settings": {"run": kept, "world": cfg["world"], "claude": cfg["claude"], "judge": cfg["judge"]}, "returns": [c["case"] for c in returns],
            "arms": arms, "facts": digest(f) if os.path.exists(f := cfg.get("out", "") + "/facts.json") else None, "memories": {m: {"settings": cfg["memory"][m], "table": table_of(cfg, m), "versions": (read_json(Memory(cfg, m).home + "/installed.json") or {}).get("versions")} for m in mine}}
    return json.loads(json.dumps(seal))


def name_of(seal):
    """The commit may move without the code moving; everything else is in the name."""
    return hashlib.sha256(json.dumps({k: v for k, v in seal.items() if k not in ("commit", "amended")}, sort_keys=True).encode()).hexdigest()[:16]


def changed(old, new):
    out = [k for k in new if k not in ("commit", "memories", "settings") and old.get(k) != new[k]]
    out += [f"settings.{k}" for k in new["settings"] if old["settings"].get(k) != new["settings"][k]]
    return out + [f"memory {m}: {k}" for m in new["memories"] for k in ("versions", "settings") if (old["memories"].get(m) or {}).get(k) != new["memories"][m][k]]


def amend(cfg, place, old, seal, why):
    """The seal of a run that goes on with repaired harness code: the reason and both names are kept in it, and the rows made before carry the
    new name. Only the code may differ, and arms may be added: a memory, a setting, a return or a list that changed makes another run."""
    a, b = name_of(old), name_of(seal)
    seal["amended"] = [*old.get("amended", []), {"at": time.strftime("%Y-%m-%d %H:%M"), "from": a, "to": b, "why": why, "added": [x["name"] for x in seal["arms"] if x not in old["arms"]]}]
    for p in (place + "/rows.jsonl", cfg["out"] + "/shakedown/rows.jsonl"):
        rows = list(lines(p))
        if rows:
            write(p, "".join(json.dumps({**r, "seal": b if r["seal"] == a else r["seal"]}) + "\n" for r in rows))
    write(place + "/seal.json", json.dumps(seal, indent=1))


def may_amend(old, seal):
    return set(changed(old, seal)) <= {"harness", "arms"} and all(x in seal["arms"] for x in old["arms"])


def to_run(now, k, have, late):
    """(the arms of one return that still have to run, in which pass). An arm that was added to a running test joins the pass that is
    finished; any other gap makes all of them run again, because arms run days apart are not a comparison."""
    open_ = [a for a in now if not finished(have[a["name"]])]
    if k and not open_:
        return [], k
    if k and all(a["name"] in late for a in open_):
        return open_, k
    return now, k + 1


def ready(cfg, arm, returns):
    """What this arm still needs before it can run, or None."""
    if not arm.get("memory"):
        return None
    name = arm["memory"]
    if not Memory(cfg, name).installed():
        return f"python -I cc/memories.py install {name}"
    if proven(cfg, name):
        return proven(cfg, name)
    s = state_of(cfg, name)
    if s and s["settings"] != table_of(cfg, name):
        return "its settings changed after its history was taken in: start a new `out` folder"
    n = sum(os.path.isdir(store_at(cfg, name, c)) for c in returns)
    return None if n == len(returns) else f"python -I cc/intake.py {name}   ({n} of {len(returns)} stores)"


def standing(rows, case, arms):
    """(the pass this return is in, its rows in that pass, by arm). A finished arm has one row that counts, or two void ones of our own."""
    mine = [r for r in rows if r["case"] == case]
    k = max((r["pass"] for r in mine), default=0)
    return k, {a: [r for r in mine if r["pass"] == k and r["arm"] == a] for a in arms}


def finished(rs):
    return any(not r["void"] for r in rs) or sum(bool(r["void"]) and not r["limit"] for r in rs) >= 2


def wrong_clock(rows, arm):
    """Why this arm's memory does not know what day it is, or None. One session in ten may name such a day by chance; more do not."""
    rs = [r for r in rows if r["arm"] == arm and not r["void"]]
    bad = sum(bool(r.get("wrong_clock")) for r in rs)
    return f"what it delivered carried dates of the replay in {bad} of {len(rs)} sessions" if bad >= 2 and bad * 10 > len(rs) else None


def named_before(cfg, returns):
    """{return: the days since the first intake began that the history had already named by then}: a plan for a day is not a wrong clock."""
    began = min([state_of(cfg, m)["began"] for m in cfg["memory"] if state_of(cfg, m)] or ["9999"])
    at, got, out = {c["event"]: c["case"] for c in returns}, set(), {}
    for e in lines(cfg["data"] + "/events.jsonl") if began < "9999" else ():
        if e["i"] in at:
            out[at[e["i"]]] = sorted(got)
            if len(out) == len(at):
                break
        got |= {d for d in days(" ".join(str(e.get(k) or "") for k in ("text", "input", "output"))) if d >= began}
    return out


def session_line(r):
    if r["void"]:
        return f"VOID: {r['void'][:140]}"
    tail = f"  MEMORY FAILED: {r['memory_failed'][:100]}" if r["memory_failed"] else ""
    tail += "  its tools were NOT there" if "server_seconds" in r and not r.get("memory_there") else ""
    return f"{r.get('seconds') or 0:6.1f} s  first {r.get('first', 0):6} once {r.get('once', 0):6} processed {r.get('processed', 0):7} calls {r.get('calls', 0):2} memory {r.get('memory_calls', 0):2}  week {r['week']}%{tail}"


def sessions(cfg, returns, arms, place, seal, planned, late=()):
    """Run what is left. Returns the reason it stopped early, or None."""
    run, path, stop = cfg["run"], place + "/rows.jsonl", []
    os.makedirs(place + "/sessions", exist_ok=True)

    def one(case, arm, k, left):
        for _ in range(left):
            if stop:
                return
            tries = [r for r in lines(path) if (r["case"], r["arm"]) == (case["case"], arm["name"])]
            r = {**run_one(cfg, case, arm, len(tries) + 1, place, planned.get(case["case"], ())), "pass": k, "seal": seal}
            with open(path, "a", encoding="utf-8", newline="\n") as f:
                f.write(json.dumps(r) + "\n")
            say(f"{case['case']:>4} {arm['name']:14} {session_line(r)}")
            if r["limit"]:
                stop.append(f"usage limit reached: {r['limit']}")
            elif (r.get("week") or 0) >= run["week_ceiling"]:
                stop.append(f"the weekly usage limit is at {r['week']}%, over the ceiling of {run['week_ceiling']}%")
            if not r["void"]:
                return

    for case in returns:
        rows = [r for r in lines(path) if r["seal"] == seal]
        out = {a["name"]: why for a in arms if (why := wrong_clock(rows, a["name"]))}
        if out != (read_json(place + "/stopped.json") or {}):
            write(place + "/stopped.json", json.dumps(out, indent=1))
            say("stopped and not scored:", out)
        now = [a for a in arms if a["name"] not in out]
        k, have = standing(rows, case["case"], [a["name"] for a in now])
        now, k = to_run(now, k, have, late)
        if stop or not now:
            continue
        random.Random(f"{run['seed']}-{case['case']}").shuffle(now)
        lay_out(cfg, case)
        with cf.ThreadPoolExecutor(max(1, min(run["sessions"], len(now)))) as ex:
            for f in [ex.submit(one, case, a, k, 2) for a in now]:
                f.result()
    return stop[0] if stop else None


def plan(cfg, returns, arms, waiting):
    from judge import sessions_needed
    asked = sessions_needed(cfg, len(returns), arms)
    n, last = len(returns) * len(arms), max(c["event"] for c in returns)
    print(f"{len(returns)} returns x {len(arms)} arms = {n} test sessions, {min(cfg['run']['sessions'], 3)} at once\n"
          f"and {sum(asked.values())} judge sessions {asked}" + (", each an interactive Claude Code too" if cfg["judge"]["via"] == "claude" else " (through the API)"))
    for x in arms:
        print(f"  {x['name']:14} {waiting[x['name']] or 'ready'}")
    kinds = {}
    for e in lines(cfg["data"] + "/events.jsonl"):
        if e["i"] < last:
            kinds[e["kind"]] = kinds.get(e["kind"], 0) + 1
    print(f"history to take in, for each memory: {last} events {kinds}")
    for m in sorted({a["memory"] for a in arms if a.get("memory")}):
        rate = cfg["memory"][m].get("own_calls")
        if rate:
            k = kinds.get("tool", 0) / rate["tool_calls"]
            print(f"  {m} reads it with a model, through your sign-in: about {rate['requests'] * k:,.0f} calls and {rate['input_tokens'] * k / 1e6:,.0f} million input tokens ({rate['from']})")
    root = cfg["world"]["root"]
    print("stand-in root:", root, "exists" if os.path.isdir(root) else "is missing (Windows: subst W: <folder>)", "| above it:", leaks(root) or "nothing")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--plan", action="store_true")
    ap.add_argument("--shakedown", action="store_true")
    ap.add_argument("--arms", default="")
    ap.add_argument("--returns", type=int, default=0)
    ap.add_argument("--mixed", action="store_true")
    ap.add_argument("--amend", default="")
    a = ap.parse_args()
    cfg = settings()
    every = with_facts(cfg, choose(cfg))
    every = every[:a.returns] if a.returns else every
    returns = every[:1] if a.shakedown else every
    arms = [x for x in cfg["arm"] if not a.arms or x["name"] in a.arms.split(",")]
    waiting = {x["name"]: ready(cfg, x, returns) for x in arms}
    if a.plan:
        return plan(cfg, returns, arms, waiting)
    missing = {k: v for k, v in waiting.items() if v}
    if missing:
        sys.exit("not ready (leave an arm out with --arms):\n" + "\n".join(f"  {k}: {v}" for k, v in missing.items()))
    if not os.path.isdir(cfg["world"]["root"]) or leaks(cfg["world"]["root"]):
        sys.exit(f"the stand-in root {cfg['world']['root']} is missing or is not clean: {leaks(cfg['world']['root'])}")
    only_one(cfg, "run.py")
    yield_to_owner(cfg)
    seal = seal_of(cfg, every, arms)
    place = cfg["out"] + ("/shakedown" if a.shakedown else "")
    old = read_json(place + "/seal.json")
    if old and not a.shakedown and a.amend and changed(old, seal) and may_amend(old, seal):
        amend(cfg, place, old, seal, a.amend)
        old = seal
    elif old and not a.shakedown:
        seal["amended"] = old.get("amended", [])
    if old and not a.shakedown and changed(old, seal):
        sys.exit(f"changed since the seal: {changed(old, seal)}. A run is one set of programs and choices: start a new `out` folder.")
    if not a.shakedown:
        through = [r for r in lines(cfg["out"] + "/shakedown/rows.jsonl") if r["seal"] == name_of(seal) and not r["void"] and not r["memory_failed"]]
        no = [x["name"] for x in arms if not any(r["arm"] == x["name"] and (r["memory_there"] or not x.get("tools")) for r in through)]
        if no:
            sys.exit(f"no clean shakedown with exactly these programs and settings yet for: {no}. Run the same command with --shakedown first")
        cfg["claude"]["skills"] = sorted({s for r in through if r["arm"] == "none" for s in r["skills"]}) or cfg["claude"].get("skills", [])
    if not old or a.shakedown:
        write(place + "/seal.json", json.dumps(seal, indent=1))
    cfg["claude"]["version"] = subprocess.run([claude(cfg), "--version"], capture_output=True, text=True, stdin=subprocess.DEVNULL).stdout.split(" ")[0].strip()
    before, signed = owner(cfg), signed_in_at()
    planned = named_before(cfg, returns)
    if a.mixed:
        returns = random.Random(cfg["run"]["seed"]).sample(returns, len(returns))
    stop = sessions(cfg, returns, arms, place, name_of(seal), planned, {n for x in seal.get("amended", []) for n in x.get("added", [])})
    if cfg["world"].get("kept") and not stop:
        from rebuilt import put_back
        put_back(cfg)
    after, left = owner(cfg), strays(homes(cfg))
    say("stopped: " + stop if stop else "done")
    say("the owner's own setup:", "unchanged" if after == before else f"CHANGED {[k for k in after if after[k] != before.get(k)]}", "| his sign-in file:",
        "not written" if signed_in_at() == signed else "refreshed during the run, by a test session or one of his own", "| test sessions in his folder:", traces(place) or "none",
        "| processes left:", [p.pid for p in left] or "none")
    if stop or left or after != before:
        sys.exit(1)


if __name__ == "__main__":
    main()
