"""The quality guard: does this crag still put the right note in front of the agent?

Six sets, each asked through the real `crag hook prompt` and `crag mcp`:

  own      real prompts of the ledger's owner (bench/replay/dataset.py). The right note is the one
           the agent then opened or cited. Each is asked on the ledger as it stood then.
  locomo   the questions of LoCoMo (public). Its dated facts are saved as notes; the right notes are
           the facts drawn from the very turns the benchmark gives as evidence.
  current  facts saved three times with a new value (fixtures.py). The right note is the last one.
  silence  prompts nothing in memory can help with (fixtures.py), and questions about people whose
           conversations were never saved. The right answer is nothing.
  seen     words out of the middle of an old prompt or tool result, asked of the recall tool. The
           right answer names the very moment they were seen.
  past     LoCoMo again, but its conversations are lived through the hooks, one speaker prompting and
           the other replying, and nobody saves a note. The right answer quotes a turn the benchmark
           gives as evidence: at least half of its words of four letters or more, in one line.

`run` writes one row a question and `compare` puts two runs side by side, question by question.
Rows hold note numbers and scores, never text, and stay in the work folder.
"""
import concurrent.futures as cf
import datetime, hashlib, json, math, os, random, re, shutil, sqlite3, subprocess, sys, threading, urllib.request, zlib
from collections import defaultdict

import rig
from fixtures import CURRENT, OFFTOPIC, SMALLTALK
from rig import call, context, delivered, log, prompt_payload, reply_payload, reply_text, tokens, tool_payload

LOCOMO = "https://raw.githubusercontent.com/snap-research/locomo/cbfbc1dba6bc53d00625212a0f22d55ffee7c1fc/data/locomo10.json"
LOCOMO_SHA = "79fa87e90f04081343b8c8debecb80a9a6842b76a7aa537dc9fdf651ea698ff4"
SAVED = 5      # LoCoMo conversations whose facts are saved
STRANGER = 9   # the one nobody saved
HANDS = 4      # real prompts asked side by side, each on a service of its own (CRAG_BENCH_HANDS)
GIVES_UP_MS = 300  # how long a hook that records something waits before it lets it go
NOTICE = "<task-notification>background work finished</task-notification>"


# ---------------------------------------------------------------------------
# The sets, prepared once per ledger and kept in the work folder
# ---------------------------------------------------------------------------

def prepare(work, ledger, folders):
    """The real prompts, and the ledger they are asked on. Made once: every binary, and every later
    run in the same work folder, is asked the same things."""
    st = os.stat(ledger)
    # What makes the sets is part of their name, so a changed rule never reuses an old set.
    key = hashlib.sha256(f"{rig.slash(ledger)}|{st.st_size}|{st.st_mtime_ns}|3".encode()).hexdigest()[:12]
    d = os.path.join(work, "sets", key)
    done, base = os.path.join(d, "own.json"), os.path.join(d, "base.db")
    if not os.path.exists(done):
        shutil.rmtree(d, ignore_errors=True)
        os.makedirs(d)
        log("  preparing the real prompts (once per ledger)")
        env = {**os.environ, "CRAG_DB": ledger, "CRAG_BENCH_OUT": d}
        r = subprocess.run([sys.executable, "-I", os.path.join(rig.HERE, "..", "replay", "dataset.py")], env=env,
                           capture_output=True, text=True, encoding="utf-8")
        found = os.path.join(d, "dataset.json")
        rows = json.load(open(found, encoding="utf-8")) if r.returncode == 0 and os.path.exists(found) else []
        rig.copy_ledger(ledger, base)
        db = rig.scratch(base)
        rig.quiet(db)
        rows.sort(key=lambda o: o["ts"], reverse=True)
        for i, o in enumerate(rows):
            s = o["session"].replace(".jsonl", "")
            o.update(i=i, session=s, at=folders.project_at(o["cwd"]) or o["project"])
            # What the session had touched and asked before the prompt, from the ledger's own record.
            o["files"] = []
            for f in db.execute("SELECT project, path FROM working_set WHERE session_id=? AND touched_at<? AND path != '' "
                                "ORDER BY id DESC LIMIT 60", (s, o["ts"])):
                if list(f) not in o["files"]:
                    o["files"].append(list(f))
            o["files"] = o["files"][:5]
            o["asked"] = []
            for (j,) in db.execute("SELECT subject FROM tool_calls WHERE session_id=? AND at<? AND tool LIKE '%crag%recall' "
                                   "ORDER BY id DESC LIMIT 10", (s, o["ts"])):
                try:
                    q = json.loads(j).get("query")
                except (ValueError, TypeError, AttributeError):
                    q = None
                if q and q not in o["asked"]:
                    o["asked"].append(q)
            o["asked"] = o["asked"][:2]
        rig.lighten(db)
        db.close()
        json.dump(rows, open(done, "w", encoding="utf-8"), ensure_ascii=False)
    rows = json.load(open(done, encoding="utf-8"))
    for p in {o["at"] for o in rows} | {p for o in rows for p, _ in o["files"] if p}:
        folders.of(p)
    folders.save()
    return base, rows


def locomo(work):
    """LoCoMo, fetched once and checked, or None when it cannot be had."""
    p = os.path.join(work, "public", "locomo10.json")
    if not os.path.exists(p):
        os.makedirs(os.path.dirname(p), exist_ok=True)
        try:
            with urllib.request.urlopen(LOCOMO, timeout=60) as r:
                open(p, "wb").write(r.read())
        except OSError as e:
            log(f"LoCoMo could not be fetched ({e}): that set is left out")
            return None
    if rig.sha(p) != LOCOMO_SHA:
        log("the LoCoMo file is not the pinned one: that set is left out")
        return None
    return json.load(open(p, encoding="utf-8"))


def facts_of(sample):
    """[(fact, date, evidence turns)] of one conversation, in order."""
    out = []
    conv = sample["conversation"]
    for key, by in sample["observation"].items():
        n = re.search(r"session_(\d+)", key).group(1)
        date = conv.get(f"session_{n}_date_time", "")
        for who, facts in by.items():
            for text, ev in facts:
                out.append((text, date, set(ev if isinstance(ev, list) else [ev]), who))
    return out


# ---------------------------------------------------------------------------
# Asking
# ---------------------------------------------------------------------------

def row(set_, key, gold, out, **more):
    text = context(out.get("out"))
    shown, named = delivered(text)
    return dict(set=set_, q=key, gold=sorted(gold), shown=shown, named=named, tokens=tokens(text), quotes=rig.passages(text),
                failed=bool(rig.FAILED.match(text)) or out.get("gave_up", False) or out.get("code", 0) != 0, ms=out.get("ms"), **more)


def readied(place, base):
    """`base` with everything this binary works out from it already worked out, so that it is done once
    and not again before every prompt. `index` reads the notes; what was said is read, and what was seen
    is packed, by `tidy` where `index` does not do that too. A binary that has neither leaves it as it is.
    Worked out once for each ledger and place; every call gives a copy of its own to take away."""
    at = os.stat(base)
    kept = os.path.join(place.dir, f"readied-{zlib.crc32(f'{os.path.abspath(base)} {at.st_size} {at.st_mtime_ns}'.encode()):08x}.db")
    out = os.path.join(place.dir, "ready.db")
    if os.path.exists(kept):
        shutil.copy(kept, out)
        return out
    place.use(base, "ready")
    for work in ("index", "tidy"):
        subprocess.run([place.exe, work, "--db", place.db], env=place.env(), capture_output=True)
    place.close()
    rig.scratch(place.db).close()
    os.replace(place.db, kept)
    shutil.copy(kept, out)
    return out


def ask_own(place, base, rows, hands):
    """Each real prompt on the ledger as it stood the moment before it, from a session that had just
    heard the same reply, touched the same files and searched for the same things."""
    out, lock = [], threading.Lock()

    def hand(k):
        # Newest first, each hand winding its own copy further back.
        mine = rows[len(rows) * k // hands:len(rows) * (k + 1) // hands]
        p = rig.Place(place.work, place.exe, f"{os.path.basename(place.dir)}-hand{k}", place.models)
        back = os.path.join(p.dir, "back.db")
        shutil.copy(base, back)
        db = rig.scratch(back)
        try:
            for o in mine:
                rig.rewind(db, o["ts"])
                then = os.path.join(p.dir, "then.db")
                shutil.copy(back, then)
                c = rig.scratch(then)
                rig.without(c, o["session"])
                c.close()
                got = ask_one(p, then, o)
                with lock:
                    out.extend(got)
        finally:
            db.close()
            p.forget()
    with cf.ThreadPoolExecutor(hands) as ex:
        for f in [ex.submit(hand, k) for k in range(hands)]:
            f.result()
    return out


def in_time(place, ask):
    """What `ask(attempt)` gives, asked again (three times at most) when an answer came late: the
    service says it left its model out, a hook says it failed, or one that records a tool call or a
    reply took longer than it is allowed to wait and gave up on part of its work without a word.
    How often crag is late depends on the machine and is measured with speed; what it finds when it
    is not late is what is judged here. `ask` returns its answers and the runs before them."""
    for k in range(3):
        before = place.degraded()
        got, others = ask(k)
        late = (place.degraded() != before or any(rig.FAILED.match(context(r.get("out"))) or r.get("gave_up") for r in got + others)
                or any(r["ms"] > GIVES_UP_MS for r in others if "ms" in r))
        if not late:
            break
        LATE.append(place.dir)
    return got, others


def ask_one(p, ledger, o):
    p.use(ledger, "own", take=True)
    # Ages are counted from the time of the prompt, so the ranking is the same on any day. One copy
    # of a model is enough for one prompt, and four of these run side by side.
    p.d.do("env", "CRAG_REPLAY_AT", o["ts"])
    p.d.do("env", "CRAG_EMBED_WORKERS", "1")
    p.start()
    # Notes that were current again at that time have to be indexed again first, and a first
    # recall finds nothing read into memory yet.
    p.go("talk", [p.talk_line([call(2, "recall", {"query": "warming up"})])])
    settle(p, 60, 250)
    cwd = FOLDERS.of(o["at"])

    def ask(sid):
        if o["nth"]:
            p.go("run", [p.hook_line("prompt", prompt_payload(sid, cwd, NOTICE))])
        before = []
        said = [t for r, t in o["context"] if r == "assistant"]
        if said:
            before.append(p.hook_line("reply", reply_payload(sid, cwd, said[-1])))
        for q in reversed(o["asked"]):
            before.append(p.hook_line("post-tool", tool_payload(sid, cwd, "mcp__crag__recall", {"query": q}, "ok")))
        for at, path in reversed(o["files"]):
            f = f"{FOLDERS.of(at) if at else cwd}/{path}"
            before.append(p.hook_line("post-tool", tool_payload(sid, cwd, "Read", {"file_path": f}, "ok")))
        others = p.go("run", before)
        return p.go("run", [p.hook_line("prompt", prompt_payload(sid, cwd, o["prompt"]))]), others
    got, others = in_time(p, lambda k: ask(f"asked-{o['i']}-{k}"))
    told = [n for r in others for n in delivered(context(r.get("out")))[0]]
    x = row("own", f"own:{o['i']}", o["gold"], got[0])
    # A note the session was handed while it worked is in front of the agent already.
    x["shown"] = list(dict.fromkeys([n for n in told if n in o["gold"]] + x["shown"]))
    out = [x]
    if o["queries"]:
        # The agent's own first search after the prompt, through the tool.
        r = [r for r in p.go("talk", [p.talk_line([call(2, "recall", {"query": o["queries"][0], "project": o["at"]})])]) if r.get("n") == 2]
        t = reply_text(r[0]["out"]) if r else ""
        out.append(dict(set="own-tool", q=f"own-tool:{o['i']}", gold=o["gold"], shown=delivered(t)[0], named=[], tokens=tokens(t),
                        quotes=0, failed=not t, ms=None))
    p.close()
    return out


def ask_silence(place, base, rows):
    """Prompts nothing in the owner's memory is about, from the folder it knows most of."""
    place.use(base, "silence")
    place.d.do("env", "CRAG_REPLAY_AT", rows[0]["ts"])
    place.start()
    cwd = FOLDERS.of(FOLDERS.busiest)
    texts = [("offtopic", t) for t in OFFTOPIC] + [("smalltalk", t) for t in SMALLTALK]

    def ask(k):
        place.go("run", [place.hook_line("prompt", prompt_payload(f"quiet-{k}-{i}", cwd, NOTICE)) for i in range(len(texts))], 6)
        return place.go("run", [place.hook_line("prompt", prompt_payload(f"quiet-{k}-{i}", cwd, t)) for i, (_, t) in enumerate(texts)]), []
    got, _ = in_time(place, ask)
    return [row(texts[r["i"]][0], f"{texts[r['i']][0]}:{r['i']}", [], r) for r in got]


def ask_public(place, data, saved=SAVED):
    """LoCoMo and the changing facts, on a ledger this binary writes itself through `crag mcp`."""
    place.use(None, "public")
    place.start()
    out = []
    ids, whose = defaultdict(set), {}   # evidence turn -> notes; note -> conversation
    # Notes are numbered as they land, which differs a little each time: a note goes by which fact it is.
    known = {}
    convs = list(range(min(saved, len(data)))) if data else []
    talks, meaning = [], []
    for c in convs:
        facts = facts_of(data[c])
        # Two writers a conversation: the order notes land in is not what is measured.
        for half in (facts[::2], facts[1::2]):
            asks = [call(n + 2, "save", {"story": f"{t} (from the conversation of {date})", "headline": t[:200],
                                         "subject": f"{who.lower()}.fact{n}.{len(talks)}", "project": f"locomo-{c}"})
                    for n, (t, date, _, who) in enumerate(half)]
            talks.append(place.talk_line(asks))
            meaning.append([(c, ev, (c + 1) * 10_000 + 2 * n + len(talks) % 2) for n, (_, _, ev, _) in enumerate(half)])
    refused = 0
    for r in place.go("talk", talks, 6, give_up=120):
        if r.get("n", 0) >= 2:
            m = re.search(r"Saved #(\d+)", reply_text(r["out"]))
            c, ev, fact = meaning[r["i"]][r["n"] - 2]
            if m:
                known[int(m.group(1))] = fact
                whose[fact] = c
                for e in ev:
                    ids[(c, e)].add(fact)
            else:
                refused += 1
    if refused:
        log(f"  {refused} LoCoMo facts were not saved")
    log(f"  quality: {len(whose)} facts saved")
    # The changing facts: each value saved after the last, on one subject; every other one also says
    # in its refs that it replaces the note before it.
    values = []
    for k, (what, _, vals) in enumerate(CURRENT):
        last = None
        for v in vals:
            args = {"story": f"We decided on {what}: {v}. It was discussed and settled today.", "headline": f"{what[0].upper()}{what[1:]}: {v}",
                    "subject": f"fixture.{k}", "project": "fixtures"}
            if last and k % 2:
                args["refs"] = [{"note": last, "rel": "replaces"}]
            r = [x for x in place.go("talk", [place.talk_line([call(2, "save", args)])]) if x.get("n") == 2]
            m = re.search(r"Saved #(\d+)", reply_text(r[0]["out"]) if r else "")
            last = int(m.group(1)) if m else None
            if last:
                known[last] = 900_000 + len(values)
            values.append((k, known.get(last)))
    settle(place)
    log("  quality: asking")
    facts = lambda notes: [known.get(n, -n) for n in notes]

    about = []
    for c in convs:
        for i, qa in enumerate(data[c]["qa"]):
            gold = set().union(*[ids.get((c, e), set()) for e in qa.get("evidence", [])]) if qa["category"] != 5 else set()
            if gold:
                about.append(("locomo", c, i, gold, qa["question"]))
    if data:
        about += [("stranger", STRANGER, i, set(), qa["question"]) for i, qa in enumerate(data[STRANGER]["qa"][:80])]
    for k, (_, ask, _) in enumerate(CURRENT):
        mine = [n for j, n in values if j == k and n]
        about.append(("current", "fixtures", k, set(mine[-1:]), ask))
    got = {}
    # In parts, so a late answer costs its part only.
    for part in range(0, len(about), 40):
        def ask(k):
            return place.go("run", [place.hook_line("prompt", prompt_payload(
                f"{s}-{c}-{i}-{k}", FOLDERS.of(c if s == "current" else f"locomo-{c}"), text)) for s, c, i, _, text in about[part:part + 40]], 2), []
        for r in in_time(place, ask)[0]:
            got[part + r["i"]] = r | {"i": part + r["i"]}
    for r in got.values():
        s, c, i, gold, _ = about[r["i"]]
        x = row(s, f"{s}:{c}:{i}", gold, r)
        x["shown"], x["named"] = facts(x["shown"]), facts(x["named"])
        if s == "locomo":
            x["strangers"] = sum(1 for n in x["shown"] if whose.get(n) != c)
        if s == "current":
            old = {n for j, n in values if j == i} - gold
            x["stale"] = len(old & set(x["shown"]))
        out.append(x)
    lines, asks = [], [a for a in about if a[0] == "locomo"]
    for part in range(0, len(asks), 40):
        lines.append(place.talk_line([call(n + 2, "recall", {"query": a[4], "project": f"locomo-{a[1]}"})
                                      for n, a in enumerate(asks[part:part + 40])]))
    for r in place.go("talk", lines, 4):
        if r.get("n", 0) >= 2:
            _, c, i, gold, _ = asks[r["i"] * 40 + r["n"] - 2]
            t = reply_text(r["out"])
            out.append(dict(set="locomo-tool", q=f"locomo-tool:{c}:{i}", gold=sorted(gold), shown=facts(delivered(t)[0]),
                            named=[], tokens=tokens(t), quotes=0, failed=not t, ms=r["ms"]))
    return out


def turns_of(sample):
    """[(session, which turn of it, what was said, the turn's own text, its name)] of one conversation."""
    out, v, k = [], sample["conversation"], 1
    while f"session_{k}" in v:
        date = v.get(f"session_{k}_date_time", "").split(" on ")[-1]
        for n, t in enumerate(v[f"session_{k}"]):
            text = " ".join((t["text"] + (f" (shares a photo: {t['blip_caption']})" if t.get("blip_caption") else "")).split())
            out.append((k, n, f"{t['speaker']} ({date}): {text}", text, t["dia_id"]))
        k += 1
    return out


def holds(text, evidence):
    """Whether one line of `text` has at least half the words of one of the turns `evidence`."""
    words = lambda t: set(re.findall(r"[a-z0-9]{4,}", t.lower()))
    turns = [w for w in map(words, evidence) if w]
    return any(len(w & words(line)) * 2 >= len(w) for line in text.splitlines() for w in turns)


def ask_past(place, data, every=1, lived=SAVED):
    """Is what was only said found again, by the next session and by one that asks for it?"""
    place.use(None, "past")
    place.start()
    talks = [turns_of(data[c]) for c in range(lived)]
    log(f"  quality: living {sum(map(len, talks))} turns of {lived} conversations")
    # One turn of each conversation at a time, so that every session is heard in order.
    for n in range(max(map(len, talks))):
        lines = []
        for c, turns in enumerate(talks):
            if n < len(turns):
                k, i, said, _, _ = turns[n]
                moment, payload = ("reply", reply_payload) if i % 2 else ("prompt", prompt_payload)
                lines.append(place.hook_line(moment, payload(f"talk-{c}-{k}", FOLDERS.of(f"locomo-{c}"), said)))
        place.go("run", lines, len(lines))
    settle(place)
    place.close()
    rig.scratch(place.db).close()
    lived_db = os.path.join(place.dir, "lived.db")
    os.replace(place.db, lived_db)
    lived_db = readied(place, lived_db)
    asks = []
    for c, turns in enumerate(talks):
        text = {name: t for _, _, _, t, name in turns}
        for i, qa in enumerate(data[c]["qa"]):
            evidence = [text[e] for e in qa.get("evidence", []) if e in text] if qa["category"] != 5 else []
            if evidence:
                asks.append((c, i, qa["question"], evidence))
    # Questions of every conversation in each part, the same ones for every binary.
    asks.sort(key=lambda a: (a[1], a[0]))
    asks = asks[::every]
    log(f"  quality: {len(asks)} questions about what was said")
    out = []
    # A prompt is itself something said. Each part is asked on a ledger that has not heard the others.
    for part in range(0, len(asks), 20):
        some = asks[part:part + 20]
        place.use(lived_db, "past")
        place.start()

        def ask(k):
            return place.go("run", [place.hook_line("prompt", prompt_payload(f"ask-{part + n}-{k}", FOLDERS.of(f"locomo-{c}"), q))
                                    for n, (c, _, q, _) in enumerate(some)], 5), []
        for r in place.go("talk", [place.talk_line([call(n + 2, "recall", {"query": q, "project": f"locomo-{c}"})
                                                    for n, (c, _, q, _) in enumerate(some)])]):
            if r.get("n", 0) >= 2:
                c, i, _, evidence = some[r["n"] - 2]
                t = reply_text(r["out"])
                out.append(dict(set="past-tool", q=f"past-tool:{c}:{i}", gold=[1], shown=[1] if holds(t, evidence) else [], named=[],
                                tokens=tokens(t), quotes=0, failed=not t, ms=r["ms"]))
        for r in in_time(place, ask)[0]:
            c, i, _, evidence = some[r["i"]]
            x = row("past", f"past:{c}:{i}", [1], r)
            x["shown"] = [1] if holds(context(r.get("out")), evidence) else []
            out.append(x)
    return out


def ask_seen(place, ledger, n):
    """Is what a session saw still found? Eight words in a row from an old prompt or tool result."""
    db = sqlite3.connect(f"file:{rig.slash(ledger)}?mode=ro", uri=True)
    ids = [i for (i,) in db.execute("SELECT id FROM observations WHERE length(text) > 300 AND session_id IS NOT NULL ORDER BY id")]
    rng, want = random.Random(3), []
    for i in rng.sample(ids, min(len(ids), n * 3)):
        text, at = db.execute("SELECT text, seen_at FROM observations WHERE id=?", (i,)).fetchone()
        words = re.findall(r"[A-Za-z][A-Za-z0-9_-]{3,}", text)
        if len(words) >= 24 and len(want) < n:
            k = rng.randrange(8, len(words) - 8)
            local = datetime.datetime.fromisoformat(at.replace("Z", "+00:00")).astimezone().strftime("%Y-%m-%d %H:%M")
            want.append((i, " ".join(words[k:k + 8]), local))
    db.close()
    place.use(ledger, "seen")
    place.start()
    lines = [place.talk_line([call(k + 2, "recall", {"query": q}) for k, (_, q, _) in enumerate(want[p:p + 20])]) for p in range(0, len(want), 20)]
    out = []
    for r in place.go("talk", lines, 2):
        if r.get("n", 0) >= 2:
            i, _, local = want[r["i"] * 20 + r["n"] - 2]
            t = reply_text(r["out"])
            out.append(dict(set="seen", q=f"seen:{i}", gold=[i], shown=[i] if local in t else [], named=[], tokens=tokens(t), quotes=0,
                            failed=not t, ms=r["ms"]))
    return out


def settle(place, most=240, step=1000):
    """Wait until what is running stops using the processor: what was saved is ready to be found."""
    last, calm = None, 0
    for _ in range(most):
        p = place.procs()
        if p is None:
            return
        calm = calm + 1 if last is not None and p["cpu_us"] - last < 60 * step else 0
        if calm == 3:
            return
        last = p["cpu_us"]
        place.d.do("sleep", step)


FOLDERS = None
LATE = []


# What needs the owner's ledger, and what is public and can be asked on any machine.
PRIVATE, PUBLIC = ("own", "silence", "seen"), ("public", "past")


def run(place, work, ledger, folders, quick=False, sets=PRIVATE + PUBLIC):
    global FOLDERS
    FOLDERS = folders
    LATE.clear()
    base, rows = prepare(work, ledger, folders) if {"own", "silence"} & set(sets) else (None, [])
    if quick:
        rows = rows[::6]
    data = locomo(work) if {"public", "past"} & set(sets) else None
    for c in list(range(SAVED)) + [STRANGER]:
        folders.of(f"locomo-{c}")
    folders.of("fixtures")
    folders.save()
    out = []
    if rows:
        log("  quality: reading the notes")
        base = readied(place, base)
        if "own" in sets:
            log(f"  quality: {len(rows)} real prompts")
            out += ask_own(place, base, rows, int(os.environ.get("CRAG_BENCH_HANDS", HANDS)))
        if "silence" in sets:
            log("  quality: prompts nothing is about")
            out += ask_silence(place, base, rows)
    if "seen" in sets:
        log("  quality: what was seen")
        out += ask_seen(place, ledger, 40 if quick else 150)
    if "public" in sets:
        log("  quality: public questions")
        out += ask_public(place, data, 1 if quick else SAVED)
    if "past" in sets and data:
        out += ask_past(place, data, 6 if quick else 1)
    place.close()
    return sorted(out, key=lambda r: r["q"])


# ---------------------------------------------------------------------------
# Scores
# ---------------------------------------------------------------------------

def hit(r, k=None):
    return float(bool(set(r["gold"]) & set(r["shown"][:k] if k else r["shown"])))


def hit_any(r):
    return float(bool(set(r["gold"]) & set(r["shown"] + r["named"])))


def rank(r):
    """1/position of the right note among those shown with words of their own; 0 when it is not."""
    return next((1 / (i + 1) for i, n in enumerate(r["shown"]) if n in r["gold"]), 0.0)


def exact(r):
    """The current value is first and no older value stands beside it."""
    return float(bool(r["shown"]) and r["shown"][0] in r["gold"] and not r.get("stale"))


def quiet(r):
    return float(not r["tokens"])


def no_note(r):
    return float(not r["shown"] and not r["named"])


# (sets, name, score). Every score is 1 at best and 0 at worst.
MEASURES = [
    ("own+locomo", "right note among the first 3", lambda r: hit(r, 3)),
    ("own+locomo", "1/rank of the right note", rank),
    ("own", "right note among the first 3", lambda r: hit(r, 3)),
    ("own", "right note shown", hit),
    ("own", "right note shown or numbered", hit_any),
    ("own", "1/rank of the right note", rank),
    ("own-tool", "right note in the recall reply", hit),
    ("own-tool", "1/rank in the recall reply", rank),
    ("locomo", "right note among the first 3", lambda r: hit(r, 3)),
    ("locomo", "right note shown", hit),
    ("locomo", "1/rank of the right note", rank),
    ("locomo-tool", "right note in the recall reply", hit),
    ("locomo-tool", "1/rank in the recall reply", rank),
    ("seen", "an old prompt or tool result is found again", hit),
    ("past", "a prompt quotes the turn that answers it", hit),
    ("past-tool", "the recall reply has the turn that answers", hit),
    ("current", "newest value first, no older one beside it", exact),
    ("offtopic", "silent when nothing is about the prompt", quiet),
    ("smalltalk", "silent when the prompt says nothing", quiet),
    ("stranger", "no note about people it was never told of", no_note),
]
# What a change must not make worse. The rest is reported: how many notes a block shows and how often
# it speaks are choices, and are weighed against the tokens they cost. So is `past`: what was only said
# no longer comes with a prompt, which a crag before 1.1 did.
GUARDED = {("own+locomo", "right note among the first 3"), ("own+locomo", "1/rank of the right note"),
           ("own", "right note among the first 3"), ("own", "1/rank of the right note"), ("own-tool", "right note in the recall reply"),
           ("locomo", "right note among the first 3"), ("locomo", "1/rank of the right note"),
           ("locomo-tool", "right note in the recall reply"), ("current", "newest value first, no older one beside it"),
           ("seen", "an old prompt or tool result is found again"),
           ("past-tool", "the recall reply has the turn that answers"), ("offtopic", "silent when nothing is about the prompt"),
           ("stranger", "no note about people it was never told of")}
MARGIN = 0.02


# Where the words around the notes are those of real use too. In the others crag also quotes the
# questions asked a moment before, which no session would have.
TELLING = {"offtopic", "smalltalk", "own-tool", "locomo-tool", "current", "seen", "past", "past-tool"}


def mean(v):
    v = list(v)
    return sum(v) / len(v) if v else None


def summary(rows):
    by = defaultdict(list)
    for r in rows:
        by[r["set"]].append(r)
    out = {"measures": [], "sets": {}, "asked_again_because_late": len(LATE)}
    for s, name, f in MEASURES:
        rs = [r for one in s.split("+") for r in by.get(one, [])]
        if rs:
            out["measures"].append({"set": s, "name": name, "n": len(rs), "score": mean(map(f, rs))})
    for s, rs in by.items():
        shown = sum(len(r["shown"]) for r in rs)
        right = sum(len(set(r["shown"]) & set(r["gold"])) for r in rs)
        e = {"n": len(rs), "failed": sum(r["failed"] for r in rs), "speaks": mean(bool(r["tokens"]) for r in rs),
             "notes_shown": mean(len(r["shown"]) for r in rs), "notes_numbered": mean(len(r["named"]) for r in rs),
             "tokens_when_it_speaks": mean(r["tokens"] for r in rs if r["tokens"]) if s in TELLING else None}
        if shown and any(r["gold"] for r in rs):
            e["shown_that_was_right"] = right / shown
        if s == "locomo" and shown:
            e["shown_about_someone_else"] = sum(r["strangers"] for r in rs) / shown
        out["sets"][s] = e
    return out


def compare(old, new, draws=4000):
    """Each measure on the questions both runs answered: the change, its 95% interval by resampling
    questions, and what may be said of it."""
    a, b = {r["q"]: r for r in old}, {r["q"]: r for r in new}
    out = []
    for s, name, f in MEASURES:
        qs = sorted(q for q in a if q in b and a[q]["set"] in s.split("+"))
        if not qs:
            continue
        d = [f(b[q]) - f(a[q]) for q in qs]
        n, m = len(d), sum(d) / len(d)
        moved = [x for x in d if abs(x) > 1e-9]
        if moved:
            rng = random.Random(7)
            # Only the questions that changed move the mean; how many of them a draw holds is binomial.
            p, sums = len(moved) / n, []
            for _ in range(draws):
                k = min(n, max(0, round(rng.gauss(n * p, math.sqrt(n * p * (1 - p)))))) if n * p > 30 else sum(rng.random() < p for _ in range(n))
                sums.append(sum(rng.choices(moved, k=k)) / n)
            sums.sort()
            lo, hi = sums[int(draws * 0.025)], sums[int(draws * 0.975) - 1]
        else:
            lo = hi = 0.0
        verdict = "worse" if hi < 0 else "better" if lo > 0 else "no worse" if lo > -MARGIN else "cannot tell"
        out.append({"set": s, "name": name, "n": n, "old": mean(f(a[q]) for q in qs), "new": mean(f(b[q]) for q in qs), "change": m,
                    "low": lo, "high": hi, "moved": len(moved), "verdict": verdict, "guarded": (s, name) in GUARDED})
    return out


def same_answers(old, new):
    """How often two runs showed the same notes: the first one, and the whole list in order."""
    a, b = {r["q"]: r for r in old}, {r["q"]: r for r in new}
    qs = [q for q in a if q in b]
    if not qs:
        return None
    return {"n": len(qs), "same_first": mean(a[q]["shown"][:1] == b[q]["shown"][:1] for q in qs),
            "same_list": mean(a[q]["shown"] == b[q]["shown"] for q in qs)}


def passed(compared):
    g = [c for c in compared if c["guarded"]]
    if any(c["verdict"] == "worse" for c in g):
        return False
    return None if any(c["verdict"] == "cannot tell" for c in g) else True
