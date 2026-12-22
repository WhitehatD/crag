"""What one session did, read from Claude Code's own transcript of it. Numbers only, except `private`.

Tokens. One request is spread over several records that repeat its usage, so each message id counts once. A request's input is
uncached + written to the cache + read from it: what is cached depends on which arm ran first, so the main counts do not:
  first     input of the first request: the program, the memory's text and tools, the prompt
  new       every token counted once, when it first enters the conversation (the largest request's input)
  reread    what later requests read again
  out       what the model wrote
  session   Claude Code's own total for the session, with the small background requests that leave no other record
usd is `new` written to the cache once, `reread` read from it, and `out`, at the model's list price: one rule for every arm."""
import json, os, re, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import lines

PRICE = {"write": 8.0, "read": 0.20, "out": 20.0}  # Opus 5.6, dollars per million, as Claude Code's own cost records add up
DATE = re.compile(r"\b20\d\d-[01]\d-[0-3]\d\b")


def texts(content, kind="text"):
    return [content] if isinstance(content, str) and kind == "text" else [b for b in content if isinstance(b, dict) and b.get("type") == kind] if isinstance(content, list) else []


def flat(content):
    return "\n".join(b if isinstance(b, str) else b.get("text") or json.dumps(b.get("content") or "", ensure_ascii=False) for b in ([content] if isinstance(content, str) else content or []))


def read(path, prefixes=(), builtin=()):
    rs = list(lines(path))
    usage, calls, results, handed, said, shapes, before, answered = {}, [], {}, [], "", [], "", False
    for r in rs:
        m, a = r.get("message") or {}, r.get("attachment") or {}
        if r.get("type") == "assistant" and not r.get("isApiErrorMessage"):
            answered = True
            if m.get("usage"):
                usage[m["id"]] = (m["usage"], m.get("model"))
            for b in texts(m.get("content"), "tool_use"):
                calls.append((b["id"], b["name"]))
                said = ""  # the reply is what follows the last tool call
            said += "".join(b["text"] for b in texts(m.get("content")) if isinstance(b, dict))
        elif r.get("type") == "user":
            for b in texts(m.get("content"), "tool_result"):
                results[b["tool_use_id"]] = flat(b.get("content"))
        elif a.get("type") == "hook_additional_context":
            handed.append(flat(a.get("content")))
        elif r.get("type") == "api-request-shape":
            shapes.append(r["shape"])
        if not answered:
            before += json.dumps(r, ensure_ascii=False)
    total = [u.get("input_tokens", 0) + u.get("cache_creation_input_tokens", 0) + u.get("cache_read_input_tokens", 0) for u, _ in usage.values()]
    out = sum(u.get("output_tokens", 0) for u, _ in usage.values())
    cost = [r for r in rs if r.get("type") == "cost-state"]
    ours = [i for i, n in calls if n.startswith(tuple(prefixes))] if prefixes else []
    names = [t.get("name", "") for s in shapes for t in s.get("tools", [])]
    odd = sorted({n for n in names if n not in builtin and not (prefixes and n.startswith(tuple(prefixes)))})
    new, reread = max(total, default=0), sum(total) - max(total, default=0)
    looked = "\n".join(results.get(i, "") for i in ours)
    return {
        "requests": len(total), "first": total[0] if total else 0, "new": new, "reread": reread, "out": out,
        "usd": round((new * PRICE["write"] + reread * PRICE["read"] + out * PRICE["out"]) / 1e6, 5),
        "session": {k: sum(u.get(k, 0) for u in cost[-1]["modelUsage"].values()) for k in ("inputTokens", "cacheCreationInputTokens", "cacheReadInputTokens", "outputTokens")} if cost else None,
        "models": sorted({m for _, m in usage.values() if m}), "calls": len(calls), "memory_calls": len(ours), "handed_chars": sum(map(len, handed)), "looked_chars": len(looked),
        "memory_there": bool(prefixes) and any(p in before for p in prefixes), "unexpected_tools": odd, "reply_chars": len(said.strip()),
        "private": {"reply": said.strip(), "handed": "\n\n".join(handed), "looked": looked, "before": before},
    }


def later_dates(text, day):
    """Dates in what a memory delivered that lie after the return: a plan may name one, a wrong clock names many."""
    return sum(d > day for d in DATE.findall(text))


def outside(text, out):
    """Real drive or home paths in what the agent was given, other than the harness's own folder."""
    home = re.escape(os.path.expanduser("~").replace("\\", "/"))
    flat_text = re.sub(r"\\{1,4}", "/", text).lower().replace(out.lower(), "")
    return len(re.findall(home.lower(), flat_text))
