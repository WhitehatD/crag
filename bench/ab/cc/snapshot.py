"""Keep what git does not, so that a return of today can be rebuilt whole later.

  python -I cc/snapshot.py <where to keep it> <folder> [<folder> ...]
  python -I cc/snapshot.py <where to keep it> <folder> ... --every 10     again every ten minutes, until it is stopped

For each folder that is a repository: its branches, its worktrees, the changes that are not committed, and the files git does not know,
each file once however often it is seen. The folders are only read. Files that hold secrets, by their name, and anything over 2 MB are
named and not kept. Nothing here installs itself: whoever owns the machine decides whether it runs, and where it keeps things."""
import hashlib, json, os, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import say, slash, write
from recorded import is_secret
from world import git

LIMIT = 2_000_000
QUIET = {**os.environ, "GIT_OPTIONAL_LOCKS": "0"}  # not even the index may be written


def keep_file(store, path):
    raw = open(path, "rb").read()
    name = hashlib.sha256(raw).hexdigest()
    at = f"{store}/files/{name[:2]}/{name}"
    if not os.path.exists(at):
        os.makedirs(os.path.dirname(at), exist_ok=True)
        with open(at, "wb") as f:
            f.write(raw)
    return name


def snapshot(store, folder):
    """What is there now, as {..}; None when nothing changed since the last one of this folder."""
    top = slash(git(folder, "rev-parse", "--show-toplevel", ok=True, env=QUIET)) if os.path.isdir(folder) else ""
    if not top:
        return None
    ask = lambda *a: git(top, "-c", "core.quotepath=off", *a, ok=True, env=QUIET)
    doc = {"folder": top, "head": ask("rev-parse", "HEAD"), "branch": ask("branch", "--show-current"), "refs": dict(l.split(" ", 1)[::-1] for l in ask("for-each-ref", "--format=%(objectname) %(refname)").splitlines()),
           "worktrees": [x.split("\n")[0][9:] for x in ask("worktree", "list", "--porcelain").split("\n\n") if x], "files": {}, "not kept": []}
    names = ask("diff", "--name-only", "-z", "HEAD").split("\0") + ask("ls-files", "--others", "--exclude-standard", "-z").split("\0")
    for n in sorted({x for x in names if x}):
        p = f"{top}/{n}"
        if not os.path.isfile(p):
            doc["files"][n] = None  # deleted, and not committed
        elif is_secret(p) or os.path.getsize(p) > LIMIT:
            doc["not kept"].append(n)
        else:
            doc["files"][n] = [keep_file(store, p), int(os.path.getmtime(p))]
    place = f"{store}/{hashlib.sha256(top.lower().encode()).hexdigest()[:12]}"
    same = hashlib.sha256(json.dumps(doc, sort_keys=True).encode()).hexdigest()
    if os.path.exists(place + "/last") and open(place + "/last", encoding="utf-8").read() == same:
        return None
    write(f"{place}/{time.strftime('%Y%m%dT%H%M%SZ', time.gmtime())}.json", json.dumps(doc, ensure_ascii=False, indent=1))
    write(place + "/last", same)
    return doc


def main():
    a = sys.argv[1:]
    every = float(a[a.index("--every") + 1]) if "--every" in a else 0
    a = a[:a.index("--every")] if every else a
    while True:
        for f in a[1:]:
            d = snapshot(a[0], f)
            say(slash(f), "unchanged, or not a repository" if d is None else f"{len(d['refs'])} branches, {len(d['worktrees'])} checkouts, {len(d['files'])} files not committed, {len(d['not kept'])} not kept")
        if not every:
            return
        time.sleep(60 * every)


if __name__ == "__main__":
    main()
