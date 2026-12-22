"""The machine as it was at the moment of a return.

  python -I cc/world.py keep       copy every project's reflog now: git forgets where you were after 90 days
  python -I cc/world.py choose     draw the returns; prints counts and why others were left out
  python -I cc/world.py build 41   rebuild the folder of return 41 and print where it is

One change of path is applied to the whole history, for every memory, the prompt, the project's instructions and the judge: the
real drive and home folder become the stand-in ones ([world] in bench.toml). Folder names and nearness stay as they were, and
nothing a test session can open is a real project. A return inside a git repository gets a new repository with an object store of
its own, holding only the commit of that moment and its ancestors, on the branch of that moment, with no remote: a later commit is
not hidden there, it is not there. Work that was not committed at that moment cannot be rebuilt. The owner's repositories are
only read."""
import json, os, random, re, shutil, subprocess, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import epoch, fill, lines, read_json, say, settings, slash, write

MARKED = re.compile(r"<!-- crag:begin.*?crag:end -->\n?", re.S)
CRAG_TEXT = re.compile(r"\bcrag\b|mcp__crag|`recall`|\brecall\(", re.I)
MOVED = re.compile(r"checkout: moving from (\S+) to (\S+)")


class Moves:
    """The path change, in the spellings a transcript holds: D:/x, D:\\x, the doubled D:\\\\x inside JSON, /d/x, and D--x, the name
    Claude Code gives a project's folder."""

    def __init__(self, cfg):
        self.pairs = [(fill(a).rstrip("/"), fill(b, root=cfg["world"]["root"]).rstrip("/")) for a, b in cfg["world"]["move"]]
        self.pairs.sort(key=lambda p: -len(p[0]))
        alts = []
        for k, (src, _) in enumerate(self.pairs):
            drive, sep = src.endswith(":"), r"(?:\\{1,2}|/)"
            tail = r"(?=[\\/])" if drive else r"(?![\w.-])"
            alts.append(rf"(?P<w{k}>(?<![A-Za-z0-9]){sep.join(map(re.escape, src.split('/')))}{tail})")
            if re.match(r"[A-Za-z]:", src):
                alts.append(rf"(?P<p{k}>(?<![\w./-])/{src[0]}{re.escape(src[2:])}{'(?=/)' if drive else tail})")
                alts.append(rf"(?P<n{k}>(?<![\w-]){re.escape(re.sub(r'[^A-Za-z0-9]', '-', src))}{'(?=-[A-Za-z0-9-])' if drive else '(?![A-Za-z0-9])'})")
        self.pattern = re.compile("|".join(alts), re.I)

    def _one(self, m):
        dst = self.pairs[int(m.lastgroup[1:])][1]
        if m.lastgroup[0] == "n":
            return re.sub(r"[^A-Za-z0-9]", "-", dst)
        if m.lastgroup[0] == "p":
            return f"/{dst[0].lower()}{dst[2:]}" if re.match(r"[A-Za-z]:", dst) else dst
        after = re.match(r"\\{1,2}", m.string[m.end():])
        inside = re.search(r"\\{1,2}", m.group())
        return dst.replace("/", (inside or after).group() if inside or after else "/")

    def text(self, s):
        return self.pattern.sub(self._one, s) if s else s

    def path(self, p):
        return slash(self.text(p))

    def event(self, e):
        return {k: self.text(v) if isinstance(v, str) and k not in ("ts", "session", "kind", "tool") else v for k, v in e.items()}


# ---- git, read only on the owner's side --------------------------------------------------------

def git(repo, *args, ok=False, **kw):
    if "input" in kw:
        kw["input"] = kw["input"].encode()  # as bytes: Windows would end every line with a sign git takes for a part of the name
    r = subprocess.run(["git", "-C", repo, *args], capture_output=True, **kw)
    if r.returncode and not ok:
        raise RuntimeError(f"git {args[0]} in {repo}: {r.stderr.decode('utf-8', 'replace').strip()[:300]}")
    return "" if r.returncode else r.stdout.decode("utf-8", "replace").replace("\r\n", "\n").strip()


def top_of(cwd, seen={}):
    if cwd not in seen:
        seen[cwd] = slash(git(cwd, "rev-parse", "--show-toplevel", ok=True)) if os.path.isdir(cwd) else ""
    return seen[cwd]


def kept(cfg, repo):
    return os.path.join(cfg["out"], "reflogs", re.sub(r"[^\w.-]+", "_", repo), "HEAD")


def keep(cfg):
    n = 0
    for repo in sorted({top_of(c["cwd"]) for c in read_json(cfg["data"] + "/cases.json")} - {""}):
        src = os.path.join(repo, git(repo, "rev-parse", "--git-path", "logs/HEAD"))
        if os.path.exists(src):
            dst = kept(cfg, repo)
            # An earlier copy may hold entries git has dropped since: keep both, oldest first, each once.
            old = open(dst, encoding="utf-8", errors="replace").read().splitlines() if os.path.exists(dst) else []
            new = open(src, encoding="utf-8", errors="replace").read().splitlines()
            write(dst, "\n".join(dict.fromkeys(old + new)) + "\n")
            n += 1
    say(f"kept the reflogs of {n} repositories in {cfg['out']}/reflogs")


def moment(cfg, repo, ts):
    """(commit, branch, how it is known) at `ts`, or None."""
    log = kept(cfg, repo)
    log = log if os.path.exists(log) else os.path.join(repo, git(repo, "rev-parse", "--git-path", "logs/HEAD"))
    at, branch, sha, before = epoch(ts), None, None, None
    for l in open(log, encoding="utf-8", errors="replace") if os.path.exists(log) else []:
        head, _, said = l.rstrip("\n").partition("\t")
        parts = head.rsplit(" ", 2)
        if len(parts) != 3 or not parts[1].isdigit():
            continue
        move = MOVED.match(said)
        if int(parts[1]) > at:
            before = before or (move.group(1) if move else None)  # the first later switch says where it left from
            continue
        sha = head.split(" ")[1]
        branch = move.group(2) if move else branch
    how = "reflog"
    if not sha or git(repo, "cat-file", "-t", sha, ok=True) != "commit":
        sha, how = git(repo, "rev-list", "-1", f"--before={int(at)}", "HEAD", ok=True), "commit date"
    if not sha:
        return None
    branch = branch or before or git(repo, "branch", "--show-current") or "main"
    return sha, ("main" if re.fullmatch(r"[0-9a-f]{40}|HEAD", branch) else branch), how


def without_crag(text):
    """A project's instruction file without what it says about crag: the marked block, and every paragraph naming it."""
    return "\n\n".join(p for p in re.split(r"\n\s*\n", MARKED.sub("", text)) if not CRAG_TEXT.search(p))


def gone(folder):
    shutil.rmtree(folder, onerror=lambda f, p, e: (os.chmod(p, 0o700), f(p)))


def ours(cfg):
    """The stand-in root, once it is certain that this test may clear it: it was empty the first time it was used, and from then on it
    holds a file saying so. Whoever is the first to write in it asks here first, the judge included."""
    root = cfg["world"]["root"]
    if not os.path.isdir(root) or leaks(root):
        sys.exit(f"the stand-in root {root} is missing or not clean: {leaks(root)}")
    mark, held = os.path.join(root, ".stand-in"), os.listdir(root)
    if not os.path.exists(mark):
        if held:
            sys.exit(f"the stand-in root {root} holds {held[:4]} and was not made by this test: give it an empty folder")
        write(mark, "Everything beside this file is rebuilt and deleted by bench/ab/cc.\n")
    return root


def empty(cfg):
    """Clear the stand-in root of every rebuilt project."""
    root = ours(cfg)
    if (read_json(os.path.join(cfg["out"], "built.json")) or {}).get("names"):
        from rebuilt import put_back
        put_back(cfg)  # a rebuilt world that waits in there is moved home, not deleted
    for n in os.listdir(root):
        if os.path.isdir(os.path.join(root, n)):
            gone(os.path.join(root, n))
    done = os.path.join(cfg["out"], "built.json")
    if os.path.exists(done):
        os.remove(done)


def build(cfg, case):
    """The folder of one return, rebuilt once and shared by every arm: no arm can write to it. Nothing of another return is left."""
    mv, repo = Moves(cfg), top_of(case["cwd"])
    top, cwd = mv.path(repo), mv.path(case["cwd"])
    done = os.path.join(cfg["out"], "built.json")
    if (read_json(done) or {}) == {"case": case["case"], "sha": case["sha"], "top": top} and os.path.isdir(top):
        return cwd
    root = cfg["world"]["root"]
    if not top.lower().startswith(root.lower()) or len(top) <= len(root):
        raise RuntimeError(f"{top} is not inside the stand-in root {root}")
    empty(cfg)
    env = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_LFS_SKIP_SMUDGE": "1"}
    os.makedirs(top)
    git(top, "init", "-q", env=env)
    for k, v in (("core.longpaths", "true"), ("core.autocrlf", "false"), ("core.hooksPath", os.devnull), ("filter.lfs.required", "false"), ("gc.auto", "0"), ("user.name", "dev"), ("user.email", "dev@localhost")):
        git(top, "config", k, v, env=env)
    git(top, "fetch", "-q", "--no-tags", "--upload-pack", "git -c uploadpack.allowAnySHA1InWant=true upload-pack", repo, case["sha"], env=env)
    git(top, "update-ref", "refs/heads/" + case["branch"], case["sha"], env=env)
    git(top, "symbolic-ref", "HEAD", "refs/heads/" + case["branch"], env=env)
    git(top, "reset", "-q", "--hard", env=env)
    for name in ("FETCH_HEAD", "ORIG_HEAD"):  # the first names the real folder it came from
        if os.path.exists(os.path.join(top, ".git", name)):
            os.remove(os.path.join(top, ".git", name))
    for name in ("CLAUDE.md", "AGENTS.md", ".mcp.json"):
        p = os.path.join(top, name)
        if os.path.isfile(p):
            tracked = git(top, "ls-files", name)
            if name == ".mcp.json":
                os.remove(p)
            else:
                write(p, mv.text(without_crag(open(p, encoding="utf-8", errors="replace").read())))
            if tracked:
                git(top, "update-index", "--skip-worktree", name, env=env)
    os.makedirs(cwd, exist_ok=True)
    age(top, env)
    write(done, json.dumps({"case": case["case"], "sha": case["sha"], "top": top}))
    return cwd


def age(top, env):
    """Every file as old as the last commit that changed it, and every folder as the last commit. A fresh checkout has today's times: a
    memory that looks at them says the whole project changed today, after everything it has seen, and names the day of the replay."""
    last, when = {}, 0
    for l in git(top, "-c", "core.quotepath=off", "log", "--format=@%ct", "--name-only", "--no-renames", env=env).splitlines():
        if re.fullmatch(r"@\d+", l):
            when = int(l[1:])
        elif l:
            last[l] = max(last.get(l, 0), when)
    newest = int(git(top, "log", "-1", "--format=%ct", env=env))
    for d, dirs, files in os.walk(top, topdown=False):
        if ".git" in slash(os.path.relpath(d, top)).split("/"):
            continue
        for p in [os.path.join(d, f) for f in files] + [d]:
            t = last.get(slash(os.path.relpath(p, top)), newest)
            try:
                os.utime(p, (t, t))
            except OSError:
                pass  # a link to nothing, or a name Windows cannot open: the agent cannot either
    git(top, "update-index", "-q", "--refresh", ok=True, env=env)  # or git would read every file again at each status


def leaks(root):
    """What Claude Code or a memory would find by walking up from the stand-in root. Must be empty. Claude Code stays on a drive letter
    made with subst; git does not (see common.settings), so git itself is asked what it finds."""
    top = git(root, "rev-parse", "--show-toplevel", ok=True) if os.path.isdir(root) else ""
    found, at = [slash(top) + "/.git"] if top else [], os.path.abspath(root)
    while True:
        found += [slash(os.path.join(at, n)) for n in (".git", "CLAUDE.md", "CLAUDE.local.md", ".claude", ".mcp.json") if os.path.exists(os.path.join(at, n))]
        up = os.path.dirname(at)
        if up == at:
            return sorted(set(found))
        at = up


# ---- the returns -------------------------------------------------------------------------------

def untypable(text):
    """Why a prompt cannot be typed key by key and arrive as it was, or None."""
    if text[:1] in "/!#?&":
        return "starts with a command key"
    if re.search(r"(^|\s)@\S", text) or "\t" in text or "\x1b" in text:
        return "holds a key the program acts on"
    if "[Image" in text:
        return "refers to a picture"
    return "over 6,000 characters" if len(text) > 6000 else None


def choose(cfg):
    """The returns of this run, in time order, drawn by the fixed seed. Written once; the same draw is read back."""
    path = os.path.join(cfg["out"], "returns.json")
    if os.path.exists(path):
        return read_json(path)
    run, mv = cfg["run"], Moves(cfg)
    cases, events = read_json(cfg["data"] + "/cases.json"), {}
    want = {c["event"] for c in cases}
    first, at, inside = {}, {}, {}
    for e in lines(cfg["data"] + "/events.jsonl"):
        first.setdefault(e["session"], e["i"])
        if e["kind"] == "prompt":
            at[e["session"]] = e["i"] if e["i"] in want else None
        if e["i"] in want:
            events[e["i"]], inside[e["i"]] = e, []
        elif at.get(e["session"]) is not None and e["kind"] == "tool" and not e["tool"].startswith("mcp__crag__"):
            inside[at[e["session"]]].append(e)
    good, why = [], {}
    for k, c in enumerate(cases):
        text, repo = events[c["event"]]["text"], top_of(c["cwd"])
        no = ("outside the dates" if (run["since"] and c["ts"] < run["since"]) or (run["until"] and c["ts"] >= run["until"]) else
              "work on the memory itself" if any(w in c["cwd"].lower() for w in run["leave_out"]) else
              "no repository" if not repo else untypable(text))
        now = None if no else moment(cfg, repo, c["ts"])
        no = no or (None if now else "no commit from that time")
        if no:
            why[no] = why.get(no, 0) + 1
            continue
        good.append({"case": k, "event": c["event"], "ts": c["ts"], "session": c["session"], "cwd": c["cwd"], "sha": now[0], "branch": now[1], "known_by": now[2],
                     "new_session": first[c["session"]] == c["event"], "prompt": mv.text(text), "real_reply": mv.text(c["real_reply"]), "next_prompt": mv.text(c["next_prompt"]),
                     "acts": mv.text(acts(inside[c["event"]]))})
    drawn = good if not run["returns"] else random.Random(run["seed"]).sample(good, min(run["returns"], len(good)))
    drawn.sort(key=lambda c: c["event"])
    write(path, json.dumps(drawn, ensure_ascii=False, indent=1))
    say(f"{len(cases)} returns, {len(good)} qualify, {len(drawn)} drawn; left out: {why}")
    return drawn


def acts(events, each=400, limit=9000):
    """What the real tools were asked and gave back after the return, crag's left out: the facts, without the agent's words."""
    out, n = [], 0
    for e in events:
        piece = f"{e['tool']} {e['input'][:each]}\n  -> {e['output'][:each].strip()}"
        if n + len(piece) > limit:
            break
        out.append(piece)
        n += len(piece)
    return "\n".join(out)


def main():
    cfg, what = settings(), sys.argv[1] if len(sys.argv) > 1 else "choose"
    if what == "keep":
        return keep(cfg)
    rs = choose(cfg)
    if what == "build":
        found = leaks(cfg["world"]["root"])
        if found:
            sys.exit("the stand-in root has these above it, which every session would read: " + ", ".join(found))
        return say(build(cfg, next(c for c in rs if c["case"] == int(sys.argv[2]))))
    say(f"{len(rs)} returns on {len({c['ts'][:10] for c in rs})} days, {rs[0]['ts'][:10]} to {rs[-1]['ts'][:10]}; {sum(c['new_session'] for c in rs)} opened a new session; "
        f"{sum(c['known_by'] == 'reflog' for c in rs)} placed by the reflog; {rs[-1]['event']} events of history to take in; {sum(not c['acts'] for c in rs)} without tool results after them")


if __name__ == "__main__":
    main()
