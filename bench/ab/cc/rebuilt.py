"""The world as it was at a return: not only the commit, but what stood around it.

  python -I cc/rebuilt.py            build the world of every return into [world] kept; prints what each holds, and how it compares with
                                     the last `git status` a past session was shown before that moment
  python -I cc/rebuilt.py 41         one of them

world.py builds the project at its commit. This adds, from the owner's folders (read only) and from the transcripts (recorded.py):
  branches     every local and remote branch where it stood then: from git's own logs, and from what `git commit` answered that day
  worktrees    those that were there then, on their branch, made again as worktrees
  other repos  every repository the past sessions of this project had files open in, at its commit of that moment
  changes      work that was not committed: a file whose last known content is in no commit made by then
  other files  files git never knew: as a past session saw or wrote them, or as they still lie there if untouched since before that moment
What a file held is put back only when the whole of it is known. Files that hold secrets, by their name, are never put back. What was
there and cannot be put back is listed, and every arm is told of it in the same words (`notice`).

Each world is a folder of its own, [world] kept/<return>. For the test it is moved into the stand-in root, and out again after."""
import glob, hashlib, json, os, re, shutil, sqlite3, stat, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import clear, epoch, lines, read_json, say, settings, slash, write
from recorded import is_secret, latest, seen_after, written_since
from world import Moves, age, choose, git, moment, ours, top_of, without_crag

SKIP = {"node_modules", ".git", "build", "dist", "target", ".gradle", ".venv", "venv", "__pycache__", ".next", ".idea", "vendor", "release", "worktrees", ".crag", ".pytest_cache", ".cache", "site-packages", ".turbo",
        ".mypy_cache", ".ruff_cache", "coverage", "out", "test-results", "playwright-report", ".playwright-mcp", ".pnpm-store", "bin", "obj"}
TEXT_LIMIT, FILES_LIMIT = 2_000_000, 4000
COMMITTED = re.compile(r"^\[([\w./+-]+)(?: \(root-commit\))? ([0-9a-f]{7,40})\]", re.M)
DELETED = re.compile(r"[Dd]eleted (?:local |remote )?branch ([\w./+-]+)|- \[deleted\]\s+\(none\)\s+-> ([\w./+-]+)")
ADD = re.compile(r"git((?: -C (?:\"[^\"]+\"|\S+))?) worktree add ([^\n;&|]+)")
REMOVE = re.compile(r"git((?: -C (?:\"[^\"]+\"|\S+))?) worktree remove ([^\n;&|]+)")
STATUS = re.compile(r"^\s*(?:cd (\"[^\"]+\"|'[^']+'|\S+) (?:&&|;) )?git(?: -C (\"[^\"]+\"|\S+))? status (?:--short|-s|--porcelain)\s*$")
CLOSED = ("running servers, containers and databases", "websites and remotes (GitHub, the servers)", "browsers and other programs", "agents that were working in the background", "files that hold secrets")


def native(path, cwd=""):
    """A path as it was typed in a shell, in Windows spelling, whole."""
    p = path.strip().strip("\"'")
    m = re.match(r"^/([a-zA-Z])(/.*|$)", p)
    p = f"{m.group(1).upper()}:{m.group(2) or '/'}" if m and os.name == "nt" else p
    return slash(os.path.normpath(os.path.join(cwd, p)))


def born(path):
    """When a file came to be where it is: one copied there later keeps its old time of change, and was not there before."""
    return os.path.getctime(path)


def low(p):
    return slash(os.path.normpath(p)).lower()


def under(path, top):
    return low(path) == low(top) or low(path).startswith(low(top).rstrip("/") + "/")


# ---- where the branches stood --------------------------------------------------------------------

def last_of_log(path, at):
    """The commit a ref's own log names last at `at`; None when the log begins later; "" when it was deleted by then."""
    got = None
    for l in open(path, encoding="utf-8", errors="replace"):
        parts = l.partition("\t")[0].rsplit(" ", 2)
        if len(parts) == 3 and parts[1].isdigit() and int(parts[1]) <= at:
            got = l.split(" ")[1]
    return "" if got == "0" * 40 else got


def refs_at(repo, at, said):
    """{full name of a ref: commit} at that time. `said`: [(time, folder, command, output)] of the shell commands past sessions ran."""
    logs, out = os.path.join(repo, git(repo, "rev-parse", "--git-common-dir"), "logs", "refs"), {}
    for kind in ("heads", "remotes"):
        for f in glob.glob(f"{glob.escape(os.path.join(logs, kind))}/**/*", recursive=True):
            if os.path.isfile(f) and not f.endswith("HEAD"):
                sha = last_of_log(f, at)
                if sha:
                    out[f"refs/{kind}/" + slash(os.path.relpath(f, os.path.join(logs, kind)))] = sha
    logged = set(out)
    for t, folder, command, output in said:
        if t > at:
            break
        for name, sha in COMMITTED.findall(output) if "commit" in command else ():
            if f"refs/heads/{name}" not in logged and name != "detached" and (full := git(repo, "rev-parse", "-q", "--verify", sha + "^{commit}", ok=True)):
                out[f"refs/heads/{name}"] = full
        for local, remote in DELETED.findall(output):
            for ref in ([f"refs/heads/{local}"] if local else [f"refs/remotes/{remote}"]):
                if ref not in logged:
                    out.pop(ref, None)
    known = dict(l.split(" ")[:2] for l in git(repo, "cat-file", "--batch-check", input="".join(s + chr(10) for s in sorted(set(out.values())))).splitlines())
    return {r: s for r, s in out.items() if known.get(s) == "commit"}


def worktrees_at(repo, at, said):
    """{folder: branch or None} of the extra worktrees that were there: those there today, made before then, and those the sessions made
    and had not removed yet."""
    out, main = {}, low(top_of(repo) or repo)
    admin = os.path.join(repo, git(repo, "rev-parse", "--git-common-dir"), "worktrees")
    for d in glob.glob(glob.escape(admin) + "/*"):
        if os.path.exists(d + "/gitdir") and born(d + "/gitdir") <= at:
            path = slash(os.path.dirname(open(d + "/gitdir", encoding="utf-8").read().strip()))
            out[low(path)] = (path, None, d)
    for t, folder, command, output in said:
        if t > at:
            break
        for place, rest in ADD.findall(command):
            words = [a or b or c for a, b, c in re.findall(r"\"([^\"]*)\"|'([^']*)'|(\S+)", rest) if not (a or b or c).startswith(("2>", ">", "$"))]
            branch, plain, k = None, [], 0
            while k < len(words):
                if words[k] in ("-b", "-B"):
                    branch, k = words[k + 1] if k + 1 < len(words) else None, k + 2
                    continue
                plain += [] if words[k].startswith("-") else [words[k]]
                k += 1
            here = native(place[4:], folder) if place else moved_to(command, folder)
            if plain and "$" not in plain[0] and "fatal:" not in output and low(top_of_known(here, repo)) == main:
                path = native(plain[0], here)
                out[low(path)] = (path, branch or (plain[1].split("/", 1)[-1] if len(plain) > 1 and "--detach" not in words else os.path.basename(path)), "")
        for place, rest in REMOVE.findall(command):
            here = native(place[4:], folder) if place else moved_to(command, folder)
            for w in re.findall(r"\"([^\"]*)\"|(\S+)", rest):
                w = w[0] or w[1]
                if not w.startswith(("-", "2>", "$")):
                    out.pop(low(native(w, here)), None)
    return {p: (b, d) for p, b, d in out.values() if low(p) != main}


def taken_away(at, said):
    """[folder] of the worktrees sessions had removed by then: what was in them is gone with them."""
    out = set()
    for t, folder, command, output in said:
        if t > at:
            break
        for how, found in ((out.discard, ADD.findall(command)), (out.add, REMOVE.findall(command))):
            for place, rest in found:
                here = native(place[4:], folder) if place else moved_to(command, folder)
                for w in re.findall(r"\"([^\"]*)\"|(\S+)", rest):
                    w = w[0] or w[1]
                    if not w.startswith(("-", "2>", "$")) and ("/" in w or how == out.add):
                        how(low(native(w, here)))
    return out


def moved_to(command, folder):
    """The folder a command line works in after its own `cd`."""
    m = re.search(r"(?:^|[;&\n]\s*)cd (\"[^\"]+\"|'[^']+'|[^\s;&]+)", command)
    return native(m.group(1), folder) if m and "$" not in m.group(1) else folder


def top_of_known(folder, repo):
    """`folder`'s repository, or `repo` when the folder is gone and stood inside it."""
    return top_of(folder) or (repo if under(folder, repo) else "")


# ---- what was not committed ----------------------------------------------------------------------

def commits_of(repo, seen={}):
    """({blob: time of the first commit holding it}, {path: [times of the commits that touched it]}) over everything git still has."""
    if repo not in seen:
        blobs, touched, when = {}, {}, 0
        for l in git(repo, "-c", "core.quotepath=off", "log", "--all", "--reflog", "-m", "--format=@%ct", "--raw", "--no-abbrev", "--no-renames").splitlines():
            if re.fullmatch(r"@\d+", l):
                when = int(l[1:])
            elif l.startswith(":"):
                head, _, path = l.partition("\t")
                sha = head.split(" ")[3]
                blobs[sha] = min(blobs.get(sha, when), when)
                touched.setdefault(path.lower(), []).append(when)
        seen[repo] = blobs, touched
    return seen[repo]


def blob_of(text):
    raw = text.encode("utf-8", "surrogateescape")
    return hashlib.sha1(b"blob %d\0" % len(raw) + raw).hexdigest()


def same(a, b):
    plain = lambda s: re.sub(r"[ \t]+$", "", s.replace("\r\n", "\n").lstrip("﻿"), flags=re.M).strip("\n")
    return plain(a) == plain(b)


def status_said(top, at, said):
    """(time, {path: its two letters}) of the last `git status --short` a session was shown in this repository, or (0, {})."""
    for t, folder, command, output in reversed([x for x in said if x[0] <= at]):
        m = STATUS.match(command)
        if m:
            here = native(m.group(2) or m.group(1), folder) if m.group(1) or m.group(2) else folder
            if low(here) == low(top) and not output.startswith(("fatal", "Exit code", "error")):
                rows = [l for l in output.splitlines() if re.match(r"^(?:[ MADRCU?!]{2}|[MADRCU]) ", l)]
                return t, {l[3:].strip().strip('"').split(" -> ")[-1]: l[:2] for l in rows if len(l) > 3}
    return 0, {}


def uncommitted(repo, top, at, known, status, rel=lambda p: p):
    """{path in the repository: content} of what stood there and was in no commit yet, and [paths known to have changed in a way nobody
    recorded]. `top`: the folder of this checkout (the repository, or a worktree of it), `known`: recorded.latest at that time."""
    blobs, touched = commits_of(repo)
    head = {p.lower(): p for p in git(rel(top), "-c", "core.quotepath=off", "ls-files").splitlines()}
    out, lost = {}, []
    for p_low, (path, t, content) in known.items():
        if not under(path, top) or "/.git/" in p_low or "/worktrees/" in p_low[len(low(top)):]:
            continue
        name = path[len(top.rstrip("/")) + 1:]
        if any(t < c <= at for c in touched.get(name.lower(), [])):
            continue  # a commit took it in since: the commit is what stood there
        inside = head.get(name.lower())
        if content is None:
            if not inside:
                lost.append(name)
            continue
        if inside:
            now = open(os.path.join(rel(top), inside), encoding="utf-8", errors="replace").read() if os.path.exists(os.path.join(rel(top), inside)) else ""
            if same(now, content) or min(blobs.get(blob_of(c), 9e12) for c in {content, content.replace("\r\n", "\n"), content.rstrip("\n") + "\n"}) <= at:
                continue  # as committed here, or as committed on another branch that was checked out when it was seen
            if status[0] > t and inside not in status[1]:
                continue  # git itself said later that this file was as committed
        elif name.lower() in touched and not (status[0] and any(name.startswith(s) for s in status[1])) and min(touched[name.lower()]) <= at:
            continue  # it belongs to another branch, or was deleted in a commit
        out[inside or name] = content
    lost += [p for p, how in status[1].items() if "M" in how and p not in out and not any(status[0] < c <= at for c in touched.get(p.lower(), []))]
    return out, sorted(set(lost))


def lying_there(folder, at, deep=True):
    """[path] of files in the owner's folder untouched since before `at`: they are what they were."""
    out = []
    for d, dirs, files in os.walk(folder):
        dirs[:] = [x for x in dirs if deep and x not in SKIP and not os.path.exists(os.path.join(d, x, ".git"))]
        for f in files:
            p = slash(os.path.join(d, f))
            try:
                s = os.stat(p)
            except OSError:
                continue
            if max(s.st_mtime, born(p)) <= at and s.st_size <= TEXT_LIMIT and not is_secret(p):
                out.append(p)
        if len(out) > FILES_LIMIT:
            return out[:FILES_LIMIT]
    return out


def removed(path, t, at, said):
    """Did a session delete this file between `t` and `at`?"""
    name = os.path.basename(path)
    return any(t < when <= at and name in command and re.search(r"\b(rm|del|Remove-Item|mv|git clean)\b", command) for when, _, command, _ in said)


# ---- one world -----------------------------------------------------------------------------------

def checkout(repo, dst, sha, branch, refs, older=()):
    """A repository of its own at `dst`: these commits and their ancestors, nothing later, no remote."""
    env = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_LFS_SKIP_SMUDGE": "1"}
    os.makedirs(dst, exist_ok=True)
    git(dst, "init", "-q", env=env)
    for k, v in (("core.longpaths", "true"), ("core.autocrlf", "false"), ("core.hooksPath", os.devnull), ("filter.lfs.required", "false"), ("gc.auto", "0"), ("user.name", "dev"), ("user.email", "dev@localhost")):
        git(dst, "config", k, v, env=env)
    for old in older:  # the world of an earlier moment holds only what was there then: its packs are shared, not fetched again
        for f in glob.glob(glob.escape(old) + "/.git/objects/pack/*"):
            os.link(f, f"{dst}/.git/objects/pack/{os.path.basename(f)}")
    want = sorted({sha, *refs.values()})
    for k in range(0, len(want), 200):
        git(dst, "-c", "fetch.negotiationAlgorithm=default", "fetch", "-q", "--no-tags", "--upload-pack", "git -c uploadpack.allowAnySHA1InWant=true upload-pack", slash(repo), *want[k:k + 200], env=env)
    every = {**refs, "refs/heads/" + branch: sha}
    folders = {"/".join(n.split("/")[:k]) for n in every for k in range(3, n.count("/") + 1)}
    every = {n: s for n, s in every.items() if n not in folders or n == "refs/heads/" + branch}  # a branch named like the folder of another: one of the two came later
    git(dst, "update-ref", "--stdin", input="".join(f"update {n} {s}{chr(10)}" for n, s in every.items()), env=env)
    git(dst, "symbolic-ref", "HEAD", "refs/heads/" + branch, env=env)
    git(dst, "reset", "-q", "--hard", env=env)
    for name in ("FETCH_HEAD", "ORIG_HEAD"):
        if os.path.exists(f"{dst}/.git/{name}"):
            os.remove(f"{dst}/.git/{name}")
    return env


def plain_instructions(top, env, mv):
    """The project's own instruction files without what they say about crag, and with the stand-in paths."""
    for name in ("CLAUDE.md", "AGENTS.md", ".mcp.json"):
        p = os.path.join(top, name)
        if os.path.isfile(p):
            tracked = git(top, "ls-files", name)
            os.remove(p) if name == ".mcp.json" else write(p, mv.text(without_crag(open(p, encoding="utf-8", errors="replace").read())))
            if tracked:
                git(top, "update-index", "--skip-worktree", name, env=env)


def lay(path, content, t):
    if not (os.path.isdir(path) or any(os.path.isfile(p) for p in parents(path))):
        write(path, content)
        os.utime(path, (t, t))


def parents(path):
    while (up := os.path.dirname(path)) != path:
        path = up
        yield path


def sessions_of(cfg, case):
    """The past sessions of the same project: ids of those that worked in its repository before the return."""
    out, top = set(), low(top_of(case["cwd"]))
    for e in lines(cfg["data"] + "/events.jsonl"):
        if e["i"] >= case["event"]:
            return out
        if e["session"] not in out and low(top_of(e["cwd"])) == top:
            out.add(e["session"])


def make(cfg, case, older=()):
    """Build the world of this return at [world] kept/<return>. Returns what it holds, which is also written beside it."""
    mv, repo, at, opened_later = Moves(cfg), top_of(case["cwd"]), epoch(case["ts"]), set()
    root, base = cfg["world"]["root"].rstrip("/"), f"{cfg['world']['kept'].rstrip('/')}/{case['case']}"
    place = lambda real: base + mv.path(real)[len(root):]  # where a real path stands in this world
    if os.path.isdir(base):
        clear(base)
    os.makedirs(base)
    db = sqlite3.connect(f"file:{cfg['out']}/recorded.db?mode=ro", uri=True)
    known, mine = latest(db, at), sessions_of(cfg, case)
    for p, (path, t, content) in seen_after(db, at).items():
        if known.get(p, (0, 0, None))[2] != content:
            known[p] = (path, t, content)
            opened_later.add(path)
    said = [(t, f, c, o) for t, f, c, o in db.execute("SELECT at, cwd, command, output FROM c WHERE at < ? ORDER BY at", (at,))]
    db.close()
    leave = lambda p: any(w in p.lower() for w in cfg["run"]["leave_out"])
    opened = set()
    for e in lines(cfg["data"] + "/events.jsonl"):
        if e["i"] >= case["event"]:
            break
        if e["kind"] == "tool" and e["session"] in mine and e["tool"] in ("Read", "Edit", "Write", "MultiEdit"):
            m = re.search(r'"file_path": "((?:[^"\\]|\\.)*)"', e["input"])
            if m:
                opened.add(slash(json.loads(f'"{m.group(1)}"')))
    repos, made, lost, changed = {}, [], [], {}
    for p in [repo, *sorted({os.path.dirname(p) for p in opened})]:
        while p and not os.path.isdir(p):
            p = os.path.dirname(p) if os.path.dirname(p) != p else ""
        top = top_of(p) if p else ""
        if top and not leave(top) and under(mv.path(top), root):
            common = slash(os.path.dirname(os.path.abspath(os.path.join(top, git(top, "rev-parse", "--git-common-dir")))))
            repos.setdefault(low(common), common)
    stats, seen_repo, trees = {}, [], []
    for src in repos.values():
        now = (case["sha"], case["branch"]) if low(src) == low(repo) else (moment(cfg, src, case["ts"]) or (None, None))[:2]
        if not now[0]:
            continue
        refs, dst = refs_at(src, at, said), place(src)
        env = checkout(src, dst, *now, refs, [o for x in older if os.path.isdir(o := f"{cfg['world']['kept'].rstrip('/')}/{x}" + mv.path(src)[len(root):])][-1:])
        age(dst, env)
        trees.append((src, src, dst))
        for path, (branch, admin) in worktrees_at(src, at, said).items():
            if not under(mv.path(path), root) or leave(path):
                continue
            sha = last_of_log(admin + "/logs/HEAD", at) if admin and os.path.exists(admin + "/logs/HEAD") else refs.get(f"refs/heads/{branch}")
            branch = branch or next((r[11:] for r, s in refs.items() if s == sha and r.startswith("refs/heads/")), None)
            if not sha or git(dst, "cat-file", "-t", sha, ok=True) != "commit":
                lost.append(mv.path(path) + " (a checkout of its own)")
                continue
            to = place(path)
            free = branch and branch != now[1] and f"refs/heads/{branch}" in refs
            try:
                git(dst, "worktree", "add", "-q", *([] if free else ["--detach"]), to, branch if free else sha, env=env)
            except RuntimeError:
                lost.append(mv.path(path) + " (a checkout of its own)")
                continue
            loose(dst, to)
            age(to, env)
            trees.append((src, path, to))
        seen_repo.append(mv.path(src))
    for src, top, dst in trees:
        status = status_said(top, at, said)
        got, gone_ = uncommitted(src, top, at, known, status, lambda p, d=dst: d)
        for name, content in got.items():
            t = known[low(f"{top}/{name}")][1]
            new = not os.path.exists(f"{dst}/{name}")
            if not (new and removed(name, t, at, said)):
                lay(f"{dst}/{name}", mv.text(content) if new else content, t)
        lost += [f"{mv.path(top)}/{n}" + (" (it had changes that were not committed)" if os.path.exists(f"{dst}/{n}") else "") for n in gone_]
        there = 0
        if low(src) == low(top):  # untracked and ignored files that still lie there as they were
            tracked = {p.lower() for p in git(top, "-c", "core.quotepath=off", "ls-files").splitlines()}
            for p in lying_there(top, at):
                name = p[len(top.rstrip("/")) + 1:]
                if name.lower() not in tracked and not os.path.exists(f"{dst}/{name}") and "/.claude/" not in p.lower().replace("/.claude/skills/", "/"):
                    there += put_file(p, f"{dst}/{name}", mv)
        env = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull}
        plain_instructions(dst, env, mv)
        now = {l[3:].strip('"').split(" -> ")[-1]: l[:2] for l in git(dst, "-c", "core.quotepath=off", "status", "--short", env=env).splitlines() if len(l) > 3}
        both = {p for p, h in status[1].items() if "?" not in h}
        changed[mv.path(top)] = {"changed": len(got), "lying there": there, "status then": len(status[1]), "status now": len(now), "tracked, then": len(both), "tracked, both": len(both & set(now)),
                                 "tracked, only now": len([p for p, h in now.items() if "?" not in h and p not in both]), "status age h": round((at - status[0]) / 3600, 1) if status[0] else None}
    outside, folders, away = 0, set(), taken_away(at, said)
    for p_low, (path, t, content) in known.items():
        if not under(mv.path(path), root) or leave(path) or any(under(path, top) for _, top, _ in trees) or any(under(path, w) for w in away) or "/.claude/projects/" in p_low or top_of(existing(os.path.dirname(path))) or removed(path, t, at, said):
            continue
        real_same = os.path.isfile(path) and max(os.path.getmtime(path), born(path)) <= at
        if content is None and not real_same:
            lost += [mv.path(path)] if low(path) in {low(o) for o in opened} else []
            continue
        if real_same:
            outside += put_file(path, place(path), mv)
        else:
            text = mv.text(content)
            lay(place(path), without_crag(text) if os.path.basename(path) in ("CLAUDE.md", "AGENTS.md") else text, t)
            outside += 1
        if low(path) in {low(o) for o in opened} and not re.search(r"/(temp|tmp|downloads|desktop)(/|$)", os.path.dirname(p_low)) and os.path.dirname(path).count("/") > 0:
            folders.add(os.path.dirname(path))
    for d in sorted(folders):
        if os.path.isdir(d):
            for p in lying_there(d, at, deep=False):
                if not os.path.exists(place(p)) and not leave(p):
                    outside += put_file(p, place(p), mv)
    write(place(case["cwd"]) + "/.keep-tmp", "")
    os.remove(place(case["cwd"]) + "/.keep-tmp")
    stats = {"case": case["case"], "cwd": mv.path(case["cwd"]), "repositories": seen_repo, "worktrees": [mv.path(t) for s, t, _ in trees if low(s) != low(t)], "changes": changed, "files outside": outside, "known by a later look": len(opened_later),
             "lost": list(dict.fromkeys(lost))}
    write(f"{base}.json", json.dumps(stats, indent=1, ensure_ascii=False))
    return stats


def existing(d):
    while d and not os.path.isdir(d):
        d = os.path.dirname(d) if os.path.dirname(d) != d else ""
    return d


def put_file(src, dst, mv):
    """One file of the owner's, as it lies there: text with the stand-in paths, anything else as it is."""
    if os.path.exists(dst) or any(os.path.isfile(p) for p in parents(dst)):
        return 0
    raw = open(src, "rb").read()
    try:
        text = raw.decode("utf-8")
        text = without_crag(text) if os.path.basename(src) in ("CLAUDE.md", "AGENTS.md") else text
        raw = mv.text(text).encode("utf-8")
    except UnicodeDecodeError:
        pass
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    with open(dst, "wb") as f:
        f.write(raw)
    t = os.path.getmtime(src)
    os.utime(dst, (t, t))
    return 1


def loose(main, tree):
    """The two files that tie a worktree to its repository name each other in full. Relative, they hold wherever this world is put."""
    admin = open(tree + "/.git", encoding="utf-8").read().partition("gitdir:")[2].strip()
    admin = slash(admin)
    os.remove(tree + "/.git")  # git hides it, and Windows opens no hidden file for writing
    write(tree + "/.git", "gitdir: " + slash(os.path.relpath(admin, tree)) + "\n")
    write(admin + "/gitdir", slash(os.path.relpath(tree + "/.git", admin)) + "\n")


def notice(cfg, case, most=12):
    """What every session of this return is told, the same in every arm: what can be opened, and what was there that day and cannot be."""
    w = read_json(f"{cfg['world']['kept'].rstrip('/')}/{case['case']}.json") or {}
    here = cfg["world"]["root"].rstrip("/")
    lost = [p for p in w.get("lost", [])][:most]
    said = f"Everything under {here} can be opened: this project, " + (f"its other checkouts ({', '.join(w['worktrees'])}), " if w.get("worktrees") else "") + (f"the other repositories ({', '.join(w['repositories'][1:])}), " if len(w.get("repositories", [])) > 1 else "")
    said += f"the files earlier work had open, and the home folder, which is {here}/home. Not reachable from here, though they were there that day: " + "; ".join(CLOSED) + "."
    return said + (f" These files were there too and could not be brought here: {', '.join(lost)}." if lost else "") + " That something cannot be reached from here does not mean that it is gone."


def lay_records(cfg, returns):
    """The records of earlier sessions, where Claude Code keeps them: a plain Claude Code has them on its disk and may open them, so every
    arm has. Nobody is told that they are there, as nobody is in a plain Claude Code. The same events every memory was given, up to the return, without the calls to crag's own tools."""
    from intake import Transcript
    mv, home = Moves(cfg), cfg["world"]["root"].rstrip("/") + "/home/.claude"
    todo = [c for c in returns if not os.path.isdir(f"{cfg['world']['kept'].rstrip('/')}/{c['case']}/home/.claude/projects")]
    every = [mv.event(e) for e in lines(cfg["data"] + "/events.jsonl") if todo and e["i"] < max(c["event"] for c in todo)]
    for c in todo:
        base, texts, when = f"{cfg['world']['kept'].rstrip('/')}/{c['case']}/home/.claude", {}, {}
        book = Transcript(home)
        for e in every:
            if e["i"] >= c["event"] or e.get("tool", "").startswith("mcp__crag__"):
                continue
            p = base + book.path(e)[len(home):]
            texts.setdefault(p, []).extend(book.said(e))
            when[p] = epoch(e["ts"])
        for p, ls in texts.items():
            write(p, "".join(ls))
            os.utime(p, (when[p], when[p]))


# ---- is it the world the real agent met ----------------------------------------------------------

def compared(cfg, case, raw):
    """What the real agent opened in its first turn after the message, against this world: (files the same, files it opened, those that are not
    the same). `raw`: its own transcript. Left out: secrets, its own scratch, and what may only have come to be there after the message: written
    since, named by a shell command since, or brought by git."""
    from recorded import versions
    mv, at, stop, session = Moves(cfg), epoch(case["ts"]), 9e12, False
    root, base = cfg["world"]["root"].rstrip("/"), f"{cfg['world']['kept'].rstrip('/')}/{case['case']}"
    for e in lines(cfg["data"] + "/events.jsonl"):
        if e["session"] == case["session"] and e["kind"] == "prompt" and e["i"] > case["event"]:
            stop = epoch(e["ts"])
            break
    seen, out, db = set(), [], sqlite3.connect(f"file:{cfg['out']}/recorded.db?mode=ro", uri=True)
    for r in lines(raw):
        if not r.get("timestamp") or not at <= epoch(r["timestamp"]) < stop:
            continue
        for path, content, whole, wrote in versions(r):
            p = slash(os.path.normpath(path))
            if low(p) in seen:
                continue
            seen.add(low(p))
            if wrote or is_secret(p) or re.search(r"/(temp|tmp)/claude/|/\.claude/", p.lower()):
                continue
            here = base + mv.path(p)[len(root):]
            now = open(here, encoding="utf-8", errors="replace").read() if os.path.isfile(here) else None
            fit = now is not None and any(plain_in(content if k else mv.text(content), now) for k in (0, 1))
            if fit or not written_since(db, p, at, epoch(r["timestamp"]) - 0.001):
                out.append((mv.path(p), fit, now is not None))
    db.close()
    return sum(f for _, f, _ in out), len(out), [(p, "changed" if there else "not there") for p, f, there in out if not f]


def plain_in(part, whole):
    tidy = lambda s: re.sub(r"[ \t]+$", "", s.replace("\r\n", "\n").lstrip("\ufeff"), flags=re.M).strip("\n")
    return tidy(part) in tidy(whole)


SAME_ENOUGH = 0.75  # of the files the real agent opened, at least so many must be there as they were, or the return leaves the test


def compare(cfg, returns):
    found = {os.path.basename(f)[:-6]: f for f in glob.glob(os.path.expanduser("~/.claude/projects/*/*.jsonl"))}
    res = {}
    for c in returns:
        same_, n, off = compared(cfg, c, found[c["session"]]) if c["session"] in found else (0, 0, [])
        res[c["case"]] = {"same": same_, "opened": n, "off": off, "out": bool(n) and same_ < SAME_ENOUGH * n}
    write(cfg["out"] + "/compared.json", json.dumps(res, indent=1, ensure_ascii=False))
    say(f"the real agents opened {sum(r['opened'] for r in res.values())} files in their first turn, {sum(r['same'] for r in res.values())} of them are here as they were; returns that leave the test for it:", [k for k, r in res.items() if r["out"]] or "none")
    return res


# ---- into the stand-in root and out again --------------------------------------------------------

def put_in(cfg, case):
    """Move this return's world into the stand-in root; the one that is there goes back first. Returns the session's folder."""
    root, kept = ours(cfg).rstrip("/"), cfg["world"]["kept"].rstrip("/")
    mark = f"{cfg['out']}/built.json"
    now = (read_json(mark) or {}).get("case")
    if now != case["case"]:
        put_back(cfg)
        base = f"{kept}/{case['case']}"
        if not os.path.exists(base + ".json"):
            raise RuntimeError(f"the world of return {case['case']} was not built: python -I cc/rebuilt.py {case['case']}")
        write(mark, json.dumps({"case": case["case"], "names": os.listdir(base)}))
        for n in os.listdir(base):
            os.rename(f"{base}/{n}", f"{root}/{n}")
    return Moves(cfg).path(case["cwd"])


def put_back(cfg):
    root, kept, mark = ours(cfg).rstrip("/"), cfg["world"]["kept"].rstrip("/"), f"{cfg['out']}/built.json"
    was = read_json(mark) or {}
    for n in was.get("names", []):
        if os.path.exists(f"{root}/{n}"):
            os.makedirs(f"{kept}/{was['case']}", exist_ok=True)
            os.rename(f"{root}/{n}", f"{kept}/{was['case']}/{n}")
    if os.path.exists(mark):
        os.remove(mark)
    for n in os.listdir(root):  # empty folders an intake left
        if os.path.isdir(f"{root}/{n}"):
            clear(f"{root}/{n}")


def fingerprint(base):
    """Names, sizes and times of everything in a world: no session may have changed it."""
    h = hashlib.sha256()
    for d, dirs, files in os.walk(base):
        dirs.sort()
        for f in sorted(files):
            s = os.lstat(os.path.join(d, f))
            h.update(f"{slash(os.path.relpath(os.path.join(d, f), base))} {s.st_size} {int(s.st_mtime)}\n".encode())
    return h.hexdigest()[:16]


def main():
    cfg = settings()
    returns, only = choose(cfg), {int(a) for a in sys.argv[1:] if a.isdigit()}
    if "compare" in sys.argv:
        return compare(cfg, returns)
    if (read_json(f"{cfg['out']}/built.json") or {}).get("names"):
        put_back(cfg)
    for k, c in enumerate(returns):
        base = f"{cfg['world']['kept'].rstrip('/')}/{c['case']}"
        if (only and c["case"] not in only) or (not only and os.path.exists(base + ".json")):
            continue
        s = make(cfg, c, [x["case"] for x in returns[:k]])
        say(c["case"], f"repositories {len(s['repositories'])}, worktrees {len(s['worktrees'])}, files outside {s['files outside']}, not brought {len(s['lost'])};", s["changes"][s["cwd"]] if s["cwd"] in s["changes"] else list(s["changes"].values())[:1])
    lay_records(cfg, returns)


if __name__ == "__main__":
    main()
