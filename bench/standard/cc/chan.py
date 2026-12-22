"""One question to a Claude model through the normal, interactive Claude Code: a fresh session for each, on the sign-in that is
already there, with no tools, no web, no memory, no servers and nothing of the owner's setup. Never -p, never the SDK, no key.

ask(model, effort, text) returns {"text", "models", "route", ...}: the answer, and from the session's own record which model gave
it, how it was signed in, what it took. The driver itself (the pseudo-terminal, the small environment) is ../../ab/cc, unchanged.

How the text gets in ("way"):
  user     as the program's own prompt argument: it is the user's message, word for word, as the published runs sent it
  system   as the system prompt, with "Answer now." typed: for a text too long for a Windows command line (32,767 characters)

At most three test sessions run at once on this laptop, whoever started them: slot() counts them, and while the real-work test
(../../ab, in any worktree) says it is busy, its own number is held free for it."""
import contextlib, glob, json, os, re, shutil, sys, time, uuid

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
MOST = 3
PILOTS = "D:/playground/crag-wt/*/bench/ab/out-*"
SECRET = re.compile(r"KEY|TOKEN|SECRET|PASSWORD|BASE_URL|BEDROCK|VERTEX|FOUNDRY", re.I)


# ---- three at once, over every run on this laptop ------------------------------------------------

def running():
    """The test sessions alive now: a Claude Code started with a harness's own settings file. A child of one is not another."""
    found = {}
    for p in psutil.process_iter(["name", "cmdline", "ppid"]):
        if "claude" in (p.info["name"] or "").lower() and re.search(r"harness\.json", " ".join(p.info["cmdline"] or [])):
            found[p.pid] = p.info["ppid"]
    return [p for p, up in found.items() if up not in found]


def reserved():
    """How many sessions a real-work test that is busy now may open at any moment."""
    n = 0
    for f in glob.glob(PILOTS + "/busy*.json"):
        held = read_json(f) or {}
        try:
            alive = abs(psutil.Process(held["pid"]).create_time() - held["started"]) < 1
        except (psutil.Error, KeyError):
            alive = False
        if alive and re.match(r"(judge|run)\.py", held.get("what", "")):
            toml = os.path.join(os.path.dirname(f), "local.toml")
            m = re.search(r"^sessions\s*=\s*(\d+)", open(toml, encoding="utf-8").read(), re.M) if os.path.exists(toml) else None
            n = max(n, int(m.group(1)) if m else 1)
    return n


@contextlib.contextmanager
def door():
    """One at a time through here, so that two starts cannot both see the last free place. A lock whose owner is gone is taken over."""
    path = os.path.normpath(HERE + "/../out-slots.lock")
    while True:
        try:
            os.close(os.open(path, os.O_CREAT | os.O_EXCL))
            break
        except (FileExistsError, PermissionError):
            with contextlib.suppress(OSError):
                if time.time() - os.path.getmtime(path) > 60:
                    os.remove(path)
            time.sleep(0.2)
    try:
        yield
    finally:
        with contextlib.suppress(OSError):
            os.remove(path)


def open_session(command, cwd, env, stop=None):
    """Wait for a free place, then start the program."""
    while True:
        with door():
            ours = len(running())
            if max(ours, reserved()) < MOST and psutil.virtual_memory().available > 3e9:
                t = Terminal(command, cwd, env)
                with contextlib.suppress(psutil.Error):
                    psutil.Process(t.pid).nice(psutil.BELOW_NORMAL_PRIORITY_CLASS)
                time.sleep(0.3)  # until it is there to be counted
                return t
        if stop and stop():
            raise InterruptedError("stopped while waiting for a place")
        time.sleep(1.5)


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


def ask(model, effort, text, way="user", day="", keep="", stop=None):
    """The answer to `text`. `day`: the date the program tells the model, in place of today's (2023-05-30). `keep`: a file for the whole record."""
    home = f"{ROOT}/s/{uuid.uuid4().hex[:8]}"
    config, marks, cwd, sid = home + "/.claude", home + "/m", home + "/w", str(uuid.uuid4())
    os.makedirs(marks), os.makedirs(cwd)
    t = None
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
        if way == "user":
            write(home + "/system.txt", CFG["channel"]["system"])
            command += ["--system-prompt-file", home + "/system.txt", "--", text]
        else:
            write(home + "/question.txt", text)
            command += ["--system-prompt-file", home + "/question.txt"]
        began = time.time()
        t = open_session(command, cwd, env, stop)
        opened = time.time()
        mark = lambda e: read_json(f"{marks}/{e}")
        if way != "user":
            t.wait(lambda: mark("SessionStart") and re.search(r"^\s*❯", t.text(), re.M) and t.still(0.8), 90, "the prompt box")
            t.type("Answer now.")
        got = t.wait(lambda: mark("UserPromptSubmit"), 90, "the question to be taken")
        if way == "user" and got["prompt"].strip() != text.strip():
            raise Ended("the question did not arrive as it was")
        r = t.wait(lambda: mark("Stop") or mark("StopFailure"), CFG["channel"]["seconds"], "the answer")
        answered = time.time()
        if "last_assistant_message" not in r:
            words = json.dumps(r)
            raise LimitReached(words[:300]) if LIMIT.search(words) else Ended("the turn failed: " + words[-300:])
        find = lambda: next((slash(os.path.join(d, sid + ".jsonl")) for d, _, fs in os.walk(config + "/projects") if sid + ".jsonl" in fs), None)
        limits = lambda: ((mark("Status") or {}).get("rate_limits") or {}).get("seven_day") or {}
        stop_at = time.time() + 2
        while time.time() < stop_at and not limits():
            time.sleep(0.1)
        week = limits().get("used_percentage")
        t.close()
        path = find()
        if keep:
            os.makedirs(os.path.dirname(keep), exist_ok=True)
            shutil.copy(path, keep)
        got = record(path)
        said = got.pop("said")
        why = wrong(got, model) or (None if r["last_assistant_message"].strip() == said else "the record holds another answer than the one that was given")
        return {"text": said, **got, "effort": effort, "way": way, "week": week, "waited": round(opened - began, 1), "seconds": round(answered - opened, 1), "void": why}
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
