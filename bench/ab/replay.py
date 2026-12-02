"""Replay the shared event stream into one memory system and record the context it gives at each
test prompt. Every system runs through this same loop; only its adapter differs (adapters/).

  for each event, in time order:
      if it is a test prompt: contexts[case] = adapter.context(prompt, folder, ts)   (before ingesting it)
      adapter.ingest(event)

Nothing after a test prompt has been ingested when its context is taken, so no system can see the
future. Writes contexts/<system>.json {case index: context text} and contexts/<system>.cost.json
(model calls and tokens the system spent ingesting, as its adapter counts them).

Usage: python -I replay.py <system> [--until ISO] [--cases N]   e.g. replay.py crag-auto
Resumable: the adapter keeps its own state; contexts already taken are kept."""
import argparse, importlib, json, os, sys, time
sys.stdout.reconfigure(encoding="utf-8")
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "adapters"))


def dollars(cost):
    """What a system's own model calls cost, at Claude Haiku 5.5 prices ($0.10 / $0.50 per million tokens)."""
    return cost.get("input_tokens", 0) / 1e6 * 0.10 + cost.get("output_tokens", 0) / 1e6 * 0.50


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("system")
    ap.add_argument("--until", default="9999", help="stop at this time (a trial on the first weeks)")
    ap.add_argument("--budget", type=float, default=60.0, help="stop when this system's own model calls cost more (USD)")
    a = ap.parse_args()
    name = a.system.replace("-", "_")
    adapter = importlib.import_module(name).Adapter(os.path.join(HERE, "work", a.system))
    cases = json.load(open(os.path.join(HERE, "cases.json"), encoding="utf-8"))
    case_of = {c["event"]: k for k, c in enumerate(cases)}
    os.makedirs(os.path.join(HERE, "contexts"), exist_ok=True)
    out_path = os.path.join(HERE, "contexts", f"{a.system}.json")
    out = json.load(open(out_path, encoding="utf-8")) if os.path.exists(out_path) else {}
    done_upto = adapter.position()  # the last event index this adapter already ingested, -1 if none
    t0, n = time.time(), 0
    for line in open(os.path.join(HERE, "events.jsonl"), encoding="utf-8"):
        e = json.loads(line)
        if e["ts"] >= a.until:
            break
        if e["i"] <= done_upto:
            continue
        k = case_of.get(e["i"])
        if k is not None and str(k) not in out:
            out[str(k)] = adapter.context(e["text"], e["cwd"], e["ts"], e["session"])
            json.dump(out, open(out_path, "w", encoding="utf-8"), ensure_ascii=False)
        adapter.ingest(e)
        n += 1
        if n % 200 == 0 and dollars(adapter.cost()) > a.budget:
            print(f"{a.system}: budget ${a.budget} reached at event {e['i']} ({dollars(adapter.cost()):.2f} spent); "
                  "stopping, resumable", flush=True)
            break
        if n % 2000 == 0:
            print(f"{a.system}: event {e['i']} ({e['ts'][:10]}), {len(out)} contexts, {time.time() - t0:.0f} s, "
                  f"{adapter.cost()} ${dollars(adapter.cost()):.2f}", flush=True)
    adapter.close()
    json.dump(adapter.cost(), open(os.path.join(HERE, "contexts", f"{a.system}.cost.json"), "w"))
    print(f"{a.system}: done, {len(out)} contexts, {time.time() - t0:.0f} s, {adapter.cost()}")


if __name__ == "__main__":
    main()
