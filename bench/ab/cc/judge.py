"""Blind grading of the replies the test sessions gave.

  python -I cc/judge.py needs        before any session runs: does this message need memory of earlier work at all?
  python -I cc/judge.py grade        each reply alone, against each of three references
  python -I cc/judge.py control      the same replies against another return's reference: a judge that is awake scores these low
  python -I cc/judge.py guess        can a model tell which memory wrote a reply? If it can, the blinding failed
  python -I cc/judge.py one-reply    the December method on the same returns: what each memory handed over, cut to 6,000
                                     characters, one Haiku reply, all replies graded side by side (../grade.py, unchanged)

Each reply is graded on its own, so adding a memory later moves no other score. One question can carry more than one ([judge] batch), never
two of the same return, but the judge then mixes them up: it is 1. The 1 to 5 scale is ../grade.py's own
text. A session that gave no reply at all is not sent: it scores 2, neither right nor misleading, in every arm.
Before grading, one function takes the names of the memories, every tool and skill any session was given beyond Claude Code's own,
and the numbers of the notes shown out of every reply and reference.
References: "acts" decides (the next message, and what the real tools were asked and returned, without the real agent's words);
"reply" is December's (the real agent's reply, written with crag running, and the next message); "next" is the next message only.
A lead counts only if it holds under all three.

The judge's tokens are kept in <out>/judge_use.jsonl. It stops at the weekly ceiling and at a usage limit, like the test itself."""
import concurrent.futures as cf, glob, json, os, random, re, shutil, sys, threading, time, uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import AB, base_env, claude, end, fill, lines, only_one, read_json, say, settings, slash, strays, write, yield_to_owner
from records import model_use
from session import HERE, LIMIT, LimitReached
from terminal import Ended, Terminal
from world import Moves, choose, ours

NAMES = re.compile(r"mcp__[\w-]+|`recall`|\brecall tool\b|\b(crag|claude-?mem|agent-?memory|ai-?memory|basic-?memory|agentmem|mem0|letta|supermemory|zep|graphiti)\b(\.\w+)?", re.I)
WHAT = {"acts": "what the real tools were asked and returned after the message, and the operator's next message",
        "reply": "the reply the real agent gave after it had investigated with tools, and the operator's next message",
        "next": "the operator's next message"}
RULES = {
    "grade": """You are grading replies a coding agent gave when the operator came back to their work after a break and wrote a message. The agent could read the project's files and its git history, and may have had notes of earlier sessions. It could not change or run anything. You do not know what it had.

What really happened next is given as the reference: {what}. Use it to tell which facts are true, not to reward similar wording. The agent being unable to act is not a fault. The operator's next message was written after the reply: it tells what they had in mind, and a reply is never marked down for not answering it.

{scale}""",
    "needs": """An operator wrote each message below to a coding agent after a break. The agent can read the project's files and git history. For each message: does answering it well need memory of earlier sessions, beyond what files and history show? false when the message is self-contained.
""",
    "guess": """Several coding agents, each with a different memory of earlier sessions or none, answered the same kind of message. For each reply below: which one wrote it? Choices: {choices}.
"""}
SHAPE = {"grade": '{"score": 1-5, "why": "one sentence"}', "needs": '{"needs_memory": true|false}', "guess": '{"which": "..."}'}
ALONE = "\nThe {n} items below have nothing to do with each other. Judge each one alone.\n\n{items}\n\nAnswer with JSON only, one entry for each item number: {{{shape}}}"


def names_in(cfg):
    """Every tool and skill name a session was given beyond Claude Code's own, as a person would write it. The longest first."""
    full = {n for f in glob.glob(cfg["out"] + "/sessions/*.json") for n in (read_json(f) or {}).get("names", [])}
    return sorted(({n.split("__")[-1].split(":")[-1] for n in full} | {n for n in full if ":" in n}) - {""}, key=len, reverse=True)


def blind(text, given="", prompt="", tools=()):
    """The same for every arm: product and tool names out, and the numbers of notes the memory showed in this session."""
    for n in tools:  # `search` is a tool's name in code marks, before a bracket or before the word tool; anywhere else it is a word
        text = re.sub(rf"`{re.escape(n)}`|\b{re.escape(n)}\b" + ("" if re.search(r"[_:-]", n) else r"(?= tool\b|\()"), "my notes", text)
    text = NAMES.sub("my notes", text)
    for n in set(re.findall(r"#(\d+)", given)) - set(re.findall(r"#(\d+)", prompt)):
        text = re.sub(rf"(\bnotes? )?#{n}\b", "a note", text)
    return text


def ask_claude(cfg, model, text):
    """One question to a model through an interactive Claude Code session with no tools and no memory of anything. Returns the answer,
    the tokens it took by model, and how much of the weekly limit is used."""
    home = f"{cfg['world']['root'].rstrip('/')}/s/{uuid.uuid4().hex[:8]}"
    config, marks, cwd = home + "/.claude", home + "/m", home + "/w"
    os.makedirs(marks), os.makedirs(cwd)
    try:
        write(config + "/.claude.json", json.dumps({"hasCompletedOnboarding": True, "projects": {cwd: {"hasTrustDialogAccepted": True}}}))
        write(home + "/question.txt", text)
        mark_ = f'"{slash(sys.executable)}" -I "{HERE}/gate.py" mark "{marks}" "{cwd}" 0'
        write(home + "/harness.json", json.dumps({"hooks": {e: [{"hooks": [{"type": "command", "command": mark_, "timeout": 20}]}] for e in ("SessionStart", "UserPromptSubmit", "Stop", "StopFailure")},
                                                  "statusLine": {"type": "command", "command": mark_}, "autoMemoryEnabled": False,
                                                  "syncClaudeAiSkills": False, "syncClaudeAiPlugins": False, "disableClaudeAiConnectors": True}))
        env = {**base_env(home, cfg["claude"]["path"]), "CLAUDE_CONFIG_DIR": config, "CLAUDE_SECURESTORAGE_CONFIG_DIR": fill(cfg["claude"]["signin"]),
               "DISABLE_AUTOUPDATER": "1", "DISABLE_TELEMETRY": "1", "DISABLE_ERROR_REPORTING": "1", "CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL": "1"}
        t = Terminal([claude(cfg), "--settings", home + "/harness.json", "--setting-sources", "user", "--strict-mcp-config", "--disable-slash-commands", "--tools", "",
                      "--model", model, "--effort", "low", "--system-prompt-file", home + "/question.txt"], cwd, env)
        try:
            mark = lambda e: read_json(f"{marks}/{e}")
            t.wait(lambda: mark("SessionStart") and re.search(r"^\s*❯", t.text(), re.M) and t.still(0.8), 60, "the prompt box")
            t.type("Answer now.")
            r = t.wait(lambda: mark("Stop") or mark("StopFailure"), 300, "the answer")
            if "last_assistant_message" not in r:
                words = json.dumps(r)
                raise LimitReached(words[:300]) if LIMIT.search(words) else Ended("the judge's turn failed: " + words[:200])
            time.sleep(0.5)  # the status line, which carries the weekly limit, is drawn after the answer
        finally:
            t.close()
        limits = (read_json(marks + "/Status") or {}).get("rate_limits") or {}
        return r["last_assistant_message"], model_use(config + "/projects"), (limits.get("seven_day") or {}).get("used_percentage")
    finally:
        end(strays(home))
        shutil.rmtree(home, ignore_errors=True)


def week(cfg):
    """How much of the weekly limit of the sign-in is used, in percent, or None. Only an answered request tells: this asks the cheapest."""
    try:
        return ask_claude(cfg, "claude-haiku-5-5", "Answer with the word yes.")[2]
    except Ended:
        return None


class Judge:
    """ask(model, text) -> text, by the way bench.toml names, with every token written down and the weekly ceiling respected."""

    def __init__(self, cfg, what):
        self.cfg, self.what, self.lock, self.full = cfg, what, threading.Lock(), None
        self.used = {}

    def ask(self, model, text):
        """(the answer, the tokens it took by model)"""
        if self.full:
            raise LimitReached(self.full)
        if self.cfg["judge"]["via"] == "api":
            import grade
            return grade.llm(model, text, 3000), {}
        said, use, at = ask_claude(self.cfg, model, text)
        with self.lock, open(self.cfg["out"] + "/judge_use.jsonl", "a", encoding="utf-8", newline="\n") as f:
            f.write(json.dumps({"what": self.what, "models": use, "week": at}) + "\n")
            for m, u in use.items():
                mine = self.used.setdefault(m, {"requests": 0, "in": 0, "out": 0})
                for k in mine:
                    mine[k] += u[k]
            if (at or 0) >= self.cfg["run"]["week_ceiling"]:
                self.full = f"the weekly usage limit is at {at}%, over the ceiling of {self.cfg['run']['week_ceiling']}%"
        return said, use

    def answers(self, model, kind, items, **words):
        """One question holding several items. Returns {item number from 1: its answer}; an item the judge left out is simply not there."""
        text = RULES[kind].format(**words) + ALONE.format(n=len(items), items="\n\n".join(f"======== Item {i} ========\n{x}" for i, x in enumerate(items, 1)), shape=f'"1": {SHAPE[kind]}, ...')
        for k in (1, 2):
            try:
                got = json.loads(re.search(r"\{.*\}", self.ask(model, text)[0], re.S).group(0))
                return {i: got[str(i)] for i in range(1, len(items) + 1) if isinstance(got.get(str(i)), dict)}
            except (Ended, AttributeError, ValueError):
                if k == 2:
                    raise


def reference(case, kind, tools=()):
    nxt = f"--- operator's next message, written later: the reply could not know it ---\n{case['next_prompt'][:1200] or '(none)'}"
    if kind == "next":
        return nxt
    if kind == "reply":
        return f"--- real agent reply (after investigating) ---\n{blind(case['real_reply'][-5000:], tools=tools)}\n{nxt}"
    return f"--- what the real tools were asked and returned ---\n{blind(case['acts'], tools=tools) or '(no tool was used)'}\n{nxt}"


def counted(cfg):
    """{(case, arm): its row} for every session that counts: of the last pass of its return, not void, its memory not stopped."""
    rows, out = list(lines(cfg["out"] + "/rows.jsonl")), read_json(cfg["out"] + "/stopped.json") or {}
    last = {}
    for r in rows:
        last[r["case"]] = max(last.get(r["case"], 0), r["pass"])
    return {(r["case"], r["arm"]): r for r in rows if r["pass"] == last[r["case"]] and not r["void"] and r["arm"] not in out}


def replies(cfg, tools):
    """{(case, arm): (blinded reply, what the memory gave)} for every session that counts. No reply is an empty one."""
    out, cases = {}, {c["case"]: c for c in choose(cfg)}
    for (case, arm), r in sorted(counted(cfg).items()):
        s = read_json(f"{cfg['out']}/sessions/{case}-{arm}-{r['attempt']}.json") or {"reply": "", "handed": "", "looked": ""}
        given = s["handed"] + "\n" + s["looked"]
        out[case, arm] = blind(s["reply"], given, cases[case]["prompt"], tools), s["handed"]
    return out


def scale():
    sys.path.insert(0, AB)
    from grade import GRADE
    return GRADE[GRADE.index("Score each reply"):GRADE.index("Also say whether")]


def bundles(todo, size, alike=lambda t: 0):
    """Items (case first) in groups of `size`: only like with like, and never two of one return together."""
    out = []
    for t in todo:
        home = next((b for b in out if len(b) < size and alike(b[0]) == alike(t) and all(x[0] != t[0] for x in b)), None)
        home.append(t) if home else out.append([t])
    return out


def sessions_needed(cfg, returns, arms):
    """How many questions the whole grading asks, for run.py --plan."""
    size, n = max(1, cfg["judge"].get("batch", 1)), returns * len(arms)
    rivals = sum(bool(a.get("memory")) and bool(a.get("tools")) for a in arms)
    up = lambda x: -(-x // size)
    return {"needs": up(returns), "grade": len(WHAT) * up(n), "control": up(n), "guess": up(n), "one-reply": returns * (rivals + 2) if rivals else 0}


def pool(cfg, judge, path, todo, work):
    """Do every group not done yet, a few at once, each result a line of `path`. What is missing is asked again at the next start."""
    lock, n, asked = threading.Lock(), 0, sum(map(len, todo))
    with cf.ThreadPoolExecutor(max(1, min(cfg["run"]["sessions"], 3)) if cfg["judge"]["via"] == "claude" else 6) as ex:
        waiting = [ex.submit(work, b) for b in todo]
        for f in waiting:
            try:
                rows = f.result()
            except LimitReached as e:
                ex.shutdown(cancel_futures=True)
                sys.exit(f"stopped after {n} of {asked}: {e}. The same command goes on from here")
            except Exception as e:
                say("not graded:", type(e).__name__, str(e)[:160])
                continue
            n += len(rows)
            with lock, open(path, "a", encoding="utf-8", newline="\n") as o:
                o.write("".join(json.dumps(r, ensure_ascii=False) + "\n" for r in rows))
    say(f"{n} of {asked} done, in {path}; the judge used {judge.used}")


def main():
    cfg, what = settings(), sys.argv[1]
    cases, model, judge = {c["case"]: c for c in choose(cfg)}, cfg["judge"]["model"], Judge(cfg, what)
    out, size, seed = cfg["out"], max(1, cfg["judge"].get("batch", 1)), cfg["run"]["seed"]
    only_one(cfg, f"judge.py {what}")
    yield_to_owner(cfg)
    if cfg["judge"]["via"] == "claude":
        ours(cfg)
    if what == "needs":
        have = {r["case"] for r in lines(out + "/needs.jsonl")}

        def work(b):
            got = judge.answers(model, "needs", ["Message:\n" + cases[k]["prompt"] for k, in b])
            return [{"case": b[i - 1][0], "needs_memory": bool(g["needs_memory"])} for i, g in got.items()]
        return pool(cfg, judge, out + "/needs.jsonl", bundles([(k,) for k in cases if k not in have], size), work)
    tools = names_in(cfg)
    said = replies(cfg, tools)
    if what in ("grade", "control"):
        path, order, rule = f"{out}/{what}.jsonl", sorted(cases), scale()
        tries = {k: r["attempt"] for k, r in counted(cfg).items()}
        have = {(r["case"], r["arm"], r["ref"]) for r in lines(path) if r["attempt"] == tries.get((r["case"], r["arm"]))}
        kinds = WHAT if what == "grade" else [cfg["judge"]["reference"]]
        todo = [(k, arm, ref) for (k, arm) in said for ref in kinds if (k, arm, ref) not in have]
        silent = [t for t in todo if not said[t[0], t[1]][0].strip()]
        with open(path, "a", encoding="utf-8", newline="\n") as o:
            o.write("".join(json.dumps({"case": k, "arm": arm, "attempt": tries[k, arm], "ref": ref, "score": 2, "why": "no reply"}) + "\n" for k, arm, ref in silent))
        todo = [t for t in todo if t not in silent]
        random.Random(seed).shuffle(todo)

        def item(k, arm, ref):
            other = cases[k] if what == "grade" else cases[order[(order.index(k) + len(order) // 2) % len(order)]]
            return f"Operator's message:\n{other['prompt']}\n\nReference, what really happened next:\n{reference(other, ref, tools)}\n\nThe reply:\n{said[k, arm][0]}"

        def work(b):
            got = judge.answers(model, "grade", [item(*t) for t in b], what=WHAT[b[0][2]], scale=rule)
            return [{"case": b[i - 1][0], "arm": b[i - 1][1], "attempt": tries[b[i - 1][:2]], "ref": b[i - 1][2], "score": int(g["score"]), "why": g.get("why")} for i, g in got.items()]
        return pool(cfg, judge, path, bundles(todo, size, lambda t: t[2]), work)
    if what == "guess":
        arms = sorted({a for _, a in said})
        have = {(r["case"], r["arm"]) for r in lines(out + "/guess.jsonl")}
        todo = [t for t in said if t not in have and said[t][0].strip()]
        random.Random(seed).shuffle(todo)

        def work(b):
            got = judge.answers(model, "guess", ["The reply:\n" + said[t][0] for t in b], choices=", ".join(arms))
            return [{"case": b[i - 1][0], "arm": b[i - 1][1], "of": len(arms), "guess": g.get("which")} for i, g in got.items()]
        return pool(cfg, judge, out + "/guess.jsonl", bundles(todo, size), work)
    if what == "one-reply":
        moved = Moves(cfg)
        sys.path.insert(0, AB)
        import grade
        grade.HERE = here = out + "/one-reply"
        every = read_json(cfg["data"] + "/cases.json")
        for k, c in cases.items():
            every[k] = {**every[k], **{f: c[f] for f in ("prompt", "real_reply", "next_prompt")}, "prompt": c["prompt"][:3000], "cwd": moved.path(c["cwd"])}  # the folder as every memory names it
        write(here + "/cases.json", json.dumps(every, ensure_ascii=False))
        arms = [a["name"] for a in cfg["arm"] if a.get("memory") and a.get("tools") and any(x == a["name"] for _, x in said)]
        for a in arms:
            write(f"{here}/contexts/{a}.json", json.dumps({str(k): said[k, x][1] for k, x in said if x == a}, ensure_ascii=False))
        if cfg["judge"]["via"] == "claude":
            def llm(model, text, max_tokens, **kw):
                got, use = judge.ask(model, text)
                with grade.lock:  # grade.py prints what it spent: here, what these tokens would cost at the list price
                    grade.spent[0] += sum(u["in"] * grade.PRICE[model][0] + u["out"] * grade.PRICE[model][1] for u in use.values()) / 1e6
                return got
            grade.llm = llm
        sys.argv = ["grade.py", *arms, "--workers", str(max(1, min(cfg["run"]["sessions"], 3)))]
        grade.main()
        return say("the judge used", judge.used)
    sys.exit(__doc__)


if __name__ == "__main__":
    main()
