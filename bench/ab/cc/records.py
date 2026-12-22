"""What one session did, read from Claude Code's own transcript of it. Numbers only, except `private`.

Tokens. One request is spread over several records that repeat its usage, so each message id counts once. A request's input is
uncached + written to the cache + read from it: what is cached depends on which arm ran first, so the counts below do not:
  first      input of the first request: the program, the memory's text and tools, the prompt
  new        every token of input counted once, when it first enters the conversation (the largest request's input)
  reread     what later requests read again
  out        what the model wrote
  once       new + what the last request wrote: everything read or written, counted once. (`new` + `out` would count twice what the
             model wrote and then read back in its next request)
  processed  every request's input and output added up: the count that grows with each extra round trip
usd is `new` written to the cache once, `reread` read from it, and `out`, at the model's list price: one rule for every arm.
once, processed and usd can rank two memories differently, so report.py shows all three.

What a memory hands over. A hook that prints plain text leaves a `hook_success` record holding it; one that answers in JSON leaves a
`hook_additional_context` record. Both are read. A hook that printed something found in neither is `unread`, and voids the session:
an unread hook would make a memory look silent."""
import json, os, re, sys
from datetime import date

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import lines, slash

PRICE = {"write": 8.0, "read": 0.20, "out": 20.0}  # Opus 5.6, dollars per million, as Claude Code's own cost records add up
SPEAKS = ("SessionStart", "UserPromptSubmit")  # the events whose plain output Claude Code puts before the agent
MONTHS = {m: i + 1 for i, m in enumerate("jan feb mar apr may jun jul aug sep oct nov dec".split())}
NAME = r"(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?"
DATES = (re.compile(r"\b(20\d\d)[-/.]([01]?\d)[-/.]([0-3]?\d)(?!\d)"),                       # 2026-12-22, 2026/12/22
         re.compile(rf"\b{NAME}\s+([0-3]?\d)(?:st|nd|rd|th)?,?\s+(20\d\d)\b", re.I),        # Dec 22, 2026
         re.compile(rf"\b([0-3]?\d)(?:st|nd|rd|th)?\s+{NAME},?\s+(20\d\d)\b", re.I),        # 22 December 2026
         re.compile(r"\b([0-3]?\d)[/.]([0-3]?\d)[/.](20\d\d)\b"))                            # 12/22/2026 and 22/12/2026


def texts(content, kind="text"):
    return [content] if isinstance(content, str) and kind == "text" else [b for b in content if isinstance(b, dict) and b.get("type") == kind] if isinstance(content, list) else []


def flat(content):
    return "\n".join(b if isinstance(b, str) else b.get("text") or json.dumps(b.get("content") or "", ensure_ascii=False) for b in ([content] if isinstance(content, str) else content or []))


def answers_json(out):
    """The text a hook's JSON answer puts before the agent, or None when it is not a JSON answer."""
    try:
        j = json.loads(out)
    except ValueError:
        return None
    return ((j.get("hookSpecificOutput") or {}).get("additionalContext") or j.get("additionalContext") or "") if isinstance(j, dict) else None


def seen(r):
    """What of this record reaches the agent. A hook's command line is recorded too, but never shown to it."""
    a = r.get("attachment")
    if a:
        return json.dumps({k: v for k, v in a.items() if k not in ("command", "stdout", "stderr")}, ensure_ascii=False)
    return json.dumps([(r.get("message") or {}).get("content"), r.get("shape")], ensure_ascii=False) if r.get("message") or r.get("shape") else ""


def total(u):
    return u.get("input_tokens", 0) + u.get("cache_creation_input_tokens", 0) + u.get("cache_read_input_tokens", 0)


def read(path, prefixes=(), builtin=(), plugins=(), folder=""):
    """`prefixes`: how the memory's tools are named; `plugins`: the names of its plugins, which name its skills; `folder`: where Claude
    Code's own memory keeps its notes: opening one is a call to that memory."""
    rs = list(lines(path))
    usage, calls, results, given, handed, unread, said, last_said, before, answered = {}, [], {}, {}, [], 0, "", "", "", False
    names, skills, trouble, ours_failed, entry = set(), [], [], 0, set()
    prefixes = tuple(prefixes)
    json_hooks = {(r["attachment"].get("hookEvent"), r["attachment"].get("toolUseID")) for r in rs if (r.get("attachment") or {}).get("type") == "hook_additional_context"}
    for r in rs:
        m, a = r.get("message") or {}, r.get("attachment") or {}
        kind = a.get("type") or ""
        entry.add(r.get("entrypoint"))
        if r.get("type") == "assistant" and not r.get("isApiErrorMessage"):
            answered = True
            if m.get("usage"):
                usage[m["id"]] = (m["usage"], m.get("model"))
            for b in texts(m.get("content"), "tool_use"):
                calls.append((b["id"], b["name"]))
                given[b["id"]] = json.dumps(b.get("input") or {})
                last_said, said = said.strip() or last_said, ""  # the reply is what follows the last tool call
            said += "".join(b["text"] for b in texts(m.get("content")) if isinstance(b, dict))
        elif r.get("type") == "user":
            for b in texts(m.get("content"), "tool_result"):
                results[b["tool_use_id"]] = flat(b.get("content"))
        elif kind == "instructions":  # the index of Claude Code's own memory is among the instruction files it reads at the start
            handed += [f.get("content") or "" for f in a.get("files") or [] if f.get("type") == "AutoMem"]
        elif kind == "hook_additional_context":
            handed.append(flat(a.get("content")))
        elif kind == "hook_success" and (a.get("stdout") or a.get("content")) and "gate.py" not in (a.get("command") or ""):
            as_json, event = answers_json((a.get("stdout") or "").strip()), a.get("hookEvent")
            if as_json is None and event in SPEAKS and a.get("content"):
                handed.append(flat(a["content"]))
            elif (as_json is None and event in SPEAKS and (a.get("stdout") or "").strip()) or (as_json and (event, a.get("toolUseID")) not in json_hooks):
                unread += 1
        elif kind in ("hook_cancelled", "hook_non_blocking_error", "hook_blocking_error", "hook_error"):
            if "gate.py" in (a.get("command") or ""):
                ours_failed += 1
            else:
                trouble.append(f"{a.get('hookEvent')}: {'out of time' if a.get('timedOut') else kind}")
        elif kind == "skill_listing":
            skills += a.get("names") or re.findall(r"^- ([\w:.-]+): ", str(a.get("content") or ""), re.M)
        elif r.get("type") == "api-request-shape":
            names |= {t.get("name", "") for t in r["shape"].get("tools", [])}
        if not answered:
            before += seen(r)
    inputs, outs = [total(u) for u, _ in usage.values()], [u.get("output_tokens", 0) for u, _ in usage.values()]
    cost = [r for r in rs if r.get("type") == "cost-state"]
    plain = lambda s: re.sub(r"[\\/]+", "/", s).lower()
    ours = [i for i, n in calls if (prefixes and n.startswith(prefixes)) or (folder and plain(folder) in plain(given[i]))]
    of_memory = lambda n: bool(prefixes and n.startswith(prefixes))
    new, out = max(inputs, default=0), sum(outs)
    reread, looked = sum(inputs) - new, "\n".join(results.get(i, "") for i in ours)
    everything = {k: sum(u.get(k, 0) for u in cost[-1]["modelUsage"].values()) for k in ("inputTokens", "cacheCreationInputTokens", "cacheReadInputTokens", "outputTokens")} if cost else None
    all_names = names | {n for _, n in calls} | set(re.findall(r"mcp__\w+(?:-\w+)*", before))
    return {
        "requests": len(inputs), "first": inputs[0] if inputs else 0, "new": new, "reread": reread, "out": out, "once": new + (outs[-1] if outs else 0), "processed": new + reread + out,
        "usd": round((new * PRICE["write"] + reread * PRICE["read"] + out * PRICE["out"]) / 1e6, 5),
        # Claude Code makes small requests of its own (a title for the session): in its total, in no other record.
        "background_tokens": sum(everything.values()) - (new + reread + out) if everything else None,
        "billed_usd": cost[-1].get("totalCostUSD") if cost else None,
        "models": sorted({m for _, m in usage.values() if m}), "entrypoint": sorted(e for e in entry if e),
        "calls": len(calls), "memory_calls": len(ours),
        "memory_loads": sum(n == "ToolSearch" and any(p in given[i] + results.get(i, "") for p in prefixes) for i, n in calls),
        "memory_skills": sum(n == "Skill" and any(f"{p}:" in given[i] for p in plugins) for i, n in calls),
        "handed_chars": sum(map(len, handed)), "looked_chars": len(looked), "unread_hooks": unread, "hook_trouble": trouble, "own_hooks_failed": ours_failed,
        "memory_there": any(p in before for p in prefixes) or bool(folder) and plain(folder) in plain(before),
        "unexpected_tools": sorted(n for n in names if n not in builtin and not of_memory(n)), "skills": sorted(set(skills)), "reply_chars": len(said.strip() or last_said),
        "private": {"reply": said.strip() or last_said, "handed": "\n\n".join(handed), "looked": looked, "before": before,
                    "names": sorted(n for n in all_names if n.startswith("mcp__")) + sorted(s for s in set(skills) if ":" in s)},
    }


def model_use(folder, leave_out=""):
    """{model: requests and tokens} of every Claude session that left a transcript under `folder`, but one: a memory's own model calls."""
    seen_ids = {}
    for d, _, fs in os.walk(folder):
        for f in fs:
            if f.endswith(".jsonl") and f[:-6] != leave_out:
                for r in lines(os.path.join(d, f)):
                    m = r.get("message") if isinstance(r, dict) else None
                    if r and r.get("type") == "assistant" and isinstance(m, dict) and m.get("usage") and m.get("id"):
                        seen_ids[m["id"]] = (m.get("model") or "?", m["usage"])
    out = {}
    for model, u in seen_ids.values():
        x = out.setdefault(model, {"requests": 0, "in": 0, "out": 0})
        x["requests"] += 1
        x["in"] += total(u)
        x["out"] += u.get("output_tokens", 0)
    return out


def days(text):
    """Every day named in a text, as 2026-12-22, in the forms the memories write. 5/12/2026 can be two days: the earlier one is taken."""
    named = [x for x in DATES[0].findall(text)]
    named += [(y, MONTHS[m[:3].lower()], d) for m, d, y in DATES[1].findall(text)] + [(y, MONTHS[m[:3].lower()], d) for d, m, y in DATES[2].findall(text)]
    found = [day for x in named if (day := _day(*x))]
    return found + [min(both) for a, b, y in DATES[3].findall(text) if (both := [day for x in ((y, a, b), (y, b, a)) if (day := _day(*x))])]


def _day(y, m, d):
    try:
        return date(int(y), int(m), int(d)).isoformat()
    except ValueError:
        return None


def later_dates(text, day):
    """Dates in what a memory delivered that lie after the return: a plan may name one, a wrong clock names many."""
    return sum(d > day for d in days(text))


def replay_dates(text, began, today, planned=()):
    """Dates that lie between the day the history began to be played in and today: the memory stamped the replay, not the work.
    `planned`: days in that stretch which the history itself had already named."""
    return sum(began <= d <= today and d not in planned for d in days(text))


def outside(text, out, real=()):
    """Real drive or home paths in what the agent was given, other than the harness's own folders (`out`). `real`: the roots the path change moves."""
    text = re.sub(r"\\{1,4}", "/", text).lower()
    for own in sorted([out] if isinstance(out, str) else out, key=len, reverse=True):
        text = text.replace(slash(own).rstrip("/").lower(), "")
    roots = {slash(os.path.expanduser(r)).rstrip("/").lower() for r in ("~", *real)}
    return sum(len(re.findall(r"(?<![a-z0-9])" + re.escape(r) + r"(?=/)", text)) for r in roots)
