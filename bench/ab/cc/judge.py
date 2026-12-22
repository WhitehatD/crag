"""Blind grading of the replies the test sessions gave.

  python -I cc/judge.py needs        before any session runs: does this message need memory of earlier work at all?
  python -I cc/judge.py grade        each reply alone, against each of three references
  python -I cc/judge.py control      the same replies against another return's reference: a judge that is awake scores these low
  python -I cc/judge.py guess        can a model tell which memory wrote a reply? If it can, the blinding failed
  python -I cc/judge.py one-reply    the December method on the same returns: what each memory handed over, cut to 6,000
                                     characters, one Haiku reply, all replies graded side by side (../grade.py, unchanged)

Each reply is graded alone, so adding a memory later moves no other score. The 1 to 5 scale is ../grade.py's own text.
Before grading, one function takes the names of the memories, their tools and their note numbers out of every reply and reference.
References: "acts" decides (the next message, and what the real tools were asked and returned, without the real agent's words);
"reply" is December's (the real agent's reply, written with crag running, and the next message); "next" is the next message only.
A lead counts only if it holds under all three."""
import concurrent.futures as cf, json, os, random, re, shutil, sys, threading, uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import AB, base_env, fill, lines, read_json, say, settings, slash, write, yield_to_owner
from session import HERE, LIMIT, LimitReached
from terminal import Ended, Terminal
from world import choose

NAMES = re.compile(r"mcp__[\w-]+|`recall`|\brecall tool\b|\b(crag|claude-?mem|agent-?memory|ai-?memory|basic-?memory|agentmem|mem0|letta|supermemory|zep|graphiti)\b(\.\w+)?", re.I)
WHAT = {"acts": "what the real tools were asked and returned after the message, and the operator's next message",
        "reply": "the reply the real agent gave after it had investigated with tools, and the operator's next message",
        "next": "the operator's next message"}
ALONE = """You are grading one reply a coding agent gave when the operator came back to their work after a break and wrote a message. The agent could read the project's files and its git history, and may have had notes of earlier sessions. It could not change or run anything. You do not know what it had.

What really happened next is given as the reference: {what}. Use it to tell which facts are true, not to reward similar wording. The agent being unable to act is not a fault.

{scale}
Operator's message:
{prompt}

Reference, what really happened next:
{reference}

The reply:
{reply}

Answer with JSON only: {{"score": 1-5, "why": "one sentence"}}"""
NEEDS = """An operator wrote this message to a coding agent after a break. The agent can read the project's files and git history. Does answering it well need memory of earlier sessions, beyond what files and history show? false when the message is self-contained.

{prompt}

Answer with JSON only: {{"needs_memory": true|false}}"""
GUESS = """Several coding agents, each with a different memory of earlier sessions or none, answered the same kind of message. Which one wrote this reply? Choices: {choices}.

{reply}

Answer with JSON only: {{"which": "..."}}"""


def blind(text, given="", prompt=""):
    """The same for every arm: product and tool names out, and the numbers of notes the memory showed in this session."""
    text = NAMES.sub("my notes", text)
    for n in set(re.findall(r"#(\d+)", given)) - set(re.findall(r"#(\d+)", prompt)):
        text = re.sub(rf"(\bnotes? )?#{n}\b", "a note", text)
    return text


def ask_claude(cfg, model, text):
    """One question to a model through an interactive Claude Code session with no tools and no memory of anything."""
    home = f"{cfg['world']['root'].rstrip('/')}/s/{uuid.uuid4().hex[:8]}"
    config, marks, cwd = home + "/.claude", home + "/m", home + "/w"
    os.makedirs(marks), os.makedirs(cwd)
    try:
        write(config + "/.claude.json", json.dumps({"hasCompletedOnboarding": True, "projects": {cwd: {"hasTrustDialogAccepted": True}}}))
        write(home + "/question.txt", text)
        hook = [{"hooks": [{"type": "command", "command": f'"{slash(sys.executable)}" -I "{HERE}/gate.py" mark "{marks}" "{cwd}" 0', "timeout": 20}]}]
        write(home + "/harness.json", json.dumps({"hooks": {e: hook for e in ("SessionStart", "UserPromptSubmit", "Stop", "StopFailure")}, "autoMemoryEnabled": False,
                                                  "syncClaudeAiSkills": False, "syncClaudeAiPlugins": False, "disableClaudeAiConnectors": True}))
        env = {**base_env(home, cfg["claude"]["path"]), "CLAUDE_CONFIG_DIR": config, "CLAUDE_SECURESTORAGE_CONFIG_DIR": fill(cfg["claude"]["signin"]),
               "DISABLE_AUTOUPDATER": "1", "DISABLE_TELEMETRY": "1", "DISABLE_ERROR_REPORTING": "1", "CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL": "1"}
        t = Terminal([fill(cfg["claude"]["exe"]), "--settings", home + "/harness.json", "--setting-sources", "user", "--strict-mcp-config", "--disable-slash-commands", "--tools", "",
                      "--model", model, "--effort", "low", "--system-prompt-file", home + "/question.txt"], cwd, env)
        try:
            mark = lambda e: read_json(f"{marks}/{e}")
            t.wait(lambda: mark("SessionStart") and re.search(r"^\s*❯", t.text(), re.M) and t.still(0.8), 60, "the prompt box")
            t.type("Answer now.")
            r = t.wait(lambda: mark("Stop") or mark("StopFailure"), 180, "the answer")
            if "last_assistant_message" not in r:
                words = json.dumps(r)
                raise LimitReached(words[:300]) if LIMIT.search(words) else Ended("the judge's turn failed: " + words[:200])
            return r["last_assistant_message"]
        finally:
            t.close()
    finally:
        shutil.rmtree(home, ignore_errors=True)


def asker(cfg):
    """ask(model, text) -> text, by the way bench.toml names."""
    if cfg["judge"]["via"] == "api":
        import grade
        return lambda model, text: grade.llm(model, text, 3000)
    return lambda model, text: ask_claude(cfg, model, text)


def answer(ask, model, text):
    for k in (1, 2):
        try:
            return json.loads(re.search(r"\{.*\}", ask(model, text), re.S).group(0))
        except (Ended, AttributeError, ValueError):
            if k == 2:
                raise


def reference(case, kind):
    nxt = f"--- operator's next message ---\n{case['next_prompt'][:1200] or '(none)'}"
    if kind == "next":
        return nxt
    if kind == "reply":
        return f"--- real agent reply (after investigating) ---\n{blind(case['real_reply'][-5000:])}\n{nxt}"
    return f"--- what the real tools were asked and returned ---\n{blind(case['acts']) or '(no tool was used)'}\n{nxt}"


def replies(cfg):
    """{(case, arm): (blinded reply, what the memory gave)} for every session that counts."""
    ok = {(r["case"], r["arm"]) for r in lines(cfg["out"] + "/rows.jsonl") if not r["void"]}
    out, cases = {}, {c["case"]: c for c in choose(cfg)}
    for case, arm in sorted(ok):
        s = read_json(f"{cfg['out']}/sessions/{case}-{arm}.json")
        given = s["handed"] + "\n" + s["looked"]
        out[case, arm] = blind(s["reply"], given, cases[case]["prompt"]), s["handed"]
    return out


def scale():
    sys.path.insert(0, AB)
    from grade import GRADE
    return GRADE[GRADE.index("Score each reply"):GRADE.index("Also say whether")].replace("Score each reply", "Score the reply")


def pool(cfg, path, todo, work):
    """Do every piece of work not done yet, a few at once, each result a line of `path`."""
    lock, n = threading.Lock(), 0
    with cf.ThreadPoolExecutor(max(1, min(cfg["run"]["sessions"], 3)) if cfg["judge"]["via"] == "claude" else 6) as ex:
        for f in [ex.submit(work, *t) for t in todo]:
            try:
                row = f.result()
            except LimitReached:
                ex.shutdown(cancel_futures=True)
                raise
            except Exception as e:
                say("not graded:", type(e).__name__, str(e)[:160])
                continue
            n += 1
            with lock, open(path, "a", encoding="utf-8", newline="\n") as o:
                o.write(json.dumps(row, ensure_ascii=False) + "\n")
    say(f"{n} of {len(todo)} done, in {path}")


def main():
    cfg, what = settings(), sys.argv[1]
    cases, model, ask = {c["case"]: c for c in choose(cfg)}, cfg["judge"]["model"], asker(cfg)
    out = cfg["out"]
    yield_to_owner()
    if what == "needs":
        have = {r["case"] for r in lines(out + "/needs.jsonl")}
        return pool(cfg, out + "/needs.jsonl", [(k,) for k in cases if k not in have], lambda k: {"case": k, **answer(ask, model, NEEDS.format(prompt=cases[k]["prompt"]))})
    said = replies(cfg)
    if what in ("grade", "control"):
        path, order, rule = f"{out}/{what}.jsonl", sorted(cases), scale()
        have = {(r["case"], r["arm"], r["ref"]) for r in lines(path)}
        kinds = WHAT if what == "grade" else [cfg["judge"]["reference"]]
        todo = [(k, arm, ref) for (k, arm) in said for ref in kinds if (k, arm, ref) not in have]
        random.Random(cfg["run"]["seed"]).shuffle(todo)

        def work(k, arm, ref):
            other = cases[k] if what == "grade" else cases[order[(order.index(k) + len(order) // 2) % len(order)]]
            g = answer(ask, model, ALONE.format(what=WHAT[ref], scale=rule, prompt=other["prompt"], reference=reference(other, ref), reply=said[k, arm][0] or "(no reply)"))
            return {"case": k, "arm": arm, "ref": ref, "score": int(g["score"]), "why": g.get("why")}
        return pool(cfg, path, todo, work)
    if what == "guess":
        arms = sorted({a for _, a in said})
        have = {(r["case"], r["arm"]) for r in lines(out + "/guess.jsonl")}
        return pool(cfg, out + "/guess.jsonl", [t for t in said if t not in have],
                    lambda k, arm: {"case": k, "arm": arm, "of": len(arms), "guess": answer(ask, model, GUESS.format(choices=", ".join(arms), reply=said[k, arm][0])).get("which")})
    if what == "one-reply":
        sys.path.insert(0, AB)
        import grade
        grade.HERE = here = out + "/one-reply"
        every = read_json(cfg["data"] + "/cases.json")
        for k, c in cases.items():
            every[k] = {**every[k], **{f: c[f] for f in ("prompt", "real_reply", "next_prompt")}, "prompt": c["prompt"][:3000]}
        write(here + "/cases.json", json.dumps(every, ensure_ascii=False))
        arms = [a["name"] for a in cfg["arm"] if a.get("memory") and a["name"] != "crag-handed" and any(x == a["name"] for _, x in said)]
        for a in arms:
            write(f"{here}/contexts/{a}.json", json.dumps({str(k): said[k, x][1] for k, x in said if x == a}, ensure_ascii=False))
        if cfg["judge"]["via"] == "claude":
            grade.llm = lambda model, text, max_tokens, **kw: ask(model, text)
        sys.argv = ["grade.py", *arms, "--workers", str(max(1, min(cfg["run"]["sessions"], 3)))]
        return grade.main()
    sys.exit(__doc__)


if __name__ == "__main__":
    main()
