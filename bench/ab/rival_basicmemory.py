"""basic-memory (basicmachines-co/basic-memory 1.0.0) arm. Every note in notes.db becomes one Markdown
note (title = headline, the text, frontmatter `note` and `saved`) in a fresh basic-memory project,
indexed by its own `project add` (full text and, if it is on, its local embeddings). Each case's
prompt is searched with its bm_search in its default hybrid mode; a hit is kept when its note was
saved before the prompt. Writes rival_basicmemory.json {index: [note ids]}.
Usage: python rival_basicmemory.py <basic-memory executable> <empty folder for the notes>"""
import json, os, re, sqlite3, subprocess, sys
sys.stdout.reconfigure(encoding="utf-8")
HERE = os.path.dirname(os.path.abspath(__file__))
BM, ROOT = sys.argv[1], os.path.abspath(sys.argv[2])
PROJ = "crag-ab"
db = sqlite3.connect(f"file:{os.path.join(HERE, 'notes.db')}?mode=ro", uri=True)
notes = db.execute("""SELECT id, created_at, coalesce(headline,''), content FROM insights WHERE origin='ledger'
                      AND status IN ('active','superseded') AND created_at IS NOT NULL""").fetchall()
saved = {n[0]: n[1] for n in notes}
os.makedirs(os.path.join(ROOT, "notes"), exist_ok=True)
for nid, created, head, content in notes:
    title = re.sub(r'[\/:*?"<>|#\[\]\n\r]', " ", head or f"note {nid}")[:120].strip() or f"note {nid}"
    open(os.path.join(ROOT, "notes", f"n{nid}.md"), "w", encoding="utf-8").write(
        f"---\ntitle: '{title.replace(chr(39), ' ')} ({nid})'\ntype: note\nnote: {nid}\nsaved: '{created}'\n---\n\n{content}\n")
run = lambda *a: subprocess.run([BM, *a], capture_output=True, text=True, encoding="utf-8")
r = run("project", "add", PROJ, ROOT)
print(r.stdout[-400:], r.stderr[-400:], flush=True)
r = run("project", "index", PROJ)
print(r.stdout[-400:], r.stderr[-400:], flush=True)
cases = json.load(open(os.path.join(HERE, "cases.json"), encoding="utf-8"))
out = {}
for i, c in enumerate(cases):
    r = run("tool", "search", c["prompt"][:1500], "--project", PROJ, "--page-size", "60", "--json")
    try:
        res = json.loads(r.stdout)
    except Exception:
        print("search failed", i, r.stderr[-300:], flush=True); out[str(i)] = []; continue
    ids = []
    for x in res.get("results", []):
        m = re.search(r"n(\d+)$", (x.get("permalink") or x.get("file_path") or "").replace(".md", ""))
        nid = int(m.group(1)) if m else None
        if nid and saved.get(nid, "9999") < c["ts"] and nid not in ids: ids.append(nid)
        if len(ids) == 20: break
    out[str(i)] = ids
json.dump(out, open(os.path.join(HERE, "rival_basicmemory.json"), "w"))
print("basic-memory:", len(out), "cases,", sum(map(len, out.values())) / len(out), "notes each")
