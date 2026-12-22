"""Take the history into one memory, in time order, and keep a copy of its store at each return.

  python -I cc/intake.py crag           resumable: it goes on from the last copy

At a chosen return the store is copied BEFORE the prompt goes in, so nothing later is in it. Every memory gets the same
events, through the hooks it installed itself. Two things are taken out for all of them: the calls the agents made
to crag's own tools, which would not exist with another memory installed, and every label written later. The notes the
agents chose to save stay, and each goes to every memory through that memory's own way of writing one. A note saved without a
headline gets its own first line; one saved without a subject gets a subject of its own, so no note replaces another
unless an agent said so that day. Reports time, disk, failed hooks, and the notes' own size: they were written by the
developer's agent, which is a cost too; and what the memory would have handed over across all that work, the only fair
measure of a memory that speaks at every prompt and file."""
import json, os, re, shutil, subprocess, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import lines, read_json, say, settings, write, yield_to_owner
from memories import Memory
from world import Moves, choose, top_of


def store_at(cfg, name, case):
    return os.path.join(cfg["out"], "stores", name, str(case["case"]))


class Transcript:
    """The transcript file Claude Code would have had at each moment: hooks read it. One line an event."""

    def __init__(self, config):
        self.root, self.known = config + "/projects", {}

    def path(self, e):
        return self.known.setdefault(e["session"], f"{self.root}/{re.sub(r'[^A-Za-z0-9]', '-', e['cwd'])}/{e['session']}.jsonl")

    def add(self, e, role, content):
        p = self.path(e)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(p, "a", encoding="utf-8", newline="\n") as f:
            f.write(json.dumps({"type": role, "timestamp": e["ts"], "sessionId": e["session"], "cwd": e["cwd"], "uuid": f"{e['i']}-{role}", "isSidechain": False,
                                "message": {"role": role, "content": content}}, ensure_ascii=False) + "\n")


def note_of(e, given):
    """The saved note in this call, as every memory gets it, or None."""
    if not isinstance(given, dict) or not given.get("story"):
        return None
    m = re.search(r"Saved #(\d+)", e["output"]) or re.search(r'"insight_id":\s*(\d+)', e["output"])
    first = given["story"].strip().split("\n")[0][:200]
    return {"text": given["story"], "headline": given.get("headline") or first, "subject": given.get("subject") or f"note-{e['i']}",
            "refs": given.get("refs") if isinstance(given.get("refs"), list) else [], "old_id": int(m.group(1)) if m else None}


def play(mem, book, e, started, count):
    """One event, as Claude Code would have told the memory about it."""
    mem.clock(e["ts"])
    base = {"session_id": e["session"], "cwd": e["cwd"], "transcript_path": book.path(e), "permission_mode": "default"}

    def fire(*a):
        said, failed = mem.fire(*a)
        count["failed hooks"] += failed
        count["handed characters"] += len(said)  # what it would have put before the agent, on every past prompt and tool call

    if e["session"] not in started:
        started.add(e["session"])
        fire("SessionStart", {**base, "source": "startup"}, "startup")
    if e["kind"] == "prompt":
        count["prompts"] += 1
        fire("UserPromptSubmit", {**base, "prompt": e["text"]})
        book.add(e, "user", e["text"])
    elif e["kind"] == "reply":
        book.add(e, "assistant", [{"type": "text", "text": e["text"]}])
        fire("Stop", {**base, "stop_hook_active": False, "last_assistant_message": e["text"]})
    elif e["kind"] == "tool":
        try:
            given = json.loads(e["input"])
        except ValueError:
            given = e["input"]
        if e["tool"].startswith("mcp__crag__"):
            note = note_of(e, given) if e["tool"] == "mcp__crag__save" else None
            if note:
                note["refs"] = [{**r, "note": mem.ids[r["note"]]} for r in note["refs"] if isinstance(r, dict) and r.get("note") in mem.ids]
                count["note characters"] += len(e["input"])
                try:
                    mem.save(note, e["cwd"])
                    count["notes"] += 1
                except Exception as x:
                    count["notes refused"] += 1
                    say(f"{mem.name}: a note was refused: {str(x)[:160]}")
            return
        call = {"tool_name": e["tool"], "tool_input": given if isinstance(given, dict) else {"input": given}, "tool_use_id": f"toolu_{e['i']}"}
        fire("PreToolUse", {**base, **call}, e["tool"])
        book.add(e, "assistant", [{"type": "tool_use", "id": call["tool_use_id"], "name": e["tool"], "input": call["tool_input"]}])
        book.add(e, "user", [{"type": "tool_result", "tool_use_id": call["tool_use_id"], "content": e["output"]}])
        fire("PostToolUse", {**base, **call, "tool_response": e["output"]}, e["tool"])


def take_in(cfg, name):
    returns, mv = {c["event"]: c for c in choose(cfg)}, Moves(cfg)
    mem = Memory(cfg, name)
    if not mem.installed():
        sys.exit(f"{name} is not installed: python -I cc/memories.py install {name}")
    state = os.path.join(cfg["out"], "stores", name, "state.json")
    s = read_json(state) or {"upto": -1, "started": [], "ids": {}, "count": {"seconds": 0, "notes": 0, "notes refused": 0, "note characters": 0, "failed hooks": 0, "handed characters": 0, "prompts": 0, "events": 0}}
    if s["upto"] >= 0:  # go on from the last copy, whatever happened after it
        restore(mem, store_at(cfg, name, {"case": s["case"]}))
    mem.ids, started, count, book = {int(k): v for k, v in s["ids"].items()}, set(s["started"]), s["count"], Transcript(mem.config)
    last_of = {}
    for e in lines(cfg["data"] + "/events.jsonl"):
        last_of[e["session"]] = e["i"]
    last, t0, folders = max(returns), time.time(), set()
    try:
        for e in lines(cfg["data"] + "/events.jsonl"):
            if e["i"] <= s["upto"]:
                continue
            if e["i"] in returns:
                case = returns[e["i"]]
                mem.settle()
                mem.close()
                keep(mem, store_at(cfg, name, case))
                count["seconds"] += round(time.time() - t0)
                t0 = time.time()
                count["store MB"] = round(size(store_at(cfg, name, case)) / 1e6, 1)
                write(state, json.dumps({"upto": e["i"] - 1, "case": case["case"], "started": sorted(started), "ids": mem.ids, "count": count}))
                say(f"{name}: return {case['case']} at event {e['i']} ({e['ts'][:10]}): {count}")
                if e["i"] == last:
                    return
            if not mem.procs:
                mem.open(e["ts"])
            moved = mv.event(e)
            moved["cwd"] = moved["cwd"].replace("\\", "/") if os.name != "nt" else moved["cwd"]
            if e["cwd"] not in folders:  # hooks start in the session's folder, and many name a project by its repository: both exist, empty
                folders.add(e["cwd"])
                os.makedirs(moved["cwd"], exist_ok=True)
                top = top_of(e["cwd"])
                if top and not os.path.isdir(mv.path(top) + "/.git"):
                    subprocess.run(["git", "init", "-q", mv.path(top)], check=True)
            play(mem, book, moved, started, count)
            if last_of[e["session"]] == e["i"]:
                count["failed hooks"] += mem.fire("SessionEnd", {"session_id": e["session"], "cwd": moved["cwd"], "transcript_path": book.path(moved), "reason": "other"})[1]
            count["events"] += 1
    finally:
        mem.close()


def parts(mem):
    return [*mem.m["store"], ".claude/projects"]


def keep(mem, to):
    if shutil.disk_usage(mem.home).free < 8e9:
        raise RuntimeError("less than 8 GB of disk left: stopping before the next copy")
    shutil.rmtree(to, ignore_errors=True)
    for p in parts(mem):
        if os.path.isdir(f"{mem.home}/{p}"):
            shutil.copytree(f"{mem.home}/{p}", os.path.join(to, p))


def restore(mem, kept):
    """Put a kept copy in this home, in place of whatever store it had."""
    for p in parts(mem):
        shutil.rmtree(f"{mem.home}/{p}", ignore_errors=True)
        if os.path.isdir(os.path.join(kept, p)):
            shutil.copytree(os.path.join(kept, p), f"{mem.home}/{p}")


def size(folder):
    return sum(os.path.getsize(os.path.join(d, f)) for d, _, fs in os.walk(folder) for f in fs)


if __name__ == "__main__":
    yield_to_owner()
    take_in(settings(), sys.argv[1])
