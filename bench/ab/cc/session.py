"""One test session: one return, one arm, the normal Claude Code, from a store of that moment.

run_one() returns a row of numbers, always: a session that hit the usage limit leaves one too. Whose failure it was decides what
the row means.
  void              something of OURS failed (the program did not start, the prompt did not arrive as typed, nothing moved and no
                    part of the memory was running, the usage limit). The caller runs it once more.
  memory_failed     the memory's server did not start, or its hook or tool was still running when the time ran out, or its tools
                    took most of the time. Its user would have met that, so the session counts, with whatever the agent had
                    said by then.
What was running is read from the marks of gate.py and from the processes alive at that moment.

The private folder of a session sits under the stand-in root with a name that says nothing, because the agent is shown it."""
import glob, json, os, re, shutil, sys, time, uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import base_env, claude, clear, day_of, end, epoch, fill, homes, read_json, say, slash, strays, write
from intake import state_of, store_at
from memories import MemoryFailed, copy_of
from records import later_dates, model_use, outside, read, replay_dates
from rebuilt import put_in
from slots import opened
from terminal import Ended, Terminal
from world import build

HERE = slash(os.path.dirname(os.path.abspath(__file__)))
EVENTS = ("SessionStart", "UserPromptSubmit", "PostToolUse", "PostToolUseFailure", "Stop", "StopFailure", "SessionEnd", "PermissionRequest", "Notification")
GIT = [f"Bash(git {c}:*)" for c in ("log", "show", "diff", "status", "blame", "shortlog", "ls-files", "ls-tree", "rev-parse", "describe", "cat-file", "grep", "branch", "tag", "stash", "rev-list", "-C")]
LIMIT = re.compile(r"usage limit|limit reached|hit your .{0,20}limit|out of .{0,12}usage|resets? (at|in) ", re.I)
PROJECT = "# Instructions of this project"
SOURCES = "# From the earlier sessions of this work"  # the arm that is given the proofs of the facts outright: no memory, and the most any memory could hand over
OWN_TOOLS = ["DeferredToolPlaceholder", "McpTaskCheck"]  # Claude Code adds these by itself when servers or deferred tools exist


class LimitReached(Exception):
    """The usage limit of the sign-in. The run stops and says so; it never switches model or buys more."""


def records_of(cfg):
    """Where the stand-in home keeps Claude Code's records of earlier sessions."""
    return cfg["world"]["root"].rstrip("/") + "/home/.claude/projects"


def prefixes(mem):
    return [f"mcp__{s}__" for s in mem.m["servers"]] if mem else []


def set_up(cfg, case, arm, home, cwd, marks, mem=None):
    """The private home, config folder and flags of this session. Returns (memory or None, command, environment). `mem`: one that is there already."""
    c = cfg["claude"]
    config = home + "/.claude"
    project = os.path.join(cwd, "CLAUDE.md")
    project = open(project, encoding="utf-8").read().strip() if os.path.exists(project) else ""
    whole = bool(cfg["world"].get("kept"))  # the machine as it was, not one project alone: all of the stand-in root may be read
    doc, state, own_env, said, path = {}, {}, {}, "", c["path"]
    if arm.get("memory"):
        mem = mem or copy_of(cfg, arm["memory"], home, store_at(cfg, arm["memory"], case))
        doc, state, path = mem.settings_doc(), read_json(config + "/.claude.json") or {}, mem.path()
        state["mcpServers"] = {k: v for k, v in mem.server().items() if not k.startswith("plugin:")} if arm["tools"] else {}
        said = open(config + "/CLAUDE.md", encoding="utf-8").read().strip() if arm["tools"] and os.path.exists(config + "/CLAUDE.md") else ""
        plain = base_env(home, path)
        own_env = {k: v for k, v in mem.env(case["ts"]).items() if plain.get(k) != v and k not in ("CLAUDE_CONFIG_DIR", "CLAUDE_SECURESTORAGE_CONFIG_DIR")}
    if arm.get("sources"):
        said = SOURCES + "\n\n" + case["sources"]
    os.makedirs(config, exist_ok=True)
    write(config + "/settings.json", json.dumps(doc))
    state.update(hasCompletedOnboarding=True, projects={slash(d): {"hasTrustDialogAccepted": True} for d in ([cwd, cfg["world"]["root"].rstrip("/")] if whole else [cwd])})
    write(config + "/.claude.json", json.dumps(state))
    write(config + "/CLAUDE.md", "\n\n".join(x for x in (said, PROJECT + "\n\n" + project if project else "") if x) + "\n")
    own_folder = mem.folder(cwd) if mem and mem.m.get("save_file") else ""
    hook = lambda job: f'"{slash(sys.executable)}" -I "{HERE}/gate.py" {job} "{marks}" "{cfg["world"]["root"].rstrip("/") if whole else cwd}" {cfg["run"]["calls"]} ' + " ".join([*prefixes(mem), *([f'"--read={own_folder}"'] if own_folder else []), *([f'"--not={records_of(cfg)}"'] if arm.get("records") is False else [])])
    ours = {"hooks": {**{e: [{"hooks": [{"type": "command", "command": hook("mark"), "timeout": 20}]}] for e in EVENTS},
                      "PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": hook("guard"), "timeout": 20}]}]},
            "statusLine": {"type": "command", "command": hook("mark")}, "env": own_env, "syncClaudeAiSkills": False, "syncClaudeAiPlugins": False,
            "disableClaudeAiConnectors": True, "autoMemoryEnabled": bool(own_folder), "includeGitInstructions": True}
    if own_folder:  # named outright, though it is the usual place: with a folder of its own Claude Code keeps these notes in files, and
        ours["autoMemoryDirectory"] = own_folder  # neither sends them to the account of the sign-in nor hands over what is kept there
        for f in glob.glob(own_folder + "/*"):  # it tells the agent how many days old a note is, by today's clock: each gets the age it had that day
            t = time.time() - max(0, epoch(case["ts"]) - os.path.getmtime(f))
            os.utime(f, (t, t))
    write(home + "/harness.json", json.dumps(ours))
    allowed = GIT + ["Skill", "ToolSearch"] + ([p.rstrip("_") for p in prefixes(mem)] if arm.get("tools") else [])
    command = [claude(cfg), "--session-id", str(uuid.uuid4()), "--settings", home + "/harness.json", "--setting-sources", "user", "--permission-mode", "dontAsk",
               "--model", c["model"], "--effort", c["effort"], "--tools", ",".join(c["tools"]), "--allowedTools", ",".join(allowed),
               "--append-system-prompt", fill(c["line"], date=day_of(case["ts"]), notice=case.get("notice", ""))]
    if whole:
        command += ["--add-dir", cfg["world"]["root"].rstrip("/")]
    if not arm.get("tools"):
        command.append("--strict-mcp-config")  # none given: no server of any kind
    env = {**base_env(home, path), "CLAUDE_CONFIG_DIR": config, "CLAUDE_SECURESTORAGE_CONFIG_DIR": fill(c["signin"]), "DISABLE_AUTOUPDATER": "1", "DISABLE_TELEMETRY": "1",
           "DISABLE_ERROR_REPORTING": "1", "CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL": "1"}
    if whole:  # the program tells the agent the day: without this it said today's, and some replies noticed two days and hedged
        env["CLAUDE_CODE_OVERRIDE_DATE"] = day_of(case["ts"])
    return mem, command, env


def asked(cfg, mem, cwd, prompt, at):
    """One question to the normal Claude Code in this memory's own home, for the proof. Returns what records.read makes of it."""
    marks = mem.home + "/m"
    os.makedirs(marks + "/calls", exist_ok=True)
    _, command, env = set_up(cfg, {"ts": at}, {"memory": mem.name, "tools": True}, mem.home, cwd, marks, mem)
    t = Terminal(command, cwd, env)
    find = lambda: next((os.path.join(d, command[2] + ".jsonl") for d, _, fs in os.walk(mem.config + "/projects") if command[2] + ".jsonl" in fs), None)
    try:
        turn(cfg, t, marks, prompt, find, {})
        t.close(polite=True)
    finally:
        t.close(polite=False)
    shutil.copy(find(), f"{cfg['out']}/memories/{mem.name}.asked.jsonl")
    r = read(find(), prefixes(mem), cfg["claude"]["tools"] + OWN_TOOLS, mem.plugin_names(), mem.folder(cwd))
    kept = os.path.exists(mem.folder(cwd) + "/MEMORY.md")  # Claude Code sets files aside once it has moved them to the account
    return {**r, "reply": r["private"]["reply"], "local": kept and mem.folder(cwd).lower() in slash(r["private"]["before"]).replace("//", "/").lower()}


def start(mem, case, cwd):
    """The memory's own program, up before Claude Code is, as it would be on a machine in use. A return after a break inside a session
    opens a new one here, so the old one ends first, as it would have, on this session's copy: some memories write their handoff then."""
    mem.open(case["ts"])
    old = glob.glob(f"{mem.config}/projects/*/{case['session']}.jsonl")
    if not case["new_session"] and old:
        mem.fire("SessionEnd", {"session_id": case["session"], "cwd": cwd, "transcript_path": slash(old[0]), "permission_mode": "default", "reason": "prompt_input_exit"})
        mem.settle(120)


def turn(cfg, t, marks, prompt, transcript, row, second=False):
    """Type the prompt and wait for the end of the turn. Raises Ended with the reason when there is none. `second`: a message in a session
    that has answered one already."""
    run = cfg["run"]
    mark = lambda e: read_json(os.path.join(marks, e))
    if second:
        t.wait(lambda: t.still(0.8), run["start_wait"], "the prompt box")
    else:
        t.wait(lambda: mark("SessionStart") and re.search(r"^\s*❯", t.text(), re.M) and t.still(0.8), run["start_wait"], "the prompt box")
        row["start_seconds"] = round(time.time() - t.started, 1)
        time.sleep(run["settle_wait"])
    typed = time.time()
    t.type(prompt)
    got = t.wait(lambda: (g := mark("UserPromptSubmit")) and g["at"] >= typed and g, 45, "the prompt to be taken")
    if got["prompt"].rstrip() != prompt.replace("\r\n", "\n").rstrip():
        raise Ended("the prompt did not arrive as typed")
    sent, asked, stop = got["at"], 0, time.time() + 60 * run["minutes"]
    row["_sent"] = sent
    while True:
        t.family()
        end_, fail, question = mark("Stop"), mark("StopFailure"), mark("PermissionRequest")
        if fail and fail["at"] >= sent:
            words = json.dumps(fail)[:2000]
            if LIMIT.search(words):
                raise LimitReached(words[:300])
            raise Ended("the program reported a failed turn: " + str(fail.get("error") or fail.get("error_type") or "")[:120])
        if end_ and end_["at"] >= sent and not end_.get("background_tasks"):
            time.sleep(1.5)  # a memory's own Stop hook may send the agent on; then there is a newer Stop later
            call = mark("PreToolUse")
            if mark("Stop")["at"] == end_["at"] and not (call and call["at"] > end_["at"]):
                row["seconds"], row["questions"], row["_said"] = round(end_["at"] - sent, 1), asked, end_.get("last_assistant_message")
                return
        if question and question["at"] > (asked and row["_last_question"]):
            asked, row["_last_question"] = asked + 1, question["at"]
            t.escape()  # refuse: nothing outside the allowed list may run, whoever asks
        if not t.p.isalive():
            raise Ended("the program ended in the middle of the turn")
        quiet = time.time() - max([t.changed] + [os.path.getmtime(p) for p in (transcript(),) if p])
        if quiet > run["still"]:
            raise Ended(f"nothing moved for {run['still']} s; the screen said: {t.text()[-300:]!r}")
        if time.time() > stop:
            raise Ended(f"over the time limit of {run['minutes']} minutes")
        time.sleep(0.2)


def calls_of(marks):
    """What gate.py noted of every tool call: [{when: start|refused|end, tool, id, at}], in time order."""
    folder = os.path.join(marks, "calls")
    return sorted((c for n in (os.listdir(folder) if os.path.isdir(folder) else []) if n.endswith(".json") and (c := read_json(os.path.join(folder, n)))), key=lambda c: c["at"])


def waits(calls, mine, now):
    """(seconds spent inside the memory's own tools, the names of those still running)."""
    ends, spent, running = {c["id"]: c["at"] for c in calls if c["when"] in ("end", "refused")}, 0.0, []
    for c in calls:
        if c["when"] == "start" and mine and c["tool"].startswith(tuple(mine)):
            spent += ends.get(c["id"], now) - c["at"]
            running += [] if c["id"] in ends else [c["tool"]]
    return round(spent, 1), running


def alive_hooks(mem, command_lines):
    """The events whose memory hook is among these command lines, by its arguments: Claude Code may start it through a shell. Its MCP
    server is always there and says nothing about a hang."""
    one = lambda x: re.sub(r"\s+", " ", re.sub(r"[\\/]+", "/", re.sub(r"[\"']", "", x))).lower().strip()
    now, found = [one(c) for c in command_lines], []
    for event in ("SessionStart", "UserPromptSubmit", "PreToolUse", "PostToolUse", "Stop"):
        for run, _ in mem.commands(event, "Read"):
            words = one(run[-1] if run[1:2] == ["-c"] else " ".join(run[1:]))
            if words and event not in found and any(words in l for l in now):
                found.append(event)
    return found


def culprit(cfg, mem, marks, t, why):
    """What of the memory was in the way when this session was given up on, or None when it was not the memory."""
    if not mem:
        return None
    import psutil
    spent, running = waits(calls_of(marks), prefixes(mem), time.time())
    if running:
        return f"its tool {running[0]} never answered"
    found = []
    for p in t.seen.values():
        try:
            found.append(" ".join(p.cmdline()))
        except psutil.Error:
            pass
    hooks = alive_hooks(mem, found)
    if hooks:
        return f"its {hooks[0]} hook was still running"
    if "time limit" in why and spent > 30 * cfg["run"]["minutes"]:
        return f"its tools took {spent:.0f} s of the {cfg['run']['minutes']} minutes"
    return None


def run_one(cfg, case, arm, attempt=1, place=None, planned=()):
    """`attempt` numbers every try of this return and arm, so none overwrites another's record. `planned`: days of the replay period
    that the history itself had named before this return."""
    name, today = f"{case['case']}-{arm['name']}-{attempt}", time.strftime("%Y-%m-%d")
    home = f"{homes(cfg)}/{uuid.uuid4().hex[:8]}"
    marks, kept = home + "/m", f"{place or cfg['out']}/sessions/{name}"
    os.makedirs(marks + "/calls")
    row = {"case": case["case"], "arm": arm["name"], "attempt": attempt, "void": None, "limit": None, "memory_failed": None, "day": day_of(case["ts"]), "new_session": case["new_session"], "asked": bool(case.get("questions"))}
    mem = t = None
    try:
        cwd = put_in(cfg, case) if cfg["world"].get("kept") else build(cfg, case)
        mem, command, env = set_up(cfg, case, arm, home, cwd, marks)
        if mem:
            try:
                start(mem, case, cwd)
            except (MemoryFailed, OSError) as e:
                row["memory_failed"] = str(e)[:300]  # its user would have gone on without it: so does this session
        sid = command[2]
        transcript = lambda: next((os.path.join(d, sid + ".jsonl") for d, _, fs in os.walk(home + "/.claude/projects") if sid + ".jsonl" in fs), None)
        t, over = opened(cfg, lambda: Terminal(command, cwd, env)), False
        try:
            turn(cfg, t, marks, case["prompt"], transcript, row)
            if case.get("questions"):  # the first message is over: what it took is booked apart, then the operator writes again
                shutil.copy(transcript(), home + "/first.jsonl")
                second = {}
                try:
                    turn(cfg, t, marks, case["questions"], transcript, second, second=True)
                finally:
                    row["second_seconds"], row["_sent"], row["_answers"] = second.get("seconds"), second.get("_sent", row["_sent"]), second.get("_said")
        except LimitReached as e:
            row["limit"], row["void"], over = str(e), "the usage limit was reached", True
        except Ended as e:
            who, over = culprit(cfg, mem, marks, t, str(e)), True
            if who:
                row["memory_failed"], row["seconds"] = f"{who} ({str(e)[:80]})", round(time.time() - row.get("_sent", t.started), 1)
            else:
                row["void"] = str(e)
        row["exit"] = t.close(polite=not over)
        calls = calls_of(marks)
        row["refused_calls"], row["memory_seconds"] = sum(c["when"] == "refused" for c in calls), waits(calls, prefixes(mem), time.time())[0]
        path = transcript()
        if path:
            seen = lambda p: read(p, prefixes(mem) if arm.get("tools") else (), cfg["claude"]["tools"] + OWN_TOOLS, mem.plugin_names() if mem else (), mem.folder(cwd) if mem and mem.m.get("save_file") else "")
            first = home + "/first.jsonl"
            r = seen(first if os.path.exists(first) else path)
            private = r.pop("private")
            r["records_opened"] = opened_in(first if os.path.exists(first) else path, records_of(cfg))
            if os.path.exists(first):  # the numbers of the first message stay what they were in the first test; those of both stand beside them
                both = {**seen(path), "records_opened": opened_in(path, records_of(cfg))}
                row["both"] = {k: both[k] for k in ("once", "processed", "usd", "calls", "memory_calls", "requests", "handed_chars", "looked_chars")}
                row["both"]["records_opened"] = both["records_opened"]
                private["answers"] = row.get("_answers") or ""  # as the program gave it: the record alone would run the first reply into it when no tool was used between
                private.update({k: both["private"][k] for k in ("handed", "looked", "names")})
                r["unread_hooks"], r["own_hooks_failed"] = both["unread_hooks"], both["own_hooks_failed"]
            row.update(r)
            given = private["handed"] + "\n" + private["looked"]
            stamped = replay_dates(given, state_of(cfg, arm["memory"]).get("began", today) if mem else today, today, planned)
            row.update(later_dates=later_dates(given, day_of(case["ts"])), replay_dates=stamped, wrong_clock=stamped > 0,
                       real_paths=outside(given_first := private.pop("before"), [cfg["out"], cfg["world"]["root"], homes(cfg)], [a for a, _ in cfg["world"]["move"]]))
            row["instructions_missing"] = untold(home + "/.claude/CLAUDE.md", given_first)
            write(kept + ".json", json.dumps({**private, "case": case["case"], "arm": arm["name"]}, ensure_ascii=False))
            shutil.copy(path, kept + ".jsonl")
        logged = [l for f in glob.glob(home + "/**/mcp-logs-*/*.jsonl", recursive=True) for l in open(f, encoding="utf-8", errors="replace")] if prefixes(mem) else []
        if logged:  # what Claude Code itself wrote about the memory's server: whether it came up, and how long it took
            write(kept + ".server.jsonl", "".join(logged))
            took = re.search(r"Successfully connected .{0,40}? in (\d+)ms", "".join(logged))
            row["server_seconds"] = int(took.group(1)) / 1000 if took else None
        row["memory_models"] = model_use(home, sid) if mem and mem.m.get("signin") else {}
        status = read_json(marks + "/Status") or {}
        row["week"] = ((status.get("rate_limits") or {}).get("seven_day") or {}).get("used_percentage")
        row["version"] = status.get("version")
        row["void"] = row["void"] or wrong(cfg, arm, mem, row)
    finally:
        try:
            if t:
                t.close(polite=False)
            if mem:
                mem.close()
        finally:
            left = end(strays(home))
            for k in ("_last_question", "_sent", "_said", "_answers"):
                row.pop(k, None)
            if left:
                raise RuntimeError(f"processes {left} of {name} could not be ended")
            clear(home)
    return row


def opened_in(transcript, folder):
    """How many tool calls of a session named this folder."""
    plain = lambda s: re.sub(r"[\\/]+", "/", s).lower()
    n = 0
    for l in open(transcript, encoding="utf-8", errors="replace"):
        if '"tool_use"' in l and plain(folder) in plain(l):
            n += 1
    return n


def untold(path, given):
    """Is a part of this session's instruction file missing from what the agent was given? The first line of the memory's own text and the
    heading of the project's are looked for. Claude Code leaves the file out without a word when its real folder is in a temporary folder of
    another Claude session."""
    text = open(path, encoding="utf-8").read().strip() if os.path.exists(path) else ""
    heads = [l for l in dict.fromkeys((text.split("\n")[0], PROJECT)) if l and l in text]
    return any(json.dumps(l.strip(), ensure_ascii=False)[1:-1] not in given for l in heads)


def wrong(cfg, arm, mem, row):
    """Why a finished session cannot count, or None. The same rules for every arm."""
    if not row.get("requests"):
        return None if row["memory_failed"] else "no request was recorded"
    if row["entrypoint"] != ["cli"]:
        return f"it ran as {row['entrypoint']}, not as the interactive program"
    if row["models"] != [cfg["claude"]["model"]]:
        return f"answered by {row['models']}"
    if cfg["claude"].get("version") and row["version"] and row["version"] != cfg["claude"]["version"]:
        return f"Claude Code {row['version']} answered, not {cfg['claude']['version']}"
    if row["unexpected_tools"]:
        return f"tools that should not be there: {row['unexpected_tools']}"
    mine = tuple(f"{p}:" for p in mem.plugin_names()) if mem else ()
    odd = set(row["skills"]) - set(cfg["claude"].get("skills", row["skills"]))
    if [s for s in odd if not (mine and s.startswith(mine))]:
        return f"skills that no other session was given: {sorted(odd)[:6]}"
    if row.get("instructions_missing"):
        return "the instructions in its own home did not reach the agent"
    if row["own_hooks_failed"]:
        return "a hook of this harness failed"
    if row["unread_hooks"]:
        return "a hook handed something over in a form this harness does not read, so it would count as silent"
    if row["real_paths"]:
        return "a real path of the owner's machine reached the agent"
    if cfg["world"].get("kept") and row.get("second_seconds") is None and row.get("asked") and not row["memory_failed"]:
        return "the second message was not answered"
    if not arm.get("memory") and row["handed_chars"]:
        return "something was handed to the agent with no memory installed"
    return None


if __name__ == "__main__":
    say("this file is used by run.py; to run one session: python -I cc/run.py --shakedown")
