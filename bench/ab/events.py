"""The one input every system gets: agent transcripts as events, in time order.

Reads Claude Code transcripts (~/.claude/projects/*/*.jsonl, or AB_TRANSCRIPTS=<glob>) and writes
events.jsonl, one event a line:
  {"i", "ts", "session", "cwd", "kind": "prompt", "text", "test": bool}
  {"i", "ts", "session", "cwd", "kind": "tool", "tool", "input", "output"}
  {"i", "ts", "session", "cwd", "kind": "reply", "text"}      the turn's last reply text
and cases.json, one test case per test prompt: the first prompt of a session or one after a break of
AB_GAP_H hours (default 1), with what really happened next (the agent's replies up to the next
prompt, and that prompt) for the grader.

Every system reads exactly these events. Tool input and output are cut to TOOL_CHARS (default 2000)
characters for all. Subagent (sidechain) turns are left out: they are not the developer's session.
Usage: python -I events.py   (AB_START / AB_END limit the dates)"""
import glob, json, os, sys
from datetime import datetime
sys.stdout.reconfigure(encoding="utf-8")
HERE = os.path.dirname(os.path.abspath(__file__))
TOOL_CHARS = int(os.getenv("TOOL_CHARS", "2000"))  # tool output, for every system
INPUT_CHARS = int(os.getenv("INPUT_CHARS", "20000"))  # tool input (what the agent sent), for every system
GAP_H = float(os.getenv("AB_GAP_H", "1"))
START, END = os.getenv("AB_START", "2000-01-01"), os.getenv("AB_END", "9999-12-31")
SRC = os.getenv("AB_TRANSCRIPTS") or os.path.expanduser("~/.claude/projects/*/*.jsonl")


def blocks(c, kind):
    return [] if isinstance(c, str) else [x for x in c or [] if isinstance(x, dict) and x.get("type") == kind]


def flat(x):
    if isinstance(x, str):
        return x
    if isinstance(x, list):
        return "\n".join(b.get("text", "") if isinstance(b, dict) and b.get("type") == "text" else
                         ("" if isinstance(b, dict) and b.get("type") == "image" else json.dumps(b, ensure_ascii=False)) for b in x)
    return json.dumps(x, ensure_ascii=False)


def is_prompt(text):
    t = text.lstrip()
    return bool(t) and not t.startswith("<") and not text.startswith(("[Request interrupted", "Caveat:", "This session is being continued"))


def hours(a, b):
    return (datetime.fromisoformat(b.replace("Z", "+00:00")) - datetime.fromisoformat(a.replace("Z", "+00:00"))).total_seconds() / 3600


events, said_in = [], {}
for f in sorted(glob.glob(SRC)):
    session = os.path.basename(f)[:-6]
    cwd, pending, last_reply, last_ts = "", {}, None, None
    out = []
    said = said_in[session] = []  # every assistant text, for the grader's reference only
    for line in open(f, encoding="utf-8", errors="ignore"):
        try:
            o = json.loads(line)
        except Exception:
            continue
        if o.get("isSidechain") or o.get("type") not in ("user", "assistant") or not o.get("timestamp"):
            continue
        cwd = o.get("cwd") or cwd
        ts, c = o["timestamp"], (o.get("message") or {}).get("content")
        base = {"ts": ts, "session": session, "cwd": cwd}
        if o["type"] == "assistant":
            for b in blocks(c, "tool_use"):
                pending[b.get("id")] = (b.get("name", ""), json.dumps(b.get("input"), ensure_ascii=False)[:INPUT_CHARS])
            text = "\n".join(b.get("text", "") for b in blocks(c, "text")).strip()
            if text:
                last_reply = {**base, "kind": "reply", "text": text}
                said.append((ts, text))
            continue
        results = blocks(c, "tool_result")
        if results:
            for r in results:
                name, inp = pending.pop(r.get("tool_use_id"), ("", ""))
                out.append({**base, "kind": "tool", "tool": name, "input": inp, "output": flat(r.get("content"))[:TOOL_CHARS]})
            continue
        text = c if isinstance(c, str) else "\n".join(b.get("text", "") for b in blocks(c, "text"))
        if not is_prompt(text):
            continue
        if last_reply:  # a turn ends when the next prompt arrives: its last reply is what Stop would carry
            out.append(last_reply)
            last_reply = None
        out.append({**base, "kind": "prompt", "text": text})
    if last_reply:
        out.append(last_reply)
    # Test prompts: a session's first, or one after a break.
    prev_ts, first = None, True
    for e in out:
        if e["kind"] == "prompt":
            e["test"] = START <= e["ts"] < END and (first or (prev_ts and hours(prev_ts, e["ts"]) >= GAP_H))
            first = False
        prev_ts = e["ts"]
    events += out

# Merge every session into one timeline; within a moment, a session's own order.
events.sort(key=lambda e: e["ts"])
for k, e in enumerate(events):
    e["i"] = k
# The reference for each test prompt: the agent's replies until that session's next prompt, and that prompt.
by_session = {}
for e in events:
    by_session.setdefault(e["session"], []).append(e)
cases = []
for evs in by_session.values():
    for n, e in enumerate(evs):
        if e["kind"] != "prompt" or not e.get("test"):
            continue
        nxt = next((x for x in evs[n + 1:] if x["kind"] == "prompt"), None)
        replies = "\n".join(t for ts, t in said_in[e["session"]] if ts > e["ts"] and (nxt is None or ts < nxt["ts"]))
        if len(replies) < 200:
            e["test"] = False
            continue
        cases.append({"event": e["i"], "ts": e["ts"], "session": e["session"], "cwd": e["cwd"], "prompt": e["text"][:3000],
                      "real_reply": replies[-6000:], "next_prompt": nxt["text"][:1500] if nxt else ""})
cases.sort(key=lambda c: c["event"])
with open(os.path.join(HERE, "events.jsonl"), "w", encoding="utf-8") as f:
    for e in events:
        f.write(json.dumps(e, ensure_ascii=False) + "\n")
json.dump(cases, open(os.path.join(HERE, "cases.json"), "w", encoding="utf-8"), ensure_ascii=False, indent=1)
kinds = {}
for e in events:
    kinds[e["kind"]] = kinds.get(e["kind"], 0) + 1
print(f"{len(events)} events {kinds}, {len(cases)} test prompts, {events[0]['ts'][:10]} to {events[-1]['ts'][:10]}")
