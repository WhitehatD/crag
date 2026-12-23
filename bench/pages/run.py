"""Does a finder hand over the right page with a prompt? No model answers anything here.

  python -I run.py --arm words="python words.py" --arm mine="./my-finder" [--layout native] [--set open] [--out runs/x]
  python -I run.py --compare runs/x/mine.jsonl runs/x/words.jsonl

An arm is a command. It is started once for each project, with two more arguments, the home folder and the repository, and it runs in
the repository with HOME and USERPROFILE set to that home. Every line on stdin is {"id", "prompt"}; for each it writes one line on
stdout, in the same order: {"id", "text", "ms"}. `text` is exactly what the agent would be handed with that prompt, "" for nothing.
`ms` is the program's own time for that prompt. Reading the pages first is its own affair; the first answer may take long.
With --hook NAME=<command> the command is a prompt hook instead: started for every prompt, {"prompt", "cwd", "session_id",
"hook_event_name"} on stdin, plain text or Claude Code's JSON on stdout, and the time is the whole time of the process.
It is started once before with an empty prompt, so that it can read the pages.

Which pages were shown is read from the text and from nothing else: a page counts when its path stands there, whole or from the root of
the repository, in the order the paths come. A finder that says "pages" itself (a list of paths) can only leave out paths of that list.

What is measured
  answerable   first      a right page is the first one shown
               three      a right page is among the first three shown (the figure that decides)
               both       for questions that need two pages: both are there
               wrong      pages shown that are not right, for each question
               outdated   a page that a newer one replaced is shown, and the newer one is not above it
               silent     nothing is shown
               evidence   the text holds at least half of the words of the line that answers (only an arm that hands a passage over can)
  none         (the notes do not answer) shown: how often pages are shown all the same. Not an error by itself: the agent may look and say so
  silence      (no page is needed) quiet: how often nothing is shown, which is right
  tokens       of the text, by the rule in tokens(), as if the project lay in /home/dana/work; on every prompt, silent ones counted as 0
  ms           p50 and p95

The sealed questions are opened with --set sealed --why "<one line>", and every opening is written down in sealed/opened.log."""
import argparse, collections, json, os, random, re, shlex, statistics, subprocess, sys, tempfile, time, zipfile
from datetime import datetime

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import worlds  # noqa: E402

PASS = b"sealed: these questions decide; nobody tunes on them"


def questions(which, why=""):
    if which == "open":
        return worlds.lines(worlds.data("open.jsonl"))
    if not why:
        sys.exit('the sealed questions are opened with --why "<one line>", which is written down')
    with zipfile.ZipFile(worlds.data("sealed/sealed.zip")) as z:
        raw = bytes(b ^ PASS[i % len(PASS)] for i, b in enumerate(z.read("sealed.bin")))
    with open(worlds.data("sealed/opened.log"), "a", encoding="utf-8") as f:
        f.write(f"{datetime.now():%Y-%m-%d %H:%M:%S} {why}\n")
    return [json.loads(l) for l in raw.decode("utf-8").splitlines()]


def tokens(s):
    """Near enough to a model's count without a library: a word is one token for each five letters begun, any other mark is one, spaces are free.
    Against o200k_base it is 5 to 16% high on the pages and 22 to 27% high on lines of paths; the order of two arms does not change."""
    return sum((len(w) + 4) // 5 if w[0].isalnum() else 1 for w in re.findall(r"[^\W_]+|[^\w\s]|_", s))


def plain(text, k, home, repo):
    """The text with the folders of this test under short names of one length, so that tokens do not depend on where somebody laid the projects out."""
    mine = {worlds.key(repo): f"-home-dana-work-{worlds.NAMES[k]}", repo: f"/home/dana/work/{worlds.NAMES[k]}", home: "/home/dana"}
    for a, b in mine.items():
        for way in (a, os.path.normpath(a) if "/" in a else a, a.replace("/", "\\\\")):
            text = text.replace(way, b)
    return text


def words(s):
    return set(re.findall(r"\w{2,}", s.lower()))


def shown(text, spelled, only=None):
    """The pages whose path stands in the text, in order. `spelled`: [(path in small letters, page id or None for a file that is no page)]."""
    low, at = re.sub(r"[\\/]+", "/", text.lower()), {}
    for path, page in spelled:
        i = low.find(path)
        while i >= 0:
            before, after = low[i - 1:i], low[i + len(path):i + len(path) + 1]
            if not re.match(r"[\w.-]", before) and not re.match(r"[\w-]", after):
                at.setdefault(page, i)
                at[page] = min(at[page], i)
                break
            i = low.find(path, i + 1)
    found = sorted(at, key=at.get)
    return found if only is None else [p for p in found if p in only]


def ways(path, home, repo):
    """How a path can be written: whole, from the home folder, from the repository."""
    out = [path]
    if path.startswith(repo + "/"):
        out.append(path[len(repo) + 1:])
    if path.startswith(home + "/"):
        out += ["~/" + path[len(home) + 1:]]
    return [w.lower() for w in out]


def ask(command, hook, home, repo, asked):
    env = {**os.environ, "HOME": os.path.normpath(home), "USERPROFILE": os.path.normpath(home), "CLAUDE_CONFIG_DIR": os.path.normpath(home + "/.claude"), "PYTHONUTF8": "1", "DO_NOT_TRACK": "1"}
    argv = shlex.split(command, posix=True)
    if not hook:
        r = subprocess.run(argv + [home, repo], input="".join(json.dumps({"id": q["id"], "prompt": q["q"]}, ensure_ascii=False) + "\n" for q in asked).encode(), stdout=subprocess.PIPE, cwd=repo, env=env)
        got = [json.loads(l) for l in r.stdout.decode("utf-8").splitlines() if l.strip().startswith("{")]
        if [g.get("id") for g in got] != [q["id"] for q in asked]:
            sys.exit(f"{command}: {len(got)} answers to {len(asked)} prompts, or in another order (exit {r.returncode})")
        return got
    out = []
    for n, q in enumerate([{"id": "", "q": ""}] + asked):
        given = json.dumps({"session_id": f"pages-{n}", "transcript_path": "", "cwd": os.path.normpath(repo), "permission_mode": "default", "hook_event_name": "UserPromptSubmit", "prompt": q["q"]}).encode()
        t = time.perf_counter()
        r = subprocess.run(argv, input=given, stdout=subprocess.PIPE, cwd=repo, env=env)
        ms, text = (time.perf_counter() - t) * 1000, r.stdout.decode("utf-8", "replace").strip()
        try:
            text = json.loads(text)["hookSpecificOutput"].get("additionalContext") or ""
        except (ValueError, KeyError, TypeError):
            pass
        if q["id"]:
            out.append({"id": q["id"], "text": text, "ms": ms})
    return out


def grade(q, pages, text, ms, newer):
    """One row. `newer`: page id -> the ids of the pages that came after it. `text`: with the short folder names of plain()."""
    right = set(q["gold"]) | set(q["also"])
    row = {"id": q["id"], "project": q["project"], "kind": q["kind"], "type": q["type"], "words": q["words"], "lang": q["lang"], "shown": [p or "no page" for p in pages], "tokens": tokens(text), "ms": round(ms, 2)}
    if q["kind"] == "answerable":
        row.update(first=bool(pages) and pages[0] in right, three=any(p in right for p in pages[:3]), any=any(p in right for p in pages), silent=not pages,
                   wrong=sum(p not in right for p in pages), both=all(g in pages for g in q["gold"]) if len(q["gold"]) > 1 else None,
                   outdated=any(p in newer and p not in right and not any(n in pages[:i] for n in newer[p]) for i, p in enumerate(pages)),
                   evidence=max((len(words(e) & words(text)) / max(1, len(words(e))) for e in q["evidence"]), default=0) >= .5)
    else:
        row.update(silent=not pages and not text.strip(), wrong=len(pages))
    return row


def pct(x):
    x = [v for v in x if v is not None]
    return f"{100 * sum(x) / len(x):5.1f}" if x else "    -"


def mean(x):
    return sum(x) / len(x) if x else 0


def table(rows):
    a, n, s = ([r for r in rows if r["kind"] == k] for k in ("answerable", "none", "silence"))
    ms = sorted(r["ms"] for r in rows)
    return (f"first {pct([r['first'] for r in a])}  three {pct([r['three'] for r in a])} ({sum(r['three'] for r in a)} of {len(a)})  both {pct([r['both'] for r in a])}  "
            f"wrong {mean([r['wrong'] for r in a]):.2f}  outdated {pct([r['outdated'] for r in a])}  silent {pct([r['silent'] for r in a])}  evidence {pct([r['evidence'] for r in a])}"
            f" | none: shown {pct([not r['silent'] for r in n])} | silence: quiet {pct([r['silent'] for r in s])} ({sum(r['silent'] for r in s)} of {len(s)})"
            f" | tokens {mean([r['tokens'] for r in rows]):.0f} | ms {statistics.median(ms):.1f} p95 {ms[int(.95 * (len(ms) - 1))]:.1f}")


def parts(rows):
    a = [r for r in rows if r["kind"] == "answerable"]
    for by in ("words", "type", "project", "lang"):
        groups = collections.defaultdict(list)
        for r in a:
            groups[r[by]].append(r["three"])
        yield f"  three by {by}: " + ", ".join(f"{g} {pct(v).strip()} (n={len(v)})" for g, v in sorted(groups.items()))


def compare(one, two, draws=10000):
    """Paired bootstrap over the questions, 95%. Seed fixed."""
    x, y = ({(r["layout"], r["id"]): r for r in worlds.lines(p)} for p in (one, two))
    if set(x) != set(y):
        sys.exit("the two arms did not get the same questions")
    print(f"{one} minus {two}")
    for kind, what in (("answerable", "first"), ("answerable", "three"), ("answerable", "both"), ("answerable", "wrong"), ("answerable", "outdated"), ("silence", "silent"), (None, "tokens")):
        by_id = collections.defaultdict(list)
        for k in x:
            if (kind is None or x[k]["kind"] == kind) and x[k].get(what) is not None:
                by_id[k[1]].append(float(x[k][what]) - float(y[k][what]))
        d = [mean(v) for v in by_id.values()]
        if d:
            rng = random.Random(20261222)
            m = sorted(mean(rng.choices(d, k=len(d))) for _ in range(draws))
            f = 1 if what in ("wrong", "tokens") else 100
            print(f"  {kind or 'all':10} {what:9} {f * mean(d):+7.2f}  [{f * m[int(.025 * draws)]:+.2f}, {f * m[int(.975 * draws)]:+.2f}]  n={len(d)}")


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("--arm", action="append", default=[]), a.add_argument("--hook", action="append", default=[])
    a.add_argument("--set", default="open", choices=("open", "sealed")), a.add_argument("--why", default="")
    a.add_argument("--layout", default="native", help="native, all, or one of " + ", ".join(worlds.LAYOUTS))
    a.add_argument("--out", default=""), a.add_argument("--compare", nargs=2), a.add_argument("--world", default="", help="where the projects are laid out; a new temporary folder when left out")
    a = a.parse_args()
    sys.stdout.reconfigure(encoding="utf-8")
    if a.compare:
        return compare(*a.compare)
    asked = questions(a.set, a.why)
    out = os.path.abspath(a.out or os.path.join(HERE, "runs", f"{a.set}-{datetime.now():%m%d-%H%M%S}"))
    os.makedirs(out, exist_ok=True)
    root = os.path.abspath(a.world) if a.world else tempfile.mkdtemp(prefix="pages-")
    print(f"projects in {root}, rows in {out}")
    made = [(layout, k, *worlds.build(root, k, layout)) for layout in (worlds.LAYOUTS if a.layout == "all" else [a.layout]) for k in worlds.NATIVE]
    for spec, hook in [(s, False) for s in a.arm] + [(s, True) for s in a.hook]:
        name, _, command = spec.partition("=")
        rows, texts = [], []
        for layout, k, home, repo, where in made:
            mine = [q for q in asked if q["project"] == k]
            newer = collections.defaultdict(set)
            before = {p["id"]: p["replaces"] for p in worlds.pages(k)}
            for new in before:
                old = before[new]
                while old:
                    newer[old].add(new)
                    old = before[old]
            others = [f"{repo}/{f}" for f in ("README.md", "CHANGELOG.md", "AGENTS.md")] + [f"{home}/.claude/projects/{worlds.key(repo)}/memory/MEMORY.md"]
            spelled = [(w, i) for i, p in where.items() for w in ways(p, home, repo)] + [(p.lower(), None) for p in others]
            back = {w: i for w, i in spelled}
            for q, g in zip(mine, ask(command, hook, home, repo, mine)):
                only = None if "pages" not in g else {back.get(re.sub(r"[\\/]+", "/", p.lower())) for p in g["pages"]}
                rows.append({"layout": layout, **grade(q, shown(g["text"], spelled, only), plain(g["text"], k, home, repo), float(g.get("ms") or 0), newer)})
                texts.append({"id": q["id"], "layout": layout, "text": g["text"]})
        for end, what in (("", rows), (".text", texts)):
            with open(f"{out}/{name}{end}.jsonl", "w", encoding="utf-8", newline="\n") as f:
                f.writelines(json.dumps(r, ensure_ascii=False) + "\n" for r in what)
        print(f"\n{name}\n  {table(rows)}")
        for line in parts(rows):
            print(line)
        if a.layout == "all":
            for layout in worlds.LAYOUTS:
                print(f"  {layout:7}{table([r for r in rows if r['layout'] == layout])}")


if __name__ == "__main__":
    main()
