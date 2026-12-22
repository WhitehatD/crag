"""One test session: one return, one arm, the normal Claude Code, from a store of that moment.

run_one() returns a row of numbers. A row with "void" set does not count: something of OURS failed (the program did not start,
the prompt did not arrive as typed, the session hung, the usage limit was reached) and the caller runs it once more. A memory that
failed by itself (its hook crashed, its tools were late) is not void: its user would have met that, so it counts and is noted.

The private folder of a session sits under the stand-in root with a name that says nothing, because the agent is shown it."""
import json, os, re, shutil, sys, time, uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import base_env, end, fill, read_json, say, slash, write
from intake import restore, store_at
from memories import Memory
from records import later_dates, outside, read
from terminal import Ended, Terminal
from world import build

HERE = slash(os.path.dirname(os.path.abspath(__file__)))
EVENTS = ("SessionStart", "UserPromptSubmit", "Stop", "StopFailure", "SessionEnd", "PermissionRequest", "Notification")
GIT = [f"Bash(git {c}:*)" for c in ("log", "show", "diff", "status", "blame", "shortlog", "ls-files", "ls-tree", "rev-parse", "describe", "cat-file", "grep", "branch", "tag", "stash", "rev-list", "-C")]
LIMIT = re.compile(r"usage limit|limit reached|hit your .{0,20}limit|out of .{0,12}usage|resets? (at|in) ", re.I)


OWN_TOOLS = ["DeferredToolPlaceholder", "McpTaskCheck"]  # Claude Code adds these by itself when servers or deferred tools exist


class LimitReached(Exception):
    """The usage limit of the sign-in. The run stops and says so; it never switches model or buys more."""


def prefixes(mem):
    return [f"mcp__{s}__" for s in mem.m["servers"]] if mem else []


def set_up(cfg, case, arm, home, cwd, marks):
    """The private home, config folder and flags of this session. Returns (memory or None, command, environment)."""
    c, mem = cfg["claude"], None
    config = home + "/.claude"
    project = os.path.join(cwd, "CLAUDE.md")
    project = open(project, encoding="utf-8").read().strip() if os.path.exists(project) else ""
    doc, state, own_env, said = {}, {}, {}, ""
    if arm.get("memory"):
        source = Memory(cfg, arm["memory"])
        skip = [os.path.normcase(os.path.abspath(f"{source.home}/{p}")) for p in (*source.m["store"], ".claude/projects", "tmp")]
        shutil.copytree(source.home, home, dirs_exist_ok=True, ignore=lambda d, names: [n for n in names if os.path.normcase(os.path.abspath(os.path.join(d, n))) in skip])
        mem = Memory(cfg, arm["memory"], home)
        restore(mem, store_at(cfg, arm["memory"], case))
        moved_plugins(source.home, home)
        doc, state = mem.settings_doc(), read_json(config + "/.claude.json") or {}
        state["mcpServers"] = {k: v for k, v in mem.server().items() if not k.startswith("plugin:")} if arm["tools"] else {}
        said = open(config + "/CLAUDE.md", encoding="utf-8").read().strip() if arm["tools"] and os.path.exists(config + "/CLAUDE.md") else ""
        plain = base_env(home, c["path"])
        own_env = {k: v for k, v in mem.env(case["ts"]).items() if plain.get(k) != v and k not in ("CLAUDE_CONFIG_DIR", "CLAUDE_SECURESTORAGE_CONFIG_DIR")}
        mem.open(case["ts"])
    os.makedirs(config, exist_ok=True)
    write(config + "/settings.json", json.dumps(doc))
    state.update(hasCompletedOnboarding=True, projects={slash(cwd): {"hasTrustDialogAccepted": True}})
    write(config + "/.claude.json", json.dumps(state))
    write(config + "/CLAUDE.md", "\n\n".join(x for x in (said, "# Instructions of this project\n\n" + project if project else "") if x) + "\n")
    hook = lambda job: f'"{slash(sys.executable)}" -I "{HERE}/gate.py" {job} "{marks}" "{cwd}" {cfg["run"]["calls"]} ' + " ".join(prefixes(mem))
    ours = {"hooks": {**{e: [{"hooks": [{"type": "command", "command": hook("mark"), "timeout": 20}]}] for e in EVENTS},
                      "PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": hook("guard"), "timeout": 20}]}]},
            "statusLine": {"type": "command", "command": hook("mark")}, "env": own_env, "syncClaudeAiSkills": False, "syncClaudeAiPlugins": False,
            "disableClaudeAiConnectors": True, "autoMemoryEnabled": False, "includeGitInstructions": True}
    write(home + "/harness.json", json.dumps(ours))
    allowed = GIT + ["Skill", "ToolSearch"] + ([p.rstrip("_") for p in prefixes(mem)] if arm.get("tools") else [])
    command = [fill(c["exe"]), "--session-id", str(uuid.uuid4()), "--settings", home + "/harness.json", "--setting-sources", "user", "--permission-mode", "dontAsk",
               "--model", c["model"], "--effort", c["effort"], "--tools", ",".join(c["tools"]), "--allowedTools", ",".join(allowed),
               "--append-system-prompt", fill(c["line"], date=case["ts"][:10])]
    if not arm.get("tools"):
        command.append("--strict-mcp-config")  # none given: no server of any kind
    env = {**base_env(home, c["path"]), "CLAUDE_CONFIG_DIR": config, "CLAUDE_SECURESTORAGE_CONFIG_DIR": fill(c["signin"]), "DISABLE_AUTOUPDATER": "1", "DISABLE_TELEMETRY": "1",
           "DISABLE_ERROR_REPORTING": "1", "CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL": "1"}
    return mem, command, env


def moved_plugins(old, new):
    """A plugin's install record names its folder in full; point it at this session's copy."""
    for name in ("installed_plugins.json", "known_marketplaces.json"):
        p = f"{new}/.claude/plugins/{name}"
        if os.path.exists(p):
            s = open(p, encoding="utf-8").read()
            for a, b in ((old, new), (old.replace("/", "\\\\"), new.replace("/", "\\\\"))):
                s = s.replace(a, b)
            write(p, s)


def turn(cfg, t, marks, prompt, transcript, row):
    """Type the prompt and wait for the end of the turn. Raises Ended with the reason when there is none."""
    run = cfg["run"]
    mark = lambda e: read_json(os.path.join(marks, e))
    t.wait(lambda: mark("SessionStart") and re.search(r"^\s*❯", t.text(), re.M) and t.still(0.8), run["start_wait"], "the prompt box")
    row["start_seconds"] = round(time.time() - t.started, 1)
    time.sleep(run["settle_wait"])
    t.type(prompt)
    got = t.wait(lambda: mark("UserPromptSubmit"), 45, "the prompt to be taken")
    if got["prompt"].rstrip() != prompt.replace("\r\n", "\n").rstrip():
        raise Ended("the prompt did not arrive as typed")
    sent, asked, stop = got["at"], 0, time.time() + 60 * run["minutes"]
    while True:
        t.family()
        end_, fail, question = mark("Stop"), mark("StopFailure"), mark("PermissionRequest")
        if fail:
            words = json.dumps(fail)[:2000]
            if LIMIT.search(words):
                raise LimitReached(words[:300])
            raise Ended("the program reported a failed turn: " + str(fail.get("error") or fail.get("error_type") or "")[:120])
        if end_ and end_["at"] >= sent and not end_.get("background_tasks"):
            time.sleep(1.5)  # a memory's own Stop hook may send the agent on; then there is a newer Stop later
            call = mark("PreToolUse")
            if mark("Stop")["at"] == end_["at"] and not (call and call["at"] > end_["at"]):
                row["seconds"], row["questions"] = round(end_["at"] - sent, 1), asked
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


def strays(home):
    """Processes that still hold this session's private folder in their command line: a memory's own background workers."""
    import psutil
    found, mine = [], (home.lower(), home.replace("/", "\\").lower())
    for p in psutil.process_iter(["cmdline"]):
        if p.pid != os.getpid() and any(m in " ".join(p.info["cmdline"] or []).lower() for m in mine):
            found.append(p)
    return found


def run_one(cfg, case, arm, attempt=1):
    name = f"{case['case']}-{arm['name']}"
    home = f"{cfg['world']['root'].rstrip('/')}/s/{uuid.uuid4().hex[:8]}"
    marks, kept = home + "/m", f"{cfg['out']}/sessions/{name}"
    os.makedirs(marks)
    row = {"case": case["case"], "arm": arm["name"], "attempt": attempt, "void": None, "day": case["ts"][:10], "new_session": case["new_session"]}
    mem = t = None
    try:
        cwd = build(cfg, case)
        mem, command, env = set_up(cfg, case, arm, home, cwd, marks)
        sid = command[2]
        transcript = lambda: next((os.path.join(d, sid + ".jsonl") for d, _, fs in os.walk(home + "/.claude/projects") if sid + ".jsonl" in fs), None)
        t = Terminal(command, cwd, env)
        try:
            turn(cfg, t, marks, case["prompt"], transcript, row)
        except Ended as e:
            row["void"] = str(e)
        row["exit"] = t.close(polite=not row["void"])
        path = transcript()
        if path:
            r = read(path, prefixes(mem) if arm.get("tools") else (), cfg["claude"]["tools"] + OWN_TOOLS)
            private = r.pop("private")
            row.update(r)
            given = private["handed"] + "\n" + private["looked"]
            row.update(later_dates=later_dates(given, case["ts"][:10]), wrong_clock=time.strftime("%Y-%m-%d") in given, real_paths=outside(private.pop("before"), cfg["out"]))
            write(kept + ".json", json.dumps({**private, "case": case["case"], "arm": arm["name"]}, ensure_ascii=False))
            shutil.copy(path, kept + ".jsonl")
        status = read_json(marks + "/Status") or {}
        row["week"] = ((status.get("rate_limits") or {}).get("seven_day") or {}).get("used_percentage")
        row["version"] = status.get("version")
        row["void"] = row["void"] or wrong(cfg, arm, row)
    finally:
        try:
            if t:
                t.close(polite=False)
            if mem:
                mem.close()
        finally:
            left = end(strays(home))
            row.pop("_last_question", None)
            if left:
                raise RuntimeError(f"processes {left} of {name} could not be ended")
            shutil.rmtree(home, ignore_errors=True)
    return row


def wrong(cfg, arm, row):
    """Why a finished session cannot count, or None. The same rules for every arm."""
    if not row.get("requests"):
        return "no request was recorded"
    if row["models"] != [cfg["claude"]["model"]]:
        return f"answered by {row['models']}"
    if row["unexpected_tools"]:
        return f"tools that should not be there: {row['unexpected_tools']}"
    if row["real_paths"]:
        return "a path of the owner's real home folder reached the agent"
    if not arm.get("memory") and row["handed_chars"]:
        return "something was handed to the agent with no memory installed"
    return None


if __name__ == "__main__":
    say("this file is used by run.py; to run one session: python -I cc/run.py --shakedown")
