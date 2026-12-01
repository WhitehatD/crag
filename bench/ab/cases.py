"""Candidate resume-after-break prompts from Claude Code transcripts: the first
real prompt of a session, or a prompt after a gap of 2h+, between START and END.
For each: the prompt, cwd, time, and what really happened next (the assistant's
text up to the next prompt, and the next prompt itself) as the grader's reference."""
import glob, json, os, sys
from datetime import datetime
sys.stdout.reconfigure(encoding="utf-8")
START = os.getenv("AB_START", "2000-01-01")
END = os.getenv("AB_END", "9999-12-31")
HERE = os.path.dirname(os.path.abspath(__file__))

def blocks(c, kind):
    return [] if isinstance(c, str) else [x for x in c or [] if isinstance(x, dict) and x.get("type") == kind]

def t(s): return datetime.fromisoformat(s.replace("Z", "+00:00"))
out = []
for f in glob.glob(os.path.expanduser("~/.claude/projects/*/*.jsonl")):
    turns, cwd = [], ""
    for line in open(f, encoding="utf-8", errors="ignore"):
        try: o = json.loads(line)
        except Exception: continue
        if o.get("isSidechain"): continue
        cwd = o.get("cwd") or cwd
        typ, m = o.get("type"), o.get("message") or {}
        c = m.get("content")
        if typ not in ("user", "assistant"): continue
        if typ == "user" and blocks(c, "tool_result"): continue
        txt = c if isinstance(c, str) else "\n".join(x.get("text", "") for x in blocks(c, "text"))
        if not txt.strip(): continue
        turns.append(dict(role=typ, ts=o.get("timestamp", ""), text=txt, cwd=cwd, sid=o.get("sessionId", "")))
    is_prompt = lambda tr: tr["role"] == "user" and not tr["text"].lstrip().startswith("<") \
        and not tr["text"].startswith("[Request interrupted") and not tr["text"].startswith("Caveat:")
    P = [i for i, tr in enumerate(turns) if is_prompt(tr)]
    for n, i in enumerate(P):
        tr = turns[i]
        if not (START <= tr["ts"] < END): continue
        prev = turns[i - 1]["ts"] if i else None
        gap = (t(tr["ts"]) - t(prev)).total_seconds() / 3600 if prev else None
        if not (n == 0 or (gap and gap >= 2)): continue
        end = P[n + 1] if n + 1 < len(P) else len(turns)
        reply = "\n".join(x["text"] for x in turns[i + 1:end] if x["role"] == "assistant")
        nxt = turns[end]["text"] if end < len(turns) else ""
        if len(reply) < 200: continue
        out.append(dict(session=os.path.basename(f)[:-6], ts=tr["ts"], cwd=tr["cwd"], first=n == 0,
                        gap_h=round(gap, 1) if gap else None, prompt=tr["text"][:3000],
                        real_reply=reply[-6000:], next_prompt=nxt[:1500]))
out.sort(key=lambda o: o["ts"])
out = [o for o in out if not o["prompt"].startswith("This session is being continued")]
json.dump(out, open(os.path.join(HERE, "cases.json"), "w", encoding="utf-8"), ensure_ascii=False, indent=1)
print(len(out), "candidates")
for k, o in enumerate(out):
    print(k, o["ts"][:16], o["cwd"][-28:], "first" if o["first"] else f"gap {o['gap_h']}h", "|", o["prompt"][:150].replace("\n", " "))
