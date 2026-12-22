"""Take the history into one memory, in time order, and keep a copy of its store at each return.

  python -I cc/intake.py crag           resumable: it goes on from the last copy

At a chosen return the store is copied BEFORE the prompt goes in, so nothing later is in it. Every memory gets the same
events, through the hooks it installed itself. Two things are taken out for all of them: the calls the agents made
to crag's own tools, which would not exist with another memory installed, and every label written later. The notes the
agents chose to save stay, and each goes to every memory through that memory's own way of writing one. A note saved without a
headline gets its own first line; one saved without a subject gets a subject of its own, so no note replaces another
unless an agent said so that day. Where a model spilled the call's own markup into the end of a note (</story><parameter name=...), that end is
cut for every memory and counted: it was never part of the note, and a memory that refuses such a call (crag does since) would have had it sent
again without it, by an agent that is not here. A save that was refused that day left no note, and leaves none here. A memory that cannot take a thing (a link between two notes, a withdrawal) has it counted, not dropped in silence.

It works in a copy of the installed home, and stops as soon as the memory is clearly not taking the history in: a broken rival
must not be scored as a weak one.

Counts time, disk, hook runs and failures, the notes' own size (they were written by the developer's agent, which is a cost too),
the model calls the memory made for itself, by model, and what it would have handed over across all that work: the only fair
measure of a memory that speaks at every prompt and file."""
import json, os, re, shutil, subprocess, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import clear, end, lines, only_one, read_json, say, settings, strays, write, yield_to_owner
from memories import copy_of, elsewhere, keep, proven, table_of
from records import model_use
from world import Moves, choose, empty, top_of

# The end of a story that is not a story: a model writing the call closed the text itself and went on with the next arguments.
LEAKED = re.compile(r"\s*</(?:story|content)>\s*(?:</?(?:parameter|project|type|tags|supersedes|checks|source_file|invoke)\b.*)?\Z", re.S)
COUNTS = ("seconds", "events", "prompts", "hook runs", "failed hooks", "handed characters", "save calls", "save characters", "notes", "notes refused", "refused that day", "notes with a cut end",
          "links not taken", "withdrawals not taken")


def store_at(cfg, name, case):
    return os.path.join(cfg["out"], "stores", name, str(case["case"]))


def state_of(cfg, name):
    return read_json(os.path.join(cfg["out"], "stores", name, "state.json")) or {}


class Transcript:
    """The transcript file Claude Code would have had at each moment: hooks read it. One line an event."""

    def __init__(self, config):
        self.root, self.known = config + "/projects", {}

    def path(self, e):
        return self.known.setdefault(e["session"], f"{self.root}/{re.sub(r'[^A-Za-z0-9]', '-', e['cwd'])}/{e['session']}.jsonl")

    def line(self, e, role, content):
        return json.dumps({"type": role, "timestamp": e["ts"], "sessionId": e["session"], "cwd": e["cwd"], "uuid": f"{e['i']}-{role}", "isSidechain": False,
                           "message": {"role": role, "content": content}}, ensure_ascii=False) + "\n"

    def said(self, e):
        """The lines of one event, as they stand in the file once it is over."""
        if e["kind"] == "prompt":
            return [self.line(e, "user", e["text"])]
        if e["kind"] == "reply":
            return [self.line(e, "assistant", [{"type": "text", "text": e["text"]}])]
        try:
            given = json.loads(e["input"])
        except ValueError:
            given = e["input"]
        i = f"toolu_{e['i']}"
        return [self.line(e, "assistant", [{"type": "tool_use", "id": i, "name": e["tool"], "input": given if isinstance(given, dict) else {"input": given}}]),
                self.line(e, "user", [{"type": "tool_result", "tool_use_id": i, "content": e["output"]}])]

    def add(self, e, role, content):
        p = self.path(e)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(p, "a", encoding="utf-8", newline="\n") as f:
            f.write(self.line(e, role, content))


def note_of(e, given):
    """What this save call left behind that day, as every memory gets it: a note, a link between two notes, or None when it was refused."""
    m = re.search(r"Saved #(\d+)", e["output"]) or re.search(r'"insight_id":\s*(\d+)', e["output"])
    if not isinstance(given, dict) or not (m or re.search(r'"ok":\s*true', e["output"]) or (given.get("note") and not given.get("story"))):
        return None
    refs = [r for r in given["refs"] if isinstance(r, dict)] if isinstance(given.get("refs"), list) else []
    if not given.get("story"):
        return {"link": given.get("note"), "refs": refs} if refs and given.get("note") else None
    text = LEAKED.sub("", given["story"])
    first = text.strip().split("\n")[0][:200]
    return {"text": text, "headline": given.get("headline") or first, "subject": given.get("subject") or f"note-{e['i']}", "refs": refs,
            "files": given.get("files") if isinstance(given.get("files"), list) else [], "old_id": int(m.group(1)) if m else None}


def play(mem, book, e, started, count):
    """One event, as Claude Code would have told the memory about it."""
    mem.clock(e["ts"])
    base = {"session_id": e["session"], "cwd": e["cwd"], "transcript_path": book.path(e), "permission_mode": "default"}

    def fire(*a):
        count["handed characters"] += len(mem.fire(*a))  # what it would have put before the agent, on every past prompt and tool call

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
            return own_call(mem, e, given, count, lambda event, **k: fire(event, {**base, **k}, k["tool_name"]))
        call = {"tool_name": e["tool"], "tool_input": given if isinstance(given, dict) else {"input": given}, "tool_use_id": f"toolu_{e['i']}"}
        fire("PreToolUse", {**base, **call}, e["tool"])
        book.add(e, "assistant", [{"type": "tool_use", "id": call["tool_use_id"], "name": e["tool"], "input": call["tool_input"]}])
        book.add(e, "user", [{"type": "tool_result", "tool_use_id": call["tool_use_id"], "content": e["output"]}])
        fire("PostToolUse", {**base, **call, "tool_response": e["output"]}, e["tool"])


def own_call(mem, e, given, count, fire=None):
    """A call to crag's own tools: a saved note goes to this memory in its own way, everything else is left out. Claude Code runs the hooks
    around a save as around any other tool call, and a memory may learn from them (which files a note is about): so does this."""
    if e["tool"] == "mcp__crag__retire":
        count["withdrawals not taken"] += 1  # no memory here has a call for it, and today's crag has none either
    if e["tool"] != "mcp__crag__save":
        return
    count["save calls"] += 1
    count["save characters"] += len(e["input"])
    note = note_of(e, given)
    if not note:
        count["refused that day"] += 1
        return
    refs = [{**r, "note": mem.ids[r["note"]]} for r in note["refs"] if r.get("note") in mem.ids]
    count["notes with a cut end"] += "text" in note and note["text"] != given["story"]
    try:
        if "link" in note:
            count["links not taken"] += not (refs and note["link"] in mem.ids and mem.link(mem.ids[note["link"]], refs, e["cwd"]))
        else:
            call = mem.save_call({**note, "refs": refs}, e["cwd"]) if fire else None
            call = call and {"tool_name": call[0], "tool_input": call[1], "tool_use_id": f"toolu_{e['i']}"}
            if call:
                fire("PreToolUse", **call)
            said = mem.save({**note, "refs": refs}, e["cwd"])
            count["notes"] += 1
            if call:
                fire("PostToolUse", **call, tool_response=[{"type": "text", "text": said or ""}])
    except Exception as x:  # whatever it was, this memory does not have the note; `broken` stops the intake when it is not a single case
        count["notes refused"] += 1
        say(f"{mem.name}: a note was refused: {type(x).__name__} {str(x)[:160]}")


def broken(count):
    """Why this memory is clearly not taking the history in, or None. A few refusals are normal; a wrong password refuses all."""
    tried = count["notes"] + count["notes refused"]
    if count["notes refused"] >= 3 and count["notes refused"] > tried * .02:
        return f"{count['notes refused']} of {tried} notes were refused"
    if count["failed hooks"] >= 5 and count["failed hooks"] > count["hook runs"] * .01:
        return f"{count['failed hooks']} of {count['hook runs']} hook runs failed"
    return None


def take_in(cfg, name, alone=True):
    returns, mv = {c["event"]: c for c in choose(cfg)}, Moves(cfg)
    no = proven(cfg, name)
    if no:
        sys.exit(f"{name}: {no}")
    s = state_of(cfg, name)
    if s and s["settings"] != table_of(cfg, name):
        sys.exit(f"{name}: its settings in bench.toml changed since this history was taken in: start a new `out` folder")
    if s and returns[max(returns)]["case"] == s["case"]:
        return say(f"{name}: all {len(returns)} stores are there")
    s = s or {"upto": -1, "started": [], "ids": {}, "began": time.strftime("%Y-%m-%d"), "models": {}, "count": dict.fromkeys(COUNTS, 0)}
    live = f"{cfg['out']}/memories/{name}-live"
    end(strays(live))
    clear(live)
    if alone:  # another memory's intake may be working in there; it found the root empty when it began
        empty(cfg)  # hooks run in the session's folder: no rebuilt project of an earlier run may be found there
    mem = copy_of(cfg, name, live, store_at(cfg, name, {"case": s["case"]}) if s["upto"] >= 0 else None)  # go on from the last copy, whatever happened after it
    mem.ids, started, count, book = {int(k): v for k, v in s["ids"].items()}, set(s["started"]), s["count"], Transcript(mem.config)
    mem.tally = {k: count[k] for k in mem.tally}
    last_of = {}
    for e in lines(cfg["data"] + "/events.jsonl"):
        last_of[e["session"]] = e["i"]
    last, t0, folders = max(returns), time.time(), set()
    try:
        for e in lines(cfg["data"] + "/events.jsonl"):
            if e["i"] <= s["upto"]:
                continue
            if e["i"] in returns and returns[e["i"]]["case"] != s.get("case"):
                case = returns[e["i"]]
                if mem.up:
                    mem.settle()
                    mem.close()
                keep(mem, store_at(cfg, name, case))
                lost = elsewhere(mem)
                if lost:
                    raise RuntimeError(f"{name} also wrote {lost[:8]}: name it in bench.toml, under `store` if it holds memories, under `other` if it does not")
                count["seconds"] += round(time.time() - t0)
                t0 = time.time()
                count["store MB"] = round(size(store_at(cfg, name, case)) / 1e6, 1)
                models = model_use(mem.home) if mem.m.get("signin") else {}
                write(os.path.join(cfg["out"], "stores", name, "state.json"), json.dumps(
                    {**s, "upto": e["i"] - 1, "case": case["case"], "started": sorted(started), "ids": mem.ids, "models": models, "count": count, "settings": table_of(cfg, name)}))
                say(f"{name}: return {case['case']} at event {e['i']} ({e['ts'][:10]}): {count}" + (f" its own model calls: {models}" if models else ""))
                if e["i"] == last:
                    return
                if mem.m.get("signin"):
                    from judge import week
                    used = week(cfg)
                    if used is not None and used >= cfg["run"]["week_ceiling"]:
                        sys.exit(f"{name} calls a model through your sign-in, and the weekly limit is at {used}%, over the ceiling of {cfg['run']['week_ceiling']}%. Start this again after it resets")
            if not mem.up:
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
                mem.fire("SessionEnd", {"session_id": e["session"], "cwd": moved["cwd"], "transcript_path": book.path(moved), "reason": "other"})
            count.update(mem.tally)
            count["events"] += 1
            if broken(count):
                raise RuntimeError(f"{name} is not taking the history in: {broken(count)}. Last complaints: {mem.complaints[-3:]}")
    finally:
        mem.close()


def size(folder):
    return sum(os.path.getsize(os.path.join(d, f)) for d, _, fs in os.walk(folder) for f in fs)


if __name__ == "__main__":
    cfg = settings()
    others = only_one(cfg, f"intake.py {sys.argv[1]}", sys.argv[1])
    yield_to_owner(cfg)
    take_in(cfg, sys.argv[1], alone=not any(o.startswith("intake") for o in others))
