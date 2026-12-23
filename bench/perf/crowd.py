"""Many at once, and killed at any moment: does crag still answer, and is everything kept?

  python crowd.py --crag <binary> --ledger <copy of a ledger>

Two tests, on copies of the ledger, through the same hooks and tools a harness uses:

  crowd  up to 200 hooks side by side, in the mix a session makes. None may fail, and every prompt,
         tool result and reply that was sent has to be in the ledger afterwards.
  kills  for a minute, processes that save, record and tidy are started and half of them killed after
         a random moment. Every save that was answered has to be there, whole and found by its
         words; the ledger has to pass SQLite's own check; and in the end nothing may be left running.

`perf.py run` does both and holds them to the limits. Alone it prints what it saw, writes it as JSON,
and exits with 1 when something failed or was lost.
"""
import argparse, json, math, os, random, re, sqlite3, subprocess, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import quality  # noqa: E402
import rig  # noqa: E402
from rig import call, context, log, tool_payload  # noqa: E402

MIX = ("before tool", "after tool", "prompt", "turn end", "after tool")
SIZES = (10, 50, 200)
# A tool result with some weight to it.
OUTPUT = "line of output\n" * 40


def seen(db):
    """How many things the ledger was ever given to keep: the counter SQLite hands their numbers
    out by, which stands whether a row is still in its table or packed away."""
    c = sqlite3.connect(db)
    try:
        r = c.execute("SELECT seq FROM sqlite_sequence WHERE name = 'observations'").fetchone()
        return r[0] if r else 0
    finally:
        c.close()


def sound(db):
    c = sqlite3.connect(db)
    try:
        return c.execute("PRAGMA integrity_check").fetchone()[0]
    finally:
        c.close()


def over(place, wait=600):
    """Seconds until nothing runs from this binary, or None when something still does."""
    t = time.time()
    while time.time() - t < wait:
        if not place.procs():
            return round(time.time() - t, 1)
        time.sleep(0.2)
    return None


def crowd(place, ledger, asks, sizes=SIZES, each=6):
    """`each` hooks for every one that runs at once."""
    out = []
    for at_once in sizes:
        place.use(ledger, "crowd")
        place.start()
        asks.restart(at_once)
        kinds = [MIX[i % len(MIX)] for i in range(max(400, at_once * each))]
        lines = [asks.line(place, k, f"crowd{at_once}") for k in kinds]
        before = seen(place.db)
        runs = place.go("run", lines, at_once, 0, 30)
        failed = [r for r in runs if rig.FAILED.match(context(r.get("out"))) or r.get("gave_up") or r.get("code", 0) != 0 or "error" in r]
        ms = sorted(r["ms"] for r in runs if "ms" in r)
        at = lambda p: ms[max(0, math.ceil(p * len(ms)) - 1)]
        kept, sent = seen(place.db) - before, sum(k != "before tool" for k in kinds)
        o = {"at_once": at_once, "hooks": len(kinds), "failed": len(failed), "ms": {"p50": at(.5), "p95": at(.95), "max": ms[-1]}, "sent": sent, "kept": kept,
             "sound": sound(place.db), "log_kb": size(place.db + "-wal") >> 10}
        out.append(o)
        log(f"  {at_once:3d} at once, {o['hooks']} hooks: {o['failed']} failed, p50 {o['ms']['p50']:.0f} ms, p95 {o['ms']['p95']:.0f}, "
            f"slowest {o['ms']['max']:.0f}; {kept} of {sent} things seen were kept; ledger {o['sound']}")
        for r in failed[:3]:
            log("     ", str(r)[:300])
        place.stop()
    return out


def size(path):
    try:
        return os.path.getsize(path)
    except OSError:
        return 0


def save_line(n):
    return json.dumps(call(1, "save", {"story": f"Marker word zq{n}x is kept through a kill.", "headline": f"marker zq{n}x", "subject": f"kill.{n}", "project": "p"})) + "\n"


def kills(place, ledger, seconds=60, side_by_side=6, seed=9):
    rng = random.Random(seed)
    place.use(ledger, "kills")
    place.start()
    env, url = place.env(), f"http://127.0.0.1:{place.port}"
    began, n, killed, said = time.time(), 0, 0, []
    while time.time() - began < seconds:
        batch = []
        for _ in range(side_by_side):
            n += 1
            x = rng.random()
            if x < 0.5:
                args, given = ["mcp", "--db", place.db, "--url", url], save_line(n)
            elif x < 0.9:
                p = tool_payload(f"s{n % 5}", rig.slash(place.dir), "Bash", {"command": f"echo {n}"}, OUTPUT)
                args, given = ["hook", "post-tool", "--harness", "claude-code", "--db", place.db, "--url", url], json.dumps(p)
            else:
                args, given = ["tidy", "--db", place.db], ""
            p = subprocess.Popen([place.exe, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, env=env)
            try:
                p.stdin.write(given)
                p.stdin.close()
            except OSError:
                pass
            batch.append((n, x < 0.5, p))
        for k, saves, p in batch:
            if rng.random() < 0.5:
                time.sleep(rng.uniform(0, 0.004))
                p.kill()
                killed += 1
            text = p.stdout.read()
            p.wait()
            m = saves and re.search(r"Saved #(\d+)", text)
            if m:
                said.append((k, int(m[1])))
    c = sqlite3.connect(place.db)
    there = {i: h for i, h in c.execute("SELECT id, headline FROM insights WHERE headline LIKE 'marker zq%'")}
    c.close()
    lost = [i for k, i in said if there.get(i) != f"marker zq{k}x"]
    sample = rng.sample(said, min(60, len(said)))
    lines = [place.talk_line([call(j + 2, "recall", {"query": f"zq{k}x", "project": "p"}) for j, (k, _) in enumerate(sample)])]
    replies = [rig.delivered(rig.reply_text(r["out"]))[0] for r in place.go("talk", lines) if r.get("n", 0) >= 2]
    found = sum(i in got for (_, i), got in zip(sample, replies))
    left = over(place)
    o = {"seconds": seconds, "started": n, "killed": killed, "answered": len(said), "lost": len(lost), "asked_for": len(sample), "found": found,
         "sound": sound(place.db), "log_kb": size(place.db + "-wal") >> 10, "all_ended_after_s": left}
    log(f"  {n} started in {seconds} s and {killed} killed; {len(said)} saves answered, {len(lost)} lost; {found} of {len(sample)} found again; "
        f"ledger {o['sound']}; " + ("something is still running" if left is None else f"nothing left running after {left} s"))
    place.stop()
    return o


def both(place, ledger, asks, sizes=SIZES, seconds=60):
    """The two tests, on a ledger that is at rest: brought to the format this binary reads, with nothing
    left to work out."""
    base = quality.readied(place, ledger)
    out = {"crowd": crowd(place, base, asks, sizes), "kills": kills(place, base, seconds) if seconds else None}
    place.close()
    os.remove(base)
    return out


def passed(o):
    return (all(x["failed"] == 0 and x["kept"] == x["sent"] and x["sound"] == "ok" for x in o.get("crowd", []))
            and all(k["lost"] == 0 and k["found"] == k["asked_for"] and k["sound"] == "ok" and k["all_ended_after_s"] is not None for k in [o["kills"]] if k))


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--crag", required=True, help="the binary under test, for this machine")
    ap.add_argument("--ledger", required=True, help="a COPY of a ledger (perf.py copy); it is only read")
    ap.add_argument("--work", help="where copies are kept (default: a folder in the system's temp)")
    ap.add_argument("--at-once", default=",".join(map(str, SIZES)), help="how many hooks side by side, comma separated; empty for none")
    ap.add_argument("--seconds", type=int, default=60, help="how long to kill for; 0 for not at all")
    ap.add_argument("--out", help="the JSON file (default: in the work folder)")
    a = ap.parse_args(argv)
    import perf  # it imports this
    work = rig.work_dir(a.work)
    folders = rig.Folders(work, a.ledger)
    asks = perf.Asks(a.ledger, folders)
    folders.save()
    place = rig.Place(work, a.crag, "crowd", None)
    o = {"date": time.strftime("%Y%m%d-%H%M%S"), "sha256": rig.sha(a.crag), "cores": os.cpu_count()}
    try:
        o |= both(place, a.ledger, asks, [int(x) for x in a.at_once.split(",") if x], a.seconds)
    finally:
        place.forget()
    out = a.out or os.path.join(work, "results", f"{o['date']}-crowd.json")
    os.makedirs(os.path.dirname(os.path.abspath(out)), exist_ok=True)
    with open(out, "w", encoding="utf-8") as f:
        json.dump(o, f, indent=1)
    print("PASSED" if passed(o) else "FAILED", out)
    return 0 if passed(o) else 1


if __name__ == "__main__":
    sys.exit(main())
