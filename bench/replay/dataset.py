"""Test set from real sessions. For each operator prompt: the conversation before it, the agent's
own recall queries after it, and gold = ledger notes the agent opened (recall source_id) or cited
(#id, only if crag had surfaced that id) before the next prompt, created before the prompt and
not already visible in the last few turns. CRAG_BENCH_OUT is the folder dataset.json goes to
(default: beside this script)."""
import os, re, sys, json, glob, sqlite3
from collections import Counter
sys.stdout.reconfigure(encoding="utf-8")
HERE = os.environ.get("CRAG_BENCH_OUT") or os.path.dirname(os.path.abspath(__file__))
LEDGER = os.environ.get("CRAG_DB", os.path.expanduser("~/.crag/engine.db"))
db = sqlite3.connect(f"file:{LEDGER}?mode=ro", uri=True)
created = {i: c for i, c in db.execute("SELECT id, created_at FROM insights WHERE origin='ledger'")}

def project(cwd):
    c = cwd.lower().replace("\\", "/")
    for k, v in [("outreach-system", "outreach"), ("claude-code-fork", "claudex"), ("infra-playbook", "infra"),
                 ("leyoda-crm", "leyoda-crm"), ("leyoda-dev", "leyoda-dev"), ("- leyoda", "leyoda"),
                 ("thesis", "thesis"), ("hosting platform", "metrichost"), ("mizele", "mizele"),
                 ("playground/frontend", "frontend"), ("playground/crag", "crag")]:
        if k in c: return v
    return "global"

def blocks(c, kind):
    return [] if isinstance(c, str) else [x for x in c or [] if isinstance(x, dict) and x.get("type") == kind]

out = []
for f in glob.glob(os.path.expanduser("~/.claude/projects/*/*.jsonl")):
    turns, cwd, crag_ids, crag_tools = [], "", set(), set()
    for line in open(f, encoding="utf-8", errors="ignore"):
        try: o = json.loads(line)
        except Exception: continue
        if o.get("isSidechain"): continue
        cwd = o.get("cwd") or cwd
        t, m = o.get("type"), o.get("message") or {}
        c = m.get("content")
        att = o.get("attachment") or {}
        if att.get("type") == "hook_additional_context":
            crag_ids.update(int(x) for x in re.findall(r"#(\d{2,4})\b", " ".join(att.get("content") or [])))
        if t == "user":
            for x in blocks(c, "tool_result"):
                if x.get("tool_use_id") in crag_tools:
                    body = x.get("content"); body = body if isinstance(body, str) else json.dumps(body)
                    crag_ids.update(int(y) for y in re.findall(r"#(\d{2,4})\b", body))
        if t == "assistant":
            crag_tools.update(x.get("id") for x in blocks(c, "tool_use") if "crag" in x.get("name", ""))
        if t not in ("user", "assistant"): continue
        if t == "user" and blocks(c, "tool_result"): continue
        txt = c if isinstance(c, str) else "\n".join(x.get("text", "") for x in blocks(c, "text"))
        turns.append(dict(role=t, ts=o.get("timestamp", ""), text=txt, tools=blocks(c, "tool_use"), cwd=cwd, seen=set(crag_ids)))
    is_prompt = lambda tr: tr["role"] == "user" and tr["text"].strip() and not tr["text"].lstrip().startswith("<") \
        and not tr["text"].startswith("[Request interrupted")
    prompts = [i for i, tr in enumerate(turns) if is_prompt(tr)]
    if not prompts: continue
    start_ts = turns[prompts[0]]["ts"]
    for n, i in enumerate(prompts):
        end = prompts[n + 1] if n + 1 < len(prompts) else len(turns)
        ts = turns[i]["ts"]
        gold, opened, queries = set(), set(), []
        for tr in turns[i + 1:end]:
            if tr["role"] != "assistant": continue
            for tu in tr["tools"]:
                if tu.get("name") == "mcp__crag__recall":
                    inp = tu.get("input") or {}
                    if "source_id" in inp:
                        try: opened.add(int(inp["source_id"]))
                        except Exception: pass
                    if inp.get("query"): queries.append(inp["query"])
            gold.update(int(x) for x in re.findall(r"(?<![\w/])#(\d{3,4})\b", tr["text"]))
        surfaced = turns[end - 1]["seen"]
        shown = " ".join(tr["text"] for tr in turns[max(0, i - 6):i + 1])
        gold = {g for g in gold | opened if g in created and created[g] < ts and (g in surfaced or g in opened)
                and not re.search(rf"#{g}\b", shown)}
        if not gold: continue
        hist = [(tr["role"], tr["text"]) for tr in turns[:i] if tr["text"].strip() and not tr["text"].lstrip().startswith("<")]
        out.append(dict(session=os.path.basename(f), ts=ts, start=start_ts, project=project(turns[i]["cwd"]), cwd=turns[i]["cwd"],
                        prompt=turns[i]["text"][:2000], first=hist[0][1][:1500] if hist else "",
                        context=[(r, t[-1500:]) for r, t in hist[-12:]], queries=queries, gold=sorted(gold),
                        nth=n))
json.dump(out, open(os.path.join(HERE, "dataset.json"), "w", encoding="utf-8"), ensure_ascii=False)
print(len(out), "prompts with gold;", sum(1 for o in out if o["queries"]), "with agent queries")
print(Counter(o["project"] for o in out).most_common())
