"""Plain word search, the least any finder has to beat: SQLite's own full-text ranking (BM25, stemmed) over the pages, the three best, never silent.
An arm for run.py:  --arm words="python -I words.py" """
import glob, json, os, re, sqlite3, sys, time


def files(home, repo):
    found = glob.glob(home + "/.claude/projects/*/memory/**/*.md", recursive=True)
    for d in (".cursor/rules", ".kiro/steering", "docs"):
        found += glob.glob(f"{repo}/{d}/**/*.md*", recursive=True)
    return sorted(p.replace("\\", "/") for p in found if not p.endswith("MEMORY.md"))


def main():
    home, repo = sys.argv[1:3]
    sys.stdin.reconfigure(encoding="utf-8"), sys.stdout.reconfigure(encoding="utf-8")
    db = sqlite3.connect(":memory:")
    db.execute("CREATE VIRTUAL TABLE page USING fts5(path, body, tokenize='porter unicode61')")
    says = {}
    for p in files(home, repo):
        with open(p, encoding="utf-8") as f:
            body = f.read()
        m = re.search(r"^description: *(.+)$", body[:2000], re.M)
        says[p] = m.group(1).strip('"') if m else ""
        db.execute("INSERT INTO page VALUES (?,?)", (os.path.basename(p), body + "\n" + p[len(repo) if p.startswith(repo) else 0:]))
        says[db.execute("SELECT last_insert_rowid()").fetchone()[0]] = p
    for line in sys.stdin:
        q = json.loads(line)
        t = time.perf_counter()
        ask = " OR ".join(f'"{w}"' for w in dict.fromkeys(re.findall(r"\w+", q["prompt"].lower())))
        best = [says[r] for r, in db.execute("SELECT rowid FROM page WHERE page MATCH ? ORDER BY bm25(page) LIMIT 3", (ask,))] if ask else []
        text = "\n".join(f"- {p}" + (f": {says[p]}" if says[p] else "") for p in best)
        print(json.dumps({"id": q["id"], "text": text, "ms": (time.perf_counter() - t) * 1000}), flush=True)


main()
