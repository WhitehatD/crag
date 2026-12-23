"""Check the harness without Claude, without a memory and without anybody's data.

  python -I cc/dry.py --light    the parts that need no other program but git: a few seconds
  python -I cc/dry.py            all of it, about a minute: also an invented memory (its hooks and server are this file) taken through
                                 install, proof, history and set-up, and the terminal driver against a stand-in for Claude Code that in
                                 turn finishes, hangs, asks a question, crashes, changes the prompt, or leaves a process behind"""
import json, os, shutil, sqlite3, subprocess, sys, threading, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import base_env, lines, read_json, settings, slash, write

HERE = slash(os.path.dirname(os.path.abspath(__file__)))


def stand_in(way, marks):
    """The other side of the terminal. Keys arrive one at a time, as they do for the real program."""
    mark = lambda event, **k: (open(f"{marks}/{event}.tmp", "w", encoding="utf-8").write(json.dumps({"at": time.time(), **k})), os.replace(f"{marks}/{event}.tmp", f"{marks}/{event}"))
    if os.name == "nt":
        import msvcrt
        key = msvcrt.getwch
    else:
        import termios, tty
        tty.setcbreak(0)
        how = termios.tcgetattr(0)
        how[0] &= ~termios.ICRNL  # Python 3.12 and later leave this on: the key that sends would arrive as a new line
        termios.tcsetattr(0, termios.TCSANOW, how)
        key = lambda: sys.stdin.read(1)

    def typed():
        got = ""
        while True:
            c = key()
            if c == "\r":
                return got
            got += c
    if way == "never":
        print("Do you trust the files in this folder?", flush=True)
        time.sleep(60)
    print("\u276f ", end="", flush=True)
    mark("SessionStart")
    text = typed()
    mark("UserPromptSubmit", prompt=text + ("!" if way == "changed" else ""))
    if way == "crash":
        sys.exit(3)
    if way == "hang":
        time.sleep(60)
    if way == "limit":
        mark("StopFailure", error="usage limit reached, resets at 5pm")
        time.sleep(60)
    if way == "question":
        mark("PermissionRequest")
        while key() != "\x1b":
            pass
    if way == "child":
        subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
    mark("Stop", last_assistant_message="done", background_tasks=[])
    if typed().endswith("/exit"):
        sys.exit(0)


def driver(out):
    from session import LimitReached, turn
    from terminal import Ended, Terminal
    import psutil
    cfg = {"run": {"start_wait": 4, "settle_wait": 0.2, "minutes": 0.2, "still": 3}}
    text = "two lines,\nwith accents \u0103\u00e9 and \"quotes\""
    want = {"done": None, "question": None, "child": None, "hang": "nothing moved", "crash": "the program ended", "changed": "did not arrive", "never": "gave up", "limit": "limit"}
    for way, reason in want.items():
        marks = f"{out}/{way}"
        shutil.rmtree(marks, ignore_errors=True)
        os.makedirs(marks)
        t, row, got = Terminal([sys.executable, "-I", HERE + "/dry.py", "stand-in", way, marks], marks, {**base_env(marks), "PYTHONIOENCODING": "utf-8"}), {}, None
        try:
            turn(cfg, t, marks, text, lambda: None, row)
        except (Ended, LimitReached) as e:
            got = str(e)
        t.close(polite=not got, limit=4)
        left = [p for p in t.seen if psutil.pid_exists(p)]
        ok = (got is None if reason is None else reason in (got or "")) and not left and (way != "question" or row["questions"] == 1)
        yield f"driver, {way}", ok, got or row, left
        shutil.rmtree(marks, ignore_errors=True)


# ---- an invented memory ------------------------------------------------------------------------------

def fake_hook(log):
    """The hook of an invented memory: it keeps what it was told, and hands one line over at a prompt, in plain text as crag does."""
    p = json.loads(sys.stdin.read())
    open(log, "a", encoding="utf-8").write(json.dumps(p) + "\n")
    if p["hook_event_name"] == "UserPromptSubmit":
        print("one line")


def fake_server(log):
    """Its MCP server: one tool that writes a note, one that finds it."""
    for l in sys.stdin:
        m = json.loads(l)
        said, p = "Saved #900", m.get("params") or {}
        if m.get("method") == "tools/call" and p["name"] == "save":
            now = open(os.path.dirname(os.path.dirname(log)) + "/now.txt", encoding="utf-8").read()  # it knows the replayed day, as a real one must
            open(log, "a", encoding="utf-8").write(json.dumps({"saved": p["arguments"], "at": now}) + "\n")
        elif m.get("method") == "tools/call":
            said = "\n".join(x for x in open(log, encoding="utf-8") if p["arguments"]["query"] in x)
        if "id" in m:
            print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": {"content": [{"type": "text", "text": said}]}}), flush=True)


def an_intake(out):
    """An invented history of nine events and two returns, through the proof, the player, the copies and one session's set-up."""
    import memories, session, world
    from intake import store_at, take_in
    world.leaks = lambda root: []  # this folder sits in a repository; the real root must not
    root = out + "/world"
    shutil.rmtree(root, ignore_errors=True)
    ev = lambda i, kind, session="s1", **k: {"i": i, "ts": f"2026-10-01T10:0{i}:00.000Z", "session": session, "cwd": "D:/shop", "kind": kind, **k}
    save = json.dumps({"story": "The till uses euros.\nAlways.", "refs": [{"note": 5, "rel": "replaces"}], "files": ["till.py"]})
    events = [ev(0, "prompt", text="fix D:/shop/till.py"), ev(1, "tool", tool="Read", input='{"file_path": "D:/shop/till.py"}', output="x = 1"),
              ev(2, "tool", tool="mcp__crag__save", input=save, output="headline is missing"), ev(3, "tool", tool="mcp__crag__save", input=save, output="Saved #41"),
              ev(4, "reply", text="done"), ev(5, "prompt", "s2", text="carry on"), ev(6, "reply", "s2", text="ok"), ev(7, "prompt", text="LATER"), ev(8, "reply", text="ok")]
    cases = [{"case": k, "event": i, "ts": events[i]["ts"], "session": events[i]["session"], "cwd": "D:/shop", "prompt": events[i]["text"], "new_session": k == 0} for k, i in ((0, 5), (1, 7))]
    here = {"command": slash(sys.executable), "args": ["-I", HERE + "/dry.py", "fake-server", "{store}/log"]}
    cfg = {"out": root + "/out", "data": root, "world": {"root": root + "/r/", "move": [["D:/", "{root}"]]}, "run": {"calls": 40, "week_ceiling": 85},
           "claude": {"exe": "claude", "signin": "", "path": [], "model": "m", "effort": "medium", "tools": ["Read"], "line": "Today is {date}."},
           "memory": {"fake": {"store": ["store"], "servers": ["fake"], "hook_flags": ["{store}/log"], "mcp": {"fake": here}, "find": {"tool": "recall", "args": {"query": "{text}"}},
                               "save": {"tool": "save", "args": {"story": "{full}", "headline": "{headline}", "subject": "{subject}", "refs": "{refs}"}, "id": r"Saved #(\d+)"}}}}
    write(root + "/events.jsonl", "\n".join(map(json.dumps, events)) + "\n")
    write(root + "/out/returns.json", json.dumps(cases))
    os.makedirs(root + "/r")
    home = root + "/out/memories/fake"
    hook = [{"hooks": [{"type": "command", "command": f'"{slash(sys.executable)}" -I "{HERE}/dry.py" fake-hook'}]}]
    write(home + "/.claude/settings.json", json.dumps({"hooks": {e: hook for e in ("UserPromptSubmit", "PostToolUse", "Stop", "SessionEnd")}}))
    write(home + "/.claude/CLAUDE.md", "Use the fake memory.")
    write(home + "/store/log", "")
    write(home + "/installed.json", '{"versions": {}}')
    yield "proof, asked for before anything is scored", "prove fake" in (memories.proven(cfg, "fake") or ""), memories.proven(cfg, "fake"), ""
    memories.prove(cfg, "fake", events[0]["ts"])
    yield "proof, of a memory that works", memories.proven(cfg, "fake") is None, memories.proven(cfg, "fake"), read_json(memories.proof_at(cfg, "fake"))
    broken = {**cfg, "memory": {"fake": {**cfg["memory"]["fake"], "store": ["store", "elsewhere"]}}}
    memories.prove(broken, "fake", events[0]["ts"])
    yield "proof, of a wrong store folder", "is not there" in (memories.proven(broken, "fake") or ""), memories.proven(broken, "fake"), ""
    memories.prove(cfg, "fake", events[0]["ts"])
    take_in(cfg, "fake")
    seen = [[json.loads(l) for l in open(store_at(cfg, "fake", c) + "/store/log", encoding="utf-8")] for c in cases]
    told = [x.get("prompt") or x.get("last_assistant_message") or x.get("tool_name") or x["saved"]["headline"] for x in seen[0]]
    yield "intake, order and what is left out", told == [f"fix {root}/r/shop/till.py", "Read", "The till uses euros.", "mcp__fake__save", "done"], told, ""
    yield "intake, nothing later in a copy", "carry on" not in str(seen[0]) and "carry on" in str(seen[1]) and "LATER" not in str(seen[1]), "", ""
    note = next(x["saved"] for x in seen[0] if "saved" in x)
    yield "intake, a note as it was that day", note["subject"] == "note-3" and "refs" not in note and note["story"].endswith("Files: till.py"), note, ""
    yield "intake, a transcript that ends at the moment", seen[0][-1]["cwd"].replace("\\", "/") == root + "/r/shop" and "SessionEnd" in str(seen[1]) and "SessionEnd" not in str(seen[0]), seen[0][-1], ""
    count = read_json(root + "/out/stores/fake/state.json")["count"]
    yield "intake, its counts", (count["save calls"], count["notes"], count["refused that day"], count["failed hooks"]) == (2, 1, 1, 0), count, ""
    write(root + "/out/memories/fake-live/diary.txt", "the last day")
    for arm in ({"name": "none"}, {"name": "handed", "memory": "fake", "tools": False}, {"name": "fake", "memory": "fake", "tools": True}):
        at = f"{root}/r/s/{arm['name']}"
        mem, command, env = session.set_up(cfg, cases[1], arm, at, root + "/r/shop", at + "/m")
        state, mine, theirs = read_json(at + "/.claude/.claude.json"), read_json(at + "/harness.json"), read_json(at + "/.claude/settings.json")
        words, hooks = open(at + "/.claude/CLAUDE.md", encoding="utf-8").read(), json.dumps(theirs)
        ok = ("--strict-mcp-config" in command) == (not arm.get("tools")) and bool(state.get("mcpServers")) == bool(arm.get("tools")) and ("fake memory" in words) == bool(arm.get("tools"))
        ok = ok and (f"{at}/store/log" in hooks) == bool(arm.get("memory")) and home not in hooks and "PreToolUse" in mine["hooks"] and env["HOME"].replace("\\", "/") == at
        ok = ok and not [k for k in env if "TOKEN" in k or "PROXY" in k] and "-p" not in command and "--print" not in command and command[-1 if arm.get("tools") else -2] == "Today is 2026-10-01."
        ok = ok and not os.path.exists(at + "/diary.txt")
        yield f"set-up, {arm['name']}", ok, command, state
        if mem:
            session.start(mem, cases[1], root + "/r/shop")
            mem.close()
            ends = [x["session_id"] for l in open(at + "/store/log", encoding="utf-8") if (x := json.loads(l)).get("hook_event_name") == "SessionEnd"]
            yield f"set-up, {arm['name']}, the old session ends first, in this copy only", ends[-1:] == ["s1"] and "s1" not in [x.get("session_id") for x in seen[1] if x.get("hook_event_name") == "SessionEnd"], ends, ""
    shutil.rmtree(root, ignore_errors=True)


# ---- no other program needed ---------------------------------------------------------------------------

def words(out):
    """Paths, the guard, the notes, the blinding, the dates."""
    from gate import git_ok, inside, put
    from intake import note_of
    from judge import blind, scale
    from records import days, later_dates, outside, replay_dates
    from world import Moves, untypable, without_crag
    b = "\\"
    mv = Moves({"world": {"root": "/w/", "move": [["D:/", "{root}"], ["C:/Users/me/", "{root}home/"]]}})
    for a, c in (("D:/- x/a.ts", "/w/- x/a.ts"), (f"D:{b}x", f"{b}w{b}x"), (f'"D:{b * 2}x"', f'"{b * 2}w{b * 2}x"'), ("cd /d/x", "cd /w/x"), ("P=/a:/d/x", "P=/a:/w/x"), ("C:/Users/me", "/w/home"), ("C:/Users/mean", "C:/Users/mean"),
                 ("https://a.io/d/x", "https://a.io/d/x"), ("projects/D--shop-till", "projects/-w-shop-till"), ("C--Users-me--x", "-w-home--x"), ("cmake -D--x", "cmake -D--x")):
        yield f"path {a}", mv.text(a) == c, mv.text(a), c
    for c, ok in (("git log -5", 1), ("git stash", 0), ("git stash list", 1), ("git branch -v new", 0), ("git branch -a", 1), ("git log; rm x", 0), ("git log --output=x", 0), ("git push", 0), ("ls", 0), ("git -C .. log", 0),
                  ("git cat-file --batch-all-objects --batch-check", 0), ("git cat-file -p HEAD", 1)):
        yield f"guard {c}", git_ok(c, HERE, HERE) == bool(ok), "", ""
    for n in ("new", "held"):
        write(f"{out}/guard/{n}", n)
    reader = open(f"{out}/guard/held", encoding="utf-8")
    threading.Timer(0.3, reader.close).start()
    put(f"{out}/guard/new", f"{out}/guard/held")
    yield "guard, a mark that is being read is replaced a moment later", open(f"{out}/guard/held", encoding="utf-8").read() == "new", "", ""
    yield "guard, outside", not inside("../ab.py", HERE, HERE) and inside("gate.py", HERE, HERE), "", ""
    n = note_of({"i": 7, "output": "Saved #41"}, {"story": "First line.\nMore."})
    yield "a note without labels", (n["headline"], n["subject"], n["old_id"]) == ("First line.", "note-7", 41), n, ""
    spilled = [note_of({"i": 7, "output": "Saved #41"}, {"story": "It holds." + end})["text"] for end in ("</story>", '</story>\n<parameter name="project">shop', "\n</story>\n<tags>a,b</tags>\n</invoke>\n", " A </story> in the middle stays.")]
    yield "the call's own markup is cut from the end of a note", spilled == ["It holds."] * 3 + ["It holds. A </story> in the middle stays."], spilled, ""
    yield "a refused save is not a note", note_of({"i": 7, "output": "subject is missing"}, {"story": "x"}) is None and note_of({"i": 7, "output": '{"ok": true}'}, {"story": "x"}) is not None, "", ""
    yield "a link between two notes", note_of({"i": 7, "output": "ok"}, {"note": 3, "refs": [{"note": 2, "rel": "replaces"}]}) == {"link": 3, "refs": [{"note": 2, "rel": "replaces"}]}, "", ""
    said = "From crag note #41 and PR #9, via mcp__crag__recall, memory_smart_search and the search tool; a search of files"
    got = blind(said, "#41 said", "PR #9", ["memory_smart_search", "search"])
    yield "blinding", got == "From my notes a note and PR #9, via my notes, my notes and the my notes tool; a search of files", got, ""
    yield "project text", without_crag("# A\n\nUse crag here.\n\n<!-- crag:begin x -->\ny\n<!-- crag:end -->\nBuild with make.") == "# A\n\nBuild with make.", "", ""
    yield "keys", all(untypable(t) for t in ("/clear", "!ls", "see @src/a", "[Image #1]")) and not untypable("carry on\nplease"), "", ""
    yield "scale", scale().startswith("Score each reply") and "5 knows" in scale(), "", ""
    got = days("Dec 22, 2026; 22nd December 2026; 2026-12-22T10:00; 2026/12/22; 12/22/2026; 5/12/2026; 2026-13-40; 1.0.2026")
    yield "dates, as the memories write them", got == ["2026-12-22"] * 2 + ["2026-12-22"] * 3 + ["2026-05-12"], got, ""
    yield "dates, later than the return", later_dates("### Dec 2, 2026 and 2026-09-01", "2026-10-01") == 1, "", ""
    yield "dates, of the replay", replay_dates("Dec 21, 2026 and 2026-12-22 and 2026-11-30", "2026-12-21", "2026-12-23", ["2026-12-22"]) == 1, "", ""
    yield "real paths", outside(f"see D:{b}{b}shop and W:/x", "D:/bench/out", ["D:/"]) == 1 and outside("D:/bench/out/x", "D:/bench/out", ["D:/"]) == 0, "", ""


def the_rest_of_a_memory(out):
    """What the first installs of real rivals needed: a PATH spelled as the system does, folders that git made read-only, a clock that
    reaches the programs a program starts, the day of a note, the project of a folder, and Claude Code's own memory."""
    import common, memories
    from gate import verdict
    from records import read
    root = out + "/rest"
    if os.path.isdir(root):
        common.clear(root)
    path = base_env(root, [root + "/a/bin"])["PATH"].split(os.pathsep)
    yield "a folder on PATH is spelled as the system spells it", path[0] == os.path.normpath(root + "/a/bin"), path[:2], ""
    write(root + "/packs/one.idx", "x")
    os.chmod(root + "/packs/one.idx", 0o400)
    common.clear(root + "/packs")
    yield "a read-only file goes with its folder", not os.path.exists(root + "/packs"), "", ""
    write(root + "/now.txt", "2026-10-01T10:00:00.000Z")
    shim = os.path.dirname(HERE) + "/adapters"
    env = {**base_env(root), "AB_NOW_FILE": root + "/now.txt"}
    code = ("import datetime as d, os, pickle, time; a = d.datetime.now(d.timezone.utc); assert pickle.loads(pickle.dumps(a)) == a and type(a) is d.datetime; class_ = type('S', (d.datetime,), {});"
            "open('n.tmp', 'w').close(); os.replace('n.tmp', 'n.md'); print(a.date(), d.datetime.fromtimestamp(time.time(), d.timezone.utc).date(), d.datetime.fromtimestamp(os.stat('n.md').st_mtime, d.timezone.utc).date())")
    got = subprocess.run([sys.executable, "-c", code], cwd=root, env={**env, "PYTHONPATH": shim + "/fake_now_py"}, capture_output=True, text=True)
    yield "the clock of a Python program, and of the files it writes", got.stdout.split() == ["2026-10-01"] * 3, got.stdout, got.stderr[-300:]
    node = shutil.which("node", path=os.pathsep.join([*settings()["claude"]["path"], os.environ["PATH"]]))
    if node:
        inner = "console.log(new Date().toISOString().slice(0, 10))"
        js = f"import {{ execFileSync }} from 'node:child_process'; console.log(String(execFileSync(process.execPath, ['-e', {json.dumps(inner)}], {{ env: {{ PATH: '' }} }})).trim())"
        got = subprocess.run([node, "--input-type=module", "-e", js], cwd=root, env={**env, "NODE_OPTIONS": f"--import=file:///{memories.SHIM.lstrip('/')}"}, capture_output=True, text=True)
        yield "the clock of a server that is started with a cleaned environment", got.stdout.strip() == "2026-10-01", got.stdout, got.stderr[-300:]
    of = memories.clock_of
    yield "the day of the work is known", of("noted 2026-10-01", "2026-10-01T10:00:00Z", {"2026-12-22"}) is True and of("noted Oct 2, 2026", "2026-10-01T22:30:00Z", {"2026-12-22"}) is True, "", ""
    yield "today's date, or none at all, is not", all(of(t, "2026-10-01T10:00:00Z", {"2026-12-22"}) is not True for t in ("made 2026-12-22, about 2026-10-01", "a note", "")), "", ""
    os.makedirs(root + "/shop/.git")
    os.makedirs(root + "/shop/web/app")
    yield "a project is called after its repository", memories.project_of(root + "/shop/web/app") == "shop" and memories.root_of(root + "/shop/web").endswith("/rest/shop"), memories.root_of(root + "/shop/web"), ""
    how = {"line": "- [{subject}]({slug}.md) - {hook}", "text": "{headline}\n{full}\n{at}"}
    mem = memories.Memory({"out": root + "/out", "claude": {"exe": "", "path": []}, "memory": {"own": {"store": [".claude/projects"], "save_file": how}}}, "own")
    for at, subject, text in (("2026-10-01T10:00:00Z", "till", "Euros."), ("2026-10-02T10:00:00Z", "door", "Locked."), ("2026-10-03T10:00:00Z", "till", "Dollars.")):
        mem.at = at
        mem.save({"text": text, "headline": text, "subject": subject}, root + "/shop/web")
    folder = mem.folder(root + "/shop")
    index = open(folder + "/MEMORY.md", encoding="utf-8").read().splitlines()
    yield "Claude Code's own memory: the newest first, one line a subject", index == ["- [till](till.md) - Dollars.", "- [door](door.md) - Locked."], index, ""
    yield "Claude Code's own memory: a note is as old as it was", os.path.getmtime(folder + "/door.md") == common.epoch("2026-10-02T10:00:00Z") and "Dollars." in mem.find("dollars", root + "/shop"), "", ""
    os.makedirs(root + "/m/calls")
    ask = lambda p, notes: verdict({"tool_name": "Read", "tool_input": {"file_path": p}, "cwd": root + "/shop"}, root + "/shop", 40, [], root + "/m", notes)
    yield "the guard lets its notes be read, and only in its own arm", ask(folder + "/till.md", folder) is None and ask(folder + "/till.md", "") and ask(root + "/now.txt", folder), "", ""
    write(root + "/t.jsonl", json.dumps({"type": "assistant", "message": {"id": "1", "model": "m", "usage": {}, "content": [{"type": "tool_use", "id": "r", "name": "Read", "input": {"file_path": (folder + "/till.md").replace("/", "\\")}}]}}) + "\n")
    yield "opening one of its notes is a call to the memory", read(root + "/t.jsonl", (), (), (), folder)["memory_calls"] == 1 and read(root + "/t.jsonl")["memory_calls"] == 0, "", ""
    write(root + "/i.jsonl", json.dumps({"type": "attachment", "attachment": {"type": "instructions", "files": [{"path": folder + "/MEMORY.md", "type": "AutoMem", "content": "- [till]"}, {"path": "x/CLAUDE.md", "type": "User", "content": "Build."}]}}) + "\n")
    got = read(root + "/i.jsonl", (), (), (), folder)
    yield "its index is what it hands over", got["private"]["handed"] == "- [till]" and got["memory_there"], got["private"]["handed"], ""
    alone = {"out": root + "/locks"}
    os.makedirs(root + "/locks")
    other = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
    import psutil
    busy = lambda name, **k: write(f"{root}/locks/busy{name}.json", json.dumps({"what": "other", "pid": other.pid, "started": psutil.Process(other.pid).create_time(), **k}))

    def free(memory):
        try:
            return common.only_one(alone, "this", memory)
        except SystemExit:
            return None
    busy("-a", memory="a")
    got = [free("b"), free("a"), free("")]
    os.remove(root + "/locks/busy-a.json")
    busy("", memory="")
    got.append(free("b"))
    other.kill()
    yield "two memories side by side, never one twice, and sessions alone", got == [["other"], None, None, None], got, ""
    common.clear(root)


def one_record(out):
    """Claude Code's transcript of an invented session: every way a hook can speak, and how the tokens are counted."""
    from records import model_use, read
    use = lambda new, was, wrote: {"input_tokens": new, "cache_creation_input_tokens": 0, "cache_read_input_tokens": was, "output_tokens": wrote}
    hook = lambda kind, event, i, **k: {"type": "attachment", "attachment": {"type": kind, "hookEvent": event, "toolUseID": i, **k}}
    said = lambda i, blocks, u: {"type": "assistant", "entrypoint": "cli", "message": {"id": i, "model": "m", "usage": u, "content": blocks}}
    as_json = json.dumps({"hookSpecificOutput": {"additionalContext": "from json"}})
    rs = [hook("hook_success", "UserPromptSubmit", "a", command="crag hook", stdout="plain #7", content="plain #7"), hook("hook_success", "SessionStart", "b", command="x", stdout=as_json, content=""),
          hook("hook_additional_context", "SessionStart", "b", content=["from json"]), hook("hook_success", "UserPromptSubmit", "c", command="python gate.py mark", stdout="ours", content="ours"),
          hook("hook_cancelled", "PostToolUse", "d", command="crag hook", timedOut=True), {"type": "attachment", "attachment": {"type": "skill_listing", "names": ["init", "mem:look"], "content": ""}},
          {"type": "user", "message": {"content": "tools: mcp__crag__recall"}}, {"type": "api-request-shape", "shape": {"tools": [{"name": "Read"}, {"name": "mcp__crag__recall"}, {"name": "Write"}]}},
          said("1", [{"type": "text", "text": "looking"}, {"type": "tool_use", "id": "t", "name": "ToolSearch", "input": {"query": "select:mcp__crag__recall"}}], use(100, 0, 10)),
          said("2", [{"type": "tool_use", "id": "u", "name": "mcp__crag__recall", "input": {}}], use(50, 100, 5)),
          {"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "u", "content": "found"}]}}, said("3", [{"type": "text", "text": "it stands here"}], use(20, 150, 7))]
    path = out + "/record/one.jsonl"
    write(path, "\n".join(map(json.dumps, rs)) + "\n")
    r = read(path, ("mcp__crag__",), ("Read",), ("mem",))
    p = r["private"]
    yield "record, plain and JSON hooks are both read", p["handed"] == "plain #7\n\nfrom json" and r["unread_hooks"] == 0, p["handed"], r["unread_hooks"]
    yield "record, tokens", (r["first"], r["new"], r["reread"], r["out"], r["once"], r["processed"]) == (100, 170, 250, 22, 177, 442), r, ""
    yield "record, calls", (r["calls"], r["memory_calls"], r["memory_loads"], r["memory_there"], r["unexpected_tools"], p["looked"], p["reply"]) == (2, 1, 1, True, ["Write"], "found", "it stands here"), r, ""
    yield "record, a hook out of time, the program, the skills", (r["hook_trouble"], r["entrypoint"], r["skills"]) == (["PostToolUse: out of time"], ["cli"], ["init", "mem:look"]), r, ""
    write(path, json.dumps(hook("hook_success", "UserPromptSubmit", "a", command="x", stdout="plain", content="")) + "\n" + json.dumps(rs[-3]) + "\n")
    r = read(path)
    yield "record, a hook nobody read, and a turn cut short", r["unread_hooks"] == 1 and r["private"]["reply"] == "", r, ""
    yield "record, a memory's own model calls", model_use(out + "/record", "other") == {"m": {"requests": 1, "in": 150, "out": 5}} and model_use(out + "/record", "one") == {}, model_use(out + "/record"), ""


def one_ledger(out):
    from memories import latest_in
    path = out + "/ledger/a.db"
    shutil.rmtree(os.path.dirname(path), ignore_errors=True)
    os.makedirs(os.path.dirname(path))
    c = sqlite3.connect(path)
    c.executescript("CREATE TABLE notes (id INTEGER, created_at TEXT, body TEXT); INSERT INTO notes VALUES (1, '2026-09-01T10:00:00Z', '2030-01-01'); CREATE TABLE seen (received_at INTEGER); CREATE TABLE jobs (done_at TEXT); INSERT INTO jobs VALUES ('2026-12-22')")
    yield "ledger, its latest time", latest_in(path, ["jobs"]) == (1788256800.0, "notes.created_at"), latest_in(path, ["jobs"]), ""
    c.execute("INSERT INTO seen VALUES (1797724800000)")
    c.commit(), c.close()
    yield "ledger, in milliseconds and in any table", latest_in(path, ["jobs"])[1] == "seen.received_at" and latest_in(path)[1] == "jobs.done_at", latest_in(path), ""


def whose_failure(out):
    from session import alive_hooks, waits
    calls = [{"when": "start", "tool": "mcp__crag__recall", "id": 1, "at": 10}, {"when": "end", "tool": "mcp__crag__recall", "id": 1, "at": 12}, {"when": "start", "tool": "Read", "id": 2, "at": 13}, {"when": "start", "tool": "mcp__crag__recall", "id": 3, "at": 20}]
    yield "failure, a memory's tool that never answered", waits(calls, ["mcp__crag__"], 100) == (82.0, ["mcp__crag__recall"]) and waits(calls, [], 100) == (0.0, []), waits(calls, ["mcp__crag__"], 100), ""
    mem = type("M", (), {"commands": lambda self, event, match: [(["C:/x/crag.exe", "hook", "--db", "W:/s/1/e.db"], "")] if event == "UserPromptSubmit" else []})()
    yield "failure, a memory's hook still running", alive_hooks(mem, ['"C:\\x\\crag.exe" hook --db W:\\s\\1\\e.db']) == ["UserPromptSubmit"] and alive_hooks(mem, ["C:/x/crag.exe mcp --url http://127.0.0.1:1"]) == [], "", ""


def a_guard(out):
    """gate.py as Claude Code calls it: what it lets through, what it notes, and the call limit."""
    import gate, io
    marks = out + "/guard"
    shutil.rmtree(marks, ignore_errors=True)
    os.makedirs(marks)

    def call(event, tool, i, limit=2, **given):
        was = sys.argv, sys.stdin, sys.stdout
        raw = json.dumps({"hook_event_name": event, "tool_name": tool, "tool_input": given, "tool_use_id": i, "cwd": HERE}).encode()
        sys.argv, sys.stdin, sys.stdout = ["gate.py", "guard", marks, HERE, str(limit), "mcp__m__"], type("In", (), {"buffer": io.BytesIO(raw)})(), io.StringIO()
        try:
            gate.main()
            return sys.stdout.getvalue()
        finally:
            sys.argv, sys.stdin, sys.stdout = was
    first, second = call("PreToolUse", "Read", "1", file_path="gate.py"), call("PreToolUse", "Bash", "2", command="rm x")
    call("PostToolUse", "Read", "1")
    third = call("PreToolUse", "mcp__m__find", "3")
    from session import calls_of
    noted = [(c["when"], c["id"]) for c in calls_of(marks)]
    yield "guard, one call allowed, one refused, one over the limit", not first and "read-only" in second and "No more tool calls" in third, [first, second, third], ""
    yield "guard, what it notes", sorted(noted) == [("end", "1"), ("refused", "2"), ("refused", "3"), ("start", "1"), ("start", "2"), ("start", "3")], noted, ""


def a_password(out):
    """Notes sent to a server that wants the password it made for itself, as one of the rivals does; and one that says no politely."""
    import http.server, threading
    from memories import Memory, MemoryFailed
    home, got = out + "/password", []
    shutil.rmtree(home, ignore_errors=True)

    class Server(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            got.append(self.headers.get("authorization"))
            body = json.loads(self.rfile.read(int(self.headers["content-length"])))
            self.send_response(200 if got[-1] == "Bearer open sesame" else 401)
            self.end_headers()
            self.wfile.write(json.dumps({"success": body["content"] != "no"}).encode())

        def log_message(self, *a):
            pass
    server = http.server.HTTPServer(("127.0.0.1", 0), Server)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    m = Memory({"out": out, "claude": {"exe": "claude", "path": []}, "memory": {"m": {"secret": "{home}/secret", "save_http": [f"http://127.0.0.1:{server.server_port}/keep", {"content": "{full}"}]}}}, "m", home)
    refused = []
    for secret, text in ((None, "a"), ("open sesame\n", "a"), ("open sesame\n", "no")):
        if secret:
            write(home + "/secret", secret)
        try:
            m.save({"text": text}, "W:/shop")
            refused.append(None)
        except (OSError, MemoryFailed) as e:
            refused.append(type(e).__name__)
    server.shutdown()
    write(home + "/.claude/.claude.json", json.dumps({"mcpServers": {"m": {"command": "m", "args": ["--url", "http://127.0.0.1:8786"]}}}))
    yield "ports, one that is not this copy's own is refused", m.foreign() == ["8786"], m.foreign(), ""
    yield "notes, with the server's own password", got[:2] == [None, "Bearer open sesame"] and refused == ["HTTPError", None, "MemoryFailed"], got, refused


def one_session(out):
    """How run_one books a session, with a terminal that is not there: each way it can end, and whose fault that was."""
    import session
    from memories import MemoryFailed
    root, cfg = out + "/session", {"out": out + "/session", "world": {"root": out + "/session/r/", "move": [["Q:/", "{root}"]]}, "run": {"minutes": 6, "calls": 40}, "claude": {"tools": ["Read"], "model": "m"}, "memory": {"mem": {}}}
    shutil.rmtree(root, ignore_errors=True)
    os.makedirs(root + "/sessions")
    case, arm = {"case": 1, "ts": "2026-10-01T10:00:00Z", "prompt": "p", "new_session": True, "session": "s"}, {"name": "mem", "memory": "mem", "tools": True}
    use = {"input_tokens": 9, "output_tokens": 1}
    record = [{"type": "attachment", "attachment": {"type": "hook_success", "hookEvent": "UserPromptSubmit", "command": "m", "stdout": f"noted {time.strftime('%Y-%m-%d')}", "content": f"noted {time.strftime('%Y-%m-%d')}"}},
              {"type": "assistant", "entrypoint": "cli", "message": {"id": "1", "model": "m", "usage": use, "content": [{"type": "text", "text": "so far"}, {"type": "tool_use", "id": "t", "name": "mcp__mem__find", "input": {}}]}}]

    class Mem:
        m = {"servers": ["mem"]}
        plugin_names = lambda self: []
        commands = lambda self, event, match: []
        close = lambda self: None

    class NoTerminal:
        def __init__(self, command, cwd, env):
            self.started, self.seen, self.home = time.time(), {}, env["home"]
            write(f"{self.home}/.claude/projects/x/{command[2]}.jsonl", "\n".join(map(json.dumps, record)) + "\n")
            write(self.home + "/m/Status", json.dumps({"version": "2", "rate_limits": {"seven_day": {"used_percentage": 40}}}))

        def close(self, polite=True):
            return "clean"
    was = {k: getattr(session, k) for k in ("Terminal", "turn", "build", "set_up", "start", "strays", "opened")}
    session.opened = lambda cfg, start: start()
    session.Terminal, session.build, session.strays = NoTerminal, lambda cfg, case: HERE, lambda home: []
    session.set_up = lambda cfg, case, arm, home, cwd, marks: (Mem() if arm.get("memory") else None, ["claude", "--session-id", "id"], {"home": home})

    more = [{"type": "assistant", "entrypoint": "cli", "message": {"id": "2", "model": "m", "usage": {"input_tokens": 20, "output_tokens": 2}, "content": [{"type": "tool_use", "id": "u", "name": "Read", "input": {}}]}},
            {"type": "assistant", "entrypoint": "cli", "message": {"id": "3", "model": "m", "usage": {"input_tokens": 30, "output_tokens": 3}, "content": [{"type": "text", "text": "1. euros"}]}}]

    def way(end=None, starts=None, tool=False, arm=arm, case=case):
        def turn(cfg, t, marks, prompt, transcript, row, second=False):
            if second:  # the operator's second message: the agent looks something up and answers
                with open(transcript(), "a", encoding="utf-8") as f:
                    f.write("".join(json.dumps(x) + "\n" for x in more))
                if prompt == "too much":
                    raise session.Ended("nothing moved for 150 s")
            if tool:
                write(marks + "/calls/start-1.json", json.dumps({"when": "start", "tool": "mcp__mem__find", "id": "t", "at": time.time() - 200}))
            if end:
                raise end
            row["seconds"], row["_sent"], row["_said"] = 1.0, 0, "1. euros" if second else "so far"

        def start(mem, case, cwd):
            if starts:
                raise starts
        session.turn, session.start = turn, start
        return session.run_one(cfg, case, arm)
    try:
        r = way()
        yield "session, one that went well", r["void"] is None and r["week"] == 40 and r["memory_calls"] == 1 and r["wrong_clock"] and os.path.exists(root + "/sessions/1-mem-1.jsonl"), r, ""
        r = way(case={**case, "questions": "1. which currency?"})
        s = read_json(root + "/sessions/1-mem-1.json")
        yield "session, two messages: the first is booked as before, both beside it", (r["void"], r["once"], r["both"]["once"], r["calls"], r["both"]["calls"], s["reply"], s["answers"]) == (None, 10, 33, 1, 2, "so far", "1. euros"), r, s
        r = way(case={**case, "questions": "too much"})
        yield "session, a second message that was not answered voids it", r["void"] == "nothing moved for 150 s", r, ""
        r = way(session.Ended("nothing moved for 150 s"))
        yield "session, a hang that was ours", r["void"] == "nothing moved for 150 s" and not r["memory_failed"], r, ""
        r = way(session.Ended("nothing moved for 150 s"), tool=True)
        yield "session, a hang that was the memory's counts", r["void"] is None and "never answered" in r["memory_failed"] and read_json(root + "/sessions/1-mem-1.json")["reply"] == "so far", r, ""
        r = way(starts=MemoryFailed("its server ended at once"))
        yield "session, a memory that did not start: it goes on without", r["void"] is None and r["memory_failed"] == "its server ended at once" and r["seconds"] == 1.0, r, ""
        r = way(session.LimitReached("resets at 5pm"))
        yield "session, the usage limit leaves a row with its tokens", r["limit"] and r["void"] and r["processed"] == 10, r, ""
        r = way(arm={"name": "none"})
        write(root + "/told.md", "# Memory: mem\n\nUse it.\n\n# Instructions of this project\n\nBuild with make.\n")
        given = json.dumps({"content": open(root + "/told.md").read()})
        yield "session, instructions that did not arrive", not session.untold(root + "/told.md", given) and session.untold(root + "/told.md", given.replace("of this project", "")) and session.untold(root + "/told.md", "") and not session.untold(root + "/none.md", ""), "", ""
        yield "session, no memory and still something handed over", "no memory installed" in (r["void"] or ""), r, ""
        yield "session, nothing private is left behind", not os.listdir(root + "/r/s"), os.listdir(root + "/r/s"), ""
    finally:
        for k, v in was.items():
            setattr(session, k, v)


def a_run(out):
    """The order of things in run.py with sessions that never start: limits, second tries, passes, a wrong clock; then the report."""
    import judge, report, run
    place = out + "/run"
    shutil.rmtree(place, ignore_errors=True)
    arms = [{"name": "none"}, {"name": "a", "memory": "a", "tools": True}, {"name": "b", "memory": "b", "tools": True}]
    cfg = {"out": place, "run": {"seed": "x", "sessions": 1, "week_ceiling": 85}, "judge": {"reference": "acts", "via": "claude", "batch": 2, "model": "j"}, "arm": arms, "memory": {"a": {}, "b": {}}}
    returns, script, ran = [{"case": k} for k in range(4)], {}, []

    def session(cfg, case, arm, attempt, place, planned):
        ran.append((case["case"], arm["name"], attempt))
        now = script.pop((case["case"], arm["name"]), None) or {}
        now = now if isinstance(now, dict) else now.pop(0) if now else {}
        n = {"none": 100, "a": 150, "b": 140}[arm["name"]]
        return {"case": case["case"], "arm": arm["name"], "attempt": attempt, "void": None, "limit": None, "memory_failed": None, "day": f"2026-10-0{case['case'] + 1}", "week": 10, "requests": 1, "first": n, "new": n, "once": n, "out": 1, "reread": 0,
                "processed": {"none": 100, "a": 150, "b": 300}[arm["name"]], "usd": n / 1000, "background_tokens": 1, "calls": 1, "memory_calls": 0, "seconds": 1.0, "wrong_clock": False, "memory_there": True, **now}
    run.run_one, run.build = session, lambda cfg, case: None
    was = run.digest, run.claude
    run.digest, run.claude = (lambda path: "0"), (lambda cfg: "claude")
    late = {"data": place, "run": {}, "world": {}, "judge": {}, "claude": {"exe": "x"}, "memory": {}}
    seal = run.seal_of(late, [], [])
    name, late["claude"]["version"] = run.name_of(seal), "9"
    yield "run, a seal keeps its name when the settings are added to", run.name_of(seal) == name, seal, ""
    run.digest, run.claude = was
    go = lambda: run.sessions(cfg, returns, arms, place, "seal", {})
    script[0, "a"] = {"void": "the usage limit was reached", "limit": "resets at 5pm"}
    script[0, "none"] = script[0, "b"] = None
    stop = go()
    before = len(ran)
    yield "run, nothing starts after a usage limit", "usage limit" in (stop or "") and all(k == 0 for k, *_ in ran) and ran[-1][1] == "a", ran, stop
    script[1, "b"] = {"void": "nothing moved"}
    script[2, "b"] = {"week": 90}
    stop = go()
    rows = list(lines(place + "/rows.jsonl"))
    yield "run, a return cut short runs again whole", {(r["arm"], r["pass"]) for r in rows if r["case"] == 0 and r["pass"] == 2} == {("none", 2), ("a", 2), ("b", 2)}, rows[:before + 3], ""
    yield "run, a void session gets one more try, with its own number", [r["attempt"] for r in rows if (r["case"], r["arm"]) == (1, "b")] == [1, 2] and [r["attempt"] for r in rows if (r["case"], r["arm"]) == (0, "a")] == [1, 2], "", ""
    yield "run, the weekly ceiling", "ceiling" in (stop or "") and not [1 for r in rows if r["case"] == 3], stop, ""
    go()
    n = len(ran)
    yield "run, finished returns are kept", go() is None and len(ran) == n, ran[n:], ""
    counted = judge.counted(cfg)
    write(place + "/grade.jsonl", "".join(json.dumps({"case": k, "arm": a, "attempt": r["attempt"], "ref": ref, "score": 4 if a == "a" else 2}) + "\n" for (k, a), r in counted.items() for ref in ("acts", "next") if (k, a) != (3, "b")))
    write(place + "/judge_use.jsonl", json.dumps({"models": {"j": {"requests": 1, "in": 10, "out": 2}}}) + "\n")
    res = report.results(cfg)
    a = res["arms"]["a"]
    yield "report, who is right and at what cost", res["returns"] == 3 and a["right"] == 1 and a["against_no_memory"]["more_tokens"] == {"first": 50, "once": 50, "processed": 50, "usd": 0.05} and a["against_no_memory"]["tokens_for_each_extra_right_return"]["once"] == 50, res, ""
    yield "report, a return left out is named with its arm", res["returns_left_out"] == {3: {"b": "not graded"}}, res["returns_left_out"], ""
    yield "report, the token counts that disagree", not res["token_order_agrees"] and res["fewest_tokens_first"]["once"] == ["none", "b", "a"] and res["judge"]["j"]["in"] == 10, res["fewest_tokens_first"], ""
    yield "report, a pilot is not published", "pilot" in report.may_not_publish(cfg, res), "", ""
    bad = [{"case": k, "arm": "a", "void": None, "wrong_clock": k < 2} for k in range(5)]
    yield "run, a memory that stamps the replay is stopped", run.wrong_clock(bad, "a") and not run.wrong_clock([{**r, "wrong_clock": r["case"] < 1} for r in bad], "a"), run.wrong_clock(bad, "a"), ""
    old = {"claude": "1", "settings": {"run": {"calls": 40}}, "memories": {"a": {"settings": {"ledger": ""}, "versions": 1}}, "arms": arms}
    new = {**old, "commit": "z", "memories": {"a": {"settings": {"ledger": "x"}, "versions": 1}}, "arms": arms[:2]}
    yield "run, the seal sees a changed memory and a changed arm", run.changed(old, new) == ["arms", "memory a: settings"] and run.changed(old, {**old, "commit": "y"}) == [], run.changed(old, new), ""
    done, two = [{"void": None}], [{"name": "a"}, {"name": "b"}]
    yield "run, an added arm joins the finished pass, any other gap runs all again", (run.to_run(two, 1, {"a": done, "b": []}, {"b"}), run.to_run(two, 1, {"a": done, "b": []}, set()), run.to_run(two, 1, {"a": done, "b": done}, set())) == (([two[1]], 1), (two, 2), ([], 1)), "", ""
    sealed = {"harness": "1", "arms": two[:1], "settings": {}, "memories": {}}
    yield "run, what may be amended", run.may_amend(sealed, {**sealed, "harness": "2", "arms": two}) and not run.may_amend({**sealed, "arms": two}, sealed) and not run.may_amend(sealed, {**sealed, "facts": "x"}), "", ""
    before = {"harness": "1", "settings": {}, "memories": {}, "arms": []}
    after = {**before, "harness": "2"}
    write(place + "/rows.jsonl", json.dumps({"case": 1, "seal": run.name_of(before)}) + "\n" + json.dumps({"case": 2, "seal": "other"}) + "\n")
    run.amend(cfg, place, before, after, "a leak")
    yield "run, a seal amended for the harness's own code says why", [r["seal"] for r in lines(place + "/rows.jsonl")] == [run.name_of(after), "other"] and read_json(place + "/seal.json")["amended"][0]["why"] == "a leak" and run.name_of(read_json(place + "/seal.json")) == run.name_of(after), read_json(place + "/seal.json"), ""
    yield from questions(judge, cfg)


def questions(judge, cfg):
    todo = [(k, a, ref) for k in range(3) for a in ("a", "b") for ref in ("acts", "next")]
    got = judge.bundles(todo, 3, lambda t: t[2])
    yield "judge, like with like, never one return twice", sorted(sum(got, [])) == sorted(todo) and all(len({t[0] for t in b}) == len(b) <= 3 and len({t[2] for t in b}) == 1 for b in got) and len(got) == 4, got, ""
    j, asked = judge.Judge(cfg, "grade"), []
    j.ask = lambda model, text: (asked.append(text), ('Here: {"1": {"score": 4, "why": "x"}, "3": {"score": 1}}', {}))[1]
    got = j.answers("j", "grade", ["one", "two", "three"], what="W", scale="S")
    yield "judge, an answer for each item it gave", got == {1: {"score": 4, "why": "x"}, 3: {"score": 1}} and "Item 3" in asked[0] and '{"1": {"score"' in asked[0], got, asked[:1]
    yield "judge, how many questions", judge.sessions_needed(cfg, 30, cfg["arm"]) == {"needs": 15, "grade": 135, "control": 45, "guess": 45, "one-reply": 120}, judge.sessions_needed(cfg, 30, cfg["arm"]), ""


def a_world(out):
    """A small real repository: the folder of an earlier commit must not hold the later one, whatever was built before it."""
    import world
    leaks, world.leaks = world.leaks, lambda root: []
    root = out + "/git"
    if os.path.isdir(root):
        world.gone(root)
    repo = root + "/real/shop"
    os.makedirs(repo), os.makedirs(root + "/r")
    world.git(repo, "init", "-q")
    shas = []
    for n in ("first", "second"):
        write(repo + "/till.py", n)
        write(repo + "/CLAUDE.md", "Build in Q:/shop")
        world.git(repo, "add", "-A")
        world.git(repo, "-c", "user.name=a", "-c", "user.email=a@b", "commit", "-q", "-m", n, env={**os.environ, "GIT_AUTHOR_DATE": "@1760000000 +0000", "GIT_COMMITTER_DATE": "@1760000000 +0000"})
        shas.append(world.git(repo, "rev-parse", "HEAD"))
    cfg = {"out": root + "/out", "world": {"root": root + "/r/", "move": [[root + "/real/", "{root}"], ["Q:/", "{root}q/"]]}}
    case = lambda k: {"case": k, "cwd": repo, "sha": shas[k], "branch": "main"}
    at = world.build(cfg, case(1))
    both = world.git(at, "log", "--format=%s")
    at = world.build(cfg, case(0))
    every = world.git(at, "cat-file", "--batch-all-objects", "--batch-check")
    yield "world, the commit of that day", both == "second\nfirst" and world.git(at, "log", "--format=%s") == "first" and open(at + "/till.py").read() == "first", both, world.git(at, "log", "--format=%s")
    yield "world, a later commit is not there at all", shas[0] in every and shas[1] not in every and not os.path.exists(at + "/.git/FETCH_HEAD"), every, ""
    yield "world, its instructions name the stand-in folder", open(at + "/CLAUDE.md").read() == f"Build in {root}/r/q/shop" and not world.git(at, "status", "--porcelain"), open(at + "/CLAUDE.md").read(), world.git(at, "status", "--porcelain")
    yield "world, its files are as old as their commits", {os.path.getmtime(at + p) for p in ("", "/till.py", "/CLAUDE.md")} == {1760000000}, [os.path.getmtime(at + p) for p in ("", "/till.py", "/CLAUDE.md")], ""
    write(root + "/r2/mine.txt", "x")
    try:
        world.empty({**cfg, "world": {**cfg["world"], "root": root + "/r2/"}})
        kept = False
    except SystemExit:
        kept = os.path.exists(root + "/r2/mine.txt")
    yield "world, a folder with things of its own is never cleared", kept, "", ""
    os.makedirs(root + "/real/shop/deep/er")
    yield "world, a repository above the stand-in root is found", slash(os.path.realpath(root)) + "/real/shop/.git" in leaks(root + "/real/shop/deep/er"), leaks(root + "/real/shop/deep/er"), ""
    was = os.environ.get("GIT_CEILING_DIRECTORIES", "")
    os.environ["GIT_CEILING_DIRECTORIES"] = slash(os.path.realpath(root)) + "/real/shop/deep"
    yield "world, git stops above the stand-in root", not world.git(root + "/real/shop/deep/er", "rev-parse", "--show-toplevel", ok=True) and "GIT_CEILING_DIRECTORIES" in base_env(out + "/env"), world.git(root + "/real/shop/deep/er", "rev-parse", "--show-toplevel", ok=True), ""
    os.environ["GIT_CEILING_DIRECTORIES"] = was
    world.gone(root)


if __name__ == "__main__":
    if sys.argv[1:2] == ["stand-in"]:
        stand_in(*sys.argv[2:])
        sys.exit(0)
    if sys.argv[1:2] in (["fake-hook"], ["fake-server"]):
        {"fake-hook": fake_hook, "fake-server": fake_server}[sys.argv[1]](sys.argv[2])
        sys.exit(0)
    bad, out = 0, settings()["out"] + "/dry"
    from dry_repaired import CHECKS
    checks = [*CHECKS, words, the_rest_of_a_memory, one_record, one_ledger, whose_failure, a_guard, a_password, one_session, a_run, a_world] + ([] if "--light" in sys.argv else [an_intake, driver])
    for part in checks:
        try:
            for name, ok, *more in part(out):
                bad += not ok
                print("ok  " if ok else "BAD ", name, "" if ok else more)
        except Exception as e:
            bad += 1
            import traceback
            print("BAD ", part.__name__, "stopped:", type(e).__name__, e, traceback.format_exc()[-700:])
    print(f"{bad} bad" if bad else "all good", "(the light half)" if "--light" in sys.argv else "")
    sys.exit(bool(bad))
