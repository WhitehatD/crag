"""One question to a Claude model through the normal, interactive Claude Code: a fresh session for each, on the sign-in that is
already there, with no tools, no web, no memory, no servers and nothing of the owner's setup. Never -p, never the SDK, no key.

ask(model, effort, text) returns {"text", "models", "route", ...}: the answer, and from the session's own record which model gave
it, how it was signed in, what it took. The driver itself (the pseudo-terminal, the small environment) is ../../ab/cc, unchanged.

How the text gets in ("way"):
  user     as the program's own prompt argument: it is the user's message, word for word, as the published runs sent it
  system   as the system prompt, with "Answer now." typed: for a text too long for a Windows command line (32,767 characters)
  split    what the memory gave and how to answer as the system prompt (`system`), the question alone as the user's message: any length

Six sessions at once, fewer while the laptop is short of memory or busy, eight when it has plenty left: place()."""
import contextlib, json, os, re, shutil, sys, threading, time, uuid

HERE = os.path.dirname(os.path.abspath(__file__)).replace("\\", "/")
AB_CC = os.path.normpath(os.path.join(HERE, "../../ab/cc")).replace("\\", "/")
OUT = HERE + "/out"
os.makedirs(OUT, exist_ok=True)
os.environ["AB_CC_LOCAL"] = HERE + "/channel.toml"
sys.path.insert(0, AB_CC)
from common import base_env, claude, end, fill, lines, read_json, settings, slash, strays, write  # noqa: E402
import psutil  # noqa: E402  (common.py put the test's own library folder on the path)
from session import LIMIT, LimitReached  # noqa: E402
from terminal import Ended, Terminal  # noqa: E402

CFG = settings()
ROOT = CFG["world"]["root"].rstrip("/")
SECRET = re.compile(r"KEY|TOKEN|SECRET|PASSWORD|BASE_URL|BEDROCK|VERTEX|FOUNDRY", re.I)


# ---- places ------------------------------------------------------------------------------------
# Six sessions at once, eight while the laptop has plenty left; only the load decides (the lead, 22 December 2026, 23:52). One fewer for
# every look at which memory is short or the processor has been over 90% for a minute, and one more for every look at which neither is.

USUAL, MOST = 14, 20   # the owner, 23 December 2026, 03:01: faster, there is room
FIRST, GIVEN_WAY = "", 3   # this is the run that goes first: it gives way to none, and trial.py keeps out/busy.json fresh for the others


def gives_way():
    try:
        return time.time() - os.path.getmtime(FIRST) < 180
    except OSError:
        return False


_places, _held, _now, _look, _busy = threading.Condition(), [0], [USUAL], [0.0], [None]


def allowed():
    """How many places may be used now. The load is looked at every 15 seconds."""
    now = time.time()
    if now - _look[0] > 15:
        _look[0] = now
        cpu, free = psutil.cpu_percent(None), psutil.virtual_memory().available / 1e9
        _busy[0] = (_busy[0] or now) if cpu > 90 else None
        if free < 2.5 or (_busy[0] and now - _busy[0] >= 60):
            _now[0] = max(1, _now[0] - 1)
        elif _now[0] < USUAL or (_now[0] < MOST and free > 5 and cpu < 65):
            _now[0] += 1
        elif _now[0] > USUAL and (free < 4 or cpu > 85):
            _now[0] -= 1
    return min(_now[0], GIVEN_WAY) if gives_way() else _now[0]


@contextlib.contextmanager
def place(stop=None):
    with _places:
        while _held[0] >= allowed():
            if stop and stop():
                raise InterruptedError("stopped while waiting for a place")
            _places.wait(2)
        _held[0] += 1
    try:
        yield
    finally:
        with _places:
            _held[0] -= 1
            _places.notify()


def start(command, cwd, env):
    t = Terminal(command, cwd, env)
    with contextlib.suppress(psutil.Error):
        psutil.Process(t.pid).nice(psutil.BELOW_NORMAL_PRIORITY_CLASS)
    return t


# ---- one question ------------------------------------------------------------------------------

def record(path):
    """What Claude Code wrote about this session, without the text of the question."""
    models, asked, entry, stops, use, route, extra, said = set(), set(), set(), [], {}, set(), [], []
    for r in lines(path):
        m, a = r.get("message") or {}, r.get("attachment") or {}
        entry.add(r.get("entrypoint"))
        if r.get("type") == "assistant":
            if r.get("isApiErrorMessage"):
                extra.append("api error")
                continue
            models.add(m.get("model"))
            asked.add(r.get("requestedModel"))
            stops.append(m.get("stop_reason"))
            if m.get("usage"):
                use[m["id"]] = m["usage"]
            said += [b["text"] for b in m.get("content") or [] if b.get("type") == "text"]
            extra += [b["type"] for b in m.get("content") or [] if b.get("type") not in ("text", "thinking", "redacted_thinking")]
        elif r.get("type") == "api-request-route":
            route.add(f"{r.get('provider')}/{r.get('credential') if isinstance(r.get('credential'), str) else (r.get('credential') or {}).get('type')}")
        elif a:
            extra.append("+" + str(a.get("type")))
    n = lambda k: sum(u.get(k) or 0 for u in use.values())
    return {"models": sorted(m for m in models if m), "asked": sorted(m for m in asked if m), "entry": sorted(e for e in entry if e), "stops": sorted({s for s in stops if s}),
            "route": sorted(route), "requests": len(use), "in": n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens"), "out": n("output_tokens"),
            "thinking": sum((u.get("output_tokens_details") or {}).get("thinking_tokens") or 0 for u in use.values()), "extra": sorted(set(extra)), "said": "".join(said).strip()}


def ask(model, effort, text, way="user", day="", keep="", stop=None, system=""):
    with place(stop):
        return _ask(model, effort, text, way, day, keep, system)


def _ask(model, effort, text, way, day, keep, system=""):
    """The answer to `text`. `day`: the date the program tells the model, in place of today's (2023-05-30). `keep`: a file for the whole record."""
    home = f"{ROOT}/s/{uuid.uuid4().hex[:8]}"
    config, marks, cwd, sid = home + "/.claude", home + "/m", home + "/w", str(uuid.uuid4())
    os.makedirs(marks), os.makedirs(cwd)
    t, entered = None, time.time()
    try:
        write(config + "/.claude.json", json.dumps({"hasCompletedOnboarding": True, "projects": {cwd: {"hasTrustDialogAccepted": True}}}))
        mark_ = f'"{slash(sys.executable)}" -I "{AB_CC}/gate.py" mark "{marks}" "{cwd}" 0'
        write(home + "/harness.json", json.dumps({
            "hooks": {e: [{"hooks": [{"type": "command", "command": mark_, "timeout": 20}]}] for e in ("SessionStart", "UserPromptSubmit", "Stop", "StopFailure")},
            "statusLine": {"type": "command", "command": mark_}, "autoMemoryEnabled": False, "syncClaudeAiSkills": False, "syncClaudeAiPlugins": False,
            "disableClaudeAiConnectors": True, "includeGitInstructions": False}))
        env = {**base_env(home), "CLAUDE_CONFIG_DIR": config, "CLAUDE_SECURESTORAGE_CONFIG_DIR": fill(CFG["claude"]["signin"]), "DISABLE_AUTOUPDATER": "1", "DISABLE_TELEMETRY": "1",
               "DISABLE_ERROR_REPORTING": "1", "CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL": "1", **({"CLAUDE_CODE_OVERRIDE_DATE": day} if day else {})}
        bad = [k for k in env if SECRET.search(k)]
        if bad:
            raise RuntimeError(f"a key would reach the session: {bad}")
        command = [claude(CFG), "--session-id", sid, "--settings", home + "/harness.json", "--setting-sources", "user", "--strict-mcp-config", "--disable-slash-commands",
                   "--permission-mode", "dontAsk", "--tools", "", "--model", model, "--effort", effort]
        if way in ("user", "split"):
            write(home + "/system.txt", system if way == "split" else CFG["channel"]["system"])
            command += ["--system-prompt-file", home + "/system.txt", "--", text]
        else:
            write(home + "/question.txt", text)
            command += ["--system-prompt-file", home + "/question.txt"]
        began = time.time()
        t = start(command, cwd, env)
        mark = lambda e: read_json(f"{marks}/{e}")
        if way == "system":
            t.wait(lambda: mark("SessionStart") and re.search(r"^\s*❯", t.text(), re.M) and t.still(0.8), 90, "the prompt box")
            t.type("Answer now.")
        got = t.wait(lambda: mark("UserPromptSubmit"), 90, "the question to be taken")
        # the program turns a line separator into a new line (one question) and drops zero-width spaces (three): nothing one can see
        one = lambda x: x.replace(chr(0x2028), chr(10)).replace(chr(0x200b), "").strip()
        if way != "system" and one(got["prompt"]) != one(text):
            raise Ended("the question did not arrive as it was")
        taken = time.time()
        r = t.wait(lambda: mark("Stop") or mark("StopFailure"), CFG["channel"]["seconds"], "the answer")
        answered = time.time()
        if "last_assistant_message" not in r:
            words = json.dumps(r)
            raise LimitReached(words[:300]) if LIMIT.search(words) else Ended("the turn failed: " + words[-300:])
        find = lambda: next((slash(os.path.join(d, sid + ".jsonl")) for d, _, fs in os.walk(config + "/projects") if sid + ".jsonl" in fs), None)
        stop_at = time.time() + 5
        while time.time() < stop_at and not ((path := find()) and (got := record(path))["stops"] and got["route"] and got["said"] == r["last_assistant_message"].strip()):
            time.sleep(0.1)
        week = (((mark("Status") or {}).get("rate_limits") or {}).get("seven_day") or {}).get("used_percentage")
        t.close(polite=False)  # its record is written; /exit is switched off with every other command, and waiting for it took 15 s
        closed = time.time()
        if keep:
            os.makedirs(os.path.dirname(keep), exist_ok=True)
            shutil.copy(path, keep)
        got = record(path)
        said = got.pop("said")
        why = wrong(got, model) or (None if r["last_assistant_message"].strip() == said else "the record holds another answer than the one that was given")
        return {"text": said, **got, "effort": effort, "way": way, "week": week, "seconds": round(answered - began, 1), "steps": [round(x - entered, 1) for x in (began, taken, answered, closed, time.time())], "void": why}
    finally:
        try:
            if t:
                t.close(polite=False)
        finally:
            end(strays(home))
            shutil.rmtree(home, ignore_errors=True)


def wrong(got, model):
    """Why this session cannot count, or None."""
    if got["models"] != [model]:
        return f"answered by {got['models']}, not {model}"
    if got["entry"] != ["cli"]:
        return f"it ran as {got['entry']}, not as the interactive program"
    if got["requests"] != 1:
        return f"{got['requests']} requests, not one"
    if got["stops"] != ["end_turn"]:
        return f"it stopped with {got['stops']}"
    if got["route"] != ["anthropic/login"]:  # the owner's own sign-in; a key would be named here
        return f"signed in as {got['route']}"
    if [x for x in got["extra"] if not x.startswith("+")]:
        return f"more than words in the answer: {got['extra']}"
    return None


if __name__ == "__main__":  # python -I chan.py : one small question, and what surrounds it
    os.makedirs(OUT + "/probe", exist_ok=True)
    way, model, effort = sys.argv[1:4]
    r = ask(model, effort, "Three lines. 1: what is 17 times 23? 2: every date you were told, and where. 3: everything else you were told besides this question, word for word.\n\n@nothing \"quoted\" \\back\\ 100% é", way, *(sys.argv[4:5]), keep=f"{OUT}/probe/{way}-{model}.jsonl")
    print(json.dumps(r, indent=1, ensure_ascii=False))
