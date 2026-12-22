"""Check the harness without Claude, without a memory and without anybody's data: python -I cc/dry.py   (about half a minute)

The terminal driver is run against a stand-in program that behaves like Claude Code's prompt box and then, in turn, finishes, hangs,
asks a question, crashes, changes the prompt, or leaves a process behind. The other parts get small invented inputs."""
import json, os, shutil, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import AB, base_env, settings, slash

HERE = slash(os.path.dirname(os.path.abspath(__file__)))


def stand_in(way, marks):
    """The other side of the terminal. Keys arrive one at a time, as they do for the real program."""
    import subprocess
    mark = lambda event, **k: (open(f"{marks}/{event}.tmp", "w", encoding="utf-8").write(json.dumps({"at": time.time(), **k})), os.replace(f"{marks}/{event}.tmp", f"{marks}/{event}"))
    if os.name == "nt":
        import msvcrt
        key = msvcrt.getwch
    else:
        import tty
        tty.setcbreak(0)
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
        marks = f"{out}/dry/{way}"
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


def fake_hook(log):
    """The hook of an invented memory: it keeps what it was told, and hands one line over at a prompt."""
    p = json.loads(sys.stdin.read())
    open(log, "a", encoding="utf-8").write(json.dumps(p) + "\n")
    if p["hook_event_name"] == "UserPromptSubmit":
        print(json.dumps({"hookSpecificOutput": {"hookEventName": "UserPromptSubmit", "additionalContext": "one line"}}))


def fake_server(log):
    """Its MCP server, with one tool that writes a note."""
    for l in sys.stdin:
        m = json.loads(l)
        if m.get("method") == "tools/call":
            open(log, "a", encoding="utf-8").write(json.dumps({"saved": m["params"]["arguments"]}) + "\n")
        if "id" in m:
            print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": {"content": [{"type": "text", "text": "Saved #900"}]}}), flush=True)


def intake_and_set_up(out):
    """An invented history of nine events and two returns, through the player, the copies and one session's set-up."""
    from common import read_json, slash, write
    from intake import store_at, take_in
    from session import set_up
    root = slash(out) + "/dry/world"
    shutil.rmtree(root, ignore_errors=True)
    ev = lambda i, kind, session="s1", **k: {"i": i, "ts": f"2026-10-01T10:0{i}:00.000Z", "session": session, "cwd": "D:/shop", "kind": kind, **k}
    save = json.dumps({"story": "The till uses euros.\nAlways.", "refs": [{"note": 5, "rel": "replaces"}]})
    events = [ev(0, "prompt", text="fix D:/shop/till.py"), ev(1, "tool", tool="Read", input='{"file_path": "D:/shop/till.py"}', output="x = 1"),
              ev(2, "tool", tool="mcp__crag__recall", input='{"query": "till"}', output="note #5"), ev(3, "tool", tool="mcp__crag__save", input=save, output="Saved #41"),
              ev(4, "reply", text="done"), ev(5, "prompt", "s2", text="carry on"), ev(6, "reply", "s2", text="ok"), ev(7, "prompt", "s3", text="LATER"), ev(8, "reply", "s3", text="ok")]
    cases = [{"case": k, "event": i, "ts": events[i]["ts"], "session": events[i]["session"], "cwd": "D:/shop", "prompt": events[i]["text"], "new_session": True} for k, i in ((0, 5), (1, 7))]
    cfg = {"out": root + "/out", "data": root, "world": {"root": root + "/r/", "move": [["D:/", "{root}"]]}, "run": {"calls": 40},
           "claude": {"exe": "claude", "signin": "", "path": [], "model": "m", "effort": "medium", "tools": ["Read"], "line": "Today is {date}."},
           "memory": {"fake": {"store": ["store"], "servers": ["fake"], "hook_flags": ["{store}/log"], "mcp": {"fake": {"command": slash(sys.executable), "args": ["-I", HERE + "/dry.py", "fake-server", "{store}/log"]}},
                               "save": {"tool": "save", "args": {"story": "{text}", "headline": "{headline}", "subject": "{subject}", "refs": "{refs}"}, "id": r"Saved #(\d+)"}}}}
    write(root + "/events.jsonl", "\n".join(map(json.dumps, events)) + "\n")
    write(root + "/out/returns.json", json.dumps(cases))
    home = root + "/out/memories/fake"
    hook = [{"hooks": [{"type": "command", "command": f'"{slash(sys.executable)}" -I "{HERE}/dry.py" fake-hook'}]}]
    write(home + "/.claude/settings.json", json.dumps({"hooks": {e: hook for e in ("UserPromptSubmit", "PostToolUse", "Stop")}}))
    write(home + "/.claude/CLAUDE.md", "Use the fake memory.")
    write(home + "/store/log", "")
    write(home + "/installed.json", "{}")
    take_in(cfg, "fake")
    seen = [[json.loads(l) for l in open(store_at(cfg, "fake", c) + "/store/log", encoding="utf-8")] for c in cases]
    told = [x.get("prompt") or x.get("last_assistant_message") or x.get("tool_name") or x["saved"]["headline"] for x in seen[0]]
    yield "intake, order and what is left out", told == [f"fix {root}/r/shop/till.py", "Read", "The till uses euros.", "done"], told, ""
    yield "intake, nothing later in a copy", "carry on" not in str(seen[0]) and "carry on" in str(seen[1]) and "LATER" not in str(seen[1]), "", ""
    note = next(x["saved"] for x in seen[0] if "saved" in x)
    yield "intake, a note as it was that day", note["subject"] == "note-3" and "refs" not in note, note, ""
    yield "intake, a transcript that ends at the moment", os.path.exists(seen[0][-1]["transcript_path"]) and seen[0][-1]["cwd"] == root + "/r/shop", seen[0][-1], ""
    for arm in ({"name": "none"}, {"name": "handed", "memory": "fake", "tools": False}, {"name": "fake", "memory": "fake", "tools": True}):
        at = f"{root}/r/s/{arm['name']}"
        mem, command, env = set_up(cfg, cases[0], arm, at, root + "/r/shop", at + "/m")
        state, mine, theirs = read_json(at + "/.claude/.claude.json"), read_json(at + "/harness.json"), read_json(at + "/.claude/settings.json")
        words, hooks = open(at + "/.claude/CLAUDE.md", encoding="utf-8").read(), json.dumps(theirs)
        ok = ("--strict-mcp-config" in command) == (not arm.get("tools")) and bool(state.get("mcpServers")) == bool(arm.get("tools")) and ("fake memory" in words) == bool(arm.get("tools"))
        ok = ok and (f"{at}/store/log" in hooks) == bool(arm.get("memory")) and home not in hooks and "PreToolUse" in mine["hooks"] and env["HOME"].replace("\\", "/") == at
        ok = ok and not [k for k in env if "TOKEN" in k or "PROXY" in k] and "-p" not in command and "--print" not in command and command[-1 if arm.get("tools") else -2] == "Today is 2026-10-01."
        yield f"set-up, {arm['name']}", ok, command, state
        if mem:
            mem.close()
    shutil.rmtree(root, ignore_errors=True)


def parts():
    from gate import git_ok, inside
    from intake import note_of
    from judge import blind, scale
    from records import later_dates
    from world import Moves, untypable, without_crag
    b = "\\"
    mv = Moves({"world": {"root": "/w/", "move": [["D:/", "{root}"], ["C:/Users/me/", "{root}home/"]]}})
    for a, c in (("D:/- x/a.ts", "/w/- x/a.ts"), (f"D:{b}x", f"{b}w{b}x"), (f'"D:{b * 2}x"', f'"{b * 2}w{b * 2}x"'), ("cd /d/x", "cd /w/x"), ("P=/a:/d/x", "P=/a:/w/x"), ("C:/Users/me", "/w/home"), ("C:/Users/mean", "C:/Users/mean"), ("https://a.io/d/x", "https://a.io/d/x")):
        yield f"path {a}", mv.text(a) == c, mv.text(a), c
    for c, ok in (("git log -5", 1), ("git stash", 0), ("git stash list", 1), ("git branch -v new", 0), ("git branch -a", 1), ("git log; rm x", 0), ("git log --output=x", 0), ("git push", 0), ("ls", 0), ("git -C .. log", 0)):
        yield f"guard {c}", git_ok(c, HERE, HERE) == bool(ok), "", ""
    yield "guard, outside", not inside("../ab.py", HERE, HERE) and inside("gate.py", HERE, HERE), "", ""
    n = note_of({"i": 7, "output": "Saved #41"}, {"story": "First line.\nMore."})
    yield "a note without labels", (n["headline"], n["subject"], n["old_id"]) == ("First line.", "note-7", 41), n, ""
    yield "blinding", blind("From crag note #41 and PR #9, via mcp__crag__recall", "#41 said", "PR #9") == "From my notes a note and PR #9, via my notes", blind("From crag note #41 and PR #9, via mcp__crag__recall", "#41 said", "PR #9"), ""
    yield "project text", without_crag("# A\n\nUse crag here.\n\n<!-- crag:begin x -->\ny\n<!-- crag:end -->\nBuild with make.") == "# A\n\nBuild with make.", "", ""
    yield "keys", all(untypable(t) for t in ("/clear", "!ls", "see @src/a", "[Image #1]")) and not untypable("carry on\nplease"), "", ""
    yield "scale", scale().startswith("Score the reply") and "5 knows" in scale(), "", ""
    yield "dates", later_dates("2026-10-02 and 2026-09-01", "2026-10-01") == 1, "", ""


if __name__ == "__main__":
    if sys.argv[1:2] == ["stand-in"]:
        stand_in(*sys.argv[2:])
        sys.exit(0)
    if sys.argv[1:2] in (["fake-hook"], ["fake-server"]):
        {"fake-hook": fake_hook, "fake-server": fake_server}[sys.argv[1]](sys.argv[2])
        sys.exit(0)
    bad, out = 0, settings()["out"]
    for name, ok, *more in [*parts(), *intake_and_set_up(out), *driver(out)]:
        bad += not ok
        print("ok  " if ok else "BAD ", name, "" if ok else more)
    sys.exit(bool(bad))
