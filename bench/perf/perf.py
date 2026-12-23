"""The scoreboard every change to crag's cost is judged by: speed, weight, tokens, quality, and the
limits. One command, one table, one JSON file. See README.md.

  python perf.py run --crag <binary> --ledger <copy of a ledger>            the scoreboard
  python perf.py run --crag <new> --against <old> --ledger <copy>           both, run by turns, compared
  python perf.py run --linux <static binary> --ledger <copy>                in a container with 64 MB and a tenth of a core
  python perf.py copy <ledger in use> <copy>                                a safe copy of a ledger
  python perf.py session                                                    what a real session holds, counted
"""
import argparse, collections, ctypes, datetime, glob, json, math, os, platform, random, re, shutil, sqlite3, statistics, struct, subprocess, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import crowd  # noqa: E402
import quality  # noqa: E402
import rig  # noqa: E402
from fixtures import FIRST_ASK, FIRST_NOTE, OUTPUT  # noqa: E402
from rig import call, context, delivered, log, prompt_payload, reply_payload, reply_text, tokens, tool_payload  # noqa: E402

# The median session of 149 real Claude Code sessions, October to December 2026 (`perf.py session`),
# fixed here so two scoreboards are about the same session. LONG is the 90th percentile.
SESSION = {"prompts": 24, "notices": 3, "tools": 99, "recalls": 4, "opens": 1, "saves": 5}
LONG = {"prompts": 113, "notices": 24, "tools": 671, "recalls": 15, "opens": 8, "saves": 26}

# The least a change must be measured with, and what `--quick` cuts it to.
FULL = {"rounds": 5, "alone": 20, "ten": 40, "calls": 1000, "idle": 60, "events": 300}
QUICK = {"rounds": 2, "alone": 8, "ten": 20, "calls": 200, "idle": 15, "events": 40}
SQUEEZED_MB = 64
# One time for whatever is compared answer by answer. A note's age counts in its place, so two that nearly
# tie change places as minutes pass, on any machine: of 200 prompts asked again ten minutes later four are
# answered in another order, and an hour later sixteen.
NOW = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())

SURFACES = [("prompt", "prompt hook"), ("after tool", "tool hook, after"), ("before tool", "tool hook, before"),
            ("turn end", "turn end hook"), ("session start", "session start"), ("recall cold", "recall, new process"),
            ("recall", "recall, open bridge"), ("save", "save, open bridge")]
HOOKS = ("prompt", "after tool", "before tool", "turn end")
HOWS = [("alone", ""), ("ten", ", 10 at once"), ("squeezed", f", held to {SQUEEZED_MB} MB"), ("squeezed ten", f", 10 at once, held to {SQUEEZED_MB} MB")]


def pct(v, p):
    """Nearest rank."""
    v = sorted(v)
    return v[min(len(v) - 1, max(0, math.ceil(p * len(v)) - 1))] if v else None


def spread(v):
    return {"n": len(v), "p50": pct(v, .5), "p95": pct(v, .95), "p99": pct(v, .99)} if v else None


def busy():
    """(processor time used, passed) of the whole machine, to say how loaded it was."""
    if rig.NT:
        t = [ctypes.c_ulonglong() for _ in range(3)]
        ctypes.windll.kernel32.GetSystemTimes(*[ctypes.byref(x) for x in t])
        idle, kernel, user = [x.value for x in t]
        return kernel + user - idle, kernel + user
    try:
        v = [int(x) for x in open("/proc/stat").readline().split()[1:]]
        return sum(v) - v[3] - v[4], sum(v)
    except OSError:
        return 0, 1


# ---------------------------------------------------------------------------
# What is asked of crag
# ---------------------------------------------------------------------------

class Asks:
    """Real prompts and searches of the ledger, and the folders they are asked from. They stay in
    memory and in the work folder."""

    def __init__(self, ledger, folders):
        db = sqlite3.connect(f"file:{rig.slash(ledger)}?mode=ro", uri=True)
        rows = db.execute("SELECT text, folder, project FROM observations WHERE seen='message' AND said_by='operator' "
                          "AND length(text) BETWEEN 12 AND 2000 ORDER BY id DESC LIMIT 600").fetchall()
        seen, self.prompts = set(), []
        for t, folder, p in rows:
            if t not in seen:
                seen.add(t)
                self.prompts.append((t, folders.of(p or folders.busiest)))
        self.recalls = []
        for (j,) in db.execute("SELECT subject FROM tool_calls WHERE tool LIKE '%crag%recall' ORDER BY id DESC LIMIT 1500"):
            try:
                a = json.loads(j)
            except (ValueError, TypeError):
                continue
            if isinstance(a, dict) and a not in self.recalls:
                self.recalls.append(a)
        self.queries = [a for a in self.recalls if a.get("query")][:200]
        self.opens = [a for a in self.recalls if a.get("source_id")][:60]
        # Files other sessions edited before they saved a note: what a tool hook can answer about.
        self.edited = [(folders.of(p), path) for p, path in db.execute(
            "SELECT DISTINCT project, path FROM note_edits WHERE project IS NOT NULL ORDER BY note_id DESC LIMIT 400")]
        self.notes = db.execute("SELECT id, content FROM insights WHERE origin='ledger' AND status='active' ORDER BY id").fetchall()
        db.close()
        rng = random.Random(11)
        rng.shuffle(self.prompts)
        rng.shuffle(self.edited)
        if not self.prompts:
            sys.exit("the ledger holds no prompts: give a copy of one in use")
        self.edited = self.edited or [(self.prompts[0][1], "src/main.rs")]
        self.restart(0)

    def restart(self, n):
        """Ask the same things again from the `n`th on."""
        self.n, self.at = n, collections.Counter({"prompts": n, "edited": n, "queries": n})

    def take(self, what):
        v = getattr(self, what)
        self.at[what] += 1
        return v[self.at[what] % len(v)]

    # One line of a list for each surface. Ten sessions take turns, so one prompt in a few is a
    # session's first, as in life.
    def line(self, place, surface, tag):
        self.n += 1
        sid = f"speed-{tag}-{self.n % 10}"
        if surface == "prompt":
            t, cwd = self.take("prompts")
            return place.hook_line("prompt", prompt_payload(sid, cwd, t))
        if surface == "turn end":
            t, cwd = self.take("prompts")
            return place.hook_line("reply", reply_payload(sid, cwd, "Done. " + t[:600]))
        if surface in ("after tool", "before tool"):
            root, path = self.take("edited")
            after = surface == "after tool"
            if self.n % 2:
                p = tool_payload(sid, root, "Edit", {"file_path": f"{root}/{path}", "old_string": "a", "new_string": "b"},
                                 "The file has been updated." if after else None)
            else:
                p = tool_payload(sid, root, "Bash", {"command": f"cargo test -q --lib case_{self.n}"}, OUTPUT if after else None)
            return place.hook_line("post-tool" if after else "pre-tool", p)
        if surface == "session start":
            return place.talk_line([{"jsonrpc": "2.0", "id": 2, "method": "tools/list"}])
        if surface == "recall cold":
            return place.talk_line([self.recall(2)])
        raise ValueError(surface)

    def recall(self, n):
        a = dict(self.take("queries")) if self.queries else {"query": self.take("prompts")[0][:200]}
        return call(n, "recall", a)

    def save(self, n):
        self.n += 1
        return call(n, "save", {
            "story": f"Measured on run {self.n}: the kiln controller keeps its set point after a restart when the value is written "
            "twice, and loses it when it is written once. The second write must come after the first is read back. "
            f"Tried {self.n % 7 + 2} times by hand, the same each time.",
            "headline": f"The kiln controller keeps its set point only when it is written twice (run {self.n})",
            "subject": f"fixture.kiln.{self.n % 12}", "project": "fixtures"})


# ---------------------------------------------------------------------------
# Speed
# ---------------------------------------------------------------------------

def timed(place, asks, surface, tag, many, at_once, gap=0):
    """`many` runs of one surface, `at_once` together: [(ms, result)]."""
    if surface in ("recall", "save"):
        hands = min(at_once, many)
        each = math.ceil(many / hands)
        make = asks.recall if surface == "recall" else asks.save
        lines = [place.talk_line([make(n + 2) for n in range(each)]) for _ in range(hands)]
        return [(r["ms"], r) for r in place.go("talk", lines, hands, gap) if r.get("n", 0) >= 2]
    lines = [asks.line(place, surface, tag) for _ in range(many)]
    if surface in ("session start", "recall cold"):
        # The whole conversation: started, greeted, answered.
        took = collections.defaultdict(float)
        for r in place.go("talk", lines, at_once, gap):
            if "ms" in r:
                took[r["i"]] += r["ms"]
        return [(ms, {}) for ms in took.values()]
    return [(r["ms"], r) for r in place.go("run", lines, at_once, gap) if "ms" in r]


def speed_round(place, asks, n, got, tag):
    """One round for one binary: its service started, every surface alone, then ten at once, then
    both again with the service held to SQUEEZED_MB of memory."""
    before = place.degraded()
    ms = place.start()
    if ms:
        got["start"].append(ms)
    first = place.go("run", [asks.line(place, "prompt", tag + "f")])
    got["first"].append(first[0]["ms"])

    def nothing(how, k, at_once):
        """What starting an empty program takes just now, the same way."""
        v = [r["ms"] for r in place.go("run", [place.nothing_line() for _ in range(k)], at_once) if "ms" in r]
        got["nothing"][how] += v
        return statistics.median(v)

    def series(how, surface, k, at_once, base):
        here = []
        for ms, r in timed(place, asks, surface, f"{tag}{how}", k, at_once):
            got["ms"][surface, how].append(ms)
            # An open bridge starts nothing: all of its time is its own.
            got["own"][surface, how].append(ms if surface in ("recall", "save") else max(0.0, ms - base))
            here.append(got["own"][surface, how][-1])
            if surface in HOOKS:
                got["hook_peak_kb"].append(r["peak_kb"])
                got["hook_read"][surface].append(r["read"])
                got["hook_cpu"][surface].append(r["cpu_us"])
                got["failed"][how] += bool(rig.FAILED.match(context(r.get("out")))) or r.get("gave_up", False)
                got["asked"][how] += 1
        if here:
            got["rounds"][surface, how].append(statistics.median(here))

    base = nothing("alone", n["alone"], 1)
    for s, _ in SURFACES:
        series("alone", s, n["alone"], 1, base)
    base = nothing("ten", n["ten"], 10)
    for s, _ in SURFACES:
        series("ten", s, n["ten"], 10, base)
    p = place.procs()
    if p:
        got["service_peak_kb"].append(p["peak_kb"])
        if rig.NT and place.d.do("squeeze", SQUEEZED_MB):
            base = nothing("squeezed", n["alone"], 1)
            for s in ("prompt", "after tool", "recall"):
                series("squeezed", s, n["alone"], 1, base)
            base = nothing("squeezed ten", n["ten"], 10)
            for s in ("prompt", "after tool", "recall"):
                series("squeezed ten", s, n["ten"], 10, base)
    place.stop()
    got["degraded"] += place.degraded() - before


def speed(places, ledger, asks, n):
    """Rounds by turns, A B then B A, so whatever else the machine does falls on both."""
    got = []
    for p in places:
        # At rest: what a ledger of another format costs to bring up to date is asked nowhere here.
        p.use(quality.readied(p, ledger), "speed", take=True)
        got.append({"start": [], "first": [], "nothing": collections.defaultdict(list), "ms": collections.defaultdict(list),
                    "own": collections.defaultdict(list), "rounds": collections.defaultdict(list), "hook_peak_kb": [], "service_peak_kb": [], "degraded": 0,
                    "hook_read": collections.defaultdict(list), "hook_cpu": collections.defaultdict(list),
                    "failed": collections.Counter(), "asked": collections.Counter()})
    used, passed = busy()
    for r in range(n["rounds"]):
        order = list(enumerate(places))
        for i, p in order if r % 2 == 0 else order[::-1]:
            log(f"  speed: round {r + 1} of {n['rounds']}" + (f", {'AB'[i]}" if len(places) > 1 else ""))
            asks.restart(r * 1000)  # both binaries are asked the same things in a round
            speed_round(p, asks, n, got[i], f"{r}")
    used, passed = busy()[0] - used, busy()[1] - passed
    out = []
    for g in got:
        s = {"service_start_ms": spread(g["start"]), "first_prompt_ms": spread(g["first"]), "machine_busy": used / max(1, passed),
             "hook_peak_mb": max(g["hook_peak_kb"]) / 1024, "service_peak_mb": max(g["service_peak_kb"], default=0) / 1024,
             "answers_without_the_model": g["degraded"], "squeezed_to_mb": SQUEEZED_MB,
             "hooks_failed": dict(g["failed"]), "hooks_run": dict(g["asked"]),
             "nothing_ms": {k: spread(v) for k, v in g["nothing"].items()},
             "hook_reads_kb": {k: statistics.median(v) / 1024 for k, v in g["hook_read"].items()},
             "hook_cpu_ms": {k: statistics.mean(v) / 1000 for k, v in g["hook_cpu"].items()}, "surfaces": {}}
        for (surface, how), v in g["ms"].items():
            s["surfaces"].setdefault(surface, {})[how] = {"all": spread(v), "own": spread(g["own"][surface, how]),
                                                              "rounds": g["rounds"][surface, how]}
        out.append(s)
    return out


def by_round(new, old):
    """New against old, own time, round by round: the two of one round ran minutes apart. Faster or
    slower only when every round says so and the middle one by more than SPREAD, which is more than
    a binary run against itself on a busy machine has shown."""
    out = []
    for how, title in HOWS:
        for s, label in SURFACES:
            a, b = ((x["surfaces"].get(s) or {}).get(how, {}).get("rounds", []) for x in (new, old))
            # Under a millisecond is nothing, on both sides.
            r = [max(x, 1.0) / max(y, 1.0) for x, y in zip(a, b)]
            if r:
                m = statistics.median(r)
                word = ("too few rounds" if len(r) < 5 else "faster" if max(r) < 1 and m < 1 / SPREAD else
                        "slower" if min(r) > 1 and m > SPREAD else "same")
                out.append({"surface": label + title, "ratio": m, "low": min(r), "high": max(r), "verdict": word})
    return out


SPREAD = 1.4


# ---------------------------------------------------------------------------
# Weight
# ---------------------------------------------------------------------------

def size_of(path):
    if os.path.isfile(path):
        return os.path.getsize(path)
    # A model store names its files twice (blobs and links to them): each file counts once.
    seen = {}
    for d, _, files in os.walk(path):
        for f in files:
            p = os.path.realpath(os.path.join(d, f))
            if os.path.exists(p):
                seen[p] = os.path.getsize(p)
    return sum(seen.values())


def by_table(db):
    """Megabytes per table with its indexes, for a ledger that is a SQLite file, else nothing."""
    try:
        c = sqlite3.connect(f"file:{rig.slash(db)}?mode=ro", uri=True)
        owner = dict(c.execute("SELECT name, tbl_name FROM sqlite_master"))
        out = collections.Counter()
        for name, b in c.execute("SELECT name, sum(pgsize) FROM dbstat GROUP BY 1"):
            t = owner.get(name, name)
            out[re.sub(r"_fts_(data|idx|docsize|config|content)$", "_fts", t)] += b
        c.close()
        return {k: round(v / 2**20, 1) for k, v in out.most_common() if v > 2**19}
    except sqlite3.Error:
        return {}


def files_mb(folder):
    return sum(os.path.getsize(f) for f in glob.glob(folder + "/**", recursive=True) if os.path.isfile(f)) / 2**20


def mb(p, k):
    return p[k] / 1024 if p else 0.0


def weight(place, ledger, asks, n):
    log("  weight")
    asks.restart(0)
    given = os.path.getsize(ledger)
    # At rest, as a ledger is once it was moved over: the move is not what it weighs.
    place.use(quality.readied(place, ledger), "weight", take=True)
    folder = os.path.dirname(place.db)
    t = time.time()
    place.start()
    out = {"binary_mb": size_of(place.exe) / 2**20, "models_mb": size_of(place.models) / 2**20 if place.models else 0.0,
           "ledger_given_mb": given / 2**20}
    # A crag with no service brings an old ledger up to date in its first call.
    place.go("run", [asks.line(place, "prompt", "w")])
    out["first_open_s"] = time.time() - t
    quality.settle(place, 120)
    out["ledger_files_mb"] = files_mb(folder)
    p = place.procs()
    out["after_load"] = {"processes": p["processes"] if p else 0, "private_mb": mb(p, "private_kb"), "resident_mb": mb(p, "resident_kb"),
                         "threads": p["threads"] if p else 0}
    # What one recall reads: the counters on both sides of twenty.
    before = place.procs()
    many = 20
    told = [r for r in place.go("talk", [place.talk_line([asks.recall(i + 2) for i in range(many)])]) if "read" in r]
    after = place.procs()
    out["read_per_recall_mb"] = ((after["read"] - before["read"] if after and before else 0) + sum(r["read"] for r in told)) / many / 2**20
    # A thousand calls, in the proportions of a real session.
    c = n["calls"]
    lines = [asks.line(place, s, "w") for i in range(c) for s in [("before tool", "after tool", "prompt", "turn end", "after tool")[i % 5]]]
    place.go("run", lines, 10)
    p = place.procs()
    out["after_calls"] = {"calls": c, "processes": p["processes"] if p else 0, "private_mb": mb(p, "private_kb"),
                          "resident_mb": mb(p, "resident_kb"), "peak_mb": mb(p, "peak_kb")}
    out["wal_mb"] = sum(os.path.getsize(f) for f in glob.glob(folder + "/*-wal")) / 2**20
    quality.settle(place, 120)
    a = place.procs()
    place.d.do("sleep", n["idle"] * 1000)
    b = place.procs()
    out["idle"] = {"seconds": n["idle"], "processes": b["processes"] if b else 0, "private_mb": mb(b, "private_kb"),
                   "cpu_ms_per_min": (b["cpu_us"] - a["cpu_us"]) / 1000 * 60 / n["idle"] if a and b else 0.0,
                   "read_mb_per_min": (b["read"] - a["read"]) / 2**20 * 60 / n["idle"] if a and b else 0.0,
                   "written_mb_per_min": (b["written"] - a["written"]) / 2**20 * 60 / n["idle"] if a and b else 0.0}
    out["network_calls"] = place.net.calls
    # Is every old note still there whole?
    rng = random.Random(5)
    sample = rng.sample(asks.notes, min(40, len(asks.notes)))
    flat = lambda s: re.sub(r"\W+", " ", s).strip()
    lines = [place.talk_line([call(i + 2, "recall", {"source_id": id}) for i, (id, _) in enumerate(sample)])]
    whole = [flat(sample[r["n"] - 2][1]) in flat(reply_text(r["out"])) for r in place.go("talk", lines) if r.get("n", 0) >= 2]
    out["old_notes_whole"] = sum(whole) / len(sample) if sample else None
    place.stop()
    out["ledger_files_after_mb"] = files_mb(folder)
    out["ledger_by_table_mb"] = by_table(place.db)
    place.close()
    return out


def offline(place, asks, ledger):
    """The first second on a new machine with no network: an empty model folder, every address
    dead. Are the answers the ones it gives with everything in place?"""
    log("  offline")
    ask = asks.prompts[:20]
    lines = lambda tag: [place.hook_line("prompt", prompt_payload(f"{tag}-{i}", cwd, t)) for i, (t, cwd) in enumerate(ask)]
    keep, out = place.models, {}
    got = []
    for models in (keep, os.path.join(place.dir, "no-models")):
        place.models = models
        os.makedirs(models or os.path.join(place.dir, "none"), exist_ok=True)
        place.use(quality.readied(place, ledger), "offline", take=True)
        t = place.start(60)
        r = sorted(place.go("run", lines("off")), key=lambda r: r["i"])
        got.append([delivered(context(x["out"]))[0] for x in r])
        out["start_ms"], out["answered"] = t, sum(bool(x["out"]) and not rig.FAILED.match(context(x["out"])) for x in r) / len(r)
        place.stop()
    place.models = keep
    place.close()
    out["same_answers"] = sum(a == b for a, b in zip(*got)) / len(ask)
    out["fetched_mb"] = size_of(os.path.join(place.dir, "no-models")) / 2**20
    # Two silences are the same too, and no answer.
    out["works"] = out["same_answers"] == 1.0 and out["fetched_mb"] == 0 and out["answered"] > 0
    return out


# ---------------------------------------------------------------------------
# Tokens
# ---------------------------------------------------------------------------

def fixed(place):
    """What every session pays before a word is said."""
    r = place.go("talk", [place.talk_line([{"jsonrpc": "2.0", "id": 2, "method": "tools/list"}])])
    hello = json.loads(next(x["out"] for x in r if x.get("n") == 0))["result"]
    tools = json.loads(next(x["out"] for x in r if x.get("n") == 2))["result"]["tools"]
    out = {"server instructions": tokens(hello.get("instructions", ""))}
    for t in tools:
        # As the model is shown a tool: name, description, schema.
        out[f"tool {t['name']}"] = tokens(json.dumps(
            {"name": f"mcp__crag__{t['name']}", "description": t.get("description", ""), "input_schema": t.get("inputSchema", {})},
            ensure_ascii=False, separators=(",", ":")))
    # The block `crag init` keeps in an instruction file: what init writes in a home that is empty.
    home = os.path.join(place.dir, "init-home")
    shutil.rmtree(home, ignore_errors=True)
    os.makedirs(os.path.join(home, ".claude"))
    env = place.env()
    env.update(HOME=home, USERPROFILE=home, CRAG_DB=rig.slash(os.path.join(home, "engine.db")), APPDATA=home, LOCALAPPDATA=home, CI="1")
    subprocess.run([place.exe, "init", "--no-service", "--telemetry", "off", "--agent", "claude-code", "--db", env["CRAG_DB"]],
                   env=env, capture_output=True, stdin=subprocess.DEVNULL, timeout=120, cwd=home)
    md = os.path.join(home, ".claude", "CLAUDE.md")
    out["instruction file"] = tokens(open(md, encoding="utf-8").read()) if os.path.exists(md) else 0
    return out


def lived(work, ledger, folders, n):
    """The last real sessions of the ledger as hook payloads, and the ledger as it stood before
    them: [[(moment, payload), ...], ...], ledger. Kept in the work folder."""
    db = sqlite3.connect(f"file:{rig.slash(ledger)}?mode=ro", uri=True)
    starts = db.execute("SELECT session_id, min(seen_at) a, sum(seen='message' AND said_by='operator') p FROM observations "
                        "WHERE harness='claude-code' AND session_id IS NOT NULL GROUP BY 1 HAVING p >= 3 ORDER BY a DESC").fetchall()
    take, total = [], 0
    for s in starts:
        if total >= 150 or len(take) == 16:
            break
        take.append(s)
        total += s[2]
    t0 = min(s[1] for s in take)
    st = os.stat(ledger)
    path = os.path.join(work, "sets", f"before-{st.st_size}-{st.st_mtime_ns}-{re.sub(r'[^0-9]', '', t0)}.db")
    if not os.path.exists(path):
        rig.copy_ledger(ledger, path + ".part")
        d = rig.scratch(path + ".part")
        rig.quiet(d)
        rig.lighten(d)
        rig.rewind(d, t0)
        d.close()
        os.replace(path + ".part", path)
    out = []
    for k, (s, _, _) in enumerate(take):
        events, sid = [], f"lived-{k}"
        for seen, by, tool, subject, text, folder, project in db.execute(
                "SELECT seen, said_by, tool, subject, text, folder, project FROM observations WHERE session_id=? ORDER BY id LIMIT ?",
                (s, n["events"])):
            cwd = folders.of(project or folders.project_at(folder) or folders.busiest)
            if seen == "message":
                events.append(("prompt" if by == "operator" else "notice", prompt_payload(sid, cwd, text)))
            elif seen == "reply":
                events.append(("turn end", reply_payload(sid, cwd, text)))
            else:
                if tool in ("Read", "Edit", "Write", "NotebookEdit"):
                    p = (subject or "").replace("\\", "/")
                    base = next((f for f in sorted(folders.by_folder, key=len, reverse=True) if p.lower().startswith(f + "/")), None)
                    inp = {"file_path": f"{folders.of(folders.by_folder[base])}{p[len(base):]}" if base else f"{cwd}/{os.path.basename(p)}"}
                elif tool == "Bash":
                    inp = {"command": subject or ""}
                else:
                    try:
                        inp = json.loads(subject or "{}")
                    except ValueError:
                        inp = {"input": subject}
                events.append(("before tool", tool_payload(sid, cwd, tool, inp)))
                events.append(("after tool", tool_payload(sid, cwd, tool, inp, text)))
        out.append(events)
    db.close()
    folders.save()
    return out, path


MOMENT = {"prompt": "prompt", "notice": "prompt", "turn end": "reply", "before tool": "pre-tool", "after tool": "post-tool"}


def tokens_of(place, ledger, asks, sessions, before):
    log("  tokens")
    asks.restart(0)
    place.use(before, "tokens")
    out = {"tokenizer": rig.TOKENIZER, "fixed": fixed(place)}
    place.start()
    spent = collections.defaultdict(list)
    chars, texts = [], collections.defaultdict(list)
    # Every session side by side, each one in order.
    for step in range(max(map(len, sessions))):
        now = [(k, s[step]) for k, s in enumerate(sessions) if step < len(s)]
        for r in place.go("run", [place.hook_line(MOMENT[m], p) for _, (m, p) in now], 8):
            k, (moment, _) = now[r["i"]]
            t = context(r.get("out"))
            t = "" if t == "{}" or moment == "turn end" else t
            spent[moment].append(tokens(t))
            if t:
                texts[k].append(t)
                chars.append(len(t))
    out["lived"] = {m: {"events": len(v), "speaks": quality.mean(bool(x) for x in v), "mean": quality.mean(v),
                        "when_it_speaks": quality.mean(x for x in v if x), "p95_when_it_speaks": pct([x for x in v if x], .95)}
                    for m, v in spent.items()}
    # Of what it says, how much the session had been told already (sentences of 40 characters or more).
    said = again = 0
    for ts in texts.values():
        seen = set()
        for t in ts:
            for line in re.split(r"(?<=[.!?])\s+|\n", t):
                if len(line) >= 40:
                    said += len(line)
                    again += len(line) if line in seen else 0
                    seen.add(line)
    out["said_before_in_the_session"] = again / said if said else 0.0
    place.use(ledger, "tokens-now")
    place.start()
    for name, args in (("recall reply", asks.queries[:40]), ("whole note", asks.opens[:30])):
        r = place.go("talk", [place.talk_line([call(i + 2, "recall", a) for i, a in enumerate(args)])])
        v = [tokens(reply_text(x["out"])) for x in r if x.get("n", 0) >= 2]
        out[name] = {"n": len(v), "mean": quality.mean(v), "p95": pct(v, .95)}
    r = place.go("talk", [place.talk_line([asks.save(i + 2) for i in range(20)])])
    out["save reply"] = {"n": 20, "mean": quality.mean(tokens(reply_text(x["out"])) for x in r if x.get("n", 0) >= 2)}
    place.close()
    out["fixed_total"] = sum(out["fixed"].values())
    m = lambda k: (out["lived"].get(k) or {}).get("mean") or 0.0

    def whole(s):
        return {"fixed": out["fixed_total"], "prompts": s["prompts"] * m("prompt") + s["notices"] * m("notice"),
                "tool calls": s["tools"] * (m("before tool") + m("after tool")),
                "recall replies": s["recalls"] * (out["recall reply"]["mean"] or 0) + s["opens"] * (out["whole note"]["mean"] or 0),
                "save replies": s["saves"] * (out["save reply"]["mean"] or 0)}
    for name, s in (("session", SESSION), ("long_session", LONG)):
        out[name] = whole(s)
        out[name + "_total"] = sum(out[name].values())
    return out


def session_counts(pattern, days=60):
    """Events per real session, from the transcripts: counts only, printed and nothing kept."""
    rows = []
    for f in glob.glob(os.path.expanduser(pattern)):
        if time.time() - os.path.getmtime(f) > days * 86400:
            continue
        c = collections.Counter()
        for line in open(f, encoding="utf-8", errors="ignore"):
            try:
                o = json.loads(line)
            except ValueError:
                continue
            k = (o.get("message") or {}).get("content")
            parts = [x for x in k if isinstance(x, dict)] if isinstance(k, list) else []
            if o.get("isSidechain"):
                continue
            if o.get("type") == "user" and not any(x.get("type") == "tool_result" for x in parts):
                t = (k if isinstance(k, str) else " ".join(x.get("text", "") for x in parts)).strip()
                if t:
                    c["notices" if t.startswith("<") else "prompts"] += 1
            for x in parts if o.get("type") == "assistant" else []:
                if x.get("type") == "tool_use":
                    name = x.get("name", "")
                    if name.endswith("crag__recall"):
                        c["opens" if "source_id" in (x.get("input") or {}) else "recalls"] += 1
                    elif name.endswith("crag__save"):
                        c["saves"] += 1
                    else:
                        c["tools"] += 1
        if c["prompts"] and c["tools"]:
            rows.append(c)
    print(f"{len(rows)} sessions in {days} days")
    for k in SESSION:
        v = [r[k] for r in rows]
        print(f"  {k:8} median {pct(v, .5)}, 90th percentile {pct(v, .9)}, mean {quality.mean(v) or 0:.1f}")


# ---------------------------------------------------------------------------
# A container with next to nothing
# ---------------------------------------------------------------------------

ARCH = {62: ("x64", "linux/amd64"), 183: ("arm64", "linux/arm64"), 40: ("arm", "linux/arm/v7"), 243: ("riscv64", "linux/riscv64")}


def elf(path):
    """(architecture, platform, static) of a Linux program, from its own header."""
    with open(path, "rb") as f:
        h = f.read(64)
        if h[:4] != b"\x7fELF":
            sys.exit(f"{path} is not a Linux program")
        big = h[4] == 2
        machine = struct.unpack_from("<H", h, 18)[0]
        off, size, count = (struct.unpack_from("<Q", h, 32)[0], *struct.unpack_from("<HH", h, 54)) if big else (
            struct.unpack_from("<I", h, 28)[0], *struct.unpack_from("<HH", h, 42))
        f.seek(off)
        # A program that needs a loader names it (PT_INTERP): that one is not one file.
        needs = any(struct.unpack_from("<I", f.read(size))[0] == 3 for _ in range(count))
    arch, plat = ARCH.get(machine, (f"machine {machine}", ""))
    return arch, plat, not needs


def docker(*a, **k):
    return subprocess.run(["docker", *a], capture_output=True, text=True, encoding="utf-8", errors="replace", **k)


class Box:
    """One Linux binary in a container: no network, nothing writable but /tmp and the ledger's
    volume, a user with no name and no home."""

    LIMITS = {"small": ["--memory=64m", "--memory-swap=64m", "--cpus=0.1"], "roomy": ["--memory=3g", "--cpus=4"]}

    def __init__(self, work, path, ledger, models, folders, asks):
        self.arch, self.platform, self.static = elf(path)
        self.emulated = self.arch != {"AMD64": "x64", "x86_64": "x64", "ARM64": "arm64", "aarch64": "arm64"}.get(platform.machine())
        self.volume = f"crag-perf-{os.getpid()}-{self.arch}"
        self.dir = os.path.join(work, "runs", f"box-{self.arch}")
        shutil.rmtree(self.dir, ignore_errors=True)
        os.makedirs(self.dir)
        self.folders, self.asks, self.n, self.d, self.name = folders, asks, 0, None, None
        self.db, self.models = "/data/ledger/engine.db", "/data/models" if models else None
        shutil.copy(path, os.path.join(self.dir, "crag"))
        shutil.copy(rig.driver(work, self.arch), os.path.join(self.dir, "drive"))
        folders.save(at="/data/at", path=os.path.join(self.dir, "roots.toml"))
        # An empty image for one that needs nothing; a small Debian for one that needs a C library.
        self.image = "debian:bookworm-slim"
        if self.static:
            self.image = f"crag-perf-empty:{self.arch}"
            import io
            import tarfile
            b = io.BytesIO()
            with tarfile.open(fileobj=b, mode="w") as t:
                i = tarfile.TarInfo("data")
                i.type = tarfile.DIRTYPE
                t.addfile(i)
            subprocess.run(["docker", "import", "--platform", self.platform, "-", self.image], input=b.getvalue(), capture_output=True)
        docker("volume", "create", self.volume)
        mounts = ["-v", f"{self.volume}:/data", "-v", f"{rig.slash(self.dir)}:/from:ro", "-v", f"{rig.slash(folders.root)}:/at:ro",
                  "-v", f"{rig.slash(os.path.dirname(ledger))}:/ledger:ro"]
        if models:
            mounts += ["-v", f"{rig.slash(models)}:/models:ro"]
        r = docker("run", "--rm", *mounts, "alpine:3", "sh", "-c",
                   "mkdir -p /data/bin /data/ledger && cp /from/crag /from/drive /data/bin/ && cp /from/roots.toml /data/ && cp -r /at /data/at && "
                   f"cp '/ledger/{os.path.basename(ledger)}' /data/original.db && {'cp -r /models /data/models &&' if models else ''} "
                   "chmod 755 /data/bin/* && chown -R 12345:12345 /data")
        if r.returncode:
            raise RuntimeError(f"filling the volume failed: {r.stderr[-400:]}")

    def open(self, limits, fresh=True):
        self.close()
        if fresh:
            # Outside the limits: copying half a gigabyte is not what they are for.
            docker("run", "--rm", "-v", f"{self.volume}:/data", "alpine:3", "sh", "-c",
                   "rm -rf /data/ledger && mkdir -p /data/ledger /data/home && "
                   "for f in /data/original.db*; do cp $f /data/ledger/engine.db${f#/data/original.db}; done && "
                   "chown -R 12345:12345 /data/ledger /data/home")
        self.name = f"{self.volume}-{limits}"
        docker("rm", "-f", self.name)
        self.d = rig.Driver(["docker", "run", "-i", "--name", self.name, "--platform", self.platform, "--read-only", "--network=none",
                             "--user", "12345", "--cap-drop=ALL", "--tmpfs", "/tmp:size=32m,mode=1777", *self.LIMITS[limits],
                             "-v", f"{self.volume}:/data", "-v", f"{rig.slash(self.dir)}:/in:ro", "--entrypoint", "/data/bin/drive", self.image])
        self.d.do("prog", "/data/bin/crag")
        self.d.do("env", "HOME")
        self.d.do("env", "CRAG_REPLAY_AT", NOW)
        for k, v in {"DO_NOT_TRACK": "1", "CRAG_TELEMETRY_URL": "http://127.0.0.1:9", "CRAG_API_URL": "http://127.0.0.1:9", "TMPDIR": "/tmp"}.items():
            self.d.do("env", k, v)
        if self.models:
            self.d.do("env", "CRAG_MODELS", self.models)
        self.stand("/data/ledger/engine.db")
        self.d.do("log", "/tmp/service.log")

    def ready(self):
        """The ledger with everything worked out that this binary works out of it, once and with room
        to spare: what is compared is what it answers, not how far it had come by then."""
        self.open("roomy")
        self.d.do("env", "HOME", "/data/home")
        nothing = rig.write(os.path.join(self.dir, "in", "ready.json"), "{}")
        self.go("run", ["	".join([nothing, "", "index", "--db", self.db])], give_up=1800)
        self.close()
        docker("run", "--rm", "-v", f"{self.volume}:/data", "alpine:3", "sh", "-c",
               "for f in engine.db engine.db-wal; do if [ -e /data/ledger/$f ]; then mv /data/ledger/$f /data/original.db${f#engine.db}; fi; done")

    def stand(self, db):
        self.db = db
        self.d.do("env", "CRAG_DB", db)

    def begin(self, o):
        """Start its service, if it has one: as it comes, with no home folder; where that fails,
        with one, and say so."""
        o["service_start_ms"] = self.start()
        if o["service_start_ms"] is None:
            why = self.said()
            home = "/data/home" if self.db.startswith("/data") else "/tmp/home"
            self.d.do("env", "HOME", home)
            o["service_start_ms"] = self.start()
            if o["service_start_ms"] is not None:
                o["without_a_home"] = why
            elif self.has_service:
                raise RuntimeError("its service did not start")
            else:
                self.d.do("env", "HOME")
        self.has_service = self.has_service or o["service_start_ms"] is not None

    has_service = False

    def said(self):
        """The last things its service wrote before it ended."""
        try:
            lines = [x for x in self.d.do("cat", "/tmp/service.log")[0]["text"].splitlines() if x.strip() and not x.startswith("note:")]
        except RuntimeError:
            return ""
        return " ".join(lines[-2:])[:300]

    def close(self):
        if self.d:
            self.d.close()
            self.d = None
        if self.name:
            docker("rm", "-f", self.name)

    def forget(self):
        self.close()
        docker("volume", "rm", "-f", self.volume)
        shutil.rmtree(self.dir, ignore_errors=True)

    def cgroup(self, name):
        try:
            return self.d.do("cat", f"/sys/fs/cgroup/{name}")[0]["text"]
        except (rig.Gone, RuntimeError, AttributeError):
            return ""

    def killed(self):
        """How many processes the system ended for want of memory, the container itself included."""
        m = re.search(r"oom_kill (\d+)", self.cgroup("memory.events"))
        return int(m.group(1)) if m else int(docker("inspect", "-f", "{{.State.OOMKilled}}", self.name).stdout.strip() == "true")

    # The same payloads a Place writes, with the container's paths.
    port, lists = 8871, 0
    hook_line, talk_line, nothing_line, go, procs = (rig.Place.hook_line, rig.Place.talk_line, rig.Place.nothing_line, rig.Place.go,
                                                     rig.Place.procs)
    roots = "/data/roots.toml"

    def start(self, wait=120):
        return self.d.do("start", self.port, wait * 1000, "daemon", "--db", self.db, "--roots", self.roots, "--port", self.port)[0].get("ready_ms")


def in_box(box, asks):
    """The container's part of the scoreboard for one binary."""
    asks.restart(0)
    log(f"  container: {box.arch}" + (" (emulated)" if box.emulated else ""))
    at = lambda d: "/data/at/" + os.path.basename(d)
    asked = asks.prompts[:20]
    # `write` puts lists in box.dir, which the container sees as /in.
    real = rig.write
    host = rig.slash(box.dir)

    def write(path, text):
        return real(path, text.replace(host, "/in")).replace(host, "/in")
    out = {"arch": box.arch, "emulated": box.emulated, "one_static_file": box.static, "image": "empty" if box.static else box.image,
           "binary_mb": os.path.getsize(os.path.join(box.dir, "crag")) / 2**20}
    answers = {}
    rig.write = write
    try:
        box.ready()
        for limits in ("roomy", "small"):
            o = out[limits] = {"finished": False}
            try:
                box.open(limits)
                box.begin(o)
                p = box.procs()
                got = sorted(box.go("run", [box.hook_line("prompt", prompt_payload(f"box-{i}", at(cwd), t)) for i, (t, cwd) in enumerate(asked)]),
                             key=lambda r: r["i"])
                texts = [context(r.get("out")) for r in got]
                answers[limits] = [delivered(t)[0] for t in texts]
                o["failed"] = sum(bool(rig.FAILED.match(t)) or r.get("gave_up", False) or r.get("code", 0) != 0 for t, r in zip(texts, got))
                o["spoke"] = sum(bool(t) for t in texts)
                # Alone, each call after the last one's share of the processor has come back.
                mine = Asked(asks, at)
                empty = lambda k: statistics.median([r["ms"] for r in box.go("run", [box.nothing_line() for _ in range(20)], k, 300)])
                base, lived = empty(1), bool(p)

                def series(surface, many, at_once=1, base=0.0):
                    """One surface, and an end to it all when the service did not survive it."""
                    v = []
                    for ms, r in timed(box, mine, surface, limits, many, at_once, 300):
                        t = context(r.get("out")) if surface in HOOKS else reply_text(r.get("out", ""))
                        if rig.FAILED.match(t) or "daemon unreachable" in t or r.get("gave_up"):
                            o["failed"] += 1
                        else:
                            v.append(max(0.0, ms - base))
                        o["runs"] += 1
                    if lived and not box.procs():
                        raise RuntimeError(f"its service was gone after {surface}" + (f", {at_once} at once" if at_once > 1 else ""))
                    return spread(v)
                o["nothing_ms"], o["hook_own_ms"], o["runs"] = base, {}, len(got)
                for s in HOOKS:
                    o["hook_own_ms"][s] = series(s, 20, 1, base)
                for s in ("session start", "recall", "save"):
                    o[s.replace(" ", "_") + "_ms"] = series(s, 5)
                o["prompt_ten_own_ms"] = series("prompt", 20, 10, empty(10))
                p = box.procs()
                o["service_private_mb"], o["service_peak_mb"] = mb(p, "private_kb"), mb(p, "peak_kb")
                o["container_peak_mb"] = int(box.cgroup("memory.peak").strip() or 0) / 2**20
                o["killed_for_memory"] = box.killed()
                o["finished"] = True
            except (rig.Gone, RuntimeError, IndexError, statistics.StatisticsError) as e:
                o["stopped"] = ("the measuring program was killed" if isinstance(e, rig.Gone) else str(e))[:200]
                o["killed_for_memory"] = box.killed()
            finally:
                box.close()
        # Nothing but a temp folder: a note saved there, and the prompt that needs it.
        try:
            box.open("small", fresh=False)
            box.models = None
            box.d.do("env", "CRAG_MODELS", "/tmp/models")
            box.stand("/tmp/crag/engine.db")
            box.d.do("clear", "/tmp/crag")
            box.begin(out)
            saved = [r for r in box.go("talk", [box.talk_line([call(2, "save", {**FIRST_NOTE, "project": "fixtures"})])]) if r.get("n") == 2]
            ask = box.go("run", [box.hook_line("prompt", prompt_payload("first", at(asks.fixtures), FIRST_ASK))])
            out["from_nothing"] = bool(saved) and "amber-lake" in context(ask[0].get("out"))
        except (rig.Gone, RuntimeError, IndexError) as e:
            out["from_nothing"] = False
            out["from_nothing_stopped"] = f"{type(e).__name__}: {e}"[:200]
        finally:
            box.close()
    finally:
        rig.write = real
    if "small" in answers and "roomy" in answers:
        out["small_answers_as_roomy"] = sum(a == b for a, b in zip(answers["small"], answers["roomy"])) / len(asked)
    return out, answers.get("roomy") or answers.get("small")


class Asked:
    """The same asks with a container's paths."""

    def __init__(self, asks, at):
        self.asks, self.at = asks, at

    def line(self, box, surface, tag):
        a = self.asks
        keep = a.prompts, a.edited
        a.prompts, a.edited = [(t, self.at(d)) for t, d in keep[0]], [(self.at(d), p) for d, p in keep[1]]
        try:
            return a.line(box, surface, tag)
        finally:
            a.prompts, a.edited = keep

    def recall(self, n):
        return self.asks.recall(n)

    def save(self, n):
        return self.asks.save(n)


# ---------------------------------------------------------------------------
# The limits
# ---------------------------------------------------------------------------

def limits(b, boxes, compared):
    """The table a change is judged by: (what, limit, measured, met). `met` is None when this run
    could not say."""
    rows = []

    def add(what, limit, measured, met):
        rows.append({"what": what, "limit": limit, "measured": measured, "met": met})
    s, w, t, o = b.get("speed"), b.get("weight"), b.get("tokens"), b.get("offline")
    if w:
        extra = 0.0 if o and o["works"] else w["models_mb"]
        small, need = w["binary_mb"], f"{w['binary_mb']:.1f} MB" + (f" + {extra:.0f} MB model" if extra else "")
        add("Program, everything a device needs", "8 MB (+25 MB optional)", need, small <= 8 and (not extra or (extra <= 25 and bool(o) and o["answered"] == 1)))
    if o:
        add("Works offline from the first second", "same answers", f"{o['same_answers']:.0%} the same" + (f", fetched {o['fetched_mb']:.0f} MB" if o["fetched_mb"] else ""), o["works"])
    if w:
        i = w["idle"]
        met = i["processes"] == 0 or (i["private_mb"] < 10 and i["cpu_ms_per_min"] < 1 and i["read_mb_per_min"] == 0 and i["written_mb_per_min"] == 0)
        add("When nobody uses it", "no process, or <10 MB, no CPU, no disk", "no process" if not i["processes"] else
            f"{i['private_mb']:.0f} MB, {i['cpu_ms_per_min']:.0f} ms CPU and {i['read_mb_per_min']:.1f} MB read a minute", met)
    if s:
        peak = s["service_peak_mb"] + s["hook_peak_mb"]
        add("Peak memory while answering", "40 MB", f"{peak:.0f} MB", peak <= 40)
        worst = max(HOOKS, key=lambda h: s["surfaces"][h]["alone"]["own"]["p95"])
        v = s["surfaces"][worst]["alone"]["own"]["p95"]
        add("A hook, own time, p95, this machine", "10 ms", f"{v:.0f} ms ({worst})", v <= 10)
        ratio, which = max((s["surfaces"][h]["ten"]["own"]["p95"] / max(1.0, s["surfaces"][h]["alone"]["own"]["p95"]), h) for h in HOOKS)
        add("10 agents at once", "under 10 times one", f"{ratio:.1f} times ({which})", ratio < 10)
    if b.get("crowd"):
        c = b["crowd"]
        x = max(c["crowd"], key=lambda x: x["at_once"])
        add(f"{x['at_once']} hooks at once", "none fails, all is kept", f"{x['failed']} of {x['hooks']} failed, {x['kept']} of {x['sent']} kept, slowest {x['ms']['max']:.0f} ms",
            all(x["failed"] == 0 and x["kept"] == x["sent"] and x["sound"] == "ok" for x in c["crowd"]))
        k = c["kills"]
        add("Killed at any moment", "no answered save is lost", f"{k['killed']} killed; {k['lost']} of {k['answered']} saves lost; ledger {k['sound']}", crowd.passed({"kills": k}))
        left = k["all_ended_after_s"]
        add("Left running once all is over", "nothing", "something" if left is None else f"nothing, after {left:.0f} s", left is not None)
    for x in boxes:
        tag = x["arch"] + (", emulated" if x["emulated"] else "")
        add(f"One static file ({tag})", "runs in an empty image", x["image"], x["one_static_file"] and (x["roomy"]["finished"] or x["small"]["finished"]))
        c = x["small"]
        same = x.get("small_answers_as_roomy")
        ok = c["finished"] and not c["killed_for_memory"] and not c["failed"] and same == 1.0
        add(f"Runs with no home folder ({tag})", "yes", "no" if "without_a_home" in x["roomy"] else "yes", "without_a_home" not in x["roomy"])
        how = f"{same:.0%} the same" if same is not None else "no answers"
        if not c["finished"]:
            how += ", then killed for memory" if c.get("killed_for_memory") else ", did not finish"
        add(f"Correct in a 64 MB container ({tag})", "same answers, not killed", how, ok)
        own = {h: v["p95"] for h, v in (c.get("hook_own_ms") or {}).items() if v}
        if len(own) == len(HOOKS):
            worst = max(own, key=own.get)
            add(f"A hook with a tenth of a core, p95 ({tag})", "100 ms", f"{own[worst]:,.0f} ms ({worst})", own[worst] <= 100)
        else:
            add(f"A hook with a tenth of a core, p95 ({tag})", "100 ms", c.get("stopped") or "no answer: " + ", ".join(h for h in HOOKS if h not in own), False)
        add(f"Starts from nothing but a temp folder ({tag})", "a saved note comes back", "yes" if x["from_nothing"] else "no", x["from_nothing"])
        if x.get("same_as_here") is not None:
            add(f"Same answers as this machine ({tag})", "all", f"{x['same_as_here']:.0%}", x["same_as_here"] == 1.0)
    if t:
        add("Tokens every session pays", "300", f"{t['fixed_total']:.0f}", t["fixed_total"] <= 300)
        p = t["lived"]["prompt"]
        v = p["when_it_speaks"] or 0
        add("Tokens a prompt, when it speaks", "150 on average", f"{v:.0f} (speaks on {p['speaks']:.0%})", v <= 150)
    if b.get("quality"):
        q = b["quality"]["sets"]
        v = q.get("offtopic", {}).get("speaks")
        if v is not None:
            add("Tokens a prompt, nothing useful", "none", f"speaks on {v:.0%} of off-topic prompts", v == 0)
    if w:
        r = w["ledger_files_mb"] / w["ledger_given_mb"]
        add("Ledger size", "a quarter, nothing lost", f"{w['ledger_files_mb']:.0f} MB, {r:.0%} of it; {w['old_notes_whole']:.0%} of old notes whole", r <= .25 and w["old_notes_whole"] == 1)
        add("Network", "none unless shared", f"{w['network_calls']} attempts", w["network_calls"] == 0)
    if compared:
        p = quality.passed(compared)
        bad = [f"{c['set']}, {c['name']}" for c in compared if c["guarded"] and c["verdict"] == "worse"]
        add("Quality", "no worse than the old one", "worse: " + "; ".join(bad) if bad else "no worse" if p else "cannot tell", p)
    return rows


# ---------------------------------------------------------------------------
# The table
# ---------------------------------------------------------------------------

def show(res):
    bs = res["binaries"]
    out = []
    p = out.append

    def table(head, rows):
        rows = [[str(c) for c in r] for r in rows]
        wide = [max(len(r[i]) for r in [head] + rows) for i in range(len(head))]
        for r in [head, ["-" * x for x in wide]] + rows:
            p("| " + " | ".join(c.ljust(x) for c, x in zip(r, wide)) + " |")
        p("")
    f = lambda v, d=0: "-" if v is None else f"{v:,.{d}f}"
    names = [b["name"] for b in bs]
    m = res["machine"]
    p(f"crag scoreboard, {res['date']}, {m['os']}, {m['cores']} cores" + (f", {bs[0]['speed']['machine_busy']:.0%} busy" if bs and bs[0].get("speed") else ""))
    for b in bs:
        p(f"  {b['name']}: {b['version']}, sha256 {b['sha256'][:12]}")
    p("")
    for b in bs:
        if b.get("limits"):
            table([f"Limit ({b['name']})", "Limit", "Measured", "Met"],
                  [[r["what"], r["limit"], r["measured"], {True: "yes", False: "NO", None: "?"}[r["met"]]] for r in b["limits"]])
    if res.get("compared"):
        table(["Quality, question by question", "n", "old", "new", "change", "95% interval", "moved", "verdict"],
              [[("* " if c["guarded"] else "  ") + f"{c['set']}: {c['name']}", c["n"], f"{c['old']:.1%}", f"{c['new']:.1%}", f"{c['change'] * 100:+.1f}",
                f"{c['low'] * 100:+.1f} to {c['high'] * 100:+.1f}", c["moved"], c["verdict"]] for c in res["compared"]])
        a = res["same_answers"]
        p(f"* guarded. Same first note on {a['same_first']:.1%} of {a['n']} questions, the same notes in the same order on {a['same_list']:.1%}.\n")
    if any(b.get("speed") for b in bs):
        rows = []
        for how, title in HOWS:
            for s, label in SURFACES:
                cells = []
                for b in bs:
                    x = ((b.get("speed") or {}).get("surfaces", {}).get(s) or {}).get(how)
                    cells += [f(x["all"][k]) for k in ("p50", "p95", "p99")] + [f(x["own"]["p95"], 1)] if x else ["-"] * 4
                if any(c != "-" for c in cells):
                    rows.append([label + title] + cells)
        for k, label in (("service_start_ms", "service start"), ("first_prompt_ms", "first prompt after it")):
            rows.append([label] + [c for b in bs for x in [(b.get("speed") or {}).get(k)] for c in ([f(x[q]) for q in ("p50", "p95", "p99")] + ["-"] if x else ["-"] * 4)])
        rows.append(["an empty program"] + [c for b in bs for x in [b["speed"]["nothing_ms"]["alone"]] for c in [f(x[q], 1) for q in ("p50", "p95", "p99")] + ["-"]])
        table(["Milliseconds"] + [f"{n} {k}" for n in names for k in ("p50", "p95", "p99", "own p95")], rows)
        if res.get("by_round"):
            table(["Own time, new over old, round by round", "median", "lowest to highest", ""],
                  [[x["surface"], f"{x['ratio']:.2f}", f"{x['low']:.2f} to {x['high']:.2f}", x["verdict"]] for x in res["by_round"]])
        table(["Beside the times"] + names, [
            ["hooks that failed, alone / ten / held / held ten"] + [" / ".join(f"{b['speed']['hooks_failed'].get(h, 0)} of {b['speed']['hooks_run'].get(h, 0)}" for h in ("alone", "ten", "squeezed", "squeezed ten")) for b in bs],
            ["recalls answered without the model"] + [b["speed"]["answers_without_the_model"] for b in bs],
            ["a prompt hook's own CPU, ms"] + [f(b["speed"]["hook_cpu_ms"]["prompt"], 1) for b in bs],
            ["a prompt hook's own reads, KB"] + [f(b["speed"]["hook_reads_kb"]["prompt"]) for b in bs],
            ["a hook's peak memory, MB"] + [f(b["speed"]["hook_peak_mb"], 1) for b in bs]])
    if any(b.get("weight") for b in bs):
        ws = [b["weight"] for b in bs]
        table(["Weight"] + names, [
            ["program, MB"] + [f(w["binary_mb"], 1) for w in ws], ["model files, MB"] + [f(w["models_mb"]) for w in ws],
            ["service after load, private / resident MB"] + [f"{f(w['after_load']['private_mb'])} / {f(w['after_load']['resident_mb'])}" for w in ws],
            [f"service after {ws[0]['after_calls']['calls']} calls, private / resident MB"] + [f"{f(w['after_calls']['private_mb'])} / {f(w['after_calls']['resident_mb'])}" for w in ws],
            ["idle, CPU ms / MB read / MB written a minute"] + [f"{f(w['idle']['cpu_ms_per_min'])} / {f(w['idle']['read_mb_per_min'], 2)} / {f(w['idle']['written_mb_per_min'], 2)}" for w in ws],
            ["read per recall, MB"] + [f(w["read_per_recall_mb"], 1) for w in ws], ["write-ahead log after the calls, MB"] + [f(w["wal_mb"], 1) for w in ws],
            ["ledger files once opened, MB (given: " + f(ws[0]["ledger_given_mb"]) + ")"] + [f(w["ledger_files_mb"]) for w in ws]]
            + [[f"  {t}"] + [f(w["ledger_by_table_mb"].get(t), 1) for w in ws] for t in sorted({t for w in ws for t in w["ledger_by_table_mb"]}, key=lambda t: -max(w["ledger_by_table_mb"].get(t, 0) for w in ws))[:14]])
    if any(b.get("tokens") for b in bs):
        ts = [b["tokens"] for b in bs]
        rows = [[k] + [f(t["fixed"].get(k)) for t in ts] for k in ts[0]["fixed"]] + [["every session, total"] + [f(t["fixed_total"]) for t in ts]]
        for k, label in (("prompt", "a prompt"), ("notice", "a harness notice"), ("before tool", "before a tool call"), ("after tool", "after a tool call")):
            rows.append([f"{label}: mean / when it speaks (how often)"] + [
                "-" if not x else f"{f(x['mean'], 1)} / {f(x['when_it_speaks'])} ({x['speaks']:.0%} of {x['events']})" for t in ts for x in [t["lived"].get(k)]])
        rows += [["a recall reply, mean / p95"] + [f"{f(t['recall reply']['mean'])} / {f(t['recall reply']['p95'])}" for t in ts],
                 ["a whole note, mean / p95"] + [f"{f(t['whole note']['mean'])} / {f(t['whole note']['p95'])}" for t in ts],
                 ["a save reply"] + [f(t["save reply"]["mean"]) for t in ts],
                 ["said earlier in the same session"] + [f"{t['said_before_in_the_session']:.1%}" for t in ts],
                 ["a median session, total"] + [f"{f(t['session_total'])} (" + ", ".join(f"{k} {f(v)}" for k, v in t["session"].items()) + ")" for t in ts],
                 ["a long session, total"] + [f(t["long_session_total"]) for t in ts]]
        table([f"Tokens ({ts[0]['tokenizer']})"] + names, rows)
    if any(b.get("quality") for b in bs):
        qs = [b["quality"] for b in bs]
        table(["Quality", "n"] + names, [[f"{x['set']}: {x['name']}", x["n"]] + [f"{q['measures'][i]['score']:.1%}" for q in qs] for i, x in enumerate(qs[0]["measures"])])
        table(["What was shown", "n"] + [f"{n}: {k}" for n in names for k in ("speaks", "notes", "numbered", "right", "tokens")],
              [[s, qs[0]["sets"][s]["n"]] + [c for q in qs for x in [q["sets"][s]] for c in (
                  f"{x['speaks']:.0%}", f(x["notes_shown"], 1), f(x["notes_numbered"], 1),
                  f"{x['shown_that_was_right']:.0%}" if "shown_that_was_right" in x else "-", f(x["tokens_when_it_speaks"]))] for s in qs[0]["sets"]])
    for x in res["containers"]:
        rows = []
        for k in ("roomy", "small"):
            c = x[k]
            h = c.get("hook_own_ms") or {}
            rows.append([k, "yes" if c["finished"] else c.get("stopped", "no"), f(c.get("service_start_ms")), " / ".join(f(h[s]["p95"]) if h.get(s) else "-" for s in HOOKS),
                         f((c.get("prompt_ten_own_ms") or {}).get("p95")), f((c.get("recall_ms") or {}).get("p50")), f(c.get("container_peak_mb")), c.get("killed_for_memory", "-"), f"{c.get('failed', '-')} of {c.get('runs', '-')}"])
        p(f"Container {x['arch']}" + (", EMULATED: its times say nothing about real hardware" if x["emulated"] else "") + f", image {x['image']}, {x['binary_mb']:.1f} MB; roomy is 3 GB and 4 cores, small is 64 MB and a tenth of one")
        table(["", "finished", "service start ms", "hooks own p95 ms (" + ", ".join(HOOKS) + ")", "prompt, ten at once", "recall p50", "peak MB", "killed", "failed"], rows)
    return "\n".join(out)


# ---------------------------------------------------------------------------

def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="what", required=True)
    r = sub.add_parser("run")
    r.add_argument("--crag", help="the binary under test, for this machine")
    r.add_argument("--against", help="an older binary to run by turns with it and compare with")
    r.add_argument("--linux", action="append", default=[], help="a Linux binary to run in the small container; repeatable, one a processor")
    r.add_argument("--ledger", required=True, help="a COPY of a ledger (perf.py copy); it is only read")
    r.add_argument("--models", help="the model files the binary uses (default ~/.crag/models)")
    r.add_argument("--no-models", action="store_true", help="the binary needs no model files")
    r.add_argument("--work", help="where copies and private text are kept (default: a folder in the system's temp)")
    r.add_argument("--only", default="speed,crowd,weight,offline,tokens,quality", help="comma separated parts")
    r.add_argument("--sets", default="own,silence,seen,public,past",
                   help="comma separated parts of quality; public and past need no private ledger and run on any machine")
    r.add_argument("--quick", action="store_true", help="a look in a few minutes; too little to judge a change by")
    r.add_argument("--baseline", help="a rows file of an earlier run to compare quality with, instead of --against")
    r.add_argument("--out", help="the JSON file (default: in the work folder)")
    c = sub.add_parser("copy")
    c.add_argument("ledger")
    c.add_argument("to")
    s = sub.add_parser("session")
    s.add_argument("--transcripts", default="~/.claude/projects/*/*.jsonl")
    q = sub.add_parser("compare", help="two rows files, question by question")
    q.add_argument("old")
    q.add_argument("new")
    a = ap.parse_args()
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    if a.what == "copy":
        rig.copy_ledger(a.ledger, a.to)
        d = sqlite3.connect(a.to)
        rig.quiet(d)
        d.commit()
        d.close()
        return
    if a.what == "session":
        return session_counts(a.transcripts)
    if a.what == "compare":
        old, new = (json.load(open(p, encoding="utf-8")) for p in (a.old, a.new))
        cmp = quality.compare(old, new)
        for c in cmp:
            print(f"{'*' if c['guarded'] else ' '} {c['set']}: {c['name']:44} n {c['n']:4}  {c['old']:.1%} -> {c['new']:.1%}  "
                  f"{c['change'] * 100:+.1f} ({c['low'] * 100:+.1f} to {c['high'] * 100:+.1f})  moved {c['moved']}  {c['verdict']}")
        print(quality.same_answers(old, new), {True: "GUARD: no worse", False: "GUARD: WORSE", None: "GUARD: cannot tell"}[quality.passed(cmp)])
        return
    if not a.crag and not a.linux:
        ap.error("give --crag, --linux, or both")

    if rig.packed(a.ledger):
        ap.error("this ledger's old rows are packed, and what to ask is picked from them as they were: give what `crag unpack <new file>` writes from it")
    parts, n = set(a.only.split(",")), QUICK if a.quick else FULL
    work = rig.work_dir(a.work)
    models = None if a.no_models else os.path.abspath(a.models or os.path.expanduser("~/.crag/models"))
    if models and not os.path.isdir(models):
        models = None
    began = time.time()
    folders = rig.Folders(work, a.ledger)
    asks = Asks(a.ledger, folders)
    asks.fixtures = folders.of("fixtures")
    folders.save()
    stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    out_path = os.path.abspath(a.out or os.path.join(work, "results", f"{stamp}.json"))
    os.makedirs(os.path.dirname(out_path), exist_ok=True)

    given = [x for x in ((("new" if a.against else "crag"), a.crag), ("old", a.against)) if x[1]]
    places = [rig.Place(work, exe, name, models) for name, exe in given]
    res = {"date": stamp, "quick": a.quick, "machine": {"os": platform.platform(), "cores": os.cpu_count(), "cpu": platform.processor()},
           "ledger_mb": os.path.getsize(a.ledger) / 2**20, "typical_session": SESSION, "long_session": LONG, "binaries": [], "containers": []}
    for pl, (name, exe) in zip(places, given):
        v = subprocess.run([pl.exe, "--version"], capture_output=True, text=True, env=pl.env()).stdout.strip()
        res["binaries"].append({"name": name, "version": v, "sha256": rig.sha(exe)})
    try:
        if places and "speed" in parts:
            for b, s in zip(res["binaries"], speed(places, a.ledger, asks, n)):
                b["speed"] = s
            if a.against:
                res["by_round"] = by_round(res["binaries"][0]["speed"], res["binaries"][1]["speed"])
        for pl, b in zip(places, res["binaries"]):
            log(b["name"])
            if "crowd" in parts:
                b["crowd"] = crowd.both(pl, a.ledger, asks)
            if "weight" in parts:
                b["weight"] = weight(pl, a.ledger, asks, n)
            if "offline" in parts:
                b["offline"] = offline(pl, asks, a.ledger)
            if "tokens" in parts:
                sessions, before = lived(work, a.ledger, folders, n)
                b["tokens"] = tokens_of(pl, a.ledger, asks, sessions, before)
            if "quality" in parts:
                rows = quality.run(pl, work, a.ledger, folders, a.quick, a.sets.split(","))
                b["quality"] = quality.summary(rows)
                b["quality"]["rows"] = os.path.splitext(out_path)[0] + f".{b['name']}.rows.json"
                json.dump(rows, open(b["quality"]["rows"], "w", encoding="utf-8"))
        here = None
        if places and a.linux:
            pl = places[0]
            pl.use(quality.readied(pl, a.ledger), "same", take=True)
            pl.d.do("env", "CRAG_REPLAY_AT", NOW)
            pl.start()
            got = sorted(pl.go("run", [pl.hook_line("prompt", prompt_payload(f"box-{i}", cwd, t)) for i, (t, cwd) in enumerate(asks.prompts[:20])]), key=lambda r: r["i"])
            here = [delivered(context(r.get("out")))[0] for r in got]
            pl.close()
        for path in a.linux:
            box = Box(work, path, a.ledger, models, folders, asks)
            try:
                x, answers = in_box(box, asks)
                if here and answers:
                    x["same_as_here"] = sum(p == q for p, q in zip(here, answers)) / len(here)
                res["containers"].append(x)
            finally:
                box.forget()
        res["compared"] = None
        base = a.baseline and json.load(open(a.baseline, encoding="utf-8"))
        if "quality" in parts and places and (base or a.against):
            load = lambda b: json.load(open(b["quality"]["rows"], encoding="utf-8"))
            old = base or load(res["binaries"][1])
            new = load(res["binaries"][0])
            res["compared"], res["same_answers"] = quality.compare(old, new), quality.same_answers(old, new)
        for i, b in enumerate(res["binaries"]):
            b["limits"] = limits(b, res["containers"] if i == 0 else [], res["compared"] if i == 0 else None)
        if not res["binaries"] and res["containers"]:
            res["binaries"].append({"name": "linux", "version": "", "sha256": rig.sha(a.linux[0]), "limits": limits({}, res["containers"], None)})
    finally:
        for pl in places:
            pl.forget()
    res["took_minutes"] = round((time.time() - began) / 60, 1)
    json.dump(res, open(out_path, "w", encoding="utf-8"), indent=1)
    print(show(res))
    print(f"{res['took_minutes']} minutes. {out_path}")


if __name__ == "__main__":
    main()
