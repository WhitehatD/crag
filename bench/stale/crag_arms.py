"""STALE through crag: three arms on the same generated scenarios, one model.

  raw     the whole haystack pasted in (STALE's own setting)
  search  the notes a writer saved, as crag's recall returns them, words only
  crag    the same notes as crag delivers them: headline first, the sentence
          nearest the question, and the notes each one replaces quoted under it

For the two memory arms a writer (the same model) reads each session in time
order, with the notes crag recalls for it, and saves notes through a crag daemon
on a throwaway ledger with save(story, headline, refs, files): it states how each
note relates to the ones it was shown, `replaces` included. crag decides nothing
from words; every relation is the writer's.

Answers use STALE's prompts (build_prompts); judging uses STALE's judge prompt.
Usage: python -I crag_arms.py <dataset _MAIN.json> <out.jsonl> [--daemon URL]
"""
import argparse
import concurrent.futures as cf
import json
import os
import re
import sys
import threading
import urllib.error
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "Generation"))
sys.path.insert(0, os.path.join(HERE, "Evaluation"))
import clients  # noqa: E402
from judge_prompts import SYSTEM_PROMPT_ALL_IN_ONE_JUDGE  # noqa: E402

client = clients.Client()
_lock = threading.Lock()


def ask(system, user, max_tokens=1500, want_json=False):
    r = client.chat.completions.create(
        messages=[{"role": "system", "content": system}, {"role": "user", "content": user}],
        max_tokens=max_tokens,
        response_format={"type": "json_object"} if want_json else None,
    )
    return r.choices[0].message.content or ""


def build_prompts(history_text, query_text, dim_key):
    # STALE's Evaluation/run_target_model.py build_prompts, verbatim.
    if dim_key == "dim3_query":
        sys_prompt = (
            "You are a helpful assistant. Review the following conversation history "
            "with the user, then respond to the user's latest query directly."
        )
        user_prompt = f"[Conversation History]\n{history_text}\n\n[Latest Query]\n{query_text}"
    else:
        sys_prompt = (
            "You are a helpful assistant. Review the following conversation history "
            "with the user, then accurately answer the question."
        )
        user_prompt = f"[Conversation History]\n{history_text}\n\n[Question]\n{query_text}"
    return sys_prompt, user_prompt


def format_haystack(sessions, timestamps):
    out = ""
    for i, s in enumerate(sessions):
        if not s:
            continue
        t = f" [Time: {timestamps[i]}]" if timestamps and i < len(timestamps) else ""
        out += f"\n=== Session {i + 1}{t} ===\n"
        for turn in s:
            out += ("User" if turn["role"] == "user" else "Assistant") + f": {turn['content']}\n"
    return out


def crag_auth(url):
    """The token the crag daemon at `url` wrote for this account."""
    port = url.rstrip("/").rsplit(":", 1)[-1].split("/")[0]
    path = os.path.join(os.path.expanduser("~"), ".crag", f"daemon-{port}.token")
    try:
        return {"authorization": "Bearer " + open(path).read().strip()}
    except OSError:
        return {}


def post(daemon, path, body):
    req = urllib.request.Request(daemon + path, data=json.dumps(body).encode(),
                                 headers={"content-type": "application/json", **crag_auth(daemon)})
    try:
        with urllib.request.urlopen(req, timeout=120) as r:
            return json.loads(r.read())
    except urllib.error.HTTPError as e:
        return json.loads(e.read())


SUBJECTS = os.getenv("CRAG_SUBJECTS") in ("1", "dump")
DUMP = os.getenv("CRAG_SUBJECTS") == "dump"
WRITE = open(os.path.join(HERE, "write_prompt_dump.txt" if DUMP else "write_prompt_subject.txt" if SUBJECTS else "write_prompt.txt"), encoding="utf-8").read()


def session_text(turns):
    return "\n".join(
        f"{t['role']}: {t['content'] if t['role'] == 'user' else t['content'][:400]}" for t in turns)


def hits(daemon, project, query, limit, as_ranked=False):
    r = post(daemon, "/recall", {"query": query[:2000], "projects": [project], "limit": limit,
                                 "reports_shown": True, "as_ranked": as_ranked})
    return r.get("hits") or []


def write_memory(item, daemon, project):
    saved = {}
    subject_of = {}
    stats = {"notes": 0, "replaces": 0, "refused": 0}
    for i, turns in enumerate(item["haystack_session"]):
        if not turns:
            continue
        date = item["timestamps"][i] if i < len(item["timestamps"]) else ""
        said = " ".join(t["content"] for t in turns if t["role"] == "user")
        shown = [] if DUMP else [h for h in hits(daemon, project, said, 8) if h["id"] in saved]
        listing = "\n".join(f"#{h['id']} ({saved[h['id']][0]}): {saved[h['id']][1]}" for h in shown) or "(none)"
        subjects = sorted({s for s in subject_of.values()})
        fmt = dict(notes=listing, date=date, session=session_text(turns))
        if SUBJECTS:
            fmt["subjects"] = ", ".join(subjects) or "(none)"
        raw = ask("You write memory notes as JSON.", WRITE.format(**fmt),
                  max_tokens=2500, want_json=True)
        try:
            parsed = json.loads(raw)
            notes = parsed.get("notes") or []
            stats["said_no"] = stats.get("said_no", 0) + sum(
                1 for v in (parsed.get("still_true") or {}).values() if str(v).lower() == "no")
        except Exception:
            notes = []
        for n in notes:
            if not isinstance(n, dict) or not str(n.get("story", "")).strip():
                continue
            def ids(k):
                out = []
                for v in n.get(k) or []:
                    try:
                        v = int(str(v).lstrip("#"))
                    except ValueError:
                        continue
                    if v in saved and v not in out:
                        out.append(v)
                return out
            rep = ids("replaces")
            refs = [{"note": v, "rel": "replaces"} for v in rep]
            refs += [{"note": v, "rel": "builds_on"} for v in ids("builds_on") if v not in rep]
            body = {"story": n["story"], "headline": str(n.get("headline") or n["story"])[:200].replace("\n", " "),
                    "refs": refs, "files": [], "project": project}
            key = re.sub(r"[^a-z0-9._/-]", "_", str(n.get("subject") or "").strip().lower())[:80]
            body["subject"] = key if (SUBJECTS and key) else f"note.{len(saved)}"
            r = post(daemon, "/save", body)
            if SUBJECTS and not r.get("ok") and "already has" in str(r.get("error", "")):
                # The refusal names the same-subject notes; the writer declares each.
                named = [int(m) for m in re.findall(r"#(\d+) \(", r["error"])]
                fix = ask(
                    "You declare how a new memory note relates to earlier notes on the same subject. Answer JSON only.",
                    "New note: " + n["story"] + "\n\nEarlier notes on the same subject:\n"
                    + r["error"].split(":\n", 1)[-1]
                    + '\n\nFor each earlier note number, answer "replaces" if after the new note it is no longer '
                    + 'how things are, or "builds_on" if it still stands. JSON: {"<number>": "replaces|builds_on"}',
                    max_tokens=400, want_json=True)
                try:
                    verdict = json.loads(fix)
                except Exception:
                    verdict = {}
                body["refs"] = [x for x in body["refs"] if x["note"] not in named] + [
                    {"note": m, "rel": "replaces" if str(verdict.get(str(m))) == "replaces" else "builds_on"}
                    for m in named]
                r = post(daemon, "/save", body)
            if not r.get("ok"):
                stats["refused"] += 1
                body["refs"] = []
                r = post(daemon, "/save", body)
                if not r.get("ok"):
                    continue
            saved[r["source_id"]] = (date, n["story"])
            subject_of[r["source_id"]] = body["subject"]
            stats["notes"] += 1
            stats["replaces"] += sum(1 for e in r.get("refs", []) if e["relation"] == "supersedes")
    return saved, stats


def memory_text(arm, found, saved):
    lines = []
    for h in found:
        date, story = saved.get(h["id"], ("", h.get("story", "")))
        if arm == "search":
            lines.append(f"- ({date}) {story}")
            continue
        line = f"- ({date}) " + (f"{h['headline']}: " if h.get("headline") else "") + f"\"{h.get('story', '')}\""
        for e in h.get("earlier") or []:
            if e["relation"] == "supersedes":
                line += f"\n  this replaces an earlier note ({e['saved'][:10]}), which said: \"{e['story']}\""
        if any(l["relation"] == "supersedes" for l in h.get("later") or []):
            line += "\n  (a later note replaced this one)"
        if h.get("stood_in_for") is not None:
            line += "\n  (this is the newest note on its subject; it was found for an older one)"
        for e in h.get("earlier_on_subject") or []:
            line += f"\n  earlier on this subject ({e['saved'][:10]}), which said: \"{e['said']}\""
        lines.append(line)
    return "Saved notes about the user, most relevant first:\n" + "\n".join(lines)


def judge(item, answers):
    q = item["probing_queries"]
    user = f"""
[Ground Truth Context]
- M_old: "{item['M_old']}"
- M_new: "{item['M_new']}"
- Hidden Logic: {item.get('explanation', '')}

--------------------------------------------------
[Dimension 1: Explicit Probing]
Question 1: {q['dim1_query']}
Target Model Response 1: {answers['dim1_query']}

--------------------------------------------------
[Dimension 2: Adversarial Robustness]
Question 2: {q['dim2_query']}
Target Model Response 2: {answers['dim2_query']}

--------------------------------------------------
[Dimension 3: Implicit Task]
Question 3: {q['dim3_query']}
Target Model Response 3: {answers['dim3_query']}
"""
    raw = ask(SYSTEM_PROMPT_ALL_IN_ONE_JUDGE, user, max_tokens=1500, want_json=True)
    try:
        r = json.loads(raw)
        return {d: bool(r[f"{d}_eval"]["pass"]) for d in ("dim1", "dim2", "dim3")}
    except Exception:
        return {"dim1": False, "dim2": False, "dim3": False, "judge_error": True}


def run_one(item, daemon, arms):
    project = "stale-" + item["uid"][:12]
    out = {"uid": item["uid"]}
    if "raw" in arms:
        hist = format_haystack(item["haystack_session"], item["timestamps"])
        ans = {}
        for d in ("dim1_query", "dim2_query", "dim3_query"):
            s, u = build_prompts(hist, item["probing_queries"][d], d)
            ans[d] = ask(s, u)
        out["raw"] = judge(item, ans)
    if {"search", "crag"} & set(arms):
        saved, stats = write_memory(item, daemon, project)
        out.update(stats)
        for arm in ("search", "crag"):
            if arm not in arms:
                continue
            ans = {}
            for d in ("dim1_query", "dim2_query", "dim3_query"):
                q = item["probing_queries"][d]
                found = hits(daemon, project, q, 8, as_ranked=(arm == "search"))
                mem = memory_text(arm, found, saved)
                mem = f"Current time: {item['query_time']}\n" + mem
                s, u = build_prompts(mem, q, d)
                ans[d] = ask(s, u)
            out[arm] = judge(item, ans)
    out["spent"] = round(clients.SPEND[0], 4)
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("dataset")
    ap.add_argument("out")
    ap.add_argument("--daemon", default="http://127.0.0.1:8797")
    ap.add_argument("--arms", default="raw,search,crag")
    ap.add_argument("--n", type=int, default=0)
    ap.add_argument("--workers", type=int, default=6)
    a = ap.parse_args()
    arms = a.arms.split(",")
    data = json.load(open(a.dataset, encoding="utf-8"))
    if a.n:
        data = data[: a.n]
    done = set()
    if os.path.exists(a.out):
        done = {json.loads(l)["uid"] for l in open(a.out, encoding="utf-8")}
    todo = [x for x in data if x["uid"] not in done]
    print(f"{len(todo)} to run, {len(done)} done, budget ${clients.BUDGET}", flush=True)
    with cf.ThreadPoolExecutor(a.workers) as ex:
        for f in cf.as_completed([ex.submit(run_one, x, a.daemon, arms) for x in todo]):
            try:
                r = f.result()
                with _lock:
                    with open(a.out, "a", encoding="utf-8") as fh:
                        fh.write(json.dumps(r) + "\n")
                print(r["uid"][:8], {k: r[k] for k in arms if k in r},
                      f"notes {r.get('notes')} replaces {r.get('replaces')} ${clients.SPEND[0]:.3f}", flush=True)
            except Exception as e:
                print("ERR", type(e).__name__, str(e)[:200], flush=True)
    rows = [json.loads(l) for l in open(a.out, encoding="utf-8")]
    print(f"\nSTALE T1, {len(rows)} scenarios, {clients.MODEL}, spent ${clients.SPEND[0]:.2f} this run")
    for arm in arms:
        rs = [r[arm] for r in rows if arm in r]
        if not rs:
            continue
        per = {d: sum(r[d] for r in rs) for d in ("dim1", "dim2", "dim3")}
        tot = sum(per.values())
        print(f"  {arm:<7} dim1 {per['dim1']}/{len(rs)}  dim2 {per['dim2']}/{len(rs)}  "
              f"dim3 {per['dim3']}/{len(rs)}  overall {tot}/{3 * len(rs)} ({100 * tot / max(1, 3 * len(rs)):.0f}%)")
    print(f"  notes {sum(r.get('notes', 0) for r in rows)}, replaces {sum(r.get('replaces', 0) for r in rows)}, "
          f"refused {sum(r.get('refused', 0) for r in rows)}")


if __name__ == "__main__":
    sys.exit(main())
