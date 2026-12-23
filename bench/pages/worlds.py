"""Lays the invented projects out on disk, the way a tool would find them.

  python -I worlds.py <folder> [--projects a,b,c] [--layout native|claude|cursor|kiro|docs]

The same page can lie in any of four places; what a page loses there is what it would really lose:

  claude   <home>/.claude/projects/<key>/memory/<area>/<name>.md   front matter: name, description, status, modified; MEMORY.md is the index
  cursor   <repo>/.cursor/rules/<area>/<name>.mdc                  front matter: description, globs, alwaysApply. A status is a line of the text
  kiro     <repo>/.kiro/steering/<area>-<name>.md                  front matter: inclusion, and name and description when there is one
  docs     <repo>/docs/<area>/<name>.md                            no front matter. One description in three stands under the title, twelve
                                                                   are in AGENTS.md, the rest are gone

"native" is the layout each project has of its own: a in claude, b in cursor, c in docs. A page's modified time is its date.
Every project also gets a few files that are no pages (README.md, CHANGELOG.md, AGENTS.md or MEMORY.md): naming one is a wrong page.
Past sessions are Claude Code transcripts beside the memory folder: they read pages as they stood on that day."""
import argparse, hashlib, json, os, re, uuid
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
NATIVE = {"a": "claude", "b": "cursor", "c": "docs"}
NAMES = {"a": "tidegate", "b": "veldhof", "c": "karstline"}
LAYOUTS = ("claude", "cursor", "kiro", "docs")


def lines(path):
    with open(path, encoding="utf-8") as f:
        return [json.loads(l) for l in f if l.strip()]


def data(name):
    return os.path.join(os.environ.get("PAGES_SET") or HERE, name)


def pages(k):
    return lines(data(f"pages/{k}.jsonl"))


def slash(p):
    return os.path.abspath(p).replace("\\", "/")


def key(cwd):
    """The folder name Claude Code gives a project."""
    return re.sub(r"[^A-Za-z0-9]", "-", os.path.abspath(cwd))


def third(page):
    return int(hashlib.sha256(page["id"].encode()).hexdigest(), 16) % 3 == 0


def place(page, layout, home, repo):
    """Where this page lies. An absolute path with forward slashes."""
    stem = page["file"][:-3]
    if layout == "claude":
        return f"{home}/.claude/projects/{key(repo)}/memory/{page['folder']}/{stem}.md"
    if layout == "cursor":
        return f"{repo}/.cursor/rules/{page['folder']}/{stem}.mdc"
    if layout == "kiro":
        return f"{repo}/.kiro/steering/{page['folder']}-{stem}.md"
    return f"{repo}/docs/{page['folder']}/{stem}.md"


def quoted(s):
    return json.dumps(s, ensure_ascii=False) if re.search(r"[:#\"'\[\]{}]|^[-?&*!|>%@`]", s) else s


def text(page, layout, body=None):
    """The whole file. `body`: an earlier state of it."""
    body = page["body"] if body is None else body
    head = []
    if layout == "claude" and (page["desc"] or page["status"]):
        head = [f"name: {page['file'][:-3]}"] + ([f"description: {quoted(page['desc'])}"] if page["desc"] else []) + ([f"status: {quoted(page['status'])}"] if page["status"] else []) + [f"modified: {page['date']}"]
    elif layout == "cursor":
        head = [f"description: {quoted(page['desc'])}" if page["desc"] else "description:", "globs:", "alwaysApply: false"]
    elif layout == "kiro":
        head = ["inclusion: auto", f"name: {page['file'][:-3]}", f"description: {quoted(page['desc'])}"] if page["desc"] else ["inclusion: manual"]
    if layout != "claude":
        under = ([f"> {page['desc']}"] if layout == "docs" and page["desc"] and third(page) else []) + ([f"Status: {page['status']}"] if page["status"] else [])
        if under:
            title, _, rest = body.partition("\n")
            body = title + "\n\n" + "\n\n".join(under) + "\n" + ("" if rest.startswith("\n") else "\n") + rest
    return ("---\n" + "\n".join(head) + "\n---\n\n" if head else "") + body.rstrip() + "\n"


def then(page, day):
    """The body as it stood on `day`, or None when the page did not exist yet as far as anybody knows."""
    for o in sorted(page["older"], key=lambda o: o["until"]):
        if day < o["until"]:
            return o["body"]
    return page["body"] if day >= page["date"] else None


def put(path, s, day=None):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(s)
    if day:
        t = datetime.fromisoformat(day + "T15:00:00+00:00").timestamp()
        os.utime(path, (t, t))


def index(k, all_, layout, home, repo):
    """The file that points to the pages: MEMORY.md in the memory folder, AGENTS.md in the repository."""
    if layout == "claude":
        base = f"{home}/.claude/projects/{key(repo)}/memory/"
        rows = [f"- [{p['title']}]({place(p, layout, home, repo)[len(base):]})" + (f": {p['desc']}" if p["desc"] else "") for p in all_ if not third(p)]
        put(base + "MEMORY.md", "# Memory index\n\n" + "\n".join(rows) + "\n")
        put(f"{repo}/AGENTS.md", f"# {NAMES[k]}\n\nBe brief. Ask before anything that cannot be undone.\n")
        return
    where = {"cursor": ".cursor/rules/", "kiro": ".kiro/steering/", "docs": "docs/"}[layout]
    first = [p for p in all_ if p["desc"] and not third(p)][::max(1, len(all_) // 24)][:12]
    put(f"{repo}/AGENTS.md", f"# {NAMES[k]}\n\nBe brief. Ask before anything that cannot be undone.\n\nWhat we know is written down in `{where}`, a folder for each area. Some to start with:\n\n"
        + "\n".join(f"- `{place(p, layout, home, repo)[len(repo) + 1:]}`: {p['desc']}" for p in first) + "\n")


def sessions(k, all_, layout, home, repo):
    """Past sessions as Claude Code keeps them."""
    by, path = {p["id"]: p for p in all_}, data(f"sessions/{k}.jsonl")
    for s in lines(path) if os.path.exists(path) else []:
        sid = str(uuid.uuid5(uuid.NAMESPACE_URL, f"{k}/{s['n']}"))
        at, rows, last = int(datetime.fromisoformat(s["date"] + f"T{8 + s['n'] % 9:02d}:{s['n'] * 7 % 60:02d}:00+00:00").timestamp()), [], None

        def add(kind, message, wait, **more):
            nonlocal at, last
            at += wait
            me = str(uuid.uuid5(uuid.NAMESPACE_URL, f"{sid}/{len(rows)}"))
            rows.append({"parentUuid": last, "isSidechain": False, "userType": "external", "cwd": os.path.normpath(repo), "sessionId": sid, "version": "2.1.354", "type": kind,
                         "message": message, "uuid": me, "timestamp": datetime.fromtimestamp(at, timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z"), **more})
            last = me

        def say(block, wait):
            add("assistant", {"id": f"msg_{len(rows):04d}{sid[:8]}", "type": "message", "role": "assistant", "model": "claude-sonnet-5-5", "content": [block], "stop_reason": None}, wait)

        for turn in s["turns"]:
            add("user", {"role": "user", "content": turn["prompt"]}, 40)
            for i in turn["reads"]:
                body = then(by[i], s["date"])
                if body is None:
                    raise SystemExit(f"session {k}/{s['n']} reads {i} before it was there")
                use, file = f"toolu_{sid[:8]}{len(rows):04d}", os.path.normpath(place(by[i], layout, home, repo))
                say({"type": "tool_use", "id": use, "name": "Read", "input": {"file_path": file}}, 4)
                shown = "\n".join(f"{n}\t{l}" for n, l in enumerate(text(by[i], layout, body).rstrip("\n").split("\n"), 1))
                add("user", {"role": "user", "content": [{"tool_use_id": use, "type": "tool_result", "content": shown}]}, 1)
            say({"type": "text", "text": turn["reply"]}, 9)
        put(f"{home}/.claude/projects/{key(repo)}/{sid}.jsonl", "".join(json.dumps(r, ensure_ascii=False) + "\n" for r in rows), s["date"])


def build(dest, k, layout="native"):
    """One project on disk. Returns (home, repo, {page id: path})."""
    layout = NATIVE[k] if layout == "native" else layout
    home, repo = f"{slash(dest)}/{layout}-{k}/home", f"{slash(dest)}/{layout}-{k}/{NAMES[k]}"
    all_ = pages(k)
    where = {p["id"]: place(p, layout, home, repo) for p in all_}
    assert len(set(where.values())) == len(all_), "two pages in one place"
    for p in all_:
        put(where[p["id"]], text(p, layout), p["date"])
    put(f"{repo}/README.md", f"# {NAMES[k]}\n\nSee AGENTS.md.\n")
    put(f"{repo}/CHANGELOG.md", "# Changelog\n\n## Unreleased\n\n- Small fixes.\n")
    os.makedirs(f"{repo}/.git", exist_ok=True)  # the root of a repository, for whoever looks for one
    index(k, all_, layout, home, repo)
    sessions(k, all_, layout, home, repo)
    return home, repo, where


if __name__ == "__main__":
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("dest"), a.add_argument("--projects", default="a,b,c"), a.add_argument("--layout", default="native", choices=("native",) + LAYOUTS)
    a = a.parse_args()
    for k in a.projects.split(","):
        home, repo, where = build(a.dest, k, a.layout)
        print(f"{k}: {len(where)} pages, home {home}, repository {repo}")
