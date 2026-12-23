"""The returns for the figure that counts: drawn by rule, sealed unread.

  python -I cc/draw.py               draw them, write them to <out>/counts/returns.json (private) and their digest to cc/sealed.json
  python -I cc/draw.py check         is the private list still the one that was sealed?

The rule, fixed before the draw and the same for whoever runs it:
  1. a return of ../events.py: the first message of a session, or one after an hour's break
  2. later than the last return of the pilot, so nothing the test was built on is in it
  3. in a git repository, typable, with a commit of that moment (world.choose), and not work on the memory under test
  4. not a script's: a session of a single message in which no tool was used is a probe of a program, not a person at work
  5. drawn in an order shuffled by the seed, at most a third from one folder
What makes a return leave later is fixed too (REPAIRED.md, part 1), and is decided before a memory is run on any of them. Nobody looks at
the messages: this prints counts only."""
import hashlib, json, os, random, shutil, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import HERE, lines, read_json, say, settings, write
from world import choose, top_of

SEED, WANTED = "real2-1", 60


def one_message(data):
    """The sessions of a single message in which no tool was used."""
    prompts, tools = {}, set()
    for e in lines(data + "/events.jsonl"):
        if e["kind"] == "prompt":
            prompts[e["session"]] = prompts.get(e["session"], 0) + 1
        elif e["kind"] == "tool":
            tools.add(e["session"])
    return {s for s, n in prompts.items() if n == 1 and s not in tools}


def draw(good, probes, seed=SEED, wanted=WANTED, folder=lambda c: top_of(c["cwd"])):
    """[return] drawn from those that qualify, and how many were left out for what."""
    left, out, each = {"a script's": 0, "its folder has a third already": 0}, [], {}
    order = sorted(good, key=lambda c: c["event"])
    random.Random(seed).shuffle(order)
    for c in order:
        if c["session"] in probes:
            left["a script's"] += 1
        elif len(out) < wanted:
            if each.get(folder(c), 0) >= max(1, wanted // 3):
                left["its folder has a third already"] += 1
                continue
            each[folder(c)] = each.get(folder(c), 0) + 1
            out.append(c)
    return sorted(out, key=lambda c: c["event"]), left


def seal(returns):
    """A digest of the list: the times and the messages, so neither can be changed without it showing."""
    return hashlib.sha256(json.dumps([[c["ts"], c["session"], c["prompt"]] for c in returns], ensure_ascii=False).encode()).hexdigest()


def main():
    cfg = settings()
    path, public = cfg["out"] + "/counts/returns.json", HERE + "/sealed.json"
    if "check" in sys.argv:
        return say("the sealed list is", "unchanged" if seal(read_json(path) or []) == (read_json(public) or {}).get("sha256") else "NOT the one that was sealed")
    if os.path.exists(public):
        sys.exit("there is a sealed list already: a second draw would be a choice")
    pilot = choose(cfg)
    every = {**cfg, "out": cfg["out"] + "/counts/all", "run": {**cfg["run"], "returns": 0, "since": max(c["ts"] for c in pilot), "until": ""}}
    os.makedirs(every["out"], exist_ok=True)
    if os.path.isdir(cfg["out"] + "/reflogs"):
        shutil.copytree(cfg["out"] + "/reflogs", every["out"] + "/reflogs", dirs_exist_ok=True)
    good = [c for c in choose(every) if c["ts"] > every["run"]["since"]]
    got, left = draw(good, one_message(cfg["data"]))
    write(path, json.dumps(got, ensure_ascii=False, indent=1))
    folders = {}
    for c in got:
        folders[top_of(c["cwd"])] = folders.get(top_of(c["cwd"]), 0) + 1
    write(public, json.dumps({"sha256": seal(got), "returns": len(got), "of": len(good), "left out": left, "folders": sorted(folders.values(), reverse=True), "first day": got[0]["ts"][:10], "last day": got[-1]["ts"][:10], "seed": SEED,
                              "new sessions": sum(c["new_session"] for c in got)}, indent=1) + "\n")
    say(f"{len(got)} of {len(good)} returns drawn, {len(folders)} folders {sorted(folders.values(), reverse=True)}; {left}; sealed as {seal(got)[:16]}")


if __name__ == "__main__":
    main()
