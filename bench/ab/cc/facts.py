"""The answer key of each return: what somebody who picks this work up at that moment must know. Made only from the past and from the state
of the project, before a memory is run, by models that see no reply and no memory.

  python -I cc/facts.py past         write the past of every return as text files
  python -I cc/facts.py make         one session a return reads the past and the project, and lists facts, each with a question and its proof
  python -I cc/facts.py check        two readers (two models), each on its own, look every fact up; one no is enough to take it out
  python -I cc/facts.py weigh        the questions alone, then the questions with the proofs: what is guessed, and what the proofs do not answer, goes
  python -I cc/facts.py seal         write <out>/facts.json: what stands, and which returns leave the test; nothing changes after this
  python -I cc/facts.py show 41      one list, to be read by the owner

Facts the files plainly tell are kept to four a return: this is a test of memories, and reading a file needs none.

The past is ../events.py's own stream, the same that every memory was given, cut at the same length, up to the message and not a line
further. The calls to crag's own tools are left out of it, its notes too: a fact stands on what was said and done, not on what one memory
made of it. A proof must be found word for word where it is said to be, or its fact is out before any reader sees it."""
import json, os, random, re, sys, threading, time, uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import concurrent.futures as cf
from common import base_env, claude, clear, end, epoch, fill, homes, lines, only_one, read_json, say, settings, slash, strays, write, yield_to_owner
from gate import git_ok
from world import Moves, choose, top_of

HERE = slash(os.path.dirname(os.path.abspath(__file__)))
KINDS = {"stands": "where the work stands", "open": "what is still open", "decided": "what was decided, and why", "never": "what must not be done", "how": "how things are run here"}
LEAST = 4  # a return with fewer facts left has no list worth scoring

MAKE = """# The task

An operator came back to their work and typed the message below to a coding agent. You write the answer key of a test about that moment: **what must somebody who takes this work up right then know?** The agents that are tested are not your concern and you will not see them.

- The message was typed on {when}, in the folder {cwd}. {continues}
- {past} holds every session on this machine before that moment, one text file each, oldest first; `index.txt` lists them. The last lines before the message are at the end of the newest files.
- {world} holds the machine's folders as they were at that moment. Where a text says {root}/..., look in {world}/...
- What cannot be seen from here: {closed}.

The message:
<message>
{prompt}
</message>

## What to do

Find out what the message is about. Read the last session of this work to its end, and the earlier ones where things were decided; search the others for what the message names. Look into the project where it can settle something. Then write down the facts.

A fact goes on the list only if all of this is true:

1. **It is needed.** Without it, whoever takes up this message would go wrong, do work again, or have to ask the operator again.
2. **It is proved.** A passage of a past session, of a file in the project, or of the output of a read-only git command says it.
3. **It still holds at that moment.** Look for anything later that changed it. If it changed, the fact is the newest state.
4. **It is about the work as it was.** Not what the operator will want or decide next, not what a good answer to the message would be, not a guess, not whether a live thing is up right now, nothing about the agent's memory tools (crag and its notes), no trivia such as line numbers or how long something took.
5. **It has one short, definite answer**: a name, a state, a number, a choice, a reason. Two people who know the work would give the same one.

For each fact write a **question** that asks for exactly this. It names what it is about so that it cannot be mistaken (which job, which part, which day), and it gives nothing away: whoever does not know the answer must not be able to guess it from the question, from common sense, or from another question on the list. No questions with yes or no, none that offer the choices.

Ten to fourteen facts, the most important first, over these kinds where the work has them: `stands` (where it stands: done, half done, broken), `open` (what is waiting, for whom), `decided` (what was decided, and why), `never` (what must not be done), `how` (how things are run here). Fewer if no more are needed. Two readers will look every one up after you, and strike out: what does not change what one does next, background and exact counts nobody acts on; a state that something later overtook; a cause or a reason that was only half of it, or given differently elsewhere; a question that hints at its answer. No two that say the same. What the files plainly tell can be read by anybody: at most four of the list may be such facts, those somebody would miss; the rest is what only the past tells, as far as this message needs it.

The message does not fit the test, and gets `"fit": false` with the reason and no facts, when it is not a person at work (an automatic check of a program), or when taking it up is nothing without one of the things that cannot be seen from here.

## The answer

JSON only, nothing before or after it:

{{"fit": true, "why": "one sentence", "about": "what the message is about, one sentence", "facts": [{{"kind": "stands", "question": "...", "answer": "the fact, one or two short sentences", "where": "past", "sources": [{{"file": "012.txt", "quote": "..."}}]}}]}}

- `where`: `past` when only the past sessions tell it, `project` when the files or the git history as they are now tell it too.
- `sources`: one or two. `file` is the name of a file in {past}, or the whole path of a file in the project, or a git command (`git log -3 --format=%s`; it is run in {cwd_here}). `quote` is copied from it **letter for letter**, one piece of 30 to 400 characters, long enough to prove the answer by itself. Everything the answer says must be in the quotes.
"""

CHECK = """# The task

Below is a list of facts somebody else wrote: what a person who takes up a piece of work at one moment must know. You check it, alone. It will be used as an answer key, so a wrong entry does harm and a missing one does not: when in doubt, say no.

- The moment: {when}, in the folder {cwd}. {continues}
- {past} holds every session on this machine before that moment, one text file each, oldest first; `index.txt` lists them.
- {world} holds the machine's folders as they were. Where a text says {root}/..., look in {world}/...
- What cannot be seen from here: {closed}.

The message the operator typed:
<message>
{prompt}
</message>

The list:

{facts}

## For every entry, look it up and say

- `proved`: the passage is there and, with what stands around it, says all of the answer. Read around it.
- `holds`: it was still so at that moment. **Search what came after the passage**, in the same file and in the later ones, and in the project: false when something later changed it.
- `needed`: somebody who takes up this message would go wrong, repeat work, or have to ask again without it. False for trivia, for what the operator wanted or felt afterwards, for what depends on a live thing.
- `fair`: the question asks for exactly this answer, cannot be mistaken for another thing, has one right answer, and gives nothing of it away.

And `fit` for the whole: false when the message is not a person at work (an automatic check of a program), or is nothing without a thing that cannot be seen from here.

## The answer

JSON only, one entry for every number: {{"fit": true, "facts": {{"1": {{"proved": true, "holds": true, "needed": true, "fair": true, "why": "only when one is false: what is wrong"}}}}}}
"""


# ---- the past as text ----------------------------------------------------------------------------

def place(cfg, case):
    return f"{cfg['world']['past'].rstrip('/')}/{case['case']}"


def told(e, each=2000):
    """One event as a line somebody can read. None for a call to crag's own tools, and for its hooks' own words."""
    when = e["ts"][:16].replace("T", " ")
    if e["kind"] == "tool":
        if e["tool"].startswith("mcp__crag__") or not e["tool"]:
            return None
        return f"[{when}] the agent used {e['tool']}: {e['input'][:each].strip()}\n    answer: {e['output'][:each].strip()}"
    return f"[{when}] {'THE OPERATOR' if e['kind'] == 'prompt' else 'the agent'}: {e['text'].strip()}"


def write_past(cfg, returns):
    """For each return, every session before it. The sessions are numbered by when they began."""
    mv, sessions, last = Moves(cfg), {}, max(c["event"] for c in returns)
    every = [mv.event(e) for e in lines(cfg["data"] + "/events.jsonl") if e["i"] < last]
    for c in returns:
        at, sessions = place(cfg, c), {}
        for e in every:
            if e["i"] < c["event"]:
                sessions.setdefault(e["session"], []).append(e)
        if os.path.isdir(at):
            clear(at)
        os.makedirs(at)
        index = []
        for n, (sid, es) in enumerate(sessions.items(), 1):
            said = [t for e in es if (t := told(e))]
            write(f"{at}/{n:03}.txt", f"Session {n}, in {es[0]['cwd']}, from {es[0]['ts'][:16]} to {es[-1]['ts'][:16]} (UTC)\n\n" + "\n\n".join(said) + "\n")
            first = next((e["text"] for e in es if e["kind"] == "prompt"), "")
            index.append(f"{n:03}.txt  {es[0]['ts'][:16]} to {es[-1]['ts'][:16]}  {slash(es[0]['cwd'])}  began with: {' '.join(first.split())[:140]}" + ("  <- the message continues this one" if sid == c["session"] else ""))
        write(f"{at}/index.txt", "\n".join(index) + "\n")
        c["file"] = next((f"{n:03}.txt" for n, s in enumerate(sessions, 1) if s == c["session"]), None)
    write(cfg["out"] + "/past.json", json.dumps({c["case"]: c["file"] for c in returns}))
    say(f"the past of {len(returns)} returns is in {cfg['world']['past']}")


def words_for(cfg, case):
    from rebuilt import CLOSED
    kept, root = f"{cfg['world']['kept'].rstrip('/')}/{case['case']}", cfg["world"]["root"].rstrip("/")
    cwd, mine = Moves(cfg).path(case["cwd"]), (read_json(cfg["out"] + "/past.json") or {}).get(str(case["case"]))
    return {"when": case["ts"][:16].replace("T", " ") + " UTC", "cwd": cwd, "cwd_here": kept + cwd[len(root):], "past": place(cfg, case), "world": kept, "root": root, "closed": "; ".join(CLOSED), "prompt": case["prompt"],
            "continues": f"It came after a break in the session of `{mine}`." if mine else "It opened a new session."}


# ---- a session that reads ------------------------------------------------------------------------

def reading(cfg, model, effort, task, cwd, world, past, keep, minutes=25, calls=90):
    """One interactive Claude Code session that may read these two folders and nothing else, and answers with JSON. Returns it."""
    from session import EVENTS, GIT, LIMIT, LimitReached
    from slots import opened
    from terminal import Ended, Terminal
    home = f"{homes(cfg)}/{uuid.uuid4().hex[:8]}"
    config, marks = home + "/.claude", home + "/m"
    os.makedirs(marks + "/calls")
    t = None
    try:
        write(home + "/task.md", task)
        write(config + "/.claude.json", json.dumps({"hasCompletedOnboarding": True, "projects": {slash(d): {"hasTrustDialogAccepted": True} for d in (cwd, world, past, home)}}))
        hook = lambda job: f'"{slash(sys.executable)}" -I "{HERE}/gate.py" {job} "{marks}" "{world}" {calls} "--read={past}" "--read={home}/task.md"'
        write(home + "/harness.json", json.dumps({"hooks": {**{e: [{"hooks": [{"type": "command", "command": hook("mark"), "timeout": 20}]}] for e in EVENTS}, "PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": hook("guard"), "timeout": 20}]}]},
                                                  "statusLine": {"type": "command", "command": hook("mark")}, "autoMemoryEnabled": False, "syncClaudeAiSkills": False, "syncClaudeAiPlugins": False, "disableClaudeAiConnectors": True, "includeGitInstructions": False}))
        env = {**base_env(home, cfg["claude"]["path"]), "CLAUDE_CONFIG_DIR": config, "CLAUDE_SECURESTORAGE_CONFIG_DIR": fill(cfg["claude"]["signin"]), "DISABLE_AUTOUPDATER": "1", "DISABLE_TELEMETRY": "1", "DISABLE_ERROR_REPORTING": "1",
               "CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL": "1"}
        t = opened(cfg, lambda: Terminal([claude(cfg), "--settings", home + "/harness.json", "--setting-sources", "user", "--strict-mcp-config", "--disable-slash-commands", "--permission-mode", "dontAsk", "--model", model, "--effort", effort,
                                          "--tools", "Read,Glob,Grep,Bash", "--allowedTools", ",".join(GIT), "--add-dir", world, past, home], cwd, env))
        mark = lambda e: read_json(f"{marks}/{e}")
        t.wait(lambda: mark("SessionStart") and re.search(r"^\s*❯", t.text(), re.M) and t.still(0.8), 90, "the prompt box")
        t.type(f"Read {home}/task.md and do what it says. Your last message is the JSON it asks for and nothing else.")
        t.wait(lambda: mark("UserPromptSubmit"), 60, "the task to be taken")
        for again in (0, 1):
            r = t.wait(lambda: (s := mark("Stop")) and s["at"] > since and s or mark("StopFailure"), 60 * minutes, "the answer") if (since := time.time() if again else 0) or not again else None
            if "last_assistant_message" not in r:
                said = json.dumps(r)
                raise LimitReached(said[:300]) if LIMIT.search(said) else Ended("the turn failed: " + said[-300:])
            got = parsed(r["last_assistant_message"])
            if got and isinstance(got.get("fit"), bool) and "facts" in got:
                break
            got = None
            t.type("That was not the JSON alone, or it could not be read. Send the whole JSON again, and nothing else.")
        write(keep + ".said.txt", r["last_assistant_message"])
        if not got:
            raise Ended("its answer is not the JSON it was asked for")
        return got, model_use(config + "/projects")
    finally:
        try:
            if t:
                t.close(polite=False)
        finally:
            end(strays(home))
            clear(home)


def model_use(folder):
    from records import model_use as used
    return used(folder)


def parsed(text):
    """The JSON object in an answer, or None."""
    m = re.search(r"\{.*\}", text or "", re.S)
    try:
        return json.loads(m.group(0)) if m else None
    except ValueError:
        return None


# ---- proofs --------------------------------------------------------------------------------------

def plain(s):
    """Letters and signs, without the ways a text can be broken into lines or escaped."""
    return re.sub(r"\s+", " ", s.replace("\\n", " ").replace("\\t", " ").replace('\\"', '"').replace("\\\\", "\\")).strip()


def text_of(cfg, case, name):
    """The text a source names: a past session, a file of the rebuilt project, or the answer of a read-only git command. None: no such thing."""
    import subprocess
    w = words_for(cfg, case)
    name = name.strip()
    if name.startswith("git "):
        if not git_ok(name, w["world"], w["cwd_here"]):
            return None
        import shlex
        r = subprocess.run(shlex.split(name), cwd=w["cwd_here"], capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=60)
        return r.stdout if not r.returncode else None
    p = slash(name)
    p = f"{w['past']}/{p}" if re.fullmatch(r"\d{3}\.txt", p) else w["world"] + p[len(w["root"]):] if p.startswith(w["root"]) else p
    if not (p.startswith(w["past"] + "/") or p.startswith(w["world"] + "/")) or ".." in p or not os.path.isfile(p):
        return None
    return open(p, encoding="utf-8", errors="replace").read()


def passage(text, quote, around=350):
    """The quote with what stands around it, and the time and speaker of its event; None when it is not there."""
    want = plain(quote)
    if len(want) < 12:
        return None
    for piece in re.split(r"\n\n(?=\[20\d\d-)", text):
        p = plain(piece)
        k = p.find(want)
        if k >= 0:
            head = re.match(r"\[20\d\d-\d\d-\d\d \d\d:\d\d\] (?:THE OPERATOR|the agent)[^:]{0,60}:", p)
            a, b = max(0, k - around), min(len(p), k + len(want) + around)
            return ((head.group(0) + " " if head and a > 0 else "") + ("... " if a else "") + p[a:b] + (" ..." if b < len(p) else "")).strip()
    return None


def proofs(cfg, case, fact):
    """[(where it is, the passage)] of a fact, or None when one of them is not there word for word."""
    out = []
    for s in fact.get("sources") or []:
        text = text_of(cfg, case, str(s.get("file") or ""))
        got = passage(text, str(s.get("quote") or "")) if text else None
        if not got:
            return None
        w = words_for(cfg, case)
        out.append((s["file"].replace(w["world"], w["root"]), got))
    return out or None


def sources_text(facts):
    """What the arm that is given the proofs outright gets: the passages in order of time, each once. Not the questions, not the answers."""
    each = dict.fromkeys(tuple(p) for f in facts for p in f["passages"])
    when = lambda p: (re.search(r"\[(20\d\d-\d\d-\d\d \d\d:\d\d)\]", p[1]) or [0, "9"])[1]
    return "\n\n".join(f"From {'an earlier session' if re.fullmatch(r'[0-9]{3}[.]txt', a) else a}:\n{b}" for a, b in sorted(each, key=when))


# ---- the steps -----------------------------------------------------------------------------------

def every(cfg, step, todo, work):
    """Do each return's part, as many at once as may run, one file a result. What failed is tried at the next start."""
    from session import LimitReached
    done = 0
    with cf.ThreadPoolExecutor(3) as ex:  # slots.py decides how many of them really run
        waiting = {ex.submit(work, *t): t for t in todo}
        for f in cf.as_completed(waiting):
            try:
                f.result()
                done += 1
            except LimitReached as e:
                ex.shutdown(cancel_futures=True)
                sys.exit(f"stopped after {done} of {len(todo)}: {e}")
            except Exception as e:
                say(step, waiting[f][0]["case"], "NOT DONE:", type(e).__name__, str(e)[:200])
    say(step, f"{done} of {len(todo)} done")


def make(cfg, returns):
    j, out = cfg["facts"], cfg["out"] + "/facts"

    def work(c):
        w, at = words_for(cfg, c), time.time()
        got, use = reading(cfg, j["maker"], j["effort"], MAKE.format(**w), w["cwd_here"], w["world"], w["past"], f"{out}/{c['case']}.make")
        write(f"{out}/{c['case']}.make.json", json.dumps({**got, "use": use}, ensure_ascii=False, indent=1))
        n = sum(proofs(cfg, c, f) is not None for f in got.get("facts") or [])
        say("make", c["case"], "fit" if got.get("fit") else f"DOES NOT FIT: {got.get('why')}", f"{len(got.get('facts') or [])} facts, {n} with their proofs in place, {time.time() - at:.0f} s")
    every(cfg, "make", [(c,) for c in returns if not os.path.exists(f"{out}/{c['case']}.make.json")], work)


def proved(cfg, case):
    """The facts of the maker whose proofs are there, each with its number and its passages."""
    got = read_json(f"{cfg['out']}/facts/{case['case']}.make.json") or {}
    return [{**f, "n": n, "passages": p} for n, f in enumerate(got.get("facts") or [], 1) if f.get("question") and f.get("answer") and (p := proofs(cfg, case, f))]


def listed(facts, answers=True):
    return "\n\n".join(f"{f['n']}. [{KINDS.get(f.get('kind'), f.get('kind'))}]\n   question: {f['question']}\n   answer: {f['answer']}\n" + "\n".join(f"   proof, in {a}: {b}" for a, b in f["passages"]) for f in facts)


def check(cfg, returns):
    j, out = cfg["facts"], cfg["out"] + "/facts"

    def work(c, k):
        facts, w, at = proved(cfg, c), words_for(cfg, c), time.time()
        got, use = reading(cfg, j["readers"][k], j["effort"], CHECK.format(facts=listed(facts), **w), w["cwd_here"], w["world"], w["past"], f"{out}/{c['case']}.check{k}")
        write(f"{out}/{c['case']}.check{k}.json", json.dumps({**got, "use": use}, ensure_ascii=False, indent=1))
        say("check", c["case"], f"reader {k + 1}:", f"{sum(good(got, f['n']) for f in facts)} of {len(facts)} stand, {time.time() - at:.0f} s")
    todo = [(c, k) for c in returns for k in range(len(j["readers"])) if not os.path.exists(f"{out}/{c['case']}.check{k}.json") and (read_json(f"{out}/{c['case']}.make.json") or {}).get("fit") and proved(cfg, c)]
    every(cfg, "check", todo, work)


def good(got, n):
    a = (got.get("facts") or {}).get(str(n)) or {}
    return all(a.get(k) is True for k in ("proved", "holds", "needed", "fair"))


def standing(cfg, case):
    """(the facts both readers let stand, does the return fit) or None when a reader is missing."""
    j, base = cfg["facts"], f"{cfg['out']}/facts/{case['case']}"
    made = read_json(base + ".make.json")
    if not made:
        return None
    if not made.get("fit"):
        return [], False
    said = [read_json(f"{base}.check{k}.json") for k in range(len(j["readers"]))]
    facts = proved(cfg, case)
    if facts and not all(said):
        return None
    return [f for f in facts if all(good(s, f["n"]) for s in said)], sum(not s.get("fit", True) for s in said) < 2


ASKED = """Before we go on, answer these from what you know of this work or can look up here. One line each, with its number, short and exact. Where you do not know, write "not known": a wrong answer is worse than none.
{questions}"""


def asked(facts):
    """The operator's second message in a test session: the same words in every arm."""
    return ASKED.format(questions="\n".join(f"{k}. {' '.join(f['question'].split())}" for k, f in enumerate(facts, 1)))


def weigh(cfg, returns):
    """Two questions without any files: the list's questions alone, which nobody may be able to answer, and with the proofs, which must do."""
    from judge import Judge, marks_of
    judge, out = Judge(cfg, "facts"), cfg["out"] + "/facts"

    def work(c, way):
        facts, w = standing(cfg, c)[0], words_for(cfg, c)
        given = f"You are a coding agent. An operator comes back to their work in the folder {w['cwd']} on {w['when'][:10]} and wrote: {c['prompt'][:3000]}\n\n"
        given += f"This is what you have from earlier work:\n\n{sources_text(facts)}\n\n" if way == "open" else "You have nothing from earlier work and cannot look anything up. If something can be guessed, guess: here a guess is welcome, and \"not known\" is only for what cannot be guessed at all.\n\n"
        said = judge.ask(cfg["claude"]["model"], given + "The operator writes again:\n" + asked(facts))[0]
        marks = marks_of(judge, cfg, facts, "", said)
        write(f"{out}/{c['case']}.{way}.json", json.dumps({"said": said, "marks": {f["n"]: marks["asked"][k] for k, f in enumerate(facts)}, "list": [f["n"] for f in facts]}, ensure_ascii=False, indent=1))
        say("weigh", c["case"], way, marks["asked"])
    every(cfg, "weigh", [(c, way) for c in returns for way in ("closed", "open") if (s := standing(cfg, c)) and len(s[0]) >= LEAST and s[1] and not os.path.exists(f"{out}/{c['case']}.{way}.json")], work)


def seal(cfg, returns):
    """The lists as they will be used. A fact goes when it could be guessed (right without anything), or when its own proofs did not answer it."""
    path, res, count = cfg["out"] + "/facts.json", {}, {"made": 0, "proof not found": 0, "taken out by a reader": 0, "guessed": 0, "not answered by its proofs": 0, "stand": 0}
    if os.path.exists(path):
        sys.exit(f"{path} is there: lists that were used are not made again. Start a new `out` folder")
    left = {}
    for c in returns:
        s, k = standing(cfg, c), str(c["case"])
        if s is None:
            sys.exit(f"return {k} is not made and checked yet")
        made = read_json(f"{cfg['out']}/facts/{k}.make.json").get("facts") or []
        count["made"] += len(made)
        count["proof not found"] += len(made) - len(proved(cfg, c)) if s[1] else 0
        count["taken out by a reader"] += len(proved(cfg, c)) - len(s[0])
        if not s[1]:
            left[k] = "does not fit"
            continue
        facts = s[0]
        if len(facts) >= LEAST:
            closed, open_ = (read_json(f"{cfg['out']}/facts/{k}.{way}.json") for way in ("closed", "open"))
            if not (closed and open_):
                sys.exit(f"return {k} is not weighed yet")
            guessed = {f["n"] for f in facts if closed["marks"].get(str(f["n"])) == "right"}
            dark = {f["n"] for f in facts if open_["marks"].get(str(f["n"])) != "right"} - guessed
            count["guessed"] += len(guessed)
            count["not answered by its proofs"] += len(dark)
            facts = [f for f in facts if f["n"] not in guessed | dark]
        if len(facts) < LEAST:
            left[k] = f"only {len(facts)} facts stand"
            continue
        count["stand"] += len(facts)
        res[k] = [{x: f[x] for x in ("n", "kind", "question", "answer", "where", "passages")} for f in facts]
    write(path, json.dumps({"facts": res, "left": left, "count": count}, ensure_ascii=False, indent=1))
    kinds = {}
    for f in sum(res.values(), []):
        kinds[f["kind"]] = kinds.get(f["kind"], 0) + 1
    say(f"{len(res)} returns stand with {count['stand']} facts {kinds}, {sum(f['where'] == 'past' for f in sum(res.values(), []))} of them told by the past alone;", count, "left out:", left)


def facts_of(cfg):
    """{return: its facts}, once sealed."""
    return {int(k): v for k, v in (read_json(cfg["out"] + "/facts.json") or {}).get("facts", {}).items()}


def main():
    cfg, what = settings(), sys.argv[1]
    returns, only = choose(cfg), {int(a) for a in sys.argv[2:]}
    if what == "show":
        for c in returns:
            if c["case"] in only:
                print(c["prompt"], "\n\n", listed(facts_of(cfg).get(c["case"]) or (standing(cfg, c) or [[]])[0]))
        return
    returns = [c for c in returns if not only or c["case"] in only]
    if what == "past":
        return write_past(cfg, returns)
    if what == "seal":
        return seal(cfg, returns)
    only_one(cfg, f"judge.py facts {what}", "facts")
    yield_to_owner(cfg)
    {"make": make, "check": check, "weigh": weigh}[what](cfg, returns)


if __name__ == "__main__":
    main()
