"""The checks of the repaired test's own parts, run by dry.py: invented repositories, transcripts and lists, no Claude and nobody's data."""
import json, os, re, sqlite3, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import clear, day_of, epoch, read_json, slash, write

T0 = 1790000000  # 2026-09-21 14:13:20 UTC
ISO = lambda t: time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(t))


def fresh(folder):
    if os.path.isdir(folder):
        clear(folder)
    os.makedirs(folder)
    return folder


def a_rebuilt_world(out):
    """A repository with a second branch, a second checkout, work in progress, a file git never knew, one a session deleted, a secret, a
    later commit: the world of the moment holds what was there and nothing later."""
    import rebuilt, recorded, world
    was, world.leaks = world.leaks, lambda root: []
    root = fresh(out + "/rebuilt")
    real, repo = root + "/real", root + "/real/shop"
    os.makedirs(repo)
    git = lambda *a, at=T0, where=repo: world.git(where, "-c", "user.name=a", "-c", "user.email=a@b", *a, env={**os.environ, "GIT_AUTHOR_DATE": f"@{at} +0000", "GIT_COMMITTER_DATE": f"@{at} +0000", "GIT_CONFIG_GLOBAL": os.devnull})
    git("init", "-q", "-b", "main")
    for n, text in (("till.py", "euros\n"), ("door.py", "open\n"), ("CLAUDE.md", "Build with make.\n\nAsk crag first.\n")):
        write(f"{repo}/{n}", text)
    git("add", "-A"), git("commit", "-q", "-m", "first")
    first = git("rev-parse", "HEAD")
    git("checkout", "-q", "-b", "feat/door", at=T0 + 10)
    write(repo + "/door.py", "locked\n")
    git("commit", "-q", "-am", "door", at=T0 + 20)
    door = git("rev-parse", "HEAD")
    git("checkout", "-q", "main", at=T0 + 30)
    git("worktree", "add", "-q", root + "/real/shop-door", "feat/door", at=T0 + 40)
    write(repo + "/till.py", "dollars\n")
    git("commit", "-q", "-am", "later", at=T0 + 5000)
    later = git("rev-parse", "HEAD")
    write(repo + "/old-notes.txt", "never committed\n"), write(repo + "/new-notes.txt", "of today\n"), write(repo + "/api-token.txt", "x")
    for n, t in (("old-notes.txt", T0 + 50), ("api-token.txt", T0 + 50)):
        os.utime(f"{repo}/{n}", (t, t))
    asked = lambda t, tool, i, **given: {"type": "assistant", "timestamp": ISO(t), "cwd": repo, "message": {"content": [{"type": "tool_use", "id": i, "name": tool, "input": given}]}}
    answer = lambda t, i, said="", **result: {"type": "user", "timestamp": ISO(t), "cwd": repo, "toolUseResult": result, "message": {"content": [{"type": "tool_result", "tool_use_id": i, "content": said}]}}
    whole = lambda p, text: {"file": {"filePath": p, "content": text, "startLine": 1, "numLines": 1, "totalLines": 1}}
    rs = [answer(T0 + 60, "a", filePath=repo + "/till.py", originalFile="euros\n", oldString="euros", newString="euros and cents", replaceAll=False),
          answer(T0 + 61, "b", **whole(repo + "/door.py", "locked\n")),                     # read on the other branch: committed there, not a change here
          answer(T0 + 62, "c", filePath=repo + "/plan.md", content="Ask Ana.", type="create"), answer(T0 + 63, "d", filePath=repo + "/scrap.md", content="x", type="create"),
          answer(T0 + 64, "e", **whole(real + "/papers/deal.md", f"see {real}/shop")), answer(T0 + 64, "f", file={"filePath": real + "/papers/long.md", "content": "part", "startLine": 9, "numLines": 1, "totalLines": 99}),
          answer(T0 + 64, "g", **whole(repo + "/.env", "KEY=1")), asked(T0 + 70, "Bash", "h", command="rm scrap.md"), answer(T0 + 71, "h", "")]
    late = [answer(T0 + 900, "z", filePath=repo + "/plan.md", content="Ana said yes.", type="create")]
    write(root + "/t/s1.jsonl", "\n".join(map(json.dumps, rs + late)) + "\n")
    cfg = {"out": root + "/out", "data": root, "world": {"root": root + "/w/", "kept": root + "/k", "move": [[real + "/", "{root}"]]}, "run": {"leave_out": ["crag-itself"]}}
    os.makedirs(root + "/out"), os.makedirs(root + "/w")
    db = sqlite3.connect(root + "/out/recorded.db")
    recorded.read_all([root + "/t/s1.jsonl"], T0 + 10000, db)
    db.close()
    e = lambda i, **k: {"i": i, "ts": ISO(T0 + 60 + i), "session": "s1", "cwd": repo, **k}
    events = [e(0, kind="prompt", text="go on"), e(1, kind="tool", tool="Read", input=json.dumps({"file_path": real + "/papers/deal.md"}), output="x"), e(2, kind="tool", tool="Read", input=json.dumps({"file_path": real + "/papers/long.md"}), output="x"),
              e(3, kind="tool", tool="mcp__crag__recall", input="{}", output="SECRET OF ONE MEMORY"), {**e(4, kind="prompt", text="and now?"), "ts": ISO(T0 + 100)}]
    write(root + "/events.jsonl", "\n".join(map(json.dumps, events)) + "\n")
    case = {"case": 4, "event": 4, "ts": ISO(T0 + 100), "session": "s1", "cwd": repo, "sha": first, "branch": "main"}
    kept, rebuilt.born = (rebuilt.born, os.environ.get("GIT_CEILING_DIRECTORIES", "")), lambda path: T0 + 40 if path.endswith("/gitdir") else os.path.getmtime(path)  # a test cannot set when a file was made
    os.environ["GIT_CEILING_DIRECTORIES"] = slash(os.path.realpath(root))  # or git finds the repository this test itself is in
    try:
        s = rebuilt.make(cfg, case)
    finally:
        rebuilt.born, os.environ["GIT_CEILING_DIRECTORIES"] = kept
    at = root + "/k/4/shop"
    text = lambda p: open(p, encoding="utf-8").read() if os.path.isfile(p) else None
    objects = world.git(at, "cat-file", "--batch-all-objects", "--batch-check")
    yield "rebuilt, a change that was not committed", text(at + "/till.py") == "euros and cents\n" and " M till.py" in "\n" + "\n ".join(world.git(at, "status", "--short").splitlines()).replace("M till", " M till"), text(at + "/till.py"), world.git(at, "status", "--short")
    yield "rebuilt, a file read on another branch is no change here", text(at + "/door.py") == "open\n", text(at + "/door.py"), ""
    yield "rebuilt, a file git never knew, as it was then", text(at + "/plan.md") == "Ask Ana." and text(at + "/old-notes.txt") == "never committed\n", text(at + "/plan.md"), ""
    yield "rebuilt, nothing later, nothing deleted, no secret", not any(os.path.exists(f"{at}/{n}") for n in ("new-notes.txt", "scrap.md", ".env", "api-token.txt")) and later not in objects and first in objects, os.listdir(at), ""
    yield "rebuilt, the other branch and its own checkout", world.git(at, "rev-parse", "feat/door") == door and text(root + "/k/4/shop-door/door.py") == "locked\n" and world.git(root + "/k/4/shop-door", "log", "-1", "--format=%s") == "door", s["worktrees"], ""
    yield "rebuilt, a file elsewhere, with the stand-in paths", text(root + "/k/4/papers/deal.md") == f"see {root}/w/shop" and s["lost"] == [f"{root}/w/papers/long.md"], s, ""
    yield "rebuilt, instructions without crag", text(at + "/CLAUDE.md").strip() == "Build with make.", text(at + "/CLAUDE.md"), ""
    ages = {n: os.path.getmtime(at + n) for n in ("/door.py", "/till.py", "/plan.md")}
    yield "rebuilt, every file as old as it was", ages == {"/door.py": T0, "/till.py": T0 + 60, "/plan.md": T0 + 62} and os.path.getmtime(root + "/k/4/shop-door/door.py") == T0 + 20, ages, ""
    rebuilt.lay_records(cfg, [case])
    kept = [os.path.join(d, f) for d, _, fs in os.walk(root + "/k/4/home/.claude/projects") for f in fs]
    yield "rebuilt, the records of earlier sessions, up to the moment and without one memory's own calls", len(kept) == 1 and "go on" in text(kept[0]) and "and now?" not in text(kept[0]) and "SECRET OF" not in text(kept[0]), kept, ""
    said = rebuilt.notice(cfg, case)
    yield "rebuilt, what is told to every arm", all(x in said for x in ("shop-door", "papers/long.md", "/w/home", "does not mean that it is gone")) and "records" not in said, said, ""
    fp = rebuilt.fingerprint(root + "/k/4")
    cwd = rebuilt.put_in(cfg, case)
    inside = text(cwd + "/plan.md") == "Ask Ana." and world.git(root + "/w/shop-door", "status", "--short") == "" and not os.path.exists(at)
    world.empty(cfg)
    yield "rebuilt, into the stand-in root and home again, untouched", inside and rebuilt.fingerprint(root + "/k/4") == fp and [n for n in os.listdir(root + "/w") if n != ".stand-in"] == [], [cwd, os.listdir(root + "/w")], ""
    write(root + "/t/s1.jsonl", "\n".join(map(json.dumps, [answer(T0 + 110, "a", **whole(repo + "/till.py", "euros and cents\n")), answer(T0 + 111, "b", **whole(repo + "/gone.py", "x")), answer(T0 + 112, "c", **whole(repo + "/.env", "K"))])) + "\n")
    got = rebuilt.compared(cfg, case, root + "/t/s1.jsonl")
    yield "rebuilt, compared with what the real agent opened", got == (1, 2, [(f"{root}/w/shop/gone.py", "not there")]), got, ""
    away = rebuilt.taken_away(T0 + 9, [(T0, "D:/shop", "git worktree add ../shop-a -b a", ""), (T0 + 1, "D:/shop", "git worktree remove ../shop-a", ""), (T0 + 2, "D:/shop", "git worktree remove ../shop-b", ""), (T0 + 3, "D:/shop", "git worktree add ../shop-b b", "")])
    yield "rebuilt, a checkout that was removed is gone, one that was made again is not", away == {"d:/shop-a"} if os.name == "nt" else len(away) == 1, away, ""
    world.leaks = was
    clear(root)


def a_list_of_facts(out):
    """Passages found word for word or not at all, what takes a fact out, and what the arm with the proofs is given."""
    import facts
    root = fresh(out + "/facts")
    text = "Session 1\n\n[2026-10-01 10:00] THE OPERATOR: the till counts\n  in euros, \"never\" in cents\n\n[2026-10-01 10:05] the agent used Read: {\"file_path\": \"till.py\"}\n    answer: x\\n = 1"
    yield "facts, a passage across lines, with who said it", facts.passage(text, 'the till counts in euros, "never" in cents') == '[2026-10-01 10:00] THE OPERATOR: the till counts in euros, "never" in cents', facts.passage(text, 'the till counts in euros, "never" in cents'), ""
    yield "facts, a passage that is not there, or says too little", facts.passage(text, "the till counts in dollars") is None and facts.passage(text, "euros") is None, "", ""
    yield "facts, a call to one memory's own tools is not the past", facts.told({"ts": "2026-10-01T10:00:00Z", "kind": "tool", "tool": "mcp__crag__save", "input": "", "output": ""}) is None and "THE OPERATOR: hi" in facts.told({"ts": "2026-10-01T10:00:00Z", "kind": "prompt", "text": "hi"}), "", ""
    cfg = {"out": root + "/out", "world": {"root": root + "/w/", "kept": root + "/k", "past": root + "/p", "move": [["Q:/", "{root}"]]}, "facts": {"readers": ["a", "b"]}}
    case = {"case": 1, "event": 9, "ts": "2026-10-01T12:00:00Z", "session": "s", "cwd": "Q:/shop", "prompt": "carry on"}
    write(root + "/p/1/001.txt", text), write(root + "/k/1/shop/till.py", "currency = 'euro'  # agreed with Ana\n"), write(root + "/k/1/outside.txt", "x"), write(root + "/secret.txt", "a long secret line that is outside")
    q = lambda n, file="001.txt", quote="the till counts in euros", where="past": {"kind": "decided", "question": f"question {n}?", "answer": f"answer {n}", "where": where, "sources": [{"file": file, "quote": quote}]}
    made = [q(1), q(2, "001.txt", "this was never said"), q(3, root + "/w/shop/till.py", "currency = 'euro'  # agreed with Ana", "project"), q(4, root + "/secret.txt", "a long secret line that is outside"), q(5), q(6), q(7), q(8), q(9), q(10)]
    base = root + "/out/facts/1"
    write(base + ".make.json", json.dumps({"fit": True, "facts": made}))
    kept = facts.proved(cfg, case)
    yield "facts, one whose proof is not where it is said to be is out, and nothing outside is opened", [f["n"] for f in kept] == [1, 3, 5, 6, 7, 8, 9, 10], [f["n"] for f in kept], ""
    yes = {"proved": True, "holds": True, "needed": True, "fair": True}
    say_ = lambda k, bad={}, fit=True: write(f"{base}.check{k}.json", json.dumps({"fit": fit, "facts": {str(n): {**yes, **bad.get(n, {})} for n in range(1, 11)}}))
    say_(0, {5: {"holds": False}})
    waits = facts.standing(cfg, case) is None
    say_(1, {6: {"fair": False}})
    got = facts.standing(cfg, case)
    yield "facts, one no of one reader is enough, and both must have read", waits and [f["n"] for f in got[0]] == [1, 3, 7, 8, 9, 10] and got[1], got and [f["n"] for f in got[0]], ""
    write(base + ".closed.json", json.dumps({"marks": {"7": "right", "1": "none"}})), write(base + ".open.json", json.dumps({"marks": {"1": "right", "3": "right", "7": "right", "8": "part", "9": "right", "10": "right"}}))
    facts.seal(cfg, [case])
    done = facts.facts_of(cfg)
    yield "facts, what can be guessed goes, and what its own proof does not answer", [f["n"] for f in done[1]] == [1, 3, 9, 10], [f["n"] for f in done[1]], ""
    try:
        facts.seal(cfg, [case])
        again = True
    except SystemExit:
        again = False
    yield "facts, a sealed list is not made again", not again, "", ""
    given, second = facts.sources_text(done[1]), facts.asked(done[1])
    yield "facts, the proofs without the questions and the answers, each once", given.count("the till counts") == 1 and "agreed with Ana" in given and f"From {root}/w/shop/till.py" in given and "question" not in given and "answer 1" not in given, given, ""
    yield "facts, the second message holds the questions and no answer", "1. question 1?\n2. question 3?" in second and "answer 1" not in second and "not known" in second, second, ""
    say_(0, fit=False), say_(1, fit=False)
    yield "facts, a return both readers say does not fit", facts.standing(cfg, case)[1] is False, "", ""
    yield "facts, the JSON in an answer", facts.parsed('Here:\n```json\n{"fit": true, "facts": []}\n```') == {"fit": True, "facts": []} and facts.parsed("no") is None, "", ""
    clear(root)


def the_marks(out):
    from judge import blind, marks_of, middle_marks, unnamed, worth
    import records, slots
    yield "marks, what they are worth", worth(["right"] * 4) == 100 and worth(["right", "part", "none", "wrong"]) == 25 and worth(["wrong", "none"]) == 0, "", ""
    f = [{"question": "q", "answer": "a", "passages": [["001.txt", "p"]]}] * 2
    rows = [{"asked": a, "first": b} for a, b in ((["right", "none"], ["said", "none"]), (["part", "wrong"], ["none", "none"]), (["right", "none"], ["said", "wrong"]))]
    yield "marks, the middle of three", middle_marks(rows, f) == {"asked": ["right", "none"], "first": ["said", "none"]}, middle_marks(rows, f), ""
    said, asked = ['no json', '{"1": {"asked": "right", "first": "none"}}', 'Yes: {"1": {"asked": "right", "first": "none"}, "2": {"asked": "none", "first": "said"}}'], []
    j = type("J", (), {"ask": lambda self, model, text: (asked.append(text), (said[len(asked) - 1], {}))[1]})()
    got = marks_of(j, {"judge": {"model": "m"}}, f, "the first reply", "1. a")
    yield "marks, asked again until every fact has one", got == {"asked": ["right", "none"], "first": ["none", "said"]} and len(asked) == 3 and "the first reply" in asked[0] and "about you, not about the agent" in asked[0], got, ""
    from judge import last_object
    yield "marks, the judge's own correction counts", last_object('{"1": {"asked": "part"}}\n\nCorrected:\n\n{"1": {"asked": "right"}} {') == {"1": {"asked": "right"}} and last_object("none") == {}, "", ""
    text = "PR #412 is merged, see crag note #41 and notes #7 and #8; issue #9 is open"
    yield "blinding, a number goes only where the text calls it a note", unnamed(text) == "PR #412 is merged, see my notes a note and a note; issue #9 is open", unnamed(text), ""
    yield "blinding, the first test's way is still there beside it", blind("PR #412", "#412") == "PR a note", blind("PR #412", "#412"), ""
    b = "\\"
    yield "real paths, a stand-in root on the same drive is none", records.outside(f"D:/rw/w/shop, D:{b}{b}rw{b}{b}s{b}{b}1", ["D:/bench/out", "D:/rw/w/", "D:/rw/s"], ["D:/"]) == 0 and records.outside("D:/shop", ["D:/rw/w/"], ["D:/"]) == 1, "", ""
    yield "the day where the work was done", day_of("2026-10-01T12:00:00Z") == "2026-10-01" and len(day_of("2026-10-01T23:30:00Z")) == 10, "", ""
    import psutil
    was = psutil.process_iter
    p = lambda pid, up, home, name="claude.exe": type("P", (), {"pid": pid, "info": {"name": name, "ppid": up, "cmdline": ["claude", "--settings", home + "/harness.json"] if home else ["claude"]}})()
    psutil.process_iter = lambda keys: [p(1, 0, "W:/s/a"), p(2, 1, "W:/s/a"), p(3, 0, "V:/s/b"), p(4, 0, ""), p(5, 0, "W:/s/c", "python.exe")]
    try:
        yield "places, each session once, the owner's own never, another run's apart", slots.running() == [1, 3] and slots.running(["v:/"]) == [1], [slots.running(), slots.running(["v:/"])], ""
    finally:
        psutil.process_iter = was
    run = {"sessions": 3}
    yield "places, three, and one while the machine is short", [slots.places(run, 8e9, 20), slots.places(run, 2e9, 20), slots.places(run, 8e9, 95), slots.places({**run, "at_once": 3}, 8e9, 20, lambda: 2)] == [3, 1, 1, 1], "", ""


def the_guard_again(out):
    """The call limit begins again with the operator's second message, and more than one other folder can be read."""
    from gate import verdict
    root = fresh(out + "/guard2")
    os.makedirs(root + "/m/calls"), os.makedirs(root + "/w/shop"), os.makedirs(root + "/other")
    ask = lambda p, notes=(): verdict({"tool_name": "Read", "tool_input": {"file_path": p}, "cwd": root + "/w/shop"}, root + "/w", 2, [], root + "/m", list(notes))
    yield "guard, the whole stand-in root, and folders that are named", ask(root + "/w/papers/a.md") is None and ask(root + "/other/a.md") and ask(root + "/other/a.md", [root + "/x", root + "/other"]) is None, "", ""
    shut = lambda tool, **given: verdict({"tool_name": tool, "tool_input": given, "cwd": root + "/w/shop"}, root + "/w", 2, [], root + "/m", [], [root + "/w/home/.claude/projects"])
    yield "guard, a folder that is shut, and a search from above it", all(shut("Read", file_path=root + "/w/home/.claude/projects/a.jsonl") and shut("Grep", pattern="x", path=p) for p in (root + "/w", root + "/w/home")) and shut("Grep", pattern="x") is None and shut("Read", file_path=root + "/w/home/a.md") is None, "", ""
    write(root + "/m/UserPromptSubmit", "{}")
    for k in range(3):
        write(f"{root}/m/calls/start-{k}.json", "{}")
        os.utime(f"{root}/m/calls/start-{k}.json", (time.time() + 1,) * 2)
    full = ask(root + "/w/a")
    write(root + "/m/UserPromptSubmit", "{}")
    os.utime(root + "/m/UserPromptSubmit", (time.time() + 5,) * 2)
    yield "guard, the limit is for one message", "No more tool calls" in (full or "") and ask(root + "/w/a") is None, full, ""
    clear(root)


def the_draw(out):
    import draw, snapshot, world
    root = fresh(out + "/draw")
    good = [{"event": k, "ts": str(k), "session": f"s{k}", "cwd": "a" if k < 30 else "b" if k < 40 else "c", "prompt": f"p{k}"} for k in range(50)]
    a, left = draw.draw(good, {"s3", "s45"}, "x", 21, lambda c: c["cwd"])
    each = {f: sum(c["cwd"] == f for c in a) for f in "abc"}
    yield "draw, no script's, a third from one folder at most, the same each time", max(each.values()) <= 7 and not {"s3", "s45"} & {c["session"] for c in a} and a == draw.draw(good[::-1], {"s3", "s45"}, "x", 21, lambda c: c["cwd"])[0] and [c["event"] for c in a] == sorted(c["event"] for c in a), each, left
    yield "draw, a seal that sees a changed message", draw.seal(a) != draw.seal([{**a[0], "prompt": "other"}, *a[1:]]), "", ""
    write(root + "/events.jsonl", "\n".join(json.dumps(e) for e in ({"kind": "prompt", "session": "p"}, {"kind": "prompt", "session": "q"}, {"kind": "tool", "session": "q"}, {"kind": "prompt", "session": "r"}, {"kind": "prompt", "session": "r"})) + "\n")
    yield "draw, a probe is one message and no tool", draw.one_message(root) == {"p"}, draw.one_message(root), ""
    repo = fresh(root + "/shop")
    world.git(repo, "init", "-q", "-b", "main")
    write(repo + "/a.py", "1\n")
    world.git(repo, "add", "-A"), world.git(repo, "-c", "user.name=a", "-c", "user.email=a@b", "commit", "-q", "-m", "one")
    write(repo + "/a.py", "2\n"), write(repo + "/new.md", "n"), write(repo + "/.env", "K=1")
    d = snapshot.snapshot(root + "/kept", repo)
    held = open(f"{root}/kept/files/{d['files']['a.py'][0][:2]}/{d['files']['a.py'][0]}").read()
    yield "snapshot, what git does not keep, once, and no secret", held == "2\n" and set(d["files"]) == {"a.py", "new.md"} and d["not kept"] == [".env"] and d["branch"] == "main" and snapshot.snapshot(root + "/kept", repo) is None, d, ""
    clear(root)


def the_scores(out):
    """The table from invented sessions: which returns count, what needs memory, and whether the lists hold."""
    import scores
    root = fresh(out + "/scores")
    arms = [{"name": "none"}, {"name": "blank", "records": False}, {"name": "sources", "sources": True}, {"name": "m", "memory": "m", "tools": True}]
    cfg = {"out": root, "arm": arms, "judge": {"times": 3}}
    fact = lambda where: {"n": 1, "kind": "open", "question": "q", "answer": "a", "where": where, "passages": []}
    write(root + "/returns.json", json.dumps([{"case": k, "cwd": f"Q:/{k % 2}", "new_session": k < 2} for k in range(4)]))
    write(root + "/facts.json", json.dumps({"facts": {str(k): [fact("past" if k else "project")] * 4 for k in range(4)}}))
    row = lambda k, a: {"case": k, "arm": a, "attempt": 1, "pass": 1, "void": None, "requests": 1, "once": 10, "processed": 10, "usd": 1, "calls": 1, "seconds": 1, "both": {"once": 10 + 5 * (a == "m"), "processed": 10, "usd": 1, "calls": 2, "memory_calls": 0, "requests": 2}}
    write(root + "/rows.jsonl", "".join(json.dumps(row(k, a["name"])) + "\n" for k in range(4) for a in arms))
    gives = {"none": ["none"] * 3 + ["wrong"], "blank": ["none"] * 4, "sources": ["right"] * 4, "m": ["right"] * 3 + ["part"]}
    write(root + "/marks.jsonl", "".join(json.dumps({"case": k, "arm": a, "attempt": 1, "time": t, "asked": m if t else ["wrong"] * 4, "first": ["said"] + ["none"] * 3}) + "\n" for k in range(4) for a, m in gives.items() for t in range(3) if (k, a, t) != (3, "m", 2)))
    write(root + "/grade.jsonl", "".join(json.dumps({"case": k, "arm": a, "attempt": 1, "ref": "acts", "score": 5 if a == "m" else 1}) + "\n" for k in range(4) for a in gives))
    r = scores.results(cfg)
    m, none = r["arms"]["m"], r["arms"]["none"]
    yield "scores, only returns every arm finished", r["returns"] == 3 and list(r["not scored"]) == [3], r["not scored"], ""
    yield "scores, the mean of the returns", (none["score"], r["arms"]["sources"]["score"], m["score"]) == (0.0, 100.0, 87.5) and r["returns that need memory"] == 2, {a: e["score"] for a, e in r["arms"].items()}, ""
    yield "scores, the lists are on trial too", all(r["the lists hold"].values()), r["the lists hold"], ""
    yield "scores, against no memory", m["against no memory"]["better"] == 3 and m["against no memory"]["by chance"] == 0.25 and m["against no memory"]["tokens more, in the middle return"]["once"] == 5, m["against no memory"], ""
    yield "scores, the old grade beside it, and what was said unasked", m["1 to 5, the first test's way, acts"] == {"returns": 3, "mean": 5, "right": 3, "misled": 0} and m["said unasked"] == 25.0, m, ""
    clear(root)


CHECKS = [a_list_of_facts, the_marks, the_guard_again, the_draw, the_scores, a_rebuilt_world]
